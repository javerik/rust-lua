//! The debug printer for the [AST](super::ast) (see [`print`]).

use alloc::string::String;
use core::fmt::Write;

use super::ast::{
    Attrib, AttribName, Block, ExpList, Expr, Field, FuncBody, FuncName, GlobalDecl, IfClause,
    Name, Stat, Suffix, Table, VarargParam,
};

/// Prints a block, such as a parsed chunk, as stable, indented text.
///
/// Each node is one line, and its children follow on the lines below,
/// indented by two more spaces. Lines appear as `@N` on the nodes where the
/// reference uses them; `end @N` is the line where a node ends (its
/// `end_line`), and every block ends with such a line. Commas between
/// expressions and separators in tables are lines of their own (`, @N` and
/// `sep @N`). Strings are printed in double quotes. In strings and
/// names, `\`, `"`, newline, carriage return and tab are escaped as `\\`,
/// `\"`, `\n`, `\r` and `\t`, and other bytes outside printable ASCII as
/// `\xNN`. Tests compare this output with expected text, so the format only
/// changes deliberately.
///
/// For `local a, b <const> = 1; return a + b` on two lines:
///
/// ```text
/// local @1 a @1, b <const> @1
///   =
///     int 1 @1
/// return @2
///   binary
///     name a @2
///     + @2
///       name b @2
/// end @2
/// ```
pub fn print(block: &Block) -> String {
    let mut printer = Printer {
        out: String::new(),
        indent: 0,
    };
    printer.block(block);
    printer.out
}

struct Printer {
    out: String,
    indent: usize,
}

impl Printer {
    /// Starts a new line at the current indentation.
    fn start(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
    }

    /// Writes a whole line with no children.
    fn line(&mut self, text: &str) {
        self.start();
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// Runs `f` one level deeper.
    fn nested(&mut self, f: impl FnOnce(&mut Self)) {
        self.indent += 1;
        f(self);
        self.indent -= 1;
    }

    /// Writes the line `label` and the block below it.
    fn labeled_block(&mut self, label: &str, block: &Block) {
        self.line(label);
        self.nested(|p| p.block(block));
    }

    fn block(&mut self, block: &Block) {
        for stat in &block.stats {
            self.stat(stat);
        }
        if let Some(ret) = &block.ret {
            self.line(&format_line("return", ret.line));
            self.nested(|p| p.exprs(&ret.values));
        }
        self.line(&format_line("end", block.end_line));
    }

    /// The expressions with a line `, @N` for each comma.
    fn exprs(&mut self, list: &ExpList) {
        for (i, expr) in list.exprs.iter().enumerate() {
            self.expr(expr);
            if let Some(&comma) = list.commas.get(i) {
                self.line(&format_line(",", comma));
            }
        }
    }

    /// Expressions without commas, such as assignment targets.
    fn expr_seq(&mut self, exprs: &[Expr]) {
        for expr in exprs {
            self.expr(expr);
        }
    }

    fn stat(&mut self, stat: &Stat) {
        match stat {
            Stat::Call { call, line } => {
                self.line(&format_line("call", *line));
                self.nested(|p| p.expr(call));
            }
            Stat::Assign {
                targets,
                values,
                line,
            } => {
                self.line(&format_line("assign", *line));
                self.nested(|p| {
                    p.expr_seq(targets);
                    p.line("=");
                    p.nested(|p| p.exprs(values));
                });
            }
            Stat::Do { block, line } => {
                self.line(&format_line("do", *line));
                self.nested(|p| p.block(block));
            }
            Stat::While { cond, block, line } => {
                self.line(&format_line("while", *line));
                self.nested(|p| {
                    p.expr(cond);
                    p.labeled_block("do", block);
                });
            }
            Stat::Repeat { block, cond, line } => {
                self.line(&format_line("repeat", *line));
                self.nested(|p| {
                    p.block(block);
                    p.line("until");
                    p.nested(|p| p.expr(cond));
                });
            }
            Stat::If {
                clauses,
                else_block,
                line,
            } => {
                self.line(&format_line("if", *line));
                self.nested(|p| {
                    for (i, IfClause { cond, block }) in clauses.iter().enumerate() {
                        if i > 0 {
                            p.line("elseif");
                        }
                        p.expr(cond);
                        p.labeled_block("then", block);
                    }
                    if let Some(block) = else_block {
                        p.labeled_block("else", block);
                    }
                });
            }
            Stat::NumericFor {
                var,
                start,
                limit,
                step,
                do_line,
                block,
                line,
            } => {
                let mut head = format_line("for", *line);
                head.push(' ');
                push_name(&mut head, var);
                head.push_str(" =");
                self.line(&head);
                self.nested(|p| {
                    p.expr(start);
                    p.expr(limit);
                    if let Some(step) = step {
                        p.expr(step);
                    }
                    p.labeled_block(&format_line("do", *do_line), block);
                });
            }
            Stat::GenericFor {
                names,
                exprs,
                exprs_line,
                do_line,
                block,
                end_line,
                line,
            } => {
                let mut head = format_line("for", *line);
                head.push(' ');
                push_names(&mut head, names);
                let _ = write!(head, " in @{exprs_line} end @{end_line}");
                self.line(&head);
                self.nested(|p| {
                    p.exprs(exprs);
                    p.labeled_block(&format_line("do", *do_line), block);
                });
            }
            Stat::Function { name, body, line } => {
                let mut head = format_line("function", *line);
                head.push(' ');
                push_func_name(&mut head, name);
                self.line(&head);
                self.nested(|p| p.body(body));
            }
            Stat::LocalFunction { name, body, line } => {
                let mut head = format_line("local function", *line);
                head.push(' ');
                push_name(&mut head, name);
                self.line(&head);
                self.nested(|p| p.body(body));
            }
            Stat::Local {
                attrib,
                names,
                values,
                line,
            } => {
                let mut head = format_line("local", *line);
                push_attrib_names(&mut head, *attrib, names);
                self.line(&head);
                if !values.is_empty() {
                    self.nested(|p| {
                        p.line("=");
                        p.nested(|p| p.exprs(values));
                    });
                }
            }
            Stat::Global { attrib, decl, line } => {
                let mut head = format_line("global", *line);
                match decl {
                    GlobalDecl::All => {
                        push_attrib(&mut head, *attrib);
                        head.push_str(" *");
                        self.line(&head);
                    }
                    GlobalDecl::Names {
                        names,
                        values,
                        assign_line,
                        values_line,
                    } => {
                        push_attrib_names(&mut head, *attrib, names);
                        self.line(&head);
                        if !values.is_empty() {
                            self.nested(|p| {
                                let mut text = format_line("=", *assign_line);
                                let _ = write!(text, " values @{values_line}");
                                p.line(&text);
                                p.nested(|p| p.exprs(values));
                            });
                        }
                    }
                }
            }
            Stat::GlobalFunction { name, body, line } => {
                let mut head = format_line("global function", *line);
                head.push(' ');
                push_name(&mut head, name);
                self.line(&head);
                self.nested(|p| p.body(body));
            }
            Stat::Label {
                name,
                end_line,
                line,
            } => {
                let mut head = format_line("label", *line);
                head.push(' ');
                push_name(&mut head, name);
                let _ = write!(head, " end @{end_line}");
                self.line(&head);
            }
            Stat::Goto { name, line } => {
                let mut head = format_line("goto", *line);
                head.push(' ');
                push_name(&mut head, name);
                self.line(&head);
            }
            Stat::Break { line } => self.line(&format_line("break", *line)),
        }
    }

    /// `function @line..last_line (params)`, then the block.
    fn body(&mut self, body: &FuncBody) {
        let mut head = String::new();
        let _ = write!(head, "function @{}..{} (", body.line, body.last_line);
        let mut first = true;
        let mut sep = |head: &mut String| {
            if !first {
                head.push_str(", ");
            }
            first = false;
        };
        if body.is_method {
            sep(&mut head);
            head.push_str("self");
        }
        for param in &body.params {
            sep(&mut head);
            push_name(&mut head, param);
        }
        match &body.vararg {
            None => {}
            Some(VarargParam::Anonymous { line }) => {
                sep(&mut head);
                let _ = write!(head, "... @{line}");
            }
            Some(VarargParam::Named(name)) => {
                sep(&mut head);
                head.push_str("...");
                push_name(&mut head, name);
                let _ = write!(head, " @{}", name.line);
            }
        }
        head.push(')');
        self.line(&head);
        self.nested(|p| p.block(&body.block));
    }

    /// `table @line code @code_line end @end_line`, then the fields, each
    /// followed by `sep @N` if a separator follows it.
    fn table(&mut self, table: &Table) {
        let mut head = format_line("table", table.line);
        let _ = write!(head, " code @{} end @{}", table.code_line, table.end_line);
        self.line(&head);
        self.nested(|p| {
            for (i, field) in table.fields.iter().enumerate() {
                match field {
                    Field::Positional(value) => p.expr(value),
                    Field::Named {
                        name,
                        value,
                        assign_line,
                    } => {
                        let mut head = String::from("field ");
                        push_name(&mut head, name);
                        let _ = write!(head, " = @{assign_line}");
                        p.line(&head);
                        p.nested(|p| p.expr(value));
                    }
                    Field::Bracketed {
                        key,
                        value,
                        assign_line,
                    } => {
                        p.line(&format_line("field [] =", *assign_line));
                        p.nested(|p| {
                            p.expr(key);
                            p.expr(value);
                        });
                    }
                }
                if let Some(&sep) = table.seps.get(i) {
                    p.line(&format_line("sep", sep));
                }
            }
        });
    }

    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Nil { line } => self.line(&format_line("nil", *line)),
            Expr::True { line } => self.line(&format_line("true", *line)),
            Expr::False { line } => self.line(&format_line("false", *line)),
            Expr::Int { value, line } => {
                let mut text = String::new();
                let _ = write!(text, "int {value} @{line}");
                self.line(&text);
            }
            Expr::Float { value, line } => {
                let mut text = String::new();
                let _ = write!(text, "float {value:?} @{line}");
                self.line(&text);
            }
            Expr::String { value, line } => {
                let mut text = String::from("string ");
                push_string(&mut text, value);
                let _ = write!(text, " @{line}");
                self.line(&text);
            }
            Expr::Vararg { line, code_line } => {
                let mut text = format_line("...", *line);
                let _ = write!(text, " code @{code_line}");
                self.line(&text);
            }
            Expr::Function(body) => self.body(body),
            Expr::Table(table) => self.table(table),
            Expr::Name(name) => {
                let mut text = String::from("name ");
                push_name(&mut text, name);
                let _ = write!(text, " @{}", name.line);
                self.line(&text);
            }
            Expr::Paren { expr, end_line } => {
                self.line(&format_line("paren end", *end_line));
                self.nested(|p| p.expr(expr));
            }
            Expr::Suffixed { primary, suffixes } => {
                self.line("suffixed");
                self.nested(|p| {
                    p.expr(primary);
                    for suffix in suffixes {
                        p.suffix(suffix);
                    }
                });
            }
            Expr::Unary { op, operand, line } => {
                let mut text = String::new();
                let _ = write!(text, "unary {} @{line}", op.symbol());
                self.line(&text);
                self.nested(|p| p.expr(operand));
            }
            Expr::Binary { first, rest } => {
                self.line("binary");
                self.nested(|p| {
                    p.expr(first);
                    for (op, line, operand) in rest {
                        let mut text = String::new();
                        let _ = write!(text, "{} @{line}", op.symbol());
                        p.line(&text);
                        p.nested(|p| p.expr(operand));
                    }
                });
            }
        }
    }

    fn suffix(&mut self, suffix: &Suffix) {
        match suffix {
            Suffix::Field(name) => {
                let mut text = String::from(".");
                push_name(&mut text, name);
                self.line(&text);
            }
            Suffix::Index { key, end_line } => {
                self.line(&format_line("[] end", *end_line));
                self.nested(|p| p.expr(key));
            }
            Suffix::Method {
                name,
                args,
                line,
                end_line,
            } => {
                let mut text = String::from(":");
                push_name(&mut text, name);
                let _ = write!(text, " call @{line} end @{end_line}");
                self.line(&text);
                self.nested(|p| p.exprs(args));
            }
            Suffix::Call {
                args,
                line,
                end_line,
            } => {
                let mut text = format_line("call", *line);
                let _ = write!(text, " end @{end_line}");
                self.line(&text);
                self.nested(|p| p.exprs(args));
            }
        }
    }
}

/// `text @line`
fn format_line(text: &str, line: u32) -> String {
    let mut out = String::from(text);
    let _ = write!(out, " @{line}");
    out
}

fn push_name(out: &mut String, name: &Name) {
    push_escaped(out, &name.name);
}

/// `a, b, c`
fn push_names(out: &mut String, names: &[Name]) {
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        push_name(out, name);
    }
}

/// `a.b.c` or `a.b.c:m`
fn push_func_name(out: &mut String, name: &FuncName) {
    for (i, part) in name.path.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        push_name(out, part);
    }
    if let Some(method) = &name.method {
        out.push(':');
        push_name(out, method);
    }
}

/// ` <const>` or ` <close>`, or nothing.
fn push_attrib(out: &mut String, attrib: Option<Attrib>) {
    match attrib {
        None => {}
        Some(Attrib::Const) => out.push_str(" <const>"),
        Some(Attrib::Close) => out.push_str(" <close>"),
    }
}

/// ` <prefix> a <attrib> @N, b @M`, with each name's `end_line`.
fn push_attrib_names(out: &mut String, prefix: Option<Attrib>, names: &[AttribName]) {
    push_attrib(out, prefix);
    for (i, name) in names.iter().enumerate() {
        out.push_str(if i > 0 { ", " } else { " " });
        push_name(out, &name.name);
        push_attrib(out, name.attrib);
        let _ = write!(out, " @{}", name.end_line);
    }
}

/// A string literal in double quotes.
fn push_string(out: &mut String, s: &[u8]) {
    out.push('"');
    push_escaped(out, s);
    out.push('"');
}

/// Bytes with escapes for `\`, `"` and everything outside printable ASCII.
fn push_escaped(out: &mut String, s: &[u8]) {
    for &c in s {
        match c {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(char::from(c)),
            _ => {
                let _ = write!(out, "\\x{c:02x}");
            }
        }
    }
}
