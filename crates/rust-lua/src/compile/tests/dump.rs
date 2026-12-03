//! Binary chunks (#50): [`dump`], [`undump`] and the verifier.
//!
//! The expected dumps are the output of `lua5.5` for the same source,
//! loaded with the chunk name `=stdin`:
//!
//! ```lua
//! local f = assert(load(src, "=stdin"))
//! io.write(string.dump(f))          -- and string.dump(f, true)
//! ```
//!
//! Small dumps are embedded as hex; larger ones as their length and FNV-1a
//! hash (64 bits), computed in Lua with
//! `h = 0xcbf29ce484222325; for each byte: h = (h ~ b) * 0x100000001b3`.
//! The `luac5.5` output is that of `luac5.5 -o t.luac t.lua` (and `-s`).

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::super::dump::dump;
use super::super::listing;
use super::super::opcodes::{
    OFFSET_SJ, OpCode, TagMethod, create_abck, create_abx, create_ax, create_sj, create_vabck,
};
use super::super::proto::{
    ABSLINEINFO, AbsLineInfo, Constant, LocVar, PF_VAHID, PF_VATAB, Proto, UpvalDesc, VarKind,
};
use super::super::undump::{
    MAX_NESTING, undump, undump_from, undump_from_with_limit, undump_with_limit,
};
use super::golden::CORPUS;
use super::{CHUNK, Lexer, compile, parse};

/// The FNV-1a hash of `bytes`.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The bytes of a hex string.
fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// Compiles `src` as the chunk `=stdin`.
fn compile_src(src: &str) -> Proto {
    compile_named(src, CHUNK)
}

/// Compiles `src` as the chunk `name`.
fn compile_named(src: &str, name: &[u8]) -> Proto {
    let block = parse(Lexer::new(src.as_bytes(), name)).unwrap();
    compile(&block, name).unwrap()
}

/// What [`undump`] gives for a stripped dump of `p`: no source, lines,
/// locals or upvalue names.
fn stripped(p: &Proto) -> Proto {
    let mut p = p.clone();
    p.source = None;
    p.lineinfo.clear();
    p.abslineinfo.clear();
    p.locvars.clear();
    for up in &mut p.upvalues {
        up.name = None;
    }
    p.protos = p.protos.iter().map(stripped).collect();
    p
}

/// Checks that `src` dumps like `lua5.5` (lengths and hashes of the plain
/// and the stripped dump) and that both dumps load back.
#[track_caller]
fn assert_dumps(src: &str, expected: (usize, u64, usize, u64)) {
    let p = compile_src(src);
    let plain = dump(&p, false);
    let strip = dump(&p, true);
    assert_eq!(
        (plain.len(), fnv1a(&plain), strip.len(), fnv1a(&strip)),
        expected,
        "for {src:?}"
    );
    assert_round_trip(&p);
}

/// Checks that the dumps of `p` load back as `p` (stripped: without debug
/// information) and dump again to the same bytes.
#[track_caller]
fn assert_round_trip(p: &Proto) {
    let plain = dump(p, false);
    let loaded = undump(&plain, CHUNK).unwrap();
    assert_eq!(&loaded, p);
    assert_eq!(dump(&loaded, false), plain);
    let strip = dump(p, true);
    let loaded = undump(&strip, CHUNK).unwrap();
    assert_eq!(loaded, stripped(p));
    assert_eq!(dump(&loaded, true), strip);
}

// ---------------------------------------------------------------------------
// Dumps of compiled code

/// `local a = 1 return a + 2.5, "hi"`: header, code, constants (a float
/// and a string), the upvalue, and the debug information.
#[test]
fn a_small_chunk_byte_for_byte() {
    let p = compile_src("local a = 1 return a + 2.5, \"hi\"\n");
    assert_eq!(
        dump(&p, false),
        hex(concat!(
            "1b4c7561550019930d0a1a0a0488a9ffff04785634120888a9ffffffffffff08",
            "00000000002877c00100000001030700530000000100008096000000300000060381",
            "0000c6000301c60001010213000000000000044004036869000101000000073d7374",
            "64696e0007010000000000000001026100020701055f454e5600",
        ))
    );
    assert_eq!(
        dump(&p, true),
        hex(concat!(
            "1b4c7561550019930d0a1a0a0488a9ffff04785634120888a9ffffffffffff08",
            "00000000002877c00100000001030700530000000100008096000000300000060381",
            "0000c6000301c60001010213000000000000044004036869000101000000000000",
            "000000",
        ))
    );
    assert_round_trip(&p);
}

/// `lua5.5`'s dumps of the [corpus](super::golden), plain and stripped:
/// length and hash.
const CORPUS_DUMPS: [(usize, u64, usize, u64); 18] = [
    (1473, 0xb159ee66967240d6, 1123, 0x63f4604b5d075a0b),
    (810, 0x449eb332db2ed21c, 622, 0x7b57d33d5876046c),
    (1036, 0x97be1ad1be64aa6a, 835, 0xc0facf21a8f254f2),
    (1177, 0xabb4e736ee2ef6c9, 915, 0x749bccd0c74d39cf),
    (788, 0xea75a10d39d7bc03, 562, 0xac2b39989a97e67d),
    (1367, 0x418a3c612304e252, 924, 0x148ace67c44b8f07),
    (640, 0x3fca554f42988ce7, 500, 0xd7598a9d99494b58),
    (422, 0x4a0a73159e05ccbb, 336, 0x6f6f8855326e2e13),
    (855, 0x6693190ea46a22d7, 686, 0xb25a3e43c5ddee53),
    (601, 0x94dc3a2bca889e7a, 475, 0x9d8ab6cd83aedcd2),
    (602, 0xcb593fb70b39dbfc, 404, 0x092e39d9f584b9eb),
    (738, 0x96363c9b3fd0fb79, 530, 0xb6bad980b6795805),
    (1100, 0xecdbf2c9efc1eb3d, 905, 0xcc743b4cec63ce0d),
    (920, 0xa068ba096c2aef31, 755, 0x39b906ad1555ad32),
    (1423, 0x6a4a99c5ba89cf08, 1159, 0xe2570d3b993d8599),
    (965, 0x9e178cb8a7e01423, 794, 0x4c8fd82d78b6711e),
    (1666, 0x50128af32cbfca45, 1392, 0x7857a8a2641d29de),
    (1424, 0xfdc8f9355ea206e2, 1145, 0x578ba44675ff0076),
];

/// Every program of the corpus, which together use every opcode, dumps
/// like `lua5.5` and loads back.
#[test]
fn the_corpus_dumps_like_lua55() {
    assert_eq!(CORPUS.len(), CORPUS_DUMPS.len());
    for (program, &expected) in CORPUS.iter().zip(&CORPUS_DUMPS) {
        assert_dumps(program.src(), expected);
    }
}

/// A gap of more than 127 lines needs an absolute line.
fn gap_src() -> String {
    format!(
        "local a = 1\n{}local b = a\nreturn a + b\n",
        "\n".repeat(200)
    )
}

/// The call's line is fixed back to its `(` after the arguments, 150
/// lines later, had an absolute line: the fixed line is absolute too
/// (`removelastlineinfo` forces it), although its difference is small.
fn fixline_src() -> String {
    format!("local x = print(\n1,\n{}2)\nreturn x\n", "\n".repeat(150))
}

/// More than 128 instructions in a row with small differences: every
/// 128th line is absolute; the `for` loop fixes lines backwards.
fn long_src() -> String {
    format!(
        "local a = 0\n{}for i = 1, 3 do\n  a = a - i\nend\nreturn a\n",
        "a = a + 1\n".repeat(150)
    )
}

/// A loop whose `OP_FORLOOP` line is fixed far back.
fn back_src() -> String {
    format!(
        "local t = {{}}\n{}for i = 1, 2 do\n{}  t[i] = i\nend\nreturn t\n",
        "\n".repeat(130),
        "\n".repeat(140)
    )
}

/// The compressed line information is that of the reference, in the cases
/// where it uses absolute lines.
#[test]
fn line_information_like_lua55() {
    let cases = [
        (gap_src(), (126, 0x2bad04f56a92f04f, 88, 0xef3e5a4cba722d87)),
        (
            fixline_src(),
            (145, 0x60fc5e158e661301, 96, 0x213a58d4837247ac),
        ),
        (
            long_src(),
            (1680, 0x5860a43bedd175f2, 1304, 0x990937d7c7c66c4a),
        ),
        (
            back_src(),
            (189, 0x381ce78ec3931011, 104, 0x49afbf40bf3fc05a),
        ),
    ];
    for (src, expected) in &cases {
        let p = compile_src(src);
        assert!(!p.abslineinfo.is_empty(), "{src:?} has absolute lines");
        assert_dumps(src, *expected);
    }
    // The forced absolute line of the fixed call.
    let p = compile_src(&fixline_src());
    let call = p
        .code
        .iter()
        .position(|&i| super::super::opcodes::get_opcode(i) == OpCode::Call)
        .unwrap();
    assert_eq!(p.lineinfo[call], ABSLINEINFO);
    assert_eq!(p.line(call), Some(1));
}

/// `luac5.5` output (`@t.lua`) loads, lists like the compiled source and
/// dumps back to the same bytes.
#[test]
fn luac_output_loads() {
    let src = "local function sq(x) return x * x end\nlocal t = {sq(2), \"s\", 1.5, n = 3}\nreturn t, ...\n";
    let body = concat!(
        "1b4c7561550019930d0a1a0a0488a9ffff04785634120888a9ffffffffffff08",
        "00000000002877c00100000001050f00530000004f0000009300c100540000000001",
        "00008181008044010202830100000382000092800203ce00030000010100d0010000",
        "4601000146010101040402730013000000000000f83f04026e000306010100000101",
        "010100020400a40000002e000008c8000200c7000100000000",
    );
    let plain = hex(&format!(
        "{body}{}",
        concat!(
            "0740742e6c7561000400000000000102780000040000030f0100010000000000",
            "00000001000000000203737100020f0274000b0f01055f454e5600",
        )
    ));
    let strip = hex(&format!("{body}000000000000000000000000"));
    let compiled = compile_named(src, b"@t.lua");
    let p = undump(&plain, b"@t.lua").unwrap();
    assert_eq!(p, compiled);
    assert_eq!(listing(&p), listing(&compiled));
    assert_eq!(dump(&p, false), plain);
    let s = undump(&strip, b"@t.lua").unwrap();
    assert_eq!(s, stripped(&compiled));
    assert_eq!(dump(&s, true), strip);
    // A stripped function lists without lines and names.
    let text = listing(&s);
    assert!(text.starts_with("\nmain <?:0,0>"), "{text}");
    assert!(text.contains("\t1\t[-]\tVARARGPREP"), "{text}");
    assert!(text.contains("\t0\t-\t1\t0"), "{text}");
}

// ---------------------------------------------------------------------------
// Loader errors

/// The plain dump of the small chunk.
fn small_dump() -> Vec<u8> {
    dump(&compile_src("local a = 1 return a + 2.5, \"hi\"\n"), false)
}

/// The reason in the message of a rejected chunk.
#[track_caller]
fn rejection(chunk: &[u8]) -> String {
    let err = undump(chunk, b"=x").expect_err("the chunk must be rejected");
    let msg = String::from_utf8(err.message().to_vec()).unwrap();
    let reason = msg
        .strip_prefix("x: bad binary format (")
        .and_then(|r| r.strip_suffix(')'))
        .unwrap_or_else(|| panic!("unexpected message {msg:?}"));
    reason.into()
}

/// The chunk with byte `at` replaced by `b`.
fn with_byte(chunk: &[u8], at: usize, b: u8) -> Vec<u8> {
    let mut c = chunk.to_vec();
    c[at] = b;
    c
}

#[test]
fn an_undump_error_displays_its_message() {
    let err = undump(&small_dump()[..4], b"=x").unwrap_err();
    assert_eq!(
        alloc::format!("{err}"),
        String::from_utf8_lossy(err.message())
    );
}

#[test]
fn a_failing_reader_is_returned_unchanged() {
    let mut calls = 0;
    let err = undump_from(b"\x1b", b"=x", || {
        calls += 1;
        Err("read failed")
    })
    .unwrap_err();
    assert_eq!(err, "read failed");
    assert_eq!(calls, 1, "the reader stops at the first error");
}

#[test]
fn header_errors() {
    let d = small_dump();
    let cases: [(usize, &str); 14] = [
        (1, "not a binary chunk"),
        (4, "version mismatch"),
        (5, "format mismatch"),
        (8, "corrupted chunk"),
        (12, "int size mismatch"),
        (14, "int format mismatch"),
        (17, "instruction size mismatch"),
        (20, "instruction format mismatch"),
        (22, "Lua integer size mismatch"),
        (30, "Lua integer format mismatch"),
        (31, "Lua number size mismatch"),
        (39, "Lua number format mismatch"),
        // The number of upvalues of the main function.
        (40, "corrupted chunk"),
        // The code size: a varint that does not fit an `int`.
        (46, "truncated chunk"),
    ];
    for (at, reason) in cases {
        assert_eq!(
            rejection(&with_byte(&d, at, d[at] ^ 0x5a)),
            reason,
            "byte {at}"
        );
    }
}

#[test]
fn the_chunk_name_in_messages() {
    let d = &small_dump()[..10];
    for (name, expected) in [
        (&b"=x"[..], &b"x"[..]),
        (b"@file.lua", b"file.lua"),
        (b"\x1bLua", b"binary string"),
        (b"chunk", b"chunk"),
    ] {
        let mut msg = expected.to_vec();
        msg.extend_from_slice(b": bad binary format (truncated chunk)");
        assert_eq!(undump(d, name).unwrap_err().message(), msg);
    }
}

/// Every proper prefix of a chunk is rejected, and trailing bytes are
/// ignored.
#[test]
fn truncated_chunks() {
    let p = compile_src(CORPUS[0].src());
    for strip in [false, true] {
        let d = dump(&p, strip);
        for len in 1..d.len() {
            let reason = rejection(&d[..len]);
            assert_eq!(reason, "truncated chunk", "at {len}");
        }
        let mut longer = d.clone();
        longer.extend_from_slice(b"trailing");
        assert!(undump(&longer, CHUNK).is_ok());
    }
}

/// The position of `needle` in `d`.
fn find(d: &[u8], needle: &[u8]) -> usize {
    d.windows(needle.len()).position(|w| w == needle).unwrap()
}

#[test]
fn malformed_contents() {
    let d = small_dump();
    // The float constant 2.5 and the string "hi" (length 2 + 1).
    let float = find(&d, &[0x13, 0, 0, 0, 0, 0, 0, 0x04, 0x40]);
    let hi = find(&d, b"\x04\x03hi\x00");
    assert_eq!(rejection(&with_byte(&d, float, 0x07)), "invalid constant");
    // A string by an index that was never saved.
    assert_eq!(rejection(&with_byte(&d, hi + 1, 0)), "invalid string index");
    // A constant string that is `NULL`: size 0, index 0.
    let mut null = d[..=hi].to_vec();
    null.extend_from_slice(&[0, 0]);
    null.extend_from_slice(&d[hi + 5..]);
    assert_eq!(rejection(&null), "bad format for constant string");
    // A varint too large for an `int` (the code size).
    let mut big = d[..46].to_vec();
    big.extend_from_slice(&[0xff; 6]);
    big.extend_from_slice(&d[47..]);
    assert_eq!(rejection(&big), "integer overflow");
    // An unknown kind of upvalue (instack, idx, kind follow the constants).
    let up = find(&d, &[0x01, 0x01, 0x00, 0x00]);
    assert_eq!(rejection(&with_byte(&d, up + 3, 9)), "invalid upvalue kind");
    // A local variable without a name: its string is `NULL`.
    let local = find(&d, b"\x02a\x00");
    let mut noname = d[..local].to_vec();
    noname.extend_from_slice(&[0, 0]);
    noname.extend_from_slice(&d[local + 3..]);
    assert_eq!(rejection(&noname), "bad format for local variable name");
}

/// A chain of `depth` nested functions, each only returning.
fn nested(depth: usize) -> Proto {
    let mut p = Proto::new(None);
    p.code = vec![create_abck(OpCode::Return0, 0, 1, 0, 0)];
    p.maxstacksize = 2;
    if depth > 0 {
        p.protos.push(nested(depth - 1));
    }
    p
}

#[test]
fn nesting_is_limited() {
    assert!(undump(&dump(&nested(MAX_NESTING), true), CHUNK).is_ok());
    assert_eq!(
        rejection(&dump(&nested(MAX_NESTING + 1), true)),
        "too many nested functions"
    );
    assert!(undump_with_limit(&dump(&nested(20), true), CHUNK, 20).is_ok());
    let too_deep = dump(&nested(21), true);
    let err = undump_with_limit(&too_deep, CHUNK, 20).unwrap_err();
    assert_eq!(
        err.message(),
        b"stdin: bad binary format (too many nested functions)"
    );
    let mut pieces = too_deep.chunks(7).skip(1).map(<[u8]>::to_vec);
    let err = undump_from_with_limit(&too_deep[..7], CHUNK, 20, || Ok::<_, ()>(pieces.next()))
        .unwrap()
        .unwrap_err();
    assert_eq!(
        err.message(),
        b"stdin: bad binary format (too many nested functions)"
    );
}

/// A huge size in the chunk does not make the loader allocate: it reads
/// on and fails on the bytes it has, as `lua5.5` does (after allocating
/// tens of gigabytes).
#[test]
fn huge_sizes_allocate_nothing() {
    let d = small_dump();
    let int_max = [0x87, 0xff, 0xff, 0xff, 0x7f];
    // The number of constants (2) as the largest `int`: the following
    // bytes are read as constants until one is invalid.
    let k = find(&d, &[0x02, 0x13]);
    let mut huge = d[..k].to_vec();
    huge.extend_from_slice(&int_max);
    huge.extend_from_slice(&d[k + 1..]);
    assert_eq!(rejection(&huge), "invalid constant");
    huge.truncate(k + int_max.len());
    assert_eq!(rejection(&huge), "truncated chunk");
    // The code size.
    let mut code = d[..46].to_vec();
    code.extend_from_slice(&int_max);
    assert_eq!(rejection(&code), "truncated chunk");
}

// ---------------------------------------------------------------------------
// The verifier

/// The instruction `op A B C k`.
fn abc(op: OpCode, a: u32, b: u32, c: u32) -> u32 {
    create_abck(op, a, b, c, 0)
}

/// `OP_JMP` by `offset`.
fn jmp(offset: i32) -> u32 {
    create_sj(OpCode::Jmp, (offset + OFFSET_SJ) as u32, 0)
}

/// A main function with `code`: 4 registers, constants `"x"` and `1`, the
/// upvalue `_ENV`.
fn func(code: Vec<u32>) -> Proto {
    let mut p = Proto::new(None);
    p.code = code;
    p.maxstacksize = 4;
    p.constants = vec![Constant::Str(Rc::from(&b"x"[..])), Constant::Int(1)];
    p.upvalues.push(UpvalDesc {
        name: None,
        instack: true,
        idx: 0,
        kind: VarKind::Reg,
    });
    p
}

/// A vararg main function with `code` after `OP_VARARGPREP`.
fn vararg_func(code: &[u32]) -> Proto {
    let mut all = vec![abc(OpCode::VarargPrep, 0, 0, 0)];
    all.extend_from_slice(code);
    let mut p = func(all);
    p.flag = PF_VAHID;
    p
}

/// The reason the verifier gives for `p`, or `None` if it passes.
fn verdict(p: &Proto) -> Option<String> {
    undump(&dump(p, false), b"=x").err().map(|e| {
        let msg = String::from_utf8(e.message().to_vec()).unwrap();
        msg["x: bad binary format (".len()..msg.len() - 1].into()
    })
}

#[test]
fn well_formed_functions_pass() {
    let ret0 = abc(OpCode::Return0, 0, 1, 0);
    assert_eq!(verdict(&func(vec![ret0])), None);
    assert_eq!(verdict(&vararg_func(&[abc(OpCode::Return, 0, 1, 1)])), None);
    // A call with all results, returned.
    let open = vararg_func(&[
        abc(OpCode::Vararg, 1, 0, 0),
        abc(OpCode::Call, 0, 0, 0),
        abc(OpCode::Return, 0, 0, 1),
    ]);
    assert_eq!(verdict(&open), None);
    // `SETLIST` with an extra argument stores 1024 more fields.
    let list = func(vec![
        create_vabck(OpCode::SetList, 0, 1, 0, 1),
        create_ax(OpCode::ExtraArg, 0),
        ret0,
    ]);
    assert_eq!(verdict(&list), None);
}

#[test]
fn verifier_rules() {
    use OpCode::*;
    let ret0 = abc(Return0, 0, 1, 0);
    let mut cases: Vec<(Proto, &str)> = vec![
        (func(vec![]), "function without code"),
        (func(vec![abc(LoadI, 0, 0, 0)]), "missing final return"),
        (func(vec![0x7f, ret0]), "invalid opcode"),
        (
            func(vec![abc(Move, 4, 0, 0), ret0]),
            "register out of range",
        ),
        (
            func(vec![abc(LoadNil, 2, 2, 0), ret0]),
            "register out of range",
        ),
        (
            func(vec![create_abx(LoadK, 0, 2), ret0]),
            "constant index out of range",
        ),
        (
            func(vec![abc(GetUpval, 0, 1, 0), ret0]),
            "upvalue index out of range",
        ),
        (
            func(vec![abc(GetField, 0, 0, 1), ret0]),
            "field name is not a string",
        ),
        (
            func(vec![create_abx(Closure, 0, 0), ret0]),
            "function index out of range",
        ),
        (func(vec![jmp(5), ret0]), "jump out of the code"),
        (func(vec![jmp(-3), ret0]), "jump out of the code"),
        (
            func(vec![create_abx(ForLoop, 0, 5), ret0]),
            "jump out of the code",
        ),
        (
            func(vec![create_abx(LoadKX, 0, 0), ret0]),
            "OP_LOADKX without OP_EXTRAARG",
        ),
        (
            func(vec![create_ax(ExtraArg, 0), ret0]),
            "misplaced OP_EXTRAARG",
        ),
        (
            func(vec![jmp(1), create_ax(ExtraArg, 0), ret0]),
            "misplaced OP_EXTRAARG",
        ),
        (
            func(vec![
                create_vabck(NewTable, 0, 1, 0, 1),
                create_ax(ExtraArg, 0),
                ret0,
            ]),
            "table size out of range",
        ),
        (
            func(vec![
                create_abx(LoadKX, 0, 0),
                create_ax(ExtraArg, 0),
                jmp(-2),
                ret0,
            ]),
            "jump to an extra argument",
        ),
        (
            func(vec![abc(Eq, 0, 1, 0), abc(LoadI, 0, 0, 0), ret0]),
            "test without a jump",
        ),
        (
            func(vec![abc(Add, 0, 0, 1), ret0]),
            "arithmetic instruction without OP_MMBIN",
        ),
        (
            func(vec![abc(MmBin, 0, 1, TagMethod::Add as u32), ret0]),
            "OP_MMBIN without an arithmetic instruction",
        ),
        (
            func(vec![abc(Add, 0, 0, 1), abc(MmBin, 0, 1, 0), ret0]),
            "invalid metamethod event",
        ),
        (
            func(vec![abc(Call, 0, 0, 1), ret0]),
            "open stack top without a producer",
        ),
        (
            vararg_func(&[
                abc(Vararg, 1, 0, 0),
                abc(Call, 1, 0, 1),
                abc(Return, 0, 1, 1),
            ]),
            "open stack top below its use",
        ),
        (
            vararg_func(&[jmp(1), abc(Call, 0, 1, 0), abc(Return, 0, 0, 1)]),
            "jump to an instruction that uses the stack top",
        ),
        (
            vararg_func(&[jmp(-2), abc(Return, 0, 1, 1)]),
            "jump to an instruction that uses the stack top",
        ),
        (
            func(vec![abc(LoadI, 0, 0, 0), abc(VarargPrep, 0, 0, 0), ret0]),
            "misplaced OP_VARARGPREP",
        ),
        (
            {
                let mut p = func(vec![abc(Return, 0, 1, 1)]);
                p.flag = PF_VAHID;
                p
            },
            "vararg function without OP_VARARGPREP",
        ),
        (
            func(vec![abc(Vararg, 0, 0, 2), ret0]),
            "OP_VARARG in a fixed function",
        ),
        (vararg_func(&[ret0]), "missing close in a return"),
        (
            vararg_func(&[abc(Return, 0, 1, 0)]),
            "invalid return of a vararg function",
        ),
        (
            func(vec![abc(Tbc, 0, 0, 0), abc(Return, 0, 1, 0)]),
            "missing close in a return",
        ),
        (func(vec![abc(Concat, 0, 1, 0), ret0]), "invalid OP_CONCAT"),
        (
            func(vec![
                create_vabck(NewTable, 0, 40, 0, 0),
                create_ax(ExtraArg, 0),
                ret0,
            ]),
            "table size out of range",
        ),
        (
            func(vec![create_vabck(SetList, 0, 1, 0, 1), ret0]),
            "OP_SETLIST without OP_EXTRAARG",
        ),
        (
            func(vec![abc(TForCall, 0, 0, 1), ret0]),
            "register out of range",
        ),
    ];
    // A closure over a register needs closing returns.
    let mut captures = func(vec![
        create_abx(OpCode::Closure, 0, 0),
        abc(Return, 0, 1, 0),
    ]);
    let mut inner = func(vec![ret0]);
    inner.upvalues[0].instack = true;
    captures.protos.push(inner);
    cases.push((captures, "missing close in a return"));
    // Upvalues of a nested function must exist in the parent.
    let mut bad_up = func(vec![create_abx(OpCode::Closure, 0, 0), ret0]);
    let mut inner = func(vec![ret0]);
    inner.upvalues[0].instack = false;
    inner.upvalues[0].idx = 1;
    bad_up.protos.push(inner);
    cases.push((bad_up, "invalid upvalue descriptor"));
    // Flags and parameters.
    // (4 is `PF_FIXED`, which the loader drops.)
    for flag in [8, PF_VAHID | PF_VATAB] {
        let mut p = func(vec![ret0]);
        p.flag = flag;
        cases.push((p, "invalid function flags"));
    }
    let mut p = func(vec![ret0]);
    p.numparams = 5;
    cases.push((p, "too many parameters"));
    // Line information.
    let mut p = func(vec![abc(LoadI, 0, 0, 0), ret0]);
    p.lineinfo = vec![1];
    cases.push((p.clone(), "invalid line information"));
    p.lineinfo = vec![1, ABSLINEINFO];
    cases.push((p.clone(), "invalid line information"));
    p.lineinfo = vec![1, -2];
    cases.push((p.clone(), "invalid line information"));
    p.lineinfo = vec![1, 0];
    p.abslineinfo = vec![AbsLineInfo { pc: 0, line: 1 }];
    cases.push((p, "invalid line information"));
    // Local variables.
    let local = |startpc, endpc| LocVar {
        name: Rc::from(&b"v"[..]),
        startpc,
        endpc,
    };
    let mut p = func(vec![ret0]);
    p.locvars = vec![local(0, 2)];
    cases.push((p.clone(), "invalid local variable"));
    p.locvars = vec![local(0, 1); 5];
    cases.push((p, "too many active local variables"));

    let failures: Vec<String> = cases
        .iter()
        .filter_map(|(p, reason)| {
            let got = verdict(p);
            (got.as_deref() != Some(*reason))
                .then(|| format!("{:?}: expected {reason:?}, got {got:?}", p.code))
        })
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Mutated chunks never make the loader panic: every byte of the dumps of
/// a few programs is flipped in two bits and set to 0 and 255. Those that
/// still load passed the verifier (the VM runs some in
/// `vm::tests::strlib_dump`).
#[test]
fn mutated_chunks_never_panic() {
    let mut accepted = 0;
    let mut rejected = 0;
    for program in &CORPUS[..6] {
        let p = compile_src(program.src());
        for strip in [false, true] {
            let d = dump(&p, strip);
            for at in 0..d.len() {
                for b in [d[at] ^ 0x01, d[at] ^ 0x40, 0x00, 0xff] {
                    if b == d[at] {
                        continue;
                    }
                    match undump(&with_byte(&d, at, b), CHUNK) {
                        Ok(_) => accepted += 1,
                        Err(_) => rejected += 1,
                    }
                }
            }
        }
    }
    assert!(
        accepted > 0 && rejected > accepted,
        "{accepted} accepted, {rejected} rejected"
    );
}
