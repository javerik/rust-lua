//! A small JUnit XML writer for GitLab test reports.
//!
//! GitLab reads `testsuites > testsuite > testcase` with `failure`, `skipped`
//! and `system-out` children. All text is escaped, ANSI colour codes are
//! removed, characters that XML 1.0 does not allow are replaced, and long
//! output is cut (keeping the end), so the report is always valid.

use std::fs;
use std::path::Path;
use std::time::Duration;

/// Longest text kept per element; longer text keeps its end.
const MAX_TEXT: usize = 64 * 1024;

/// The result of one test case.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Passed,
    /// `message` is a one-line summary; `details` is the full text.
    Failed {
        message: String,
        details: String,
    },
    Skipped {
        message: String,
    },
}

/// One test case.
#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    pub classname: String,
    pub name: String,
    pub time: Duration,
    pub outcome: Outcome,
    /// Output shown as `system-out` (may be empty).
    pub output: String,
}

impl Case {
    pub fn passed(classname: impl Into<String>, name: impl Into<String>) -> Self {
        Case {
            classname: classname.into(),
            name: name.into(),
            time: Duration::ZERO,
            outcome: Outcome::Passed,
            output: String::new(),
        }
    }

    pub fn failed(
        classname: impl Into<String>,
        name: impl Into<String>,
        message: impl Into<String>,
        details: impl Into<String>,
    ) -> Self {
        Case {
            outcome: Outcome::Failed {
                message: message.into(),
                details: details.into(),
            },
            ..Case::passed(classname, name)
        }
    }

    pub fn skipped(
        classname: impl Into<String>,
        name: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Case {
            outcome: Outcome::Skipped {
                message: message.into(),
            },
            ..Case::passed(classname, name)
        }
    }

    pub fn with_time(mut self, time: Duration) -> Self {
        self.time = time;
        self
    }

    pub fn is_failure(&self) -> bool {
        matches!(self.outcome, Outcome::Failed { .. })
    }
}

/// A test suite: a named list of cases.
#[derive(Debug, Clone, PartialEq)]
pub struct Suite {
    pub name: String,
    pub cases: Vec<Case>,
}

impl Suite {
    pub fn new(name: impl Into<String>) -> Self {
        Suite {
            name: name.into(),
            cases: Vec::new(),
        }
    }

    pub fn push(&mut self, case: Case) {
        self.cases.push(case);
    }

    pub fn failures(&self) -> usize {
        self.cases.iter().filter(|c| c.is_failure()).count()
    }

    /// Renders the suite as a complete JUnit XML document.
    pub fn to_xml(&self) -> String {
        let count =
            |pred: fn(&Outcome) -> bool| self.cases.iter().filter(|c| pred(&c.outcome)).count();
        let failures = count(|o| matches!(o, Outcome::Failed { .. }));
        let skipped = count(|o| matches!(o, Outcome::Skipped { .. }));
        let time: f64 = self.cases.iter().map(|c| c.time.as_secs_f64()).sum();
        let tests = self.cases.len();
        let name = attr(&self.name);

        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        xml += &format!(
            "<testsuites name=\"{name}\" tests=\"{tests}\" failures=\"{failures}\" \
             errors=\"0\" skipped=\"{skipped}\" time=\"{time:.3}\">\n"
        );
        xml += &format!(
            "  <testsuite name=\"{name}\" tests=\"{tests}\" failures=\"{failures}\" \
             errors=\"0\" skipped=\"{skipped}\" time=\"{time:.3}\">\n"
        );
        for case in &self.cases {
            xml += &format!(
                "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\">\n",
                attr(&case.classname),
                attr(&case.name),
                case.time.as_secs_f64(),
            );
            match &case.outcome {
                Outcome::Passed => {}
                Outcome::Failed { message, details } => {
                    xml += &format!(
                        "      <failure message=\"{}\" type=\"failure\">{}</failure>\n",
                        attr(message),
                        text(details),
                    );
                }
                Outcome::Skipped { message } => {
                    xml += &format!("      <skipped message=\"{}\"/>\n", attr(message));
                }
            }
            if !case.output.is_empty() {
                xml += &format!("      <system-out>{}</system-out>\n", text(&case.output));
            }
            xml += "    </testcase>\n";
        }
        xml += "  </testsuite>\n</testsuites>\n";
        xml
    }

    /// Writes the report to `path`, creating its directory.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        fs::write(path, self.to_xml()).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }
}

/// Removes ANSI escape sequences (`ESC [ ... final`, and other `ESC x` pairs).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                // Parameters and intermediates, then one final byte @..~.
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC: up to BEL or ESC \.
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Keeps at most `MAX_TEXT` bytes, cutting at the start on a char boundary.
fn truncate_front(s: &str) -> String {
    if s.len() <= MAX_TEXT {
        return s.to_string();
    }
    let mut cut = s.len() - MAX_TEXT;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    format!("[... {cut} bytes cut ...]\n{}", &s[cut..])
}

fn allowed_in_xml(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

fn escape(s: &str, in_attribute: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in strip_ansi(s).chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            '\n' if in_attribute => out.push_str("&#10;"),
            '\r' if in_attribute => out.push_str("&#13;"),
            '\t' if in_attribute => out.push_str("&#9;"),
            c if allowed_in_xml(c) => out.push(c),
            _ => out.push('\u{FFFD}'),
        }
    }
    out
}

fn attr(s: &str) -> String {
    escape(&truncate_front(s), true)
}

fn text(s: &str) -> String {
    escape(&truncate_front(s), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_codes() {
        assert_eq!(strip_ansi("\x1b[1m\x1b[31merror\x1b[0m: x"), "error: x");
        assert_eq!(
            strip_ansi("a\x1b]8;;http://x\x1b\\link\x1b]8;;\x07b"),
            "alinkb"
        );
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn escapes_text_and_attributes() {
        assert_eq!(text("a<b> & \"c\"\n"), "a&lt;b&gt; &amp; \"c\"\n");
        assert_eq!(attr("x=\"1\"\n<y>\t"), "x=&quot;1&quot;&#10;&lt;y&gt;&#9;");
        assert_eq!(
            text("bell\x07 nul\0 \u{FFFE} ok\u{1F600}"),
            "bell\u{FFFD} nul\u{FFFD} \u{FFFD} ok\u{1F600}"
        );
    }

    #[test]
    fn long_text_keeps_its_end() {
        let long = "é".repeat(MAX_TEXT); // 2 bytes per char
        let cut = text(&long);
        assert!(cut.starts_with("[... "));
        assert!(cut.len() < MAX_TEXT + 64);
        assert!(cut.ends_with('é'));
    }

    #[test]
    fn renders_a_report() {
        let mut suite = Suite::new("check & co");
        suite.push(Case::passed("lib", "ok").with_time(Duration::from_millis(1500)));
        suite.push(Case {
            output: "out".to_string(),
            ..Case::failed("lib", "bad <1>", "boom", "line 1\nline 2")
        });
        suite.push(Case::skipped("lib", "later", "not yet"));
        assert_eq!(suite.failures(), 1);
        let xml = suite.to_xml();
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"check &amp; co\" tests=\"3\" failures=\"1\" errors=\"0\" skipped=\"1\" time=\"1.500\">"), "{xml}");
        assert!(
            xml.contains(
                "<testcase classname=\"lib\" name=\"ok\" time=\"1.500\">\n    </testcase>"
            )
        );
        assert!(xml.contains("<testcase classname=\"lib\" name=\"bad &lt;1&gt;\" time=\"0.000\">\n      <failure message=\"boom\" type=\"failure\">line 1\nline 2</failure>\n      <system-out>out</system-out>"));
        assert!(xml.contains("<skipped message=\"not yet\"/>"));
        assert!(xml.ends_with("  </testsuite>\n</testsuites>\n"));
    }

    #[test]
    fn writes_the_file() {
        let dir = std::env::temp_dir().join(format!("xtask-junit-{}", std::process::id()));
        let path = dir.join("sub/report.xml");
        Suite::new("s").write(&path).unwrap();
        let xml = fs::read_to_string(&path).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert!(xml.contains("tests=\"0\""));
    }
}
