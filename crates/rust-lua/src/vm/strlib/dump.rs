//! `string.dump` (`str_dump` in `lstrlib.c`, `lua_dump`): a Lua function
//! as a binary chunk, which `load` reads back (`vm/chunkload.rs`).

use alloc::rc::Rc;
use alloc::vec::Vec;

use super::{LuaError, State};
use crate::compile::dump::{DumpSource, dump as dump_proto};
use crate::compile::proto::Proto;
use crate::heap::Heap;
use crate::value::{ProtoData, Value};
use crate::vm::execute::is_false;

/// `string.dump(f [, strip])` (`str_dump`): the binary chunk of the Lua
/// function `f`, without debug information if `strip` is true. Upvalues
/// are not saved; `load` gives the function fresh ones.
pub(super) fn dump(state: &mut State) -> Result<usize, LuaError> {
    let strip = !is_false(state.arg(2));
    let Value::LuaFunction(f) = state.arg(1) else {
        // Rust functions and other values (`luaL_argcheck`).
        return Err(state.arg_error(1, b"Lua function expected"));
    };
    let data = state.heap.get(f)?.data.clone();
    let tree = ProtoTree::new(&state.heap, data)?;
    let chunk = dump_proto(&tree, strip);
    let s = state.string_value(&chunk);
    state.push(s)?;
    Ok(1)
}

/// A loaded prototype with its nested prototypes, which the heap keeps as
/// separate objects, for [`dump_proto`].
struct ProtoTree {
    /// The prototype.
    data: Rc<ProtoData>,
    /// Its nested prototypes, in order.
    nested: Vec<ProtoTree>,
}

impl ProtoTree {
    /// The tree of `data`. The recursion follows the nesting of functions,
    /// which the parser and the binary loader limit.
    fn new(heap: &Heap, data: Rc<ProtoData>) -> Result<Self, LuaError> {
        let nested = data
            .protos
            .iter()
            .map(|&p| ProtoTree::new(heap, heap.get(p)?.data.clone()))
            .collect::<Result<_, _>>()?;
        Ok(ProtoTree { data, nested })
    }
}

impl DumpSource for ProtoTree {
    fn proto(&self) -> &Proto {
        &self.data.proto
    }

    fn nested(&self) -> &[ProtoTree] {
        &self.nested
    }
}
