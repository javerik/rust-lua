//! A runnable tour of the embedding API: register a Rust closure, build a
//! table, expose a Rust type as userdata, run Lua code, call a Lua function
//! from Rust and report an error with its traceback.

use rust_lua::{Error, Function, Lua, UserData, UserDataMethods};

struct Counter {
    value: i64,
}

impl UserData for Counter {
    fn add_methods(methods: &mut UserDataMethods<Self>) {
        methods.add_method("value", |this, ()| Ok(this.value));
        methods.add_method_mut("add", |this, delta: i64| {
            this.value += delta;
            Ok(this.value)
        });
        methods.add_meta_method("__tostring", |this, ()| {
            Ok(format!("Counter({})", this.value))
        });
    }
}

fn main() -> Result<(), Error> {
    let mut lua = Lua::new();

    // A Rust closure becomes a Lua function.
    let join = lua.create_function(|(left, right): (String, String)| Ok(left + &right));
    lua.set_global("join", join)?;

    // A table built from Rust and used by Lua.
    let config = lua.create_table();
    config.set(&mut lua, "name", "rust-lua")?;
    config.set(&mut lua, "version", 2i64)?;
    lua.set_global("config", config)?;

    // A Rust type exposed as userdata with methods and metamethods.
    let counter = lua.create_userdata(Counter { value: 10 });
    lua.set_global("counter", counter.clone())?;

    lua.exec(
        r#"
        local greeting = join("hello, ", config.name)
        print(greeting)
        counter:add(5)
        print(tostring(counter), "value =", counter:value())
        "#,
    )?;
    let total = counter.borrow::<Counter, _>(&lua, |c| c.value)?;
    println!("counter from Rust = {total}");

    // A Lua function called from Rust, with typed arguments and results.
    let add: Function = lua.eval("return function(a, b) return a + b end")?;
    let sum: i64 = add.call(&mut lua, (20, 22))?;
    println!("20 + 22 = {sum}");

    // Errors are typed and runtime errors carry a traceback.
    match lua.exec("local missing; return missing.field") {
        Err(error) => {
            println!("error kind: {:?}", error.kind());
            println!("{error}");
        }
        Ok(()) => unreachable!("the chunk fails"),
    }

    Ok(())
}
