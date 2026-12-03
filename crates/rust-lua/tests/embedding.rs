//! Tests of the public embedding API.

#![cfg(all(feature = "std", feature = "libs", feature = "compiler"))]

use std::cell::Cell;
use std::rc::Rc;

use rust_lua::{
    AnyUserData, Error, ErrorKind, FromLua, Function, Lua, StdLib, Table, UserData,
    UserDataMethods, Value,
};

#[test]
fn new_opens_the_implemented_libraries() {
    let mut lua = Lua::new();
    assert!(lua.eval::<bool>("return print ~= nil").unwrap());
    assert!(lua.eval::<bool>("return coroutine ~= nil").unwrap());
}

#[test]
fn empty_has_no_library() {
    let mut lua = Lua::empty();
    assert!(lua.eval::<bool>("return print == nil").unwrap());
    lua.open_libs([StdLib::Base, StdLib::Coroutine]);
    assert!(lua.eval::<bool>("return print ~= nil").unwrap());
    assert!(lua.eval::<bool>("return coroutine ~= nil").unwrap());
}

#[test]
fn globals_are_read_and_written() {
    let mut lua = Lua::new();
    lua.set_global("answer", 42i64).unwrap();
    lua.set_global("name", "Lua").unwrap();
    assert_eq!(lua.get_global::<i64>("answer").unwrap(), 42);
    assert_eq!(lua.get_global::<String>("name").unwrap(), "Lua");
    assert_eq!(lua.get_global::<Option<i64>>("missing").unwrap(), None);

    lua.exec("answer = answer + 1").unwrap();
    assert_eq!(lua.get_global::<i64>("answer").unwrap(), 43);

    let globals = lua.globals();
    assert!(globals.equals(&lua.globals()));
    assert_eq!(globals.get::<i64>(&mut lua, "answer").unwrap(), 43);
}

#[test]
fn chunks_load_from_strings_bytes_and_files() {
    let mut lua = Lua::new();
    assert_eq!(lua.load("return 1").eval::<i64>().unwrap(), 1);
    assert_eq!(lua.load(&b"return 2"[..]).eval::<i64>().unwrap(), 2);
    // A shebang line is skipped, and line numbers keep counting from 1.
    assert_eq!(
        lua.load("#!/usr/bin/env lua\nreturn 3")
            .eval::<i64>()
            .unwrap(),
        3
    );

    let path = std::env::temp_dir().join(format!(
        "rust-lua-embedding-test-{}.lua",
        std::process::id()
    ));
    std::fs::write(&path, "#!/usr/bin/env lua\nreturn 4").unwrap();
    assert_eq!(lua.load_file(&path).unwrap().eval::<i64>().unwrap(), 4);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn chunk_names_appear_in_errors() {
    let mut lua = Lua::new();
    let error = lua.load("local").set_name("=custom").exec().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Syntax);
    assert!(error.message().starts_with("custom:1:"), "{}", error);

    let error = lua
        .load("local t; return t.x")
        .set_name("@script.lua")
        .exec()
        .unwrap_err();
    assert!(error.message().starts_with("script.lua:1:"), "{}", error);
}

#[test]
fn chunks_run_with_an_environment() {
    let mut lua = Lua::new();
    let env = lua.create_table();
    env.set(&mut lua, "x", 10i64).unwrap();
    let value: i64 = lua
        .load("x = x + 1; return x")
        .set_environment(env.clone())
        .eval()
        .unwrap();
    assert_eq!(value, 11);
    assert_eq!(env.get::<i64>(&mut lua, "x").unwrap(), 11);
    assert_eq!(lua.get_global::<Option<i64>>("x").unwrap(), None);
}

#[test]
fn values_convert_between_rust_and_lua() {
    let mut lua = Lua::new();

    assert_eq!(lua.eval::<i64>("return 1").unwrap(), 1);
    assert_eq!(lua.eval::<u8>("return 255").unwrap(), 255);
    assert!(lua.eval::<u8>("return 256").is_err());
    assert_eq!(lua.eval::<f64>("return 1.5").unwrap(), 1.5);
    assert_eq!(lua.eval::<f64>("return 2").unwrap(), 2.0);
    assert!(lua.eval::<bool>("return true").unwrap());
    assert_eq!(lua.eval::<String>("return 'text'").unwrap(), "text");
    assert_eq!(lua.eval::<Vec<u8>>("return '\\255'").unwrap(), vec![255]);
    assert_eq!(lua.eval::<Option<i64>>("return nil").unwrap(), None);
    assert_eq!(lua.eval::<Option<i64>>("return 7").unwrap(), Some(7));
    assert!(String::from_lua(Value::String(vec![255].into())).is_err());

    assert_eq!(
        lua.eval::<(i64, String, bool)>("return 1, 'two', true")
            .unwrap(),
        (1, "two".to_string(), true)
    );

    // A table and a function as values.
    let table: Table = lua.eval("return {answer = 42}").unwrap();
    assert_eq!(table.get::<i64>(&mut lua, "answer").unwrap(), 42);
    let function: Function = lua.eval("return function() return 5 end").unwrap();
    assert_eq!(function.call::<i64>(&mut lua, ()).unwrap(), 5);
}

#[test]
fn conversion_errors_are_typed() {
    let mut lua = Lua::new();
    let error = lua.eval::<bool>("return 1").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conversion);
    assert_eq!(error.message(), "expected a boolean, got number");

    let table = lua.create_table();
    assert!(table.set(&mut lua, Option::<i64>::None, 1).is_err());
    assert_eq!(
        table.get::<i64>(&mut lua, "missing").unwrap_err().kind(),
        ErrorKind::Conversion
    );
}

#[test]
fn tables_work_from_rust() {
    let mut lua = Lua::new();
    let table = lua.create_table();
    table.set(&mut lua, "a", 1i64).unwrap();
    table.set(&mut lua, 2i64, "two").unwrap();
    table.set(&mut lua, "a", Option::<i64>::None).unwrap();

    assert_eq!(table.get::<Option<i64>>(&mut lua, "a").unwrap(), None);
    assert_eq!(table.get::<String>(&mut lua, 2i64).unwrap(), "two");
    assert_eq!(table.length(&lua).unwrap(), 0);

    let array = lua.eval::<Table>("return {1, 2, 3}").unwrap();
    assert_eq!(array.length(&lua).unwrap(), 3);
    assert_eq!(array.get::<i64>(&mut lua, 3).unwrap(), 3);
}

#[test]
fn rust_closures_become_lua_functions() {
    let mut lua = Lua::new();

    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    let bump = lua.create_function(move |()| {
        count.set(count.get() + 1);
        Ok(())
    });
    lua.set_global("bump", bump).unwrap();
    lua.exec("bump(); bump()").unwrap();
    assert_eq!(calls.get(), 2);

    let join = lua.create_function(|(left, right): (String, String)| Ok(left + &right));
    lua.set_global("join", join).unwrap();
    assert_eq!(lua.eval::<String>("return join('a', 'b')").unwrap(), "ab");

    let fail = lua.create_function(|()| Err::<(), _>(Error::runtime("not today")));
    lua.set_global("fail", fail).unwrap();
    let error = lua.exec("fail()").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Runtime);
    assert!(error.message().ends_with("not today"), "{}", error);
    assert!(error.traceback().unwrap().contains("stack traceback:"));
}

#[test]
fn lua_functions_are_called_from_rust() {
    let mut lua = Lua::new();
    let function: Function = lua
        .eval("return function(a, b) return a + b, a * b end")
        .unwrap();

    assert_eq!(
        function.call::<(i64, i64)>(&mut lua, (3, 4)).unwrap(),
        (3 + 4, 3 * 4)
    );
    assert_eq!(function.call::<i64>(&mut lua, (1, 2)).unwrap(), 3);
    assert_eq!(
        function.call::<(i64, i64)>(&mut lua, (1, 2, 3)).unwrap(),
        (3, 2)
    );

    let _: () = lua
        .eval::<Function>("return function() end")
        .unwrap()
        .call(&mut lua, ())
        .unwrap();
}

#[test]
fn runtime_errors_carry_a_traceback() {
    let mut lua = Lua::new();
    let error = lua
        .exec(
            r#"
            local function inner()
                local t
                return t.x
            end
            local function outer()
                local result = inner()
                return result
            end
            outer()
            "#,
        )
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Runtime);
    assert_eq!(
        error.message(),
        "string:4: attempt to index a nil value (local 't')"
    );
    let traceback = error.traceback().unwrap();
    assert!(traceback.starts_with("stack traceback:"), "{traceback}");
    assert!(traceback.contains("in upvalue 'inner'"), "{traceback}");
    assert!(traceback.contains("in local 'outer'"), "{traceback}");
    assert!(traceback.contains("in main chunk"), "{traceback}");
}

#[test]
fn syntax_errors_are_typed() {
    let mut lua = Lua::new();
    let error = lua.exec("local = 1").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Syntax);
    assert!(error.traceback().is_none());
    assert!(!error.to_string().is_empty());
}

#[test]
fn non_exhaustive_enums_match_with_wildcards_and_builder_works() {
    let mut lua = Lua::builder().libs([StdLib::Base, StdLib::Math]).build();
    let value = lua.eval::<Value>("return math.abs(-7)").unwrap();
    let label = match value {
        Value::Integer(n) => format!("int:{n}"),
        _ => "other".to_string(),
    };
    assert_eq!(label, "int:7");

    let error = lua.exec("local = 1").unwrap_err();
    let error_label = match error.kind() {
        ErrorKind::Syntax => "syntax",
        ErrorKind::Runtime => "runtime",
        _ => "other",
    };
    assert_eq!(error_label, "syntax");

    let lib_label = match StdLib::Base {
        StdLib::Base => "base",
        StdLib::Math => "math",
        _ => "other",
    };
    assert_eq!(lib_label, "base");
}

#[test]
fn rooted_values_survive_collections() {
    let mut lua = Lua::new();

    let table = lua.create_table();
    table.set(&mut lua, "answer", 42i64).unwrap();
    let function: Function = lua.load("return function() return 7 end").eval().unwrap();
    let value = lua.eval::<Value>("return {nested = {1}}").unwrap();

    lua.collect_garbage();
    lua.exec("local garbage = {}; for i = 1, 1000 do garbage[i] = {i} end")
        .unwrap();
    lua.collect_garbage();

    assert_eq!(table.get::<i64>(&mut lua, "answer").unwrap(), 42);
    assert_eq!(function.call::<i64>(&mut lua, ()).unwrap(), 7);
    assert_eq!(value.type_name(), "table");
}

#[test]
fn values_from_another_state_are_rejected() {
    let mut first = Lua::new();
    let mut second = Lua::new();
    let foreign = second.create_table();
    let error = first
        .create_table()
        .set(&mut first, "x", foreign)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conversion);
    assert!(error.message().contains("different Lua state"));
}

#[test]
fn display_and_tostring() {
    let mut lua = Lua::new();
    let values = lua
        .eval::<Vec<Value>>("return nil, true, 1, 1.5, 'text', {}")
        .unwrap();
    let display: Vec<String> = values.iter().map(ToString::to_string).collect();
    assert_eq!(display, ["nil", "true", "1", "1.5", "text", "table"]);
    assert_eq!(lua.to_string(&values[3]).unwrap(), "1.5");
    assert!(lua.to_string(&values[5]).unwrap().starts_with("table: 0x"));
}

#[test]
fn create_function_returns_a_rooted_function() {
    let mut lua = Lua::new();
    let function = lua.create_function(|()| Ok(1i64));
    lua.collect_garbage();
    assert_eq!(function.call::<i64>(&mut lua, ()).unwrap(), 1);
}

/// An interrupt handle stops Lua code from another thread (#15).
#[test]
fn interrupt_from_another_thread() {
    fn assert_send_sync<T: Send + Sync + Clone>() {}
    assert_send_sync::<rust_lua::InterruptHandle>();

    let mut lua = rust_lua::Lua::new();
    let handle = lua.interrupt_handle();
    let interrupter = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        handle.interrupt();
    });
    let error = lua
        .exec("local function spin() while true do end end spin()")
        .unwrap_err();
    interrupter.join().unwrap();
    assert_eq!(error.message(), "string:1: interrupted!");
    // The state runs code again afterwards.
    assert_eq!(lua.eval::<i64>("return 40 + 2").unwrap(), 42);
}

#[test]
fn userdata_exposes_rust_types_with_methods_and_metamethods() {
    struct Point {
        x: i64,
        y: i64,
    }

    impl UserData for Point {
        fn add_methods(methods: &mut UserDataMethods<Self>) {
            methods.add_method("x", |this, ()| Ok(this.x));
            methods.add_method("y", |this, ()| Ok(this.y));
            methods.add_method_mut("translate", |this, (dx, dy): (i64, i64)| {
                this.x += dx;
                this.y += dy;
                Ok(())
            });
            methods.add_function("origin_sum", |()| Ok(0i64));
            methods.add_meta_method("__tostring", |this, ()| {
                Ok(format!("Point({}, {})", this.x, this.y))
            });
            methods.add_meta_method("__len", |this, ()| Ok(this.x.abs() + this.y.abs()));
        }
    }

    let mut lua = Lua::new();
    let p: AnyUserData = lua.create_userdata(Point { x: 2, y: 3 });
    lua.set_global("p", p.clone()).unwrap();

    lua.exec("p:translate(4, -1)").unwrap();
    assert_eq!(lua.eval::<i64>("return p:x()").unwrap(), 6);
    assert_eq!(lua.eval::<i64>("return p:y()").unwrap(), 2);
    assert_eq!(lua.eval::<i64>("return p.origin_sum()").unwrap(), 0);
    assert_eq!(
        lua.eval::<String>("return tostring(p)").unwrap(),
        "Point(6, 2)"
    );
    assert_eq!(lua.eval::<i64>("return #p").unwrap(), 8);
    assert_eq!(
        p.borrow::<Point, _>(&lua, |pt| (pt.x, pt.y)).unwrap(),
        (6, 2)
    );

    // Round-trip through Lua and Value::Userdata.
    let back: AnyUserData = lua.eval("return p").unwrap();
    assert!(back.equals(&p));
    assert!(back.is::<Point>(&lua).unwrap());

    // Wrong argument type matches Lua's standard argument error format.
    let err = lua.eval::<i64>("return p.x(42)").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Runtime);
    assert_eq!(
        err.message(),
        "string:1: bad argument #1 to 'x' (Point expected, got number)"
    );
}
