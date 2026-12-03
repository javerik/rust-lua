//! Writing binary chunks (`ldump.c`): the format of `string.dump` and
//! `luac`.
//!
//! [`dump`] writes the same bytes as `lua5.5` on a little-endian machine
//! with 32-bit `int`, 64-bit integers and doubles: the header with the
//! format's check values, then the main function. Numbers in a dump are
//! "varints" (7 bits per byte, most significant group first, the high bit
//! set on all but the last byte), except floats, instructions and absolute
//! line information, which are stored as they are in memory (always
//! little-endian here) after padding to their size. Strings are written
//! once; later uses refer to the first by its number.
//!
//! The reverse is [`undump`](super::undump). `docs/bytecode.md` describes
//! the format.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use super::proto::{Constant, Proto};

/// The first bytes of a binary chunk (`LUA_SIGNATURE`).
pub const LUA_SIGNATURE: &[u8] = b"\x1bLua";
/// The version byte: major × 16 + minor (`LUAC_VERSION`).
pub const LUAC_VERSION: u8 = 0x55;
/// The format byte; 0 is the official format (`LUAC_FORMAT`).
pub const LUAC_FORMAT: u8 = 0;
/// Bytes that catch conversion errors, as in a PNG header (`LUAC_DATA`).
pub const LUAC_DATA: &[u8] = b"\x19\x93\r\n\x1a\n";
/// The check value of `int` and Lua integers (`LUAC_INT`).
pub const LUAC_INT: i64 = -0x5678;
/// The check value of instructions (`LUAC_INST`).
pub const LUAC_INST: u32 = 0x1234_5678;
/// The check value of Lua floats (`LUAC_NUM`).
pub const LUAC_NUM: f64 = -370.5;

/// Strings up to this length are short strings (`LUAI_MAXSHORTLEN`); their
/// constants have another type tag.
pub(crate) const MAXSHORTLEN: usize = 40;

/// The type tags of constants (`LUA_VNIL` … `LUA_VLNGSTR`).
pub(crate) mod tag {
    /// `nil` (`LUA_VNIL`).
    pub const NIL: u8 = 0x00;
    /// `false` (`LUA_VFALSE`).
    pub const FALSE: u8 = 0x01;
    /// `true` (`LUA_VTRUE`).
    pub const TRUE: u8 = 0x11;
    /// An integer (`LUA_VNUMINT`).
    pub const INT: u8 = 0x03;
    /// A float (`LUA_VNUMFLT`).
    pub const FLOAT: u8 = 0x13;
    /// A short string (`LUA_VSHRSTR`).
    pub const SHORT_STR: u8 = 0x04;
    /// A long string (`LUA_VLNGSTR`).
    pub const LONG_STR: u8 = 0x14;
}

/// A function prototype as [`dump`] sees it: its own fields, and its nested
/// prototypes. [`Proto`] owns its nested prototypes; the VM keeps them
/// elsewhere and implements this for a tree it builds.
pub trait DumpSource: Sized {
    /// The prototype. Its [`protos`](Proto::protos) are not used.
    fn proto(&self) -> &Proto;
    /// The nested prototypes, in order.
    fn nested(&self) -> &[Self];
}

impl DumpSource for Proto {
    fn proto(&self) -> &Proto {
        self
    }

    fn nested(&self) -> &[Proto] {
        &self.protos
    }
}

/// Writes `f` and its nested functions as a binary chunk (`luaU_dump`).
/// With `strip`, the debug information is left out: lines, the source,
/// and the names of locals and upvalues.
///
/// ```
/// use rust_lua::lex::Lexer;
/// use rust_lua::{compile, parse};
///
/// let block = parse::parse(Lexer::new(b"return 1", b"=x")).unwrap();
/// let main = compile::compile(&block, b"=x").unwrap();
/// let chunk = compile::dump::dump(&main, false);
/// assert!(chunk.starts_with(b"\x1bLua\x55\x00"));
/// assert!(compile::dump::dump(&main, true).len() < chunk.len());
/// ```
pub fn dump<S: DumpSource>(f: &S, strip: bool) -> Vec<u8> {
    let mut d = Dumper {
        out: Vec::new(),
        strip,
        strings: BTreeMap::new(),
    };
    d.header();
    d.byte(f.proto().upvalues.len() as u8);
    d.function(f);
    d.out
}

/// The state of a dump (`DumpState`).
struct Dumper<'a> {
    /// The chunk so far; its length is the offset (`offset`).
    out: Vec<u8>,
    /// Whether to leave out the debug information (`strip`).
    strip: bool,
    /// The strings written so far and their numbers, from 1 (`h`).
    strings: BTreeMap<&'a [u8], u64>,
}

impl<'a> Dumper<'a> {
    /// `dumpByte`
    fn byte(&mut self, b: u8) {
        self.out.push(b);
    }

    /// Pads with zeros to a multiple of `align` (`dumpAlign`).
    fn align(&mut self, align: usize) {
        let padding = align - self.out.len() % align;
        if padding < align {
            self.out.resize(self.out.len() + padding, 0);
        }
    }

    /// An unsigned number in groups of 7 bits, most significant first
    /// (`dumpVarint`).
    fn varint(&mut self, mut x: u64) {
        let mut buf = [0u8; 10];
        let mut n = 1;
        buf[9] = (x & 0x7f) as u8;
        x >>= 7;
        while x != 0 {
            n += 1;
            buf[10 - n] = (x & 0x7f) as u8 | 0x80;
            x >>= 7;
        }
        self.out.extend_from_slice(&buf[10 - n..]);
    }

    /// A non-negative `int` (`dumpInt`, `dumpSize`).
    fn int(&mut self, x: usize) {
        self.varint(x as u64);
    }

    /// A Lua integer: non-negative `x` as `2x`, negative as `-2x - 1`, so
    /// small values stay small (`dumpInteger`).
    fn integer(&mut self, x: i64) {
        let cx = if x >= 0 {
            2 * x as u64
        } else {
            (2 * !(x as u64)) + 1
        };
        self.varint(cx);
    }

    /// A string, or `None`: the length plus one and the bytes with a final
    /// NUL the first time, then `0` and the string's number; `None` is `0`
    /// and the number `0` (`dumpString`).
    fn string(&mut self, s: Option<&'a [u8]>) {
        let Some(s) = s else {
            self.varint(0);
            self.varint(0);
            return;
        };
        if let Some(&idx) = self.strings.get(s) {
            self.varint(0);
            self.varint(idx);
        } else {
            self.int(s.len() + 1);
            self.out.extend_from_slice(s);
            self.out.push(0);
            let idx = self.strings.len() as u64 + 1;
            self.strings.insert(s, idx);
        }
    }

    /// `dumpCode`
    fn code(&mut self, f: &Proto) {
        self.int(f.code.len());
        self.align(4);
        for &i in &f.code {
            self.out.extend_from_slice(&i.to_le_bytes());
        }
    }

    /// `dumpConstants`
    fn constants(&mut self, f: &'a Proto) {
        self.int(f.constants.len());
        for k in &f.constants {
            match k {
                Constant::Nil => self.byte(tag::NIL),
                Constant::Bool(false) => self.byte(tag::FALSE),
                Constant::Bool(true) => self.byte(tag::TRUE),
                Constant::Float(x) => {
                    self.byte(tag::FLOAT);
                    self.out.extend_from_slice(&x.to_le_bytes());
                }
                Constant::Int(i) => {
                    self.byte(tag::INT);
                    self.integer(*i);
                }
                Constant::Str(s) => {
                    let short = s.len() <= MAXSHORTLEN;
                    self.byte(if short { tag::SHORT_STR } else { tag::LONG_STR });
                    self.string(Some(s));
                }
            }
        }
    }

    /// `dumpUpvalues`
    fn upvalues(&mut self, f: &Proto) {
        self.int(f.upvalues.len());
        for up in &f.upvalues {
            self.byte(u8::from(up.instack));
            self.byte(up.idx);
            self.byte(up.kind as u8);
        }
    }

    /// `dumpDebug`
    fn debug(&mut self, f: &'a Proto) {
        let strip = self.strip;
        let lineinfo: &[i8] = if strip { &[] } else { &f.lineinfo };
        self.int(lineinfo.len());
        self.out.extend(lineinfo.iter().map(|&d| d as u8));
        let abslineinfo = if strip { &[][..] } else { &f.abslineinfo };
        self.int(abslineinfo.len());
        if !abslineinfo.is_empty() {
            self.align(4);
            for abs in abslineinfo {
                self.out.extend_from_slice(&abs.pc.to_le_bytes());
                self.out.extend_from_slice(&abs.line.to_le_bytes());
            }
        }
        let locvars = if strip { &[][..] } else { &f.locvars };
        self.int(locvars.len());
        for var in locvars {
            self.string(Some(&var.name));
            self.int(var.startpc as usize);
            self.int(var.endpc as usize);
        }
        let upvalues = if strip { &[][..] } else { &f.upvalues };
        self.int(upvalues.len());
        for up in upvalues {
            self.string(up.name.as_deref());
        }
    }

    /// `dumpFunction`
    fn function<S: DumpSource>(&mut self, s: &'a S) {
        let f = s.proto();
        self.int(f.linedefined as usize);
        self.int(f.lastlinedefined as usize);
        self.byte(f.numparams);
        self.byte(f.flag);
        self.byte(f.maxstacksize);
        self.code(f);
        self.constants(f);
        self.upvalues(f);
        let nested = s.nested();
        self.int(nested.len());
        for p in nested {
            self.function(p);
        }
        self.string(if self.strip {
            None
        } else {
            f.source.as_deref()
        });
        self.debug(f);
    }

    /// `dumpHeader`: the signature, the version and format, `LUAC_DATA`,
    /// and the size and a check value of `int`, instructions, Lua integers
    /// and Lua floats.
    fn header(&mut self) {
        self.out.extend_from_slice(LUA_SIGNATURE);
        self.byte(LUAC_VERSION);
        self.byte(LUAC_FORMAT);
        self.out.extend_from_slice(LUAC_DATA);
        self.byte(4);
        self.out.extend_from_slice(&(LUAC_INT as i32).to_le_bytes());
        self.byte(4);
        self.out.extend_from_slice(&LUAC_INST.to_le_bytes());
        self.byte(8);
        self.out.extend_from_slice(&LUAC_INT.to_le_bytes());
        self.byte(8);
        self.out.extend_from_slice(&LUAC_NUM.to_le_bytes());
    }
}
