//! The opcode execution histogram of the `opcode-stats` feature.
//!
//! With the feature, [`State::execute`](super::State::execute) calls
//! [`OpcodeStats::record`] once per dispatched instruction, before running
//! it. The counters live in the [`State`](super::State), which every
//! coroutine and every re-entry (metamethods, Rust functions calling Lua)
//! shares, so they count everything the state runs. Without the feature this
//! module is not compiled and `execute` is unchanged. There is no reference
//! counterpart: `luaV_execute` has no such counters.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::compile::opcodes::{NUM_OPCODES, OpCode};

/// How often each Lua 5.5 instruction, and each pair of consecutive
/// instructions, was executed.
///
/// A snapshot is returned by [`Lua::opcode_stats`](crate::Lua::opcode_stats)
/// (only with the `opcode-stats` Cargo feature). An instruction counts when
/// it is dispatched, so one that raises an error counts too. A pair is
/// (previous instruction, instruction) in execution order across calls,
/// returns, coroutine switches and metamethods. Opcode names follow the
/// spelling of `luac5.5 -l` ([`OpCode::name`]).
///
/// ```
/// use rust_lua::Lua;
/// use rust_lua::compile::opcodes::OpCode;
///
/// let mut lua = Lua::new();
/// lua.reset_opcode_stats();
/// lua.exec("local s = 0 for i = 1, 10 do s = s + i end")?;
/// let stats = lua.opcode_stats();
/// assert_eq!(stats.count(OpCode::ForLoop), 10);
/// // An integer `ADD` skips its `MMBIN` fallback.
/// assert_eq!(stats.pair(OpCode::Add, OpCode::ForLoop), 10);
/// assert_eq!(stats.count(OpCode::MmBin), 0);
/// let (top, n) = stats.opcodes()[0];
/// assert_eq!((top.name(), n), ("ADD", 10));
/// // VARARGPREP, 4 LOADI, FORPREP, 10 ADD, 10 FORLOOP, RETURN
/// assert_eq!(stats.total(), 27);
/// # Ok::<(), rust_lua::Error>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct OpcodeStats {
    /// Executions per opcode, indexed by `OpCode as usize`.
    ops: [u64; NUM_OPCODES],
    /// Executions per pair, indexed by `prev * NUM_OPCODES + op`. Boxed:
    /// 85 × 85 counters are 57 KB.
    pairs: Box<[u64]>,
    /// The previous instruction, or `NUM_OPCODES` before the first one.
    prev: usize,
}

impl Default for OpcodeStats {
    fn default() -> Self {
        Self {
            ops: [0; NUM_OPCODES],
            pairs: vec![0; NUM_OPCODES * NUM_OPCODES].into_boxed_slice(),
            prev: NUM_OPCODES,
        }
    }
}

impl core::fmt::Debug for OpcodeStats {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OpcodeStats")
            .field("total", &self.total())
            .field("opcodes", &self.opcodes())
            .finish_non_exhaustive()
    }
}

impl OpcodeStats {
    /// Counts one execution of `op`.
    #[inline]
    pub(crate) fn record(&mut self, op: OpCode) {
        let op = op as usize;
        self.ops[op] += 1;
        if self.prev < NUM_OPCODES {
            self.pairs[self.prev * NUM_OPCODES + op] += 1;
        }
        self.prev = op;
    }

    /// How often `op` was executed.
    ///
    /// ```
    /// # let mut lua = rust_lua::Lua::new();
    /// # lua.reset_opcode_stats();
    /// lua.exec("local t = {} t.x = 1")?;
    /// assert_eq!(lua.opcode_stats().count(rust_lua::compile::opcodes::OpCode::SetField), 1);
    /// # Ok::<(), rust_lua::Error>(())
    /// ```
    pub fn count(&self, op: OpCode) -> u64 {
        self.ops[op as usize]
    }

    /// How often `op` was executed right after `prev`.
    ///
    /// ```
    /// use rust_lua::compile::opcodes::OpCode;
    /// # let mut lua = rust_lua::Lua::new();
    /// # lua.reset_opcode_stats();
    /// lua.exec("for i = 1, 3 do end")?;
    /// assert_eq!(lua.opcode_stats().pair(OpCode::ForLoop, OpCode::ForLoop), 2);
    /// # Ok::<(), rust_lua::Error>(())
    /// ```
    pub fn pair(&self, prev: OpCode, op: OpCode) -> u64 {
        self.pairs[prev as usize * NUM_OPCODES + op as usize]
    }

    /// The number of instructions executed.
    ///
    /// ```
    /// let lua = rust_lua::Lua::empty();
    /// assert_eq!(lua.opcode_stats().total(), 0);
    /// ```
    pub fn total(&self) -> u64 {
        self.ops.iter().sum()
    }

    /// The executed opcodes with their counts, most frequent first (ties in
    /// opcode order). Opcodes that never ran are left out.
    ///
    /// ```
    /// # let mut lua = rust_lua::Lua::new();
    /// # lua.reset_opcode_stats();
    /// lua.exec("return")?;
    /// let names: Vec<_> = lua.opcode_stats().opcodes().iter().map(|(op, _)| op.name()).collect();
    /// // Both ran once: ties are in opcode order.
    /// assert_eq!(names, ["RETURN", "VARARGPREP"]);
    /// # Ok::<(), rust_lua::Error>(())
    /// ```
    pub fn opcodes(&self) -> Vec<(OpCode, u64)> {
        let mut ops: Vec<(OpCode, u64)> = OpCode::ALL
            .iter()
            .map(|&op| (op, self.count(op)))
            .filter(|&(_, n)| n > 0)
            .collect();
        ops.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ops
    }

    /// The executed pairs `((previous, opcode), count)`, most frequent
    /// first (ties in opcode order). Pairs that never ran are left out.
    ///
    /// ```
    /// use rust_lua::compile::opcodes::OpCode;
    /// # let mut lua = rust_lua::Lua::new();
    /// # lua.reset_opcode_stats();
    /// lua.exec("return")?;
    /// assert_eq!(
    ///     lua.opcode_stats().pairs(),
    ///     [((OpCode::VarargPrep, OpCode::Return), 1)]
    /// );
    /// # Ok::<(), rust_lua::Error>(())
    /// ```
    pub fn pairs(&self) -> Vec<((OpCode, OpCode), u64)> {
        let mut pairs = Vec::new();
        for &prev in &OpCode::ALL {
            for &op in &OpCode::ALL {
                let n = self.pair(prev, op);
                if n > 0 {
                    pairs.push(((prev, op), n));
                }
            }
        }
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        pairs
    }
}

#[cfg(all(test, feature = "compiler"))]
mod tests {
    use crate::Lua;
    use crate::compile::opcodes::{NUM_OPCODES, OpCode};

    /// The counts of running `src` on a fresh state with every library.
    fn stats_of(src: &str) -> super::OpcodeStats {
        let mut lua = Lua::new();
        lua.reset_opcode_stats();
        lua.exec(src).unwrap();
        lua.opcode_stats()
    }

    #[test]
    fn numeric_for_counts_each_iteration() {
        let stats = stats_of("for i = 1, 1000 do end");
        assert_eq!(stats.count(OpCode::ForPrep), 1);
        assert_eq!(stats.count(OpCode::ForLoop), 1000);
        assert_eq!(stats.pair(OpCode::ForPrep, OpCode::ForLoop), 1);
        assert_eq!(stats.pair(OpCode::ForLoop, OpCode::ForLoop), 999);
        assert_eq!(stats.pair(OpCode::ForLoop, OpCode::Return), 1);
        // VARARGPREP, 3 LOADI, FORPREP, 1000 FORLOOP, RETURN.
        assert_eq!(stats.total(), 1006);
        // Every instruction but the first ends a pair.
        let pairs: u64 = stats.pairs().iter().map(|&(_, n)| n).sum();
        assert_eq!(pairs, stats.total() - 1);
    }

    #[cfg(feature = "lib-coroutine")]
    #[test]
    fn coroutines_are_counted() {
        // Only the coroutine body negates, once per resume.
        let stats = stats_of(
            "local co = coroutine.wrap(function()
                 local x = 1
                 x = -x
                 coroutine.yield()
                 x = -x
             end)
             co() co()",
        );
        assert_eq!(stats.count(OpCode::Unm), 2);
    }

    #[test]
    fn metamethod_reentries_are_counted() {
        let stats = stats_of(
            "local t = setmetatable({}, {__index = function(t, k)
                 local y = 2
                 return ~y
             end})
             local a, b, c = t.x, t.y, t[1]",
        );
        assert_eq!(stats.count(OpCode::BNot), 3);
    }

    #[test]
    fn errors_and_reset() {
        let mut lua = Lua::new();
        lua.reset_opcode_stats();
        // `ADDI` falls through to `MMBINI`, which raises the error; it was
        // dispatched, so it counts. `NEWTABLE` reads its `EXTRAARG` itself.
        assert!(lua.exec("local t = {} return t + 1").is_err());
        let stats = lua.opcode_stats();
        assert_eq!(stats.pair(OpCode::AddI, OpCode::MmBinI), 1);
        assert_eq!(stats.count(OpCode::ExtraArg), 0);
        assert_eq!(stats.count(OpCode::Return), 0);
        lua.reset_opcode_stats();
        let empty = lua.opcode_stats();
        assert_eq!(empty.total(), 0);
        assert!(empty.opcodes().is_empty() && empty.pairs().is_empty());
        // After a reset the first instruction starts no pair.
        lua.exec("return").unwrap();
        assert_eq!(lua.opcode_stats().pairs().len(), 1);
    }

    #[test]
    fn names_follow_luac() {
        assert_eq!(OpCode::ALL.len(), NUM_OPCODES);
        assert_eq!(OpCode::GetField.name(), "GETFIELD");
        assert_eq!(OpCode::ForLoop.name(), "FORLOOP");
        let debug = alloc::format!("{:?}", stats_of("return"));
        assert!(debug.starts_with("OpcodeStats { total: 2"), "{debug}");
    }
}
