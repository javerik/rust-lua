//! The command-line options of the standalone interpreter (`collectargs`
//! and `print_usage` in `lua.c`).
//!
//! The parser is a port of `collectargs`: it stops at the first argument
//! that is not an option (the script name), treats `-` as the script
//! "standard input" and `--` as the end of the options, and keeps the
//! options' arguments (`-e stat`, `-l mod`) attached or separate.

/// A bad option: [`Options::script`] is then the index of the bad argument
/// (`has_error` in `lua.c`).
pub const HAS_ERROR: u32 = 1;
/// `-i`: enter interactive mode after the script (`has_i`).
pub const HAS_I: u32 = 2;
/// `-v`: print the version, and `-i` implies it (`has_v`).
pub const HAS_V: u32 = 4;
/// `-e`: there is a statement to run (`has_e`).
pub const HAS_EXEC: u32 = 8;
/// `-E`: ignore environment variables (`has_E`).
pub const HAS_NOENV: u32 = 16;

/// What [`collect`] found.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// The index in `argv` of the first non-option argument, or 0 when
    /// there is no script (`first` in `lua.c`).
    pub script: usize,
    /// The [`HAS_*`](HAS_ERROR) bits.
    pub flags: u32,
}

/// Parses `argv` (with the program name at index 0) like `collectargs`.
///
/// ```
/// let argv = |args: &[&str]| -> Vec<String> {
///     core::iter::once("rust-lua".to_string())
///         .chain(args.iter().map(|arg| arg.to_string()))
///         .collect()
/// };
/// let opts = args::collect(&argv(&["-e", "print(1)", "script.lua", "x"]));
/// assert_eq!(opts.script, 3);
/// assert_eq!(opts.flags, args::HAS_EXEC);
///
/// let opts = args::collect(&argv(&["--", "-"]));
/// assert_eq!(opts.script, 2);
/// ```
pub fn collect(argv: &[String]) -> Options {
    let mut flags = 0;
    let mut index = 1;
    while index < argv.len() {
        let mut script = index;
        let arg = &argv[index];
        if !arg.starts_with('-') {
            return Options { script, flags };
        }
        // The option letter is the byte after the `-`; an argument that is
        // just `-` is the script "standard input".
        let bytes = arg.as_bytes();
        let Some(option) = bytes.get(1).copied() else {
            return Options { script, flags };
        };
        match option {
            b'-' => {
                if bytes.len() > 2 {
                    return Options {
                        script,
                        flags: HAS_ERROR,
                    };
                }
                // A script name, if any, comes after `--`.
                script = if index + 1 < argv.len() { index + 1 } else { 0 };
                return Options { script, flags };
            }
            b'E' => {
                if bytes.len() > 2 {
                    return Options {
                        script,
                        flags: HAS_ERROR,
                    };
                }
                flags |= HAS_NOENV;
            }
            // `-i` implies `-v`.
            b'i' => {
                if bytes.len() > 2 {
                    return Options {
                        script,
                        flags: HAS_ERROR,
                    };
                }
                flags |= HAS_I | HAS_V;
            }
            b'v' => {
                if bytes.len() > 2 {
                    return Options {
                        script,
                        flags: HAS_ERROR,
                    };
                }
                flags |= HAS_V;
            }
            // `-W` has no bit: `runargs` turns warnings on in order.
            b'W' => {
                if bytes.len() > 2 {
                    return Options {
                        script,
                        flags: HAS_ERROR,
                    };
                }
            }
            b'e' | b'l' => {
                if option == b'e' {
                    flags |= HAS_EXEC;
                }
                if bytes.len() == 2 {
                    // The argument is the next `argv` entry, which must
                    // exist and must not be another option.
                    index += 1;
                    if index >= argv.len() || argv[index].starts_with('-') {
                        return Options {
                            script,
                            flags: HAS_ERROR,
                        };
                    }
                }
            }
            _ => {
                return Options {
                    script,
                    flags: HAS_ERROR,
                };
            }
        }
        index += 1;
    }
    Options { script: 0, flags }
}

/// Prints the usage message of `print_usage` for the bad option `bad`.
pub fn print_usage(progname: &str, bad: &str) {
    let option = bad.as_bytes().get(1).copied();
    if option == Some(b'e') || option == Some(b'l') {
        eprintln!("{progname}: '{bad}' needs argument");
    } else {
        eprintln!("{progname}: unrecognized option '{bad}'");
    }
    eprintln!("usage: {progname} [options] [script [args]]");
    eprintln!("Available options are:");
    eprintln!("  -e stat   execute string 'stat'");
    eprintln!("  -i        enter interactive mode after executing 'script'");
    eprintln!("  -l mod    require library 'mod' into global 'mod'");
    eprintln!("  -l g=mod  require library 'mod' into global 'g'");
    eprintln!("  -v        show version information");
    eprintln!("  -E        ignore environment variables");
    eprintln!("  -W        turn warnings on");
    eprintln!("  --        stop handling options");
    eprintln!("  -         stop handling options and execute stdin");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        core::iter::once("rust-lua".to_string())
            .chain(args.iter().map(|arg| arg.to_string()))
            .collect()
    }

    #[test]
    fn stops_at_the_script() {
        let opts = collect(&argv(&["-e", "print(1)", "script.lua", "-l", "x"]));
        assert_eq!(opts.script, 3);
        assert_eq!(opts.flags, HAS_EXEC);
    }

    #[test]
    fn a_lone_dash_is_stdin() {
        let opts = collect(&argv(&["-", "-e"]));
        assert_eq!(opts.script, 1);
        assert_eq!(opts.flags, 0);
    }

    #[test]
    fn two_dashes_stop_the_options() {
        let opts = collect(&argv(&["--", "-"]));
        assert_eq!(opts.script, 2);
        assert_eq!(collect(&argv(&["--"])).script, 0);
        assert_eq!(collect(&argv(&["--x"])).flags, HAS_ERROR);
    }

    #[test]
    fn attached_and_separate_arguments() {
        assert_eq!(collect(&argv(&["-eprint(1)"])).flags, HAS_EXEC);
        assert_eq!(collect(&argv(&["-e", "print(1)"])).flags, HAS_EXEC);
        assert_eq!(collect(&argv(&["-e", "-x"])).flags, HAS_ERROR);
        assert_eq!(collect(&argv(&["-e"])).flags, HAS_ERROR);
        assert_eq!(collect(&argv(&["-l"])).flags, HAS_ERROR);
        assert_eq!(collect(&argv(&["-l"])).script, 1);
    }

    #[test]
    fn i_implies_v_and_options_need_their_own_word() {
        let opts = collect(&argv(&["-i"]));
        assert_eq!(opts.flags, HAS_I | HAS_V);
        assert_eq!(collect(&argv(&["-iv"])).flags, HAS_ERROR);
        assert_eq!(collect(&argv(&["-E"])).flags, HAS_NOENV);
        assert_eq!(collect(&argv(&["-Ex"])).flags, HAS_ERROR);
        assert_eq!(collect(&argv(&["-W"])).flags, 0);
        assert_eq!(collect(&argv(&["-Z"])).flags, HAS_ERROR);
    }

    #[test]
    fn no_arguments_mean_no_script() {
        let opts = collect(&argv(&[]));
        assert_eq!(opts.script, 0);
        assert_eq!(opts.flags, 0);
    }
}
