//! The bytecode listing printer, a port of `PrintFunction` in `luac.c`.
//!
//! [`listing`] prints a prototype like `luac -l -l` does (header,
//! instructions with lines and `;` comments, constants, locals, upvalues,
//! then the nested functions), except that it prints no memory addresses:
//!
//! - the header ends with `(N instructions)` instead of
//!   `(N instructions at 0x…)`,
//! - the debug sections are `constants (N):`, `locals (N):` and
//!   `upvalues (N):` instead of `… for 0x…:`,
//! - `CLOSURE` has no `; 0x…` comment.
//!
//! Everything else, including tabs, padding and trailing spaces, is the
//! output of `luac5.5 -l -l` (5.5.1), so tests can compare listings with it
//! after removing the addresses.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use super::opcodes::{
    MAXARG_C, OpCode, TagMethod, arg_a, arg_ax, arg_b, arg_bx, arg_c, arg_k, arg_sb, arg_sbx,
    arg_sc, arg_sj, arg_vb, arg_vc, get_opcode,
};
use super::proto::{Constant, Proto, UpvalDesc};
use crate::number::push_g;

/// Prints `proto` and its nested functions like `luac -l -l`, without
/// addresses (`PrintFunction(f, 1)`). The text starts with a newline, as the
/// output of `luac` does.
pub fn listing(proto: &Proto) -> String {
    let mut out = String::new();
    print_function(&mut out, proto);
    out
}

/// `PrintFunction`
fn print_function(out: &mut String, f: &Proto) {
    print_header(out, f);
    print_code(out, f);
    print_debug(out, f);
    for p in &f.protos {
        print_function(out, p);
    }
}

/// `""` for one, `"s"` otherwise (`SS`).
fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `PrintHeader`
fn print_header(out: &mut String, f: &Proto) {
    // A stripped chunk has no source (`"=?"`).
    let source: &[u8] = f.source.as_deref().unwrap_or(b"=?");
    let name: &[u8] = match source.first() {
        Some(b'@' | b'=') => &source[1..],
        Some(0x1b) => b"(bstring)",
        _ => b"(string)",
    };
    let kind = if f.linedefined == 0 {
        "main"
    } else {
        "function"
    };
    let _ = write!(out, "\n{kind} <");
    push_bytes(out, name);
    let n = f.code.len();
    let _ = writeln!(
        out,
        ":{},{}> ({} instruction{})",
        f.linedefined,
        f.lastlinedefined,
        n,
        plural(n)
    );
    let params = usize::from(f.numparams);
    let slots = usize::from(f.maxstacksize);
    let _ = write!(
        out,
        "{}{} param{}, {} slot{}, {} upvalue{}, ",
        params,
        if f.is_vararg() { "+" } else { "" },
        plural(params),
        slots,
        plural(slots),
        f.upvalues.len(),
        plural(f.upvalues.len())
    );
    let _ = writeln!(
        out,
        "{} local{}, {} constant{}, {} function{}",
        f.locvars.len(),
        plural(f.locvars.len()),
        f.constants.len(),
        plural(f.constants.len()),
        f.protos.len(),
        plural(f.protos.len())
    );
}

/// The name of an upvalue, `-` if it has none (`UPVALNAME`).
fn upval_name(up: &UpvalDesc) -> &[u8] {
    up.name.as_deref().unwrap_or(b"-")
}

/// `PrintDebug`
fn print_debug(out: &mut String, f: &Proto) {
    let _ = writeln!(out, "constants ({}):", f.constants.len());
    for (i, k) in f.constants.iter().enumerate() {
        let _ = write!(out, "\t{i}\t");
        print_type(out, k);
        print_constant(out, k);
        out.push('\n');
    }
    let _ = writeln!(out, "locals ({}):", f.locvars.len());
    for (i, var) in f.locvars.iter().enumerate() {
        let _ = write!(out, "\t{i}\t");
        push_bytes(out, &var.name);
        let _ = writeln!(out, "\t{}\t{}", var.startpc + 1, var.endpc + 1);
    }
    let _ = writeln!(out, "upvalues ({}):", f.upvalues.len());
    for (i, up) in f.upvalues.iter().enumerate() {
        let _ = write!(out, "\t{i}\t");
        push_bytes(out, upval_name(up));
        let _ = writeln!(out, "\t{}\t{}", u8::from(up.instack), up.idx);
    }
}

/// `PrintType`: the constant's type letter and a tab.
fn print_type(out: &mut String, k: &Constant) {
    out.push_str(match k {
        Constant::Nil => "N\t",
        Constant::Bool(_) => "B\t",
        Constant::Float(_) => "F\t",
        Constant::Int(_) => "I\t",
        Constant::Str(_) => "S\t",
    });
}

/// `PrintConstant`. A float is printed with `%.15g` (`LUA_NUMBER_FMT`),
/// plus `.0` if that looks like an integer.
fn print_constant(out: &mut String, k: &Constant) {
    match k {
        Constant::Nil => out.push_str("nil"),
        Constant::Bool(false) => out.push_str("false"),
        Constant::Bool(true) => out.push_str("true"),
        Constant::Float(f) => {
            let mut buf = Vec::new();
            push_g(&mut buf, *f, 15);
            if buf.iter().all(|c| b"-0123456789".contains(c)) {
                buf.extend_from_slice(b".0");
            }
            push_bytes(out, &buf);
        }
        Constant::Int(i) => {
            let _ = write!(out, "{i}");
        }
        Constant::Str(s) => print_string(out, s),
    }
}

/// The constant at `index`, or `?` if there is none (the reference would
/// read out of bounds; our compiler never produces such an index).
fn print_constant_at(out: &mut String, f: &Proto, index: u32) {
    match f.constants.get(index as usize) {
        Some(k) => print_constant(out, k),
        None => out.push('?'),
    }
}

/// `PrintString`: the string in double quotes, with C escapes and `\ddd`
/// for other non-printable bytes.
fn print_string(out: &mut String, s: &[u8]) {
    out.push('"');
    for &c in s {
        match c {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x0b => out.push_str("\\v"),
            0x20..=0x7e => out.push(char::from(c)),
            _ => {
                let _ = write!(out, "\\{c:03}");
            }
        }
    }
    out.push('"');
}

/// Appends bytes, as `printf("%s")` writes them. Invalid UTF-8 becomes
/// U+FFFD, since the listing is a `String`.
fn push_bytes(out: &mut String, s: &[u8]) {
    for chunk in s.utf8_chunks() {
        out.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            out.push('\u{FFFD}');
        }
    }
}

/// The name of upvalue `index`, or `-` (`UPVALNAME`).
fn push_upval_name(out: &mut String, f: &Proto, index: u32) {
    match f.upvalues.get(index as usize) {
        Some(up) => push_bytes(out, upval_name(up)),
        None => out.push('-'),
    }
}

/// `PrintCode`
fn print_code(out: &mut String, f: &Proto) {
    let code = &f.code;
    for (pc, &i) in code.iter().enumerate() {
        let o = get_opcode(i);
        let a = arg_a(i);
        let b = arg_b(i);
        let c = arg_c(i);
        let ax = arg_ax(i);
        let bx = arg_bx(i);
        let sb = arg_sb(i);
        let sc = arg_sc(i);
        let vb = arg_vb(i);
        let vc = arg_vc(i);
        let sbx = arg_sbx(i);
        let isk = arg_k(i);
        let k = if isk != 0 { "k" } else { "" };
        // `EXTRAARG`: the operand of the next instruction, which is only
        // meaningful when that is an `OP_EXTRAARG`.
        let extra = code.get(pc + 1).map_or(0, |&next| arg_ax(next));
        let extrac = u64::from(extra) * u64::from(MAXARG_C + 1);
        let line = f.line(pc).unwrap_or(0);
        let pc = pc as i64;
        let _ = write!(out, "\t{}\t", pc + 1);
        if line > 0 {
            let _ = write!(out, "[{line}]\t");
        } else {
            out.push_str("[-]\t");
        }
        let _ = write!(out, "{:<9}\t", o.name());
        match o {
            OpCode::Move
            | OpCode::Unm
            | OpCode::BNot
            | OpCode::Not
            | OpCode::Len
            | OpCode::Concat => {
                let _ = write!(out, "{a} {b}");
            }
            OpCode::LoadI | OpCode::LoadF => {
                let _ = write!(out, "{a} {sbx}");
            }
            OpCode::LoadK => {
                let _ = write!(out, "{a} {bx}\t; ");
                print_constant_at(out, f, bx);
            }
            OpCode::LoadKX => {
                let _ = write!(out, "{a}\t; ");
                print_constant_at(out, f, extra);
            }
            OpCode::LoadFalse
            | OpCode::LFalseSkip
            | OpCode::LoadTrue
            | OpCode::Close
            | OpCode::Tbc
            | OpCode::Return1
            | OpCode::VarargPrep => {
                let _ = write!(out, "{a}");
            }
            OpCode::LoadNil => {
                let _ = write!(out, "{a} {b}\t; {} out", b + 1);
            }
            OpCode::GetUpval | OpCode::SetUpval => {
                let _ = write!(out, "{a} {b}\t; ");
                push_upval_name(out, f, b);
            }
            OpCode::GetTabUp => {
                let _ = write!(out, "{a} {b} {c}\t; ");
                push_upval_name(out, f, b);
                out.push(' ');
                print_constant_at(out, f, c);
            }
            OpCode::GetTable
            | OpCode::GetI
            | OpCode::Add
            | OpCode::Sub
            | OpCode::Mul
            | OpCode::Mod
            | OpCode::Pow
            | OpCode::Div
            | OpCode::IDiv
            | OpCode::BAnd
            | OpCode::BOr
            | OpCode::BXor
            | OpCode::Shl
            | OpCode::Shr
            | OpCode::GetVarg => {
                let _ = write!(out, "{a} {b} {c}");
            }
            OpCode::GetField
            | OpCode::AddK
            | OpCode::SubK
            | OpCode::MulK
            | OpCode::ModK
            | OpCode::PowK
            | OpCode::DivK
            | OpCode::IDivK
            | OpCode::BAndK
            | OpCode::BOrK
            | OpCode::BXorK => {
                let _ = write!(out, "{a} {b} {c}\t; ");
                print_constant_at(out, f, c);
            }
            OpCode::SetTabUp => {
                let _ = write!(out, "{a} {b} {c}{k}\t; ");
                push_upval_name(out, f, a);
                out.push(' ');
                print_constant_at(out, f, b);
                if isk != 0 {
                    out.push(' ');
                    print_constant_at(out, f, c);
                }
            }
            OpCode::SetTable | OpCode::SetI | OpCode::OpSelf => {
                let _ = write!(out, "{a} {b} {c}{k}");
                if isk != 0 {
                    out.push_str("\t; ");
                    print_constant_at(out, f, c);
                }
            }
            OpCode::SetField => {
                let _ = write!(out, "{a} {b} {c}{k}\t; ");
                print_constant_at(out, f, b);
                if isk != 0 {
                    out.push(' ');
                    print_constant_at(out, f, c);
                }
            }
            OpCode::NewTable => {
                let _ = write!(out, "{a} {vb} {vc}{k}\t; {}", u64::from(vc) + extrac);
            }
            OpCode::AddI | OpCode::ShlI | OpCode::ShrI => {
                let _ = write!(out, "{a} {b} {sc}");
            }
            OpCode::MmBin => {
                let _ = write!(out, "{a} {b} {c}\t; {}", event_name(c));
            }
            OpCode::MmBinI => {
                let _ = write!(out, "{a} {sb} {c} {isk}\t; {}", event_name(c));
                if isk != 0 {
                    out.push_str(" flip");
                }
            }
            OpCode::MmBinK => {
                let _ = write!(out, "{a} {b} {c} {isk}\t; {} ", event_name(c));
                print_constant_at(out, f, b);
                if isk != 0 {
                    out.push_str(" flip");
                }
            }
            OpCode::Jmp => {
                let sj = i64::from(arg_sj(i));
                let _ = write!(out, "{sj}\t; to {}", sj + pc + 2);
            }
            OpCode::Eq | OpCode::Lt | OpCode::Le | OpCode::TestSet => {
                let _ = write!(out, "{a} {b} {isk}");
            }
            OpCode::EqK => {
                let _ = write!(out, "{a} {b} {isk}\t; ");
                print_constant_at(out, f, b);
            }
            OpCode::EqI | OpCode::LtI | OpCode::LeI | OpCode::GtI | OpCode::GeI => {
                let _ = write!(out, "{a} {sb} {isk}");
            }
            OpCode::Test => {
                let _ = write!(out, "{a} {isk}");
            }
            OpCode::Call => {
                let _ = write!(out, "{a} {b} {c}\t; ");
                push_count(out, b, "in");
                out.push(' ');
                push_count(out, c, "out");
            }
            OpCode::TailCall => {
                let _ = write!(out, "{a} {b} {c}{k}\t; {} in", i64::from(b) - 1);
            }
            OpCode::Return => {
                let _ = write!(out, "{a} {b} {c}{k}\t; ");
                push_count(out, b, "out");
            }
            OpCode::Return0 => {}
            OpCode::ForLoop | OpCode::TForLoop => {
                let _ = write!(out, "{a} {bx}\t; to {}", pc - i64::from(bx) + 2);
            }
            OpCode::ForPrep => {
                let _ = write!(out, "{a} {bx}\t; exit to {}", pc + i64::from(bx) + 3);
            }
            OpCode::TForPrep => {
                let _ = write!(out, "{a} {bx}\t; to {}", pc + i64::from(bx) + 2);
            }
            OpCode::TForCall => {
                let _ = write!(out, "{a} {c}");
            }
            OpCode::SetList => {
                let _ = write!(out, "{a} {vb} {vc}{k}");
                if isk != 0 {
                    // `luac` prints `C` (the high bits of `vC`) here, not `vC`.
                    let _ = write!(out, "\t; {}", u64::from(c) + extrac);
                }
            }
            OpCode::Closure => {
                let _ = write!(out, "{a} {bx}");
            }
            OpCode::Vararg => {
                let _ = write!(out, "{a} {b} {c}{k}\t; ");
                push_count(out, c, "out");
            }
            OpCode::ErrNNil => {
                let _ = write!(out, "{a} {bx}\t; ");
                if bx == 0 {
                    out.push('?');
                } else {
                    print_constant_at(out, f, bx - 1);
                }
            }
            OpCode::ExtraArg => {
                let _ = write!(out, "{ax}");
            }
        }
        out.push('\n');
    }
}

/// `all in`/`N in` or `all out`/`N out` for a count operand that stores the
/// count plus one, with 0 meaning "up to the stack top".
fn push_count(out: &mut String, n: u32, what: &str) {
    if n == 0 {
        let _ = write!(out, "all {what}");
    } else {
        let _ = write!(out, "{} {what}", n - 1);
    }
}

/// The name of metamethod event `c` (`eventname`).
fn event_name(c: u32) -> &'static str {
    u8::try_from(c)
        .ok()
        .and_then(TagMethod::from_u8)
        .map_or("?", TagMethod::name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::opcodes::{OFFSET_SBX, OFFSET_SJ, create_abck, create_abx, create_sj};
    use crate::compile::proto::{LocVar, UpvalDesc, VarKind};
    use alloc::rc::Rc;
    use alloc::vec;

    fn proto(code: Vec<u32>, constants: Vec<Constant>) -> Proto {
        let mut p = Proto::new(Some(Rc::from(&b"=stdin"[..])));
        // Every instruction on line 1.
        p.lineinfo = vec![0; code.len()];
        if let Some(first) = p.lineinfo.first_mut() {
            *first = 1;
        }
        p.code = code;
        p.constants = constants;
        p.maxstacksize = 2;
        p
    }

    #[test]
    fn header_and_debug_sections() {
        let mut p = proto(vec![create_abck(OpCode::Return0, 0, 1, 0, 0)], vec![]);
        p.flag = 1;
        p.upvalues.push(UpvalDesc {
            name: Some(Rc::from(&b"_ENV"[..])),
            instack: true,
            idx: 0,
            kind: VarKind::Reg,
        });
        p.locvars.push(LocVar {
            name: Rc::from(&b"x"[..]),
            startpc: 0,
            endpc: 1,
        });
        assert_eq!(
            listing(&p),
            "
main <stdin:0,0> (1 instruction)
0+ params, 2 slots, 1 upvalue, 1 local, 0 constants, 0 functions
\t1\t[1]\tRETURN0  \t
constants (0):
locals (1):
\t0\tx\t1\t2
upvalues (1):
\t0\t_ENV\t1\t0
"
        );
    }

    #[test]
    fn source_names() {
        let mut p = proto(vec![], vec![]);
        p.linedefined = 3;
        p.lastlinedefined = 4;
        p.numparams = 1;
        for (source, name) in [
            (&b"@file.lua"[..], "file.lua"),
            (b"=name", "name"),
            (b"\x1bLua", "(bstring)"),
            (b"return 1", "(string)"),
        ] {
            p.source = Some(Rc::from(source));
            let text = listing(&p);
            let first = text.lines().nth(1).unwrap();
            assert_eq!(
                first,
                alloc::format!("function <{name}:3,4> (0 instructions)")
            );
            let second = text.lines().nth(2).unwrap();
            assert!(
                second.starts_with("1 param, 2 slots, 0 upvalues"),
                "{second}"
            );
        }
    }

    #[test]
    fn constants_like_luac() {
        let p = proto(
            vec![],
            vec![
                Constant::Nil,
                Constant::Bool(false),
                Constant::Bool(true),
                Constant::Int(-7),
                Constant::Float(2.5),
                Constant::Float(3.0),
                Constant::Float(-0.0),
                Constant::Float(1e100),
                Constant::Float(2f64.powi(53)),
                Constant::Float(f64::INFINITY),
                Constant::Str(Rc::from(&b"a\"\\\x07\x08\x0c\n\r\t\x0b\x00\xff~"[..])),
            ],
        );
        let text = listing(&p);
        let constants: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.starts_with("constants"))
            .skip(1)
            .take_while(|l| !l.starts_with("locals"))
            .collect();
        assert_eq!(
            constants,
            [
                "\t0\tN\tnil",
                "\t1\tB\tfalse",
                "\t2\tB\ttrue",
                "\t3\tI\t-7",
                "\t4\tF\t2.5",
                "\t5\tF\t3.0",
                "\t6\tF\t-0.0",
                "\t7\tF\t1e+100",
                "\t8\tF\t9.00719925474099e+15",
                "\t9\tF\tinf",
                "\t10\tS\t\"a\\\"\\\\\\a\\b\\f\\n\\r\\t\\v\\000\\255~\"",
            ]
        );
    }

    #[test]
    fn instruction_operands() {
        let code = vec![
            create_abx(OpCode::LoadI, 0, (OFFSET_SBX - 5) as u32),
            create_sj(OpCode::Jmp, (OFFSET_SJ - 2) as u32, 0),
            create_abck(OpCode::Call, 0, 0, 0, 0),
            create_abck(OpCode::Call, 0, 2, 1, 0),
            create_abck(OpCode::MmBinI, 0, 128, TagMethod::Sub as u32, 1),
            create_abx(OpCode::ErrNNil, 1, 0),
            create_abx(OpCode::ForPrep, 1, 3),
        ];
        let mut p = proto(code, vec![]);
        // Line 0 for the second instruction, then line 1 again.
        p.lineinfo[1] = -1;
        p.lineinfo[2] = 1;
        let text = listing(&p);
        let code: Vec<&str> = text.lines().skip(3).take(7).collect();
        assert_eq!(
            code,
            [
                "\t1\t[1]\tLOADI    \t0 -5",
                "\t2\t[-]\tJMP      \t-2\t; to 1",
                "\t3\t[1]\tCALL     \t0 0 0\t; all in all out",
                "\t4\t[1]\tCALL     \t0 2 1\t; 1 in 0 out",
                "\t5\t[1]\tMMBINI   \t0 1 7 1\t; __sub flip",
                "\t6\t[1]\tERRNNIL  \t1 0\t; ?",
                "\t7\t[1]\tFORPREP  \t1 3\t; exit to 12",
            ]
        );
    }
}
