//! Reading binary chunks (`lundump.c`): the reverse of
//! [`dump`](super::dump).
//!
//! [`undump`] accepts the chunks `lua5.5` and `luac5.5` write on a
//! little-endian machine with 32-bit `int`, 64-bit integers and doubles,
//! and rejects others with the reference's messages (`version mismatch`,
//! `int size mismatch`, `Lua number format mismatch`, …). Every function of
//! a chunk then goes through the verifier (`verify.rs`), because a
//! binary chunk can come from untrusted code: a chunk that loads is one the
//! VM can run without breaking its invariants.
//!
//! Unlike the reference, functions nest at most [`MAX_NESTING`] levels
//! deep, and strings that a chunk uses more than once are shared, not
//! copied. The loader allocates only for bytes it has read, so a size in
//! the chunk cannot make it allocate more memory than the chunk backs.

use alloc::borrow::Cow;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::convert::Infallible;
use core::fmt;

use super::dump::{LUA_SIGNATURE, LUAC_DATA, LUAC_FORMAT, LUAC_INST, LUAC_INT, LUAC_NUM, tag};
use super::proto::{AbsLineInfo, Constant, LocVar, Proto, UpvalDesc, VarKind};
use super::verify::verify;

/// The deepest nesting of functions in a binary chunk (the C-call limit
/// `LUAI_MAXCCALLS`, which also bounds the nesting of the source).
pub const MAX_NESTING: usize = 200;

/// The flag of prototypes in fixed memory (`PF_FIXED`), which a loaded
/// chunk never keeps.
const PF_FIXED: u8 = 4;

/// The error of [`undump`]: the message the reference gives, which
/// `load` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndumpError {
    message: Vec<u8>,
}

impl UndumpError {
    /// The message, `name: bad binary format (reason)`.
    pub fn message(&self) -> &[u8] {
        &self.message
    }
}

impl fmt::Display for UndumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&alloc::string::String::from_utf8_lossy(&self.message))
    }
}

/// Loads the binary chunk `chunk`, which starts with [`LUA_SIGNATURE`],
/// and returns its main function (`luaU_undump`). `name` is the chunk name
/// as in `load`; error messages use it without its `@` or `=`, or as
/// `binary string` if it is the chunk itself. Trailing bytes after the
/// chunk are ignored, as in the reference.
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::{compile, parse};
///
/// let block = parse::parse(Lexer::new(b"return 1", b"=x")).unwrap();
/// let main = compile::compile(&block, b"=x").unwrap();
/// let chunk = compile::dump::dump(&main, false);
/// assert_eq!(compile::undump::undump(&chunk, b"=x").unwrap(), main);
///
/// let err = compile::undump::undump(&chunk[..20], b"=x").unwrap_err();
/// assert_eq!(err.message(), b"x: bad binary format (truncated chunk)");
/// ```
pub fn undump(chunk: &[u8], name: &[u8]) -> Result<Proto, UndumpError> {
    undump_with_limit(chunk, name, MAX_NESTING)
}

/// Like [`undump`], with a custom maximum function nesting depth
/// (`max_nesting`) instead of [`MAX_NESTING`].
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::{compile, parse};
///
/// let block = parse::parse(Lexer::new(b"return function() return function() end end", b"=x")).unwrap();
/// let chunk = compile::dump::dump(&compile::compile(&block, b"=x").unwrap(), true);
/// assert!(compile::undump::undump_with_limit(&chunk, b"=x", 2).is_ok());
/// let err = compile::undump::undump_with_limit(&chunk, b"=x", 1).unwrap_err();
/// assert_eq!(err.message(), b"x: bad binary format (too many nested functions)");
/// ```
pub fn undump_with_limit(
    chunk: &[u8],
    name: &[u8],
    max_nesting: usize,
) -> Result<Proto, UndumpError> {
    match undump_from_with_limit(chunk, name, max_nesting, || Ok::<_, Infallible>(None)) {
        Ok(result) => result,
        Err(never) => match never {},
    }
}

/// [`undump`] for a chunk that arrives in pieces (`lua_load` with a
/// reader): `start` holds the bytes read so far, and `read` is called for
/// the next piece whenever the loader needs more bytes, until it returns
/// `None` (the end of the chunk). As in the reference, `read` is not called
/// once the chunk is complete. An error of `read` stops the load and is
/// returned as the outer `Err`.
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::{compile, parse};
///
/// let block = parse::parse(Lexer::new(b"return 1", b"=x")).unwrap();
/// let chunk = compile::dump::dump(&compile::compile(&block, b"=x").unwrap(), true);
/// let mut pieces = chunk.chunks(7).skip(1).map(<[u8]>::to_vec);
/// let mut calls = 0;
/// let main = compile::undump::undump_from(&chunk[..7], b"=x", || {
///     calls += 1;
///     Ok::<_, ()>(pieces.next())
/// });
/// assert!(main.unwrap().is_ok());
/// assert_eq!(calls, chunk.len().div_ceil(7) - 1);
/// ```
pub fn undump_from<E>(
    start: &[u8],
    name: &[u8],
    read: impl FnMut() -> Result<Option<Vec<u8>>, E>,
) -> Result<Result<Proto, UndumpError>, E> {
    undump_from_with_limit(start, name, MAX_NESTING, read)
}

/// Like [`undump_from`], with a custom maximum function nesting depth
/// (`max_nesting`) instead of [`MAX_NESTING`].
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::{compile, parse};
///
/// let block = parse::parse(Lexer::new(b"return function() return function() end end", b"=x")).unwrap();
/// let chunk = compile::dump::dump(&compile::compile(&block, b"=x").unwrap(), true);
/// let mut pieces = chunk.chunks(7).skip(1).map(<[u8]>::to_vec);
/// let err = compile::undump::undump_from_with_limit(&chunk[..7], b"=x", 1, || {
///     Ok::<_, ()>(pieces.next())
/// })
/// .unwrap()
/// .unwrap_err();
/// assert_eq!(err.message(), b"x: bad binary format (too many nested functions)");
/// ```
pub fn undump_from_with_limit<E>(
    start: &[u8],
    name: &[u8],
    max_nesting: usize,
    read: impl FnMut() -> Result<Option<Vec<u8>>, E>,
) -> Result<Result<Proto, UndumpError>, E> {
    let name = match name.first() {
        Some(b'@' | b'=') => &name[1..],
        Some(&c) if c == LUA_SIGNATURE[0] => b"binary string",
        _ => name,
    };
    let mut l = Loader {
        data: Cow::Borrowed(start),
        pos: 1, // the first byte was checked by the caller
        strings: Vec::new(),
        max_nesting,
        read,
        read_error: None,
    };
    let result = l.check_header().and_then(|()| {
        let nupvalues = l.byte()?;
        let f = l.function(0)?;
        if usize::from(nupvalues) != f.upvalues.len() {
            return Err(Why::Static("corrupted chunk"));
        }
        verify(&f).map_err(Why::Verify)?;
        Ok(f)
    });
    if let Some(e) = l.read_error {
        return Err(e);
    }
    Ok(result.map_err(|why| {
        let mut message = name.to_vec();
        message.extend_from_slice(b": bad binary format (");
        match why {
            Why::Static(s) | Why::Verify(s) => message.extend_from_slice(s.as_bytes()),
            Why::Num(tname, what) => {
                message.extend_from_slice(tname.as_bytes());
                message.push(b' ');
                message.extend_from_slice(what.as_bytes());
                message.extend_from_slice(b" mismatch");
            }
            Why::Read => {}
        }
        message.push(b')');
        UndumpError { message }
    }))
}

/// Why a chunk is rejected.
enum Why {
    /// A message of the loader.
    Static(&'static str),
    /// `<type> <size|format> mismatch` (`numerror`).
    Num(&'static str, &'static str),
    /// A rule of the verifier.
    Verify(&'static str),
    /// The reader failed; the error is in [`Loader::read_error`].
    Read,
}

type LResult<T> = Result<T, Why>;

/// The state of a load (`LoadState`).
struct Loader<'a, E, F> {
    /// The chunk as far as it was read.
    data: Cow<'a, [u8]>,
    /// The position in the chunk, which is also the offset that alignment
    /// uses (`offset`).
    pos: usize,
    /// The strings loaded so far, which later ones can refer to by their
    /// number from 1 (`h`).
    strings: Vec<Rc<[u8]>>,
    /// Maximum nesting depth of functions ([`MAX_NESTING`] by default).
    max_nesting: usize,
    /// Reads the next piece of the chunk.
    read: F,
    /// The error of [`read`](Self::read), if it failed.
    read_error: Option<E>,
}

impl<E, F: FnMut() -> Result<Option<Vec<u8>>, E>> Loader<'_, E, F> {
    /// Reads until `n` bytes are available after the position
    /// (`luaZ_fill`).
    fn fill(&mut self, n: usize) -> LResult<()> {
        while self.data.len() - self.pos < n {
            match (self.read)() {
                Ok(Some(piece)) => self.data.to_mut().extend_from_slice(&piece),
                Ok(None) => return Err(Why::Static("truncated chunk")),
                Err(e) => {
                    self.read_error = Some(e);
                    return Err(Why::Read);
                }
            }
        }
        Ok(())
    }

    /// The next `n` bytes (`loadBlock`).
    fn block(&mut self, n: usize) -> LResult<&[u8]> {
        self.fill(n)?;
        let block = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(block)
    }

    /// The next `N` bytes, as an array.
    fn array<const N: usize>(&mut self) -> LResult<[u8; N]> {
        let mut a = [0; N];
        a.copy_from_slice(self.block(N)?);
        Ok(a)
    }

    /// `loadByte`
    fn byte(&mut self) -> LResult<u8> {
        Ok(self.block(1)?[0])
    }

    /// Skips the padding to a multiple of `align` (`loadAlign`).
    fn align(&mut self, align: usize) -> LResult<()> {
        let padding = align - self.pos % align;
        if padding < align {
            self.block(padding)?;
        }
        Ok(())
    }

    /// An unsigned number in groups of 7 bits, which must not exceed
    /// `limit` (`loadVarint`).
    fn varint(&mut self, limit: u64) -> LResult<u64> {
        let limit = limit >> 7;
        let mut x: u64 = 0;
        loop {
            let b = self.byte()?;
            if x > limit {
                return Err(Why::Static("integer overflow"));
            }
            x = (x << 7) | u64::from(b & 0x7f);
            if b & 0x80 == 0 {
                return Ok(x);
            }
        }
    }

    /// A size (`loadSize`), up to the largest Lua integer (`MAX_SIZE`).
    fn size(&mut self) -> LResult<u64> {
        self.varint(i64::MAX as u64)
    }

    /// A non-negative `int` (`loadInt`).
    fn int(&mut self) -> LResult<u32> {
        Ok(self.varint(i32::MAX as u64)? as u32)
    }

    /// A Lua integer, `2x` for non-negative `x` and `-2x - 1` for negative
    /// `x` (`loadInteger`).
    fn integer(&mut self) -> LResult<i64> {
        let cx = self.varint(u64::MAX)?;
        Ok(if cx & 1 != 0 {
            !(cx >> 1) as i64
        } else {
            (cx >> 1) as i64
        })
    }

    /// A string or `None` (`loadString`): the length plus one and the
    /// bytes with a final NUL, or `0` and the number of a string loaded
    /// before (`0` for `None`).
    fn string(&mut self) -> LResult<Option<Rc<[u8]>>> {
        let size = self.size()?;
        if size == 0 {
            let idx = self.varint(u64::MAX)?;
            if idx == 0 {
                return Ok(None);
            }
            return match usize::try_from(idx - 1)
                .ok()
                .and_then(|i| self.strings.get(i))
            {
                Some(s) => Ok(Some(Rc::clone(s))),
                None => Err(Why::Static("invalid string index")),
            };
        }
        let len = usize::try_from(size - 1).map_err(|_| Why::Static("truncated chunk"))?;
        let bytes = self.block(len.checked_add(1).ok_or(Why::Static("truncated chunk"))?)?;
        let s: Rc<[u8]> = Rc::from(&bytes[..len]); // without the final NUL
        self.strings.push(Rc::clone(&s));
        Ok(Some(s))
    }

    /// `loadCode`
    fn code(&mut self, f: &mut Proto) -> LResult<()> {
        let n = self.int()? as usize;
        self.align(4)?;
        let bytes = self.block(n.checked_mul(4).ok_or(Why::Static("truncated chunk"))?)?;
        f.code = bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        Ok(())
    }

    /// `loadConstants`
    fn constants(&mut self, f: &mut Proto) -> LResult<()> {
        let n = self.int()? as usize;
        for _ in 0..n {
            let k = match self.byte()? {
                tag::NIL => Constant::Nil,
                tag::FALSE => Constant::Bool(false),
                tag::TRUE => Constant::Bool(true),
                tag::FLOAT => Constant::Float(f64::from_le_bytes(self.array()?)),
                tag::INT => Constant::Int(self.integer()?),
                tag::SHORT_STR | tag::LONG_STR => match self.string()? {
                    Some(s) => Constant::Str(s),
                    None => return Err(Why::Static("bad format for constant string")),
                },
                _ => return Err(Why::Static("invalid constant")),
            };
            f.constants.push(k);
        }
        Ok(())
    }

    /// `loadUpvalues`. The names come with the debug information.
    fn upvalues(&mut self, f: &mut Proto) -> LResult<()> {
        let n = self.int()? as usize;
        for _ in 0..n {
            let [instack, idx, kind] = self.array()?;
            let Some(kind) = VarKind::from_u8(kind) else {
                return Err(Why::Static("invalid upvalue kind"));
            };
            f.upvalues.push(UpvalDesc {
                name: None,
                instack: instack != 0,
                idx,
                kind,
            });
        }
        Ok(())
    }

    /// `loadProtos`
    fn protos(&mut self, f: &mut Proto, depth: usize) -> LResult<()> {
        let n = self.int()? as usize;
        if n > 0 && depth >= self.max_nesting {
            return Err(Why::Static("too many nested functions"));
        }
        for _ in 0..n {
            f.protos.push(self.function(depth + 1)?);
        }
        Ok(())
    }

    /// `loadDebug`
    fn debug(&mut self, f: &mut Proto) -> LResult<()> {
        let n = self.int()? as usize;
        f.lineinfo = self.block(n)?.iter().map(|&b| b as i8).collect();
        let n = self.int()? as usize;
        if n > 0 {
            self.align(4)?;
            let bytes = self.block(n.checked_mul(8).ok_or(Why::Static("truncated chunk"))?)?;
            f.abslineinfo = bytes
                .chunks_exact(8)
                .map(|b| AbsLineInfo {
                    pc: i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    line: i32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                })
                .collect();
        }
        let n = self.int()? as usize;
        for _ in 0..n {
            let Some(name) = self.string()? else {
                return Err(Why::Static("bad format for local variable name"));
            };
            let startpc = self.int()?;
            let endpc = self.int()?;
            f.locvars.push(LocVar {
                name,
                startpc,
                endpc,
            });
        }
        // Either no names or one for each upvalue.
        if self.int()? != 0 {
            for i in 0..f.upvalues.len() {
                f.upvalues[i].name = self.string()?;
            }
        }
        Ok(())
    }

    /// `loadFunction`; `depth` is the nesting level, 0 for the main
    /// function.
    fn function(&mut self, depth: usize) -> LResult<Proto> {
        let mut f = Proto::new(None);
        f.linedefined = self.int()?;
        f.lastlinedefined = self.int()?;
        f.numparams = self.byte()?;
        f.flag = self.byte()? & !PF_FIXED;
        f.maxstacksize = self.byte()?;
        self.code(&mut f)?;
        self.constants(&mut f)?;
        self.upvalues(&mut f)?;
        self.protos(&mut f, depth)?;
        f.source = self.string()?;
        self.debug(&mut f)?;
        Ok(f)
    }

    /// Checks `s` against the next bytes (`checkliteral`).
    fn literal(&mut self, s: &[u8], msg: &'static str) -> LResult<()> {
        if self.block(s.len())? != s {
            return Err(Why::Static(msg));
        }
        Ok(())
    }

    /// Checks the size and the check value of a numeric type (`checknum`).
    fn num<const N: usize>(&mut self, expected: [u8; N], tname: &'static str) -> LResult<()> {
        if usize::from(self.byte()?) != N {
            return Err(Why::Num(tname, "size"));
        }
        if self.array::<N>()? != expected {
            return Err(Why::Num(tname, "format"));
        }
        Ok(())
    }

    /// `checkHeader`
    fn check_header(&mut self) -> LResult<()> {
        self.literal(&LUA_SIGNATURE[1..], "not a binary chunk")?;
        if self.byte()? != super::dump::LUAC_VERSION {
            return Err(Why::Static("version mismatch"));
        }
        if self.byte()? != LUAC_FORMAT {
            return Err(Why::Static("format mismatch"));
        }
        self.literal(LUAC_DATA, "corrupted chunk")?;
        self.num((LUAC_INT as i32).to_le_bytes(), "int")?;
        self.num(LUAC_INST.to_le_bytes(), "instruction")?;
        self.num(LUAC_INT.to_le_bytes(), "Lua integer")?;
        self.num(LUAC_NUM.to_le_bytes(), "Lua number")?;
        Ok(())
    }
}
