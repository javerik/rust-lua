//! The `io` library (`liolib.c`, manual §6.8), with the `std` feature
//! (#13).
//!
//! A file handle is a userdata whose payload is a [`LuaFile`] and whose
//! metatable is the one registered as `FILE*` (`LUA_FILEHANDLE`), with
//! `__index` (the methods), `__gc`, `__close`, `__tostring` and `__name`.
//! The payload plays the part of the C library's `FILE`: a [`Stream`] with
//! its own read and write buffers over an [`fs::File`], one end of a pipe
//! to a child process (`io.popen`), or one of the standard streams.
//!
//! The standard streams are not separate buffers: `io.stdout` writes where
//! `print` writes ([`State::output`]), `io.stderr` where warnings go
//! ([`State::warn_output`]) and `io.stdin` reads from
//! [`State::debug_input`], so they interleave with those functions as in
//! the reference and tests can capture them. Each can be a callback of the
//! embedder (`Lua::set_stdout`, `set_stderr`, `set_stdin`).
//!
//! When the output streams are callbacks, the output of the child processes
//! of `os.execute` and `io.popen(cmd, "w")` goes to them too ([`Capture`]).
//!
//! A file that is collected without being closed is closed by its
//! finalizer (`__gc`), or, if the state is dropped without running
//! finalizers, by the `Drop` of its payload, which flushes the buffer and
//! waits for a child process.
//!
//! # Deviations
//!
//! - `seek` on the standard streams fails with `Illegal seek`, also when
//!   they are redirected to a file (the port cannot reach their file
//!   descriptors without `unsafe`); `setvbuf` on them succeeds and changes
//!   nothing.
//! - `io.popen` and `os.execute` run the command with `/bin/sh -c` (on
//!   Windows `cmd /C`) through `std::process::Command`.

use alloc::vec::Vec;
use core::mem::size_of;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use super::lauxlib::truthy;
use super::{Input, LuaError, Output, State, WarnOutput};
use crate::heap::Gc;
use crate::number::{Number, push_number, str_to_number};
use crate::table::Table;
use crate::value::{Payload, RustFn, Userdata, Value};

/// The registered name of the file handle metatable (`LUA_FILEHANDLE`).
pub(crate) const FILEHANDLE: &str = "FILE*";

/// The registry key of the default input file (`IO_INPUT`).
const IO_INPUT: &str = "_IO_input";

/// The registry key of the default output file (`IO_OUTPUT`).
const IO_OUTPUT: &str = "_IO_output";

/// `LUAL_BUFFERSIZE` (`16 * sizeof(void*) * sizeof(lua_Number)`), the
/// default size of `setvbuf`.
const LUAL_BUFFERSIZE: i64 = 1024;

/// The buffer size of a new stream (`BUFSIZ`, glibc uses the file system's
/// block size).
const BUFSIZ: usize = 4096;

/// The largest read buffer, whatever `setvbuf` asked for.
const MAX_READ_CHUNK: usize = 1 << 16;

/// The maximum number of formats of `lines` (`MAXARGLINE`), so that they
/// and the three fixed upvalues fit in the 255 upvalues of a closure.
const MAXARGLINE: usize = 250;

/// The maximum length of a numeral read by `read("n")` (`L_MAXLENNUM`).
const L_MAXLENNUM: usize = 200;

/// `EBADF`: reading a stream open only for writing or the other way round.
const EBADF: i32 = 9;

/// `ESPIPE`: seeking a pipe or a standard stream.
const ESPIPE: i32 = 29;

/// `EINVAL`: a seek to a negative position.
const EINVAL: i32 = 22;

/// The functions of the library (`iolib`).
const IOLIB: [(&str, RustFn); 11] = [
    ("close", io_close),
    ("flush", io_flush),
    ("input", io_input),
    ("lines", io_lines),
    ("open", io_open),
    ("output", io_output),
    ("popen", io_popen),
    ("read", io_read),
    ("tmpfile", io_tmpfile),
    ("type", io_type),
    ("write", io_write),
];

/// The methods of file handles (`meth`).
const METH: [(&str, RustFn); 7] = [
    ("read", f_read),
    ("write", f_write),
    ("lines", f_lines),
    ("flush", f_flush),
    ("seek", f_seek),
    ("close", f_close),
    ("setvbuf", f_setvbuf),
];

/// The metamethods of file handles (`metameth`, `__index` is set apart).
const METAMETH: [(&str, RustFn); 3] = [
    ("__gc", f_gc),
    ("__close", f_gc),
    ("__tostring", f_tostring),
];

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

/// Which standard stream a handle is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StdStream {
    In,
    Out,
    Err,
}

/// What a stream reads from or writes to.
#[derive(Debug)]
enum Kind {
    /// One of the standard streams, kept in the state.
    Std(StdStream),
    /// A file; `temp` is the path of an `io.tmpfile` that still has to be
    /// removed when it is closed (where an open file cannot be removed).
    File {
        file: fs::File,
        temp: Option<PathBuf>,
        /// The open mode allows reading and writing (`_IO_NO_READS`,
        /// `_IO_NO_WRITES`).
        read: bool,
        write: bool,
    },
    /// The output of a child process (`io.popen(cmd, "r")`).
    PipeRead {
        child: Option<Child>,
        pipe: Option<ChildStdout>,
    },
    /// The input of a child process (`io.popen(cmd, "w")`).
    PipeWrite {
        child: Option<Child>,
        pipe: Option<ChildStdin>,
        /// The process's redirected output, if a stream is a callback.
        capture: Option<Capture>,
    },
}

/// The buffering mode of a stream (`setvbuf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BufMode {
    No,
    Full,
    Line,
}

/// A buffered byte stream with the semantics of a C `FILE`.
#[derive(Debug)]
struct Stream {
    kind: Kind,
    /// Bytes read ahead, consumed from `rpos`.
    rbuf: Vec<u8>,
    rpos: usize,
    /// Bytes written and not yet passed to the operating system.
    wbuf: Vec<u8>,
    mode: BufMode,
    size: usize,
}

/// The parts of the state the standard streams use.
struct StdIo<'a> {
    output: &'a mut Output,
    errput: &'a mut WarnOutput,
    input: &'a mut Input,
}

/// How often [`Capture::drain`] checks whether the process has ended while
/// its output pipes stay open and silent, and how long a silence after that
/// ends the capture (a background process may keep the pipes open for long).
const CAPTURE_POLL: Duration = Duration::from_millis(50);

/// The output of a child process on its way to the callback sinks.
///
/// The callbacks are not `Send`, so one thread per pipe reads it and sends
/// the pieces through a channel to the thread that runs Lua. The channel is
/// unbounded because a process that blocks on its output while Lua blocks
/// writing to its input would otherwise deadlock.
#[derive(Debug)]
struct Capture {
    pieces: Receiver<(StdStream, Vec<u8>)>,
}

impl Capture {
    /// Starts reading the pipes of `child` that were set up, or returns
    /// `None` if there are none. If a thread cannot start, the process is
    /// killed.
    fn start(child: &mut Child) -> io::Result<Option<Capture>> {
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        if stdout.is_none() && stderr.is_none() {
            return Ok(None);
        }
        let (tx, rx) = mpsc::channel();
        let started = stdout
            .map_or(Ok(()), |p| forward(p, StdStream::Out, tx.clone()))
            .and_then(|()| stderr.map_or(Ok(()), |p| forward(p, StdStream::Err, tx)));
        if let Err(e) = started {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok(Some(Capture { pieces: rx }))
    }

    /// Delivers what has arrived so far, without waiting.
    fn pump(&self, io: &mut StdIo<'_>) {
        while let Ok(piece) = self.pieces.try_recv() {
            io.deliver(piece);
        }
    }

    /// Delivers the output until the process ends, and waits for it. A
    /// background process that keeps the pipes open does not hold this up:
    /// once `child` has ended, a pause in the output ends the capture.
    fn drain(&self, child: &mut Child, io: &mut StdIo<'_>) -> io::Result<ExitStatus> {
        let mut status = None;
        loop {
            match self.pieces.recv_timeout(CAPTURE_POLL) {
                Ok(piece) => io.deliver(piece),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) if status.is_some() => break,
                Err(RecvTimeoutError::Timeout) => status = child.try_wait()?,
            }
        }
        match status {
            Some(status) => Ok(status),
            None => child.wait(),
        }
    }
}

/// Starts the thread that reads `pipe` and sends what it reads as `stream`.
/// It reads to the end even when nobody receives any more, so the process
/// never fails with a broken pipe.
fn forward(
    mut pipe: impl Read + Send + 'static,
    stream: StdStream,
    pieces: Sender<(StdStream, Vec<u8>)>,
) -> io::Result<()> {
    let reader = move || {
        let mut buf = [0; BUFSIZ];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let _ = pieces.send((stream, buf[..n].to_vec()));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    };
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(reader)
        .map(drop)
}

/// Configures `command` for the redirected standard streams: an output
/// stream that is a callback becomes a pipe (for [`Capture`]), and with
/// `null_stdin` a redirected input becomes null, so the process cannot
/// read the terminal of the embedder.
fn redirect_child(state: &State, command: &mut Command, null_stdin: bool) {
    if matches!(state.output, Output::Callback(_)) {
        command.stdout(Stdio::piped());
    }
    if matches!(state.warn_output, WarnOutput::Callback(_)) {
        command.stderr(Stdio::piped());
    }
    if null_stdin && matches!(state.debug_input, Input::Callback(_)) {
        command.stdin(Stdio::null());
    }
}

/// `system(cmd)` for `os.execute`, with the process's output captured if
/// the standard output streams are callbacks.
pub(super) fn execute(state: &mut State, cmd: &[u8]) -> io::Result<ExitStatus> {
    let mut command = shell_command(cmd);
    redirect_child(state, &mut command, true);
    if !matches!(state.output, Output::Callback(_))
        && !matches!(state.warn_output, WarnOutput::Callback(_))
    {
        return command.status();
    }
    let mut child = command.spawn()?;
    match Capture::start(&mut child)? {
        Some(capture) => capture.drain(&mut child, &mut state_std_io(state)),
        None => child.wait(),
    }
}

/// The standard streams of `state`.
fn state_std_io(state: &mut State) -> StdIo<'_> {
    StdIo {
        output: &mut state.output,
        errput: &mut state.warn_output,
        input: &mut state.debug_input,
    }
}

impl StdIo<'_> {
    /// Writes a piece of a child's output to its stream.
    fn deliver(&mut self, (stream, bytes): (StdStream, Vec<u8>)) {
        match stream {
            StdStream::Out => self.output.write(&bytes),
            _ => self.errput.write(&bytes),
        }
    }
}

/// An I/O error with the operating system's code `code`.
fn os_error(code: i32) -> io::Error {
    io::Error::from_raw_os_error(code)
}

impl Stream {
    fn new(kind: Kind) -> Self {
        Stream {
            kind,
            rbuf: Vec::new(),
            rpos: 0,
            wbuf: Vec::new(),
            mode: BufMode::Full,
            size: BUFSIZ,
        }
    }

    /// The bytes the stream holds in its buffers.
    fn buffer_bytes(&self) -> usize {
        self.rbuf.capacity() + self.wbuf.capacity()
    }

    /// The writer under the buffer, if the stream has one.
    fn sink(&mut self) -> Option<&mut dyn Write> {
        match &mut self.kind {
            Kind::File { file, .. } => Some(file),
            Kind::PipeWrite { pipe: Some(p), .. } => Some(p),
            _ => None,
        }
    }

    /// Passes the write buffer to the operating system (`fflush`). The
    /// buffer is emptied even if that fails.
    fn flush_buffer(&mut self) -> io::Result<()> {
        if self.wbuf.is_empty() {
            return Ok(());
        }
        let data = core::mem::take(&mut self.wbuf);
        let result = match self.sink() {
            Some(w) => w.write_all(&data),
            None => Ok(()),
        };
        // Keep the allocation.
        self.wbuf = data;
        self.wbuf.clear();
        result
    }

    /// Calls `f` with the bytes available for reading, empty at the end of
    /// the stream; `f` returns how many of them it consumed.
    fn scan(&mut self, io: &mut StdIo<'_>, f: &mut dyn FnMut(&[u8]) -> usize) -> io::Result<()> {
        match &mut self.kind {
            Kind::Std(StdStream::In) => return io.input.scan(f),
            Kind::Std(_) | Kind::PipeWrite { .. } | Kind::File { read: false, .. } => {
                return Err(os_error(EBADF));
            }
            Kind::File { .. } | Kind::PipeRead { .. } => {}
        }
        self.flush_buffer()?;
        if self.rpos == self.rbuf.len() {
            let chunk = match self.mode {
                BufMode::No => 1,
                _ => self.size.clamp(1, MAX_READ_CHUNK),
            };
            self.rbuf.clear();
            self.rbuf.resize(chunk, 0);
            self.rpos = 0;
            let result = loop {
                let r = match &mut self.kind {
                    Kind::File { file, .. } => file.read(&mut self.rbuf),
                    Kind::PipeRead { pipe: Some(p), .. } => p.read(&mut self.rbuf),
                    _ => Ok(0),
                };
                match r {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    r => break r,
                }
            };
            match result {
                Ok(n) => self.rbuf.truncate(n),
                Err(e) => {
                    self.rbuf.clear();
                    return Err(e);
                }
            }
        }
        let n = f(&self.rbuf[self.rpos..]);
        self.rpos += n;
        Ok(())
    }

    /// Drops the bytes read ahead, moving the file position back to the
    /// first of them, before writing or seeking.
    fn drop_read_ahead(&mut self) -> io::Result<()> {
        let unread = self.rbuf.len() - self.rpos;
        self.rbuf.clear();
        self.rpos = 0;
        if unread > 0 {
            if let Kind::File { file, .. } = &mut self.kind {
                file.seek(SeekFrom::Current(-(unread as i64)))?;
            }
        }
        Ok(())
    }

    /// Writes `data` (`fwrite`), through the buffer.
    fn write(&mut self, io: &mut StdIo<'_>, data: &[u8]) -> io::Result<()> {
        match &mut self.kind {
            Kind::Std(StdStream::Out) => {
                return match io.output {
                    Output::Stdout => io::stdout().write_all(data),
                    Output::Buffer(buf) => {
                        buf.extend_from_slice(data);
                        Ok(())
                    }
                    Output::Callback(f) => {
                        f.call(data);
                        Ok(())
                    }
                };
            }
            Kind::Std(StdStream::Err) => {
                return match io.errput {
                    WarnOutput::Stderr => io::stderr().write_all(data),
                    WarnOutput::Buffer(buf) => {
                        buf.extend_from_slice(data);
                        Ok(())
                    }
                    WarnOutput::Callback(f) => {
                        f.call(data);
                        Ok(())
                    }
                };
            }
            Kind::Std(StdStream::In) | Kind::PipeRead { .. } | Kind::File { write: false, .. } => {
                return Err(os_error(EBADF));
            }
            Kind::PipeWrite {
                capture: Some(capture),
                ..
            } => capture.pump(io),
            Kind::File { .. } | Kind::PipeWrite { .. } => {}
        }
        self.drop_read_ahead()?;
        if self.mode == BufMode::No {
            self.flush_buffer()?;
            return match self.sink() {
                Some(w) => w.write_all(data),
                None => Ok(()),
            };
        }
        // A line-buffered stream passes on everything up to the last
        // newline and keeps the rest, as glibc does.
        let (now, rest) = match self.mode {
            BufMode::Line => match data.iter().rposition(|&c| c == b'\n') {
                Some(i) => data.split_at(i + 1),
                None => (&data[..0], data),
            },
            _ => (&data[..0], data),
        };
        if !now.is_empty() {
            self.flush_buffer()?;
            if let Some(w) = self.sink() {
                w.write_all(now)?;
            }
        }
        if self.wbuf.len() + rest.len() > self.size {
            self.flush_buffer()?;
        }
        if rest.len() >= self.size {
            if let Some(w) = self.sink() {
                w.write_all(rest)?;
            }
        } else {
            self.wbuf.extend_from_slice(rest);
        }
        Ok(())
    }

    /// `fflush`.
    fn flush(&mut self, io: &mut StdIo<'_>) -> io::Result<()> {
        match &self.kind {
            Kind::Std(StdStream::Out) => match io.output {
                Output::Stdout => io::stdout().flush(),
                Output::Buffer(_) | Output::Callback(_) => Ok(()),
            },
            Kind::Std(StdStream::Err) => match io.errput {
                WarnOutput::Stderr => io::stderr().flush(),
                WarnOutput::Buffer(_) | WarnOutput::Callback(_) => Ok(()),
            },
            _ => {
                self.flush_buffer()?;
                if let Kind::PipeWrite {
                    capture: Some(capture),
                    ..
                } = &self.kind
                {
                    capture.pump(io);
                }
                match self.sink() {
                    Some(w) => w.flush(),
                    None => Ok(()),
                }
            }
        }
    }

    /// `fseek` followed by `ftell`: the new position.
    fn seek(&mut self, whence: usize, offset: i64) -> io::Result<i64> {
        if !matches!(self.kind, Kind::File { .. }) {
            return Err(os_error(ESPIPE));
        }
        self.flush_buffer()?;
        let unread = (self.rbuf.len() - self.rpos) as i64;
        let target = match whence {
            0 if offset < 0 => return Err(os_error(EINVAL)),
            0 => SeekFrom::Start(offset as u64),
            1 => SeekFrom::Current(offset.saturating_sub(unread)),
            _ => SeekFrom::End(offset),
        };
        let Kind::File { file, .. } = &mut self.kind else {
            unreachable!("checked above")
        };
        let pos = file.seek(target)?;
        self.rbuf.clear();
        self.rpos = 0;
        Ok(pos as i64)
    }

    /// `setvbuf`.
    fn setvbuf(&mut self, mode: BufMode, size: i64) -> io::Result<()> {
        if matches!(self.kind, Kind::Std(_)) {
            return Ok(());
        }
        self.flush_buffer()?;
        self.mode = mode;
        // A negative size is a huge `size_t` in C.
        self.size = usize::try_from(size).unwrap_or(usize::MAX).max(1);
        Ok(())
    }

    /// Closes a file (`fclose`): flushes it; the file is closed when the
    /// stream is dropped.
    fn fclose(mut self) -> io::Result<()> {
        let result = self.flush_buffer();
        if let Kind::File { temp, .. } = &mut self.kind {
            if let Some(path) = temp.take() {
                let _ = fs::remove_file(path);
            }
        }
        result
    }

    /// Closes a pipe, delivers the rest of the process's captured output
    /// and waits for it (`pclose`).
    fn pclose(mut self, io: &mut StdIo<'_>) -> io::Result<ExitStatus> {
        let flushed = self.flush_buffer();
        let (child, capture) = match &mut self.kind {
            Kind::PipeRead { child, pipe } => {
                drop(pipe.take());
                (child.take(), None)
            }
            Kind::PipeWrite {
                child,
                pipe,
                capture,
            } => {
                drop(pipe.take());
                (child.take(), capture.take())
            }
            _ => (None, None),
        };
        let status = match (child, capture) {
            (Some(mut child), Some(capture)) => capture.drain(&mut child, io),
            (Some(mut child), None) => child.wait(),
            (None, _) => Err(os_error(EBADF)),
        };
        flushed.and(status)
    }

    fn is_pipe(&self) -> bool {
        matches!(self.kind, Kind::PipeRead { .. } | Kind::PipeWrite { .. })
    }
}

impl Drop for Stream {
    /// What `fclose`/`pclose` would do for a file nobody closed: flush it,
    /// wait for its process and remove a temporary file.
    fn drop(&mut self) {
        let _ = self.flush_buffer();
        match &mut self.kind {
            Kind::File { temp, .. } => {
                if let Some(path) = temp.take() {
                    let _ = fs::remove_file(path);
                }
            }
            Kind::PipeRead { child, pipe } => {
                drop(pipe.take());
                if let Some(mut child) = child.take() {
                    let _ = child.wait();
                }
            }
            Kind::PipeWrite { child, pipe, .. } => {
                drop(pipe.take());
                if let Some(mut child) = child.take() {
                    let _ = child.wait();
                }
            }
            Kind::Std(_) => {}
        }
    }
}

/// The payload of a file handle (`luaL_Stream`): the stream, or `None`
/// once the file is closed (`closef == NULL`).
#[derive(Debug)]
pub(crate) struct LuaFile {
    stream: Option<Stream>,
}

impl Payload for LuaFile {
    fn heap_bytes(&self) -> usize {
        size_of::<Self>() + self.stream.as_ref().map_or(0, Stream::buffer_bytes)
    }
}

// ---------------------------------------------------------------------------
// Reading (`g_read` and its helpers)
// ---------------------------------------------------------------------------

/// A stream being read, with the standard streams it may need.
struct Reader<'s, 'a, 'b> {
    stream: &'s mut Stream,
    io: &'a mut StdIo<'b>,
}

impl Reader<'_, '_, '_> {
    /// The next byte without consuming it, `None` at the end.
    fn peek(&mut self) -> io::Result<Option<u8>> {
        let mut c = None;
        self.stream.scan(self.io, &mut |b| {
            c = b.first().copied();
            0
        })?;
        Ok(c)
    }

    /// Consumes the byte [`peek`](Self::peek) returned.
    fn skip(&mut self) -> io::Result<()> {
        self.stream
            .scan(self.io, &mut |b| usize::from(!b.is_empty()))
    }

    /// Reads a line (`read_line`): the line without (`chop`) or with its
    /// newline, and whether anything was read.
    fn line(&mut self, chop: bool) -> io::Result<(Vec<u8>, bool)> {
        let mut out = Vec::new();
        let mut newline = false;
        loop {
            let mut done = false;
            self.stream.scan(self.io, &mut |b| {
                if b.is_empty() {
                    done = true;
                    return 0;
                }
                match b.iter().position(|&c| c == b'\n') {
                    Some(i) => {
                        out.extend_from_slice(&b[..i]);
                        newline = true;
                        done = true;
                        i + 1
                    }
                    None => {
                        out.extend_from_slice(b);
                        b.len()
                    }
                }
            })?;
            if done {
                break;
            }
        }
        if !chop && newline {
            out.push(b'\n');
        }
        let ok = newline || !out.is_empty();
        Ok((out, ok))
    }

    /// Reads up to `n` bytes (`read_chars`, `read_all` with `usize::MAX`).
    fn chars(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < n {
            let mut eof = false;
            self.stream.scan(self.io, &mut |b| {
                eof = b.is_empty();
                let take = b.len().min(n - out.len());
                out.extend_from_slice(&b[..take]);
                take
            })?;
            if eof {
                break;
            }
        }
        Ok(out)
    }

    /// Reads a numeral (`read_number`): the longest prefix of the input
    /// that can start a numeral, at most [`L_MAXLENNUM`] bytes, converted
    /// with `lua_stringtonumber`.
    fn number(&mut self) -> io::Result<Option<Number>> {
        let mut rn = Numeral {
            buf: Vec::new(),
            c: None,
            overflow: false,
        };
        rn.c = self.peek()?;
        while rn.c.is_some_and(is_c_space) {
            self.skip()?;
            rn.c = self.peek()?;
        }
        rn.test2(self, b"-+")?;
        let mut count = 0;
        let mut hex = false;
        if rn.test2(self, b"00")? {
            if rn.test2(self, b"xX")? {
                hex = true;
            } else {
                count = 1;
            }
        }
        count += rn.digits(self, hex)?;
        if rn.test2(self, b"..")? {
            count += rn.digits(self, hex)?;
        }
        if count > 0 && rn.test2(self, if hex { b"pP" } else { b"eE" })? {
            rn.test2(self, b"-+")?;
            rn.digits(self, false)?;
        }
        // The look-ahead byte was never consumed (`ungetc`).
        if rn.overflow {
            return Ok(None);
        }
        Ok(str_to_number(&rn.buf))
    }
}

/// The state of `read_number` (`RN`).
struct Numeral {
    buf: Vec<u8>,
    /// The look-ahead byte, `None` at the end.
    c: Option<u8>,
    /// The numeral was too long, so the result is invalid.
    overflow: bool,
}

impl Numeral {
    /// Saves the look-ahead byte and reads the next one (`nextc`).
    fn next(&mut self, r: &mut Reader<'_, '_, '_>) -> io::Result<bool> {
        if self.buf.len() >= L_MAXLENNUM {
            self.overflow = true;
            return Ok(false);
        }
        if let Some(c) = self.c {
            self.buf.push(c);
            r.skip()?;
        }
        self.c = r.peek()?;
        Ok(true)
    }

    /// Accepts the look-ahead byte if it is one of the two in `set`
    /// (`test2`).
    fn test2(&mut self, r: &mut Reader<'_, '_, '_>, set: &[u8; 2]) -> io::Result<bool> {
        match self.c {
            Some(c) if c == set[0] || c == set[1] => self.next(r),
            _ => Ok(false),
        }
    }

    /// Reads a sequence of (hexadecimal) digits (`readdigits`).
    fn digits(&mut self, r: &mut Reader<'_, '_, '_>, hex: bool) -> io::Result<usize> {
        let mut count = 0;
        while self.c.is_some_and(|c| {
            if hex {
                c.is_ascii_hexdigit()
            } else {
                c.is_ascii_digit()
            }
        }) && self.next(r)?
        {
            count += 1;
        }
        Ok(count)
    }
}

/// `isspace` in the C locale.
fn is_c_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// A read format of `read` and `lines`.
#[derive(Debug, Clone, Copy)]
enum Format {
    /// A number: `n` bytes, or with 0 a test for the end of the file.
    Chars(usize),
    Number,
    Line,
    LineWithNewline,
    All,
}

/// The value one format read.
enum ReadValue {
    Bytes(Vec<u8>),
    Number(Number),
    Fail,
}

/// Reads with the formats `first..` of the running function from the open
/// file `u` (`g_read`) and returns the number of results.
fn g_read(state: &mut State, u: Gc<Userdata>, first: usize) -> Result<usize, LuaError> {
    let nargs = (state.arg_count() + 1).saturating_sub(first);
    let mut formats = Vec::with_capacity(nargs.max(1));
    // The argument whose format is invalid, raised only if the reads
    // before it succeed (the reference checks each one in turn).
    let mut bad = None;
    if nargs == 0 {
        formats.push(Format::Line);
    } else {
        state.check_stack(nargs + super::LUA_MINSTACK)?;
        for n in first..first + nargs {
            match parse_format(state, n)? {
                Some(f) => formats.push(f),
                None => {
                    bad = Some(n);
                    break;
                }
            }
        }
    }
    let read = with_stream(state, u, |stream, io| {
        let mut r = Reader { stream, io };
        let mut values = Vec::with_capacity(formats.len());
        let mut success = true;
        for &format in &formats {
            let (value, ok) = match format {
                Format::Chars(0) => {
                    let ok = r.peek()?.is_some();
                    (ReadValue::Bytes(Vec::new()), ok)
                }
                Format::Chars(n) => {
                    let bytes = r.chars(n)?;
                    let ok = !bytes.is_empty();
                    (ReadValue::Bytes(bytes), ok)
                }
                Format::Number => match r.number()? {
                    Some(n) => (ReadValue::Number(n), true),
                    None => (ReadValue::Fail, false),
                },
                Format::Line | Format::LineWithNewline => {
                    let (line, ok) = r.line(matches!(format, Format::Line))?;
                    (ReadValue::Bytes(line), ok)
                }
                Format::All => (ReadValue::Bytes(r.chars(usize::MAX)?), true),
            };
            values.push(value);
            success = ok;
            if !success {
                break;
            }
        }
        Ok::<_, io::Error>((values, success))
    })?;
    let (mut values, success) = match read {
        Some(Ok(read)) => read,
        Some(Err(e)) => return file_result(state, Err(e), None),
        None => return Err(state.l_error(b"attempt to use a closed file")),
    };
    if success {
        if let Some(n) = bad {
            return Err(format_error(state, n));
        }
    } else if let Some(last) = values.last_mut() {
        *last = ReadValue::Fail;
    }
    let n = values.len();
    for value in values {
        let v = match value {
            ReadValue::Bytes(b) => state.new_string(&b),
            ReadValue::Number(Number::Int(i)) => Value::Integer(i),
            ReadValue::Number(Number::Float(f)) => Value::Float(f),
            ReadValue::Fail => Value::Nil,
        };
        state.push(v)?;
    }
    Ok(n)
}

/// Argument `n` as a read format, or `None` if it is invalid (the error
/// is [`format_error`]).
fn parse_format(state: &mut State, n: usize) -> Result<Option<Format>, LuaError> {
    let v = state.arg(n);
    if matches!(v, Value::Integer(_) | Value::Float(_)) {
        return Ok(state.tointegerx(v)?.map(|l| {
            // `(size_t)l`: a negative count is a huge one.
            Format::Chars(usize::try_from(l).unwrap_or(usize::MAX))
        }));
    }
    let Value::String(s) = v else {
        return Ok(None);
    };
    let bytes = state.string_bytes(s)?;
    let p = bytes.strip_prefix(b"*").unwrap_or(&bytes);
    Ok(match p.first() {
        Some(b'n') => Some(Format::Number),
        Some(b'l') => Some(Format::Line),
        Some(b'L') => Some(Format::LineWithNewline),
        Some(b'a') => Some(Format::All),
        _ => None,
    })
}

/// The error for the invalid format of argument `n`: a float without an
/// integer value, a value that is not a string, or an unknown format.
fn format_error(state: &mut State, n: usize) -> LuaError {
    match state.arg(n) {
        Value::Integer(_) | Value::Float(_) => {
            state.arg_error(n, b"number has no integer representation")
        }
        Value::String(_) => state.arg_error(n, b"invalid format"),
        _ => state.type_error(n, "string"),
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Runs `f` on the stream of file `u` with the standard streams of the
/// state, or returns `None` if the file is closed (or `u` is no file).
fn with_stream<R>(
    state: &mut State,
    u: Gc<Userdata>,
    f: impl FnOnce(&mut Stream, &mut StdIo<'_>) -> R,
) -> Result<Option<R>, LuaError> {
    let State {
        heap,
        output,
        warn_output,
        debug_input,
        ..
    } = state;
    let mut io = StdIo {
        output,
        errput: warn_output,
        input: debug_input,
    };
    let r = heap.userdata_payload_mut(u, |file: &mut LuaFile| {
        file.stream.as_mut().map(|s| f(s, &mut io))
    })?;
    Ok(r.flatten())
}

/// Whether file `u` is closed (`isclosed`).
fn is_closed(state: &State, u: Gc<Userdata>) -> Result<bool, LuaError> {
    Ok(state
        .userdata_payload::<LuaFile>(u)?
        .is_none_or(|f| f.stream.is_none()))
}

/// Argument 1 as a file handle (`tolstream`).
fn to_lstream(state: &mut State) -> Result<Gc<Userdata>, LuaError> {
    state.check_udata(1, FILEHANDLE)
}

/// Argument 1 as an open file (`tofile`).
fn to_file(state: &mut State) -> Result<Gc<Userdata>, LuaError> {
    let u = to_lstream(state)?;
    if is_closed(state, u)? {
        return Err(state.l_error(b"attempt to use a closed file"));
    }
    Ok(u)
}

/// The bytes of `s` up to the first NUL, as C sees them.
pub(super) fn c_str(s: &[u8]) -> &[u8] {
    match s.iter().position(|&c| c == 0) {
        Some(i) => &s[..i],
        None => s,
    }
}

/// The C string `s` as an OS string, for paths and commands.
pub(super) fn os_string(s: &[u8]) -> OsString {
    let s = c_str(s);
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(s).to_os_string()
    }
    #[cfg(not(unix))]
    {
        OsString::from(alloc::string::String::from_utf8_lossy(s).into_owned())
    }
}

/// The `strerror` text and the `errno` of `e`. The standard library shows
/// an OS error as `<strerror> (os error <n>)`.
pub(super) fn error_parts(e: &io::Error) -> (Vec<u8>, i64) {
    let text = alloc::format!("{e}");
    match e.raw_os_error() {
        Some(code) => {
            let suffix = alloc::format!(" (os error {code})");
            let text = text.strip_suffix(&suffix).unwrap_or(&text);
            (text.as_bytes().to_vec(), i64::from(code))
        }
        None => (b"(no extra info)".to_vec(), 0),
    }
}

/// Pushes the result of a file operation (`luaL_fileresult`): `true`, or
/// `fail`, the message (with `fname: ` before it) and the error number.
pub(super) fn file_result(
    state: &mut State,
    result: io::Result<()>,
    fname: Option<&[u8]>,
) -> Result<usize, LuaError> {
    match result {
        Ok(()) => {
            state.push(Value::Boolean(true))?;
            Ok(1)
        }
        Err(e) => {
            let (text, code) = error_parts(&e);
            let mut msg = Vec::new();
            if let Some(fname) = fname {
                msg.extend_from_slice(fname);
                msg.extend_from_slice(b": ");
            }
            msg.extend_from_slice(&text);
            state.push(Value::Nil)?;
            let msg = state.new_string(&msg);
            state.push(msg)?;
            state.push(Value::Integer(code))?;
            Ok(3)
        }
    }
}

/// Pushes the result of running a process (`luaL_execresult`): `true` or
/// `fail`, `"exit"` or `"signal"`, and the exit status or signal number.
pub(super) fn exec_result(
    state: &mut State,
    status: io::Result<ExitStatus>,
) -> Result<usize, LuaError> {
    let status = match status {
        Ok(status) => status,
        Err(e) => return file_result(state, Err(e), None),
    };
    let (what, code): (&[u8], i64) = match status.code() {
        Some(code) => (b"exit", i64::from(code)),
        None => {
            #[cfg(unix)]
            let signal = {
                use std::os::unix::process::ExitStatusExt;
                status.signal().unwrap_or(0)
            };
            #[cfg(not(unix))]
            let signal = 0;
            (b"signal", i64::from(signal))
        }
    };
    let ok = what == b"exit" && code == 0;
    state.push(if ok { Value::Boolean(true) } else { Value::Nil })?;
    let what = state.new_string(what);
    state.push(what)?;
    state.push(Value::Integer(code))?;
    Ok(3)
}

/// A command run by the platform shell (`/bin/sh -c`, or `cmd /C`).
pub(super) fn shell_command(cmd: &[u8]) -> Command {
    #[cfg(windows)]
    let (shell, flag) = ("cmd", "/C");
    #[cfg(not(windows))]
    let (shell, flag) = ("/bin/sh", "-c");
    let mut command = Command::new(shell);
    // `system` and `popen` name the shell `sh`, which its messages show.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::arg0(&mut command, "sh");
    command.arg(flag).arg(os_string(cmd));
    command
}

/// Creates a new file `<temp dir>/lua_XXXXXX` for reading and writing, with
/// six random characters, like `mkstemp`.
pub(super) fn create_temp() -> io::Result<(fs::File, PathBuf)> {
    use std::hash::{BuildHasher, Hasher};
    const CHARS: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let dir = std::env::temp_dir();
    let mut last = os_error(17);
    for attempt in 0..100u32 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(attempt);
        let mut bits = hasher.finish();
        let mut name = alloc::string::String::from("lua_");
        for _ in 0..6 {
            name.push(char::from(CHARS[(bits % 62) as usize]));
            bits /= 62;
        }
        let path = dir.join(name);
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// Opens `fname` with the C `mode` (`fopen`), which [`check_mode`]
/// accepted, as a new stream.
fn fopen(fname: &[u8], mode: &[u8]) -> io::Result<Stream> {
    let mode = c_str(mode);
    let plus = mode.get(1) == Some(&b'+');
    let mut options = fs::OpenOptions::new();
    let reading = mode.first() == Some(&b'r');
    match mode.first() {
        Some(b'r') => options.read(true).write(plus),
        Some(b'w') => options.write(true).create(true).truncate(true).read(plus),
        _ => options.append(true).create(true).read(plus),
    };
    let file = options.open(os_string(fname))?;
    Ok(Stream::new(Kind::File {
        file,
        temp: None,
        read: reading || plus,
        write: !reading || plus,
    }))
}

/// Whether `mode` matches `[rwa]%+?b*` (`l_checkmode`).
fn check_mode(mode: &[u8]) -> bool {
    let mode = c_str(mode);
    let Some((first, rest)) = mode.split_first() else {
        return false;
    };
    if !matches!(first, b'r' | b'w' | b'a') {
        return false;
    }
    let rest = rest.strip_prefix(b"+").unwrap_or(rest);
    rest.iter().all(|&c| c == b'b')
}

/// A new file handle for `stream`, pushed onto the stack (`newprefile`
/// and `newfile` with the file already open).
fn push_new_file(state: &mut State, stream: Stream) -> Result<Gc<Userdata>, LuaError> {
    let is_std = matches!(stream.kind, Kind::Std(_));
    let u = state.new_userdata(
        Some(alloc::boxed::Box::new(LuaFile {
            stream: Some(stream),
        })),
        0,
    );
    state.push(Value::Userdata(u))?;
    state.set_registered_metatable(Value::Userdata(u), FILEHANDLE)?;
    if !is_std {
        register_open_file(state, u);
    }
    Ok(u)
}

/// Remembers `u` so that [`flush_all`] reaches it. The list holds no
/// reference: a collected file's handle is stale and skipped.
fn register_open_file(state: &mut State, u: Gc<Userdata>) {
    let files = &mut state.io_files;
    if files.len() == files.capacity() && files.len() >= 16 {
        let heap = &state.heap;
        files.retain(|&f| {
            heap.userdata_payload::<LuaFile>(f)
                .ok()
                .flatten()
                .is_some_and(|f| f.stream.is_some())
        });
    }
    files.push(u);
}

/// Flushes every open file and the standard streams (`fflush(NULL)`), as
/// `exit` and `popen` do in C.
pub(super) fn flush_all(state: &mut State) {
    let files = core::mem::take(&mut state.io_files);
    for &u in &files {
        let _ = with_stream(state, u, |s, io| s.flush(io));
    }
    state.io_files = files;
    state.output.flush();
}

/// Opens `fname` with `mode` and pushes the new handle, or raises
/// `cannot open file` (`opencheck`).
fn open_check(state: &mut State, fname: &[u8], mode: &[u8]) -> Result<Gc<Userdata>, LuaError> {
    match fopen(fname, mode) {
        Ok(stream) => push_new_file(state, stream),
        Err(e) => {
            let (text, _) = error_parts(&e);
            let mut msg = b"cannot open file '".to_vec();
            msg.extend_from_slice(c_str(fname));
            msg.extend_from_slice(b"' (");
            msg.extend_from_slice(&text);
            msg.push(b')');
            Err(state.l_error(&msg))
        }
    }
}

/// The default input or output file (`getiofile`); a closed one is an
/// error.
fn get_io_file(state: &mut State, findex: &str) -> Result<Gc<Userdata>, LuaError> {
    if let Value::Userdata(u) = state.raw_get_str(state.registry, findex)? {
        if !is_closed(state, u)? {
            return Ok(u);
        }
    }
    let mut msg = b"default ".to_vec();
    msg.extend_from_slice(&findex.as_bytes()["_IO_".len()..]);
    msg.extend_from_slice(b" file is closed");
    Err(state.l_error(&msg))
}

/// Makes the running function's arguments exactly `n`, the missing ones
/// `nil` (`lua_settop` for arguments).
fn set_arg_count(state: &mut State, n: usize) -> Result<(), LuaError> {
    let base = state.ci().func + 1;
    state.check_stack(n)?;
    for i in state.thread.top..base + n {
        state.thread.stack[i] = Value::Nil;
    }
    state.thread.top = base + n;
    if let Some(ci) = state.thread.frames.last_mut() {
        ci.top = ci.top.max(base + n);
    }
    Ok(())
}

/// Closes file `u` with its close function (`aux_close`) and returns the
/// number of results.
fn aux_close(state: &mut State, u: Gc<Userdata>) -> Result<usize, LuaError> {
    // The standard files stay open (`io_noclose`).
    let stream = state.heap.userdata_payload_mut(u, |f: &mut LuaFile| {
        if f.stream
            .as_ref()
            .is_some_and(|s| matches!(s.kind, Kind::Std(_)))
        {
            None
        } else {
            f.stream.take()
        }
    })?;
    match stream {
        Some(Some(stream)) if stream.is_pipe() => {
            let status = stream.pclose(&mut state_std_io(state));
            exec_result(state, status)
        }
        Some(Some(stream)) => {
            let result = stream.fclose();
            file_result(state, result, None)
        }
        _ => {
            state.push(Value::Nil)?;
            let msg = state.new_string(b"cannot close standard file");
            state.push(msg)?;
            Ok(2)
        }
    }
}

/// Writes the `nargs` arguments from `arg` to the open file `u`
/// (`g_write`); the file is on top of the stack, to be returned.
fn g_write(
    state: &mut State,
    u: Gc<Userdata>,
    arg: usize,
    nargs: usize,
) -> Result<usize, LuaError> {
    let mut total: i64 = 0;
    for i in arg..arg + nargs {
        let v = state.arg(i);
        let bytes = match v {
            Value::Integer(i) => {
                let mut b = Vec::new();
                push_number(&mut b, Number::Int(i));
                b
            }
            Value::Float(f) => {
                let mut b = Vec::new();
                push_number(&mut b, Number::Float(f));
                b
            }
            _ => state.check_string(i)?,
        };
        let result = with_stream(state, u, |s, io| s.write(io, &bytes))?;
        match result {
            Some(Ok(())) => total += bytes.len() as i64,
            Some(Err(e)) => {
                let n = file_result(state, Err(e), None)?;
                state.push(Value::Integer(total))?;
                return Ok(n + 1);
            }
            None => return Err(state.l_error(b"attempt to use a closed file")),
        }
    }
    Ok(1)
}

// ---------------------------------------------------------------------------
// Opening
// ---------------------------------------------------------------------------

/// Opens the `io` library (`luaopen_io`, `luaL_requiref`): the functions,
/// the file handle metatable and the standard files.
pub(super) fn open(state: &mut State) {
    // Nothing here is a safe point, so the new objects need no roots.
    let _ = open_lib(state);
}

fn open_lib(state: &mut State) -> Result<(), LuaError> {
    let lib = state.new_lib_table(&IOLIB)?;
    create_meta(state)?;
    let base = state.thread.top;
    create_std_file(state, lib, StdStream::In, Some(IO_INPUT), "stdin")?;
    create_std_file(state, lib, StdStream::Out, Some(IO_OUTPUT), "stdout")?;
    create_std_file(state, lib, StdStream::Err, None, "stderr")?;
    state.thread.top = base;
    state.set_global("io", Value::Table(lib))?;
    state.set_loaded("io", Value::Table(lib))
}

/// The `FILE*` metatable with its metamethods and methods (`createmeta`).
fn create_meta(state: &mut State) -> Result<(), LuaError> {
    let (_, mt) = state.new_metatable(FILEHANDLE)?;
    for (name, func) in METAMETH {
        let f = state.new_rust_function(func, Vec::new());
        state.raw_set_str(mt, name, f)?;
    }
    let methods = state.new_lib_table(&METH)?;
    state.raw_set_str(mt, "__index", Value::Table(methods))
}

/// A handle for a standard stream (`createstdfile`), in `lib[fname]` and,
/// with `k`, as `registry[k]`.
fn create_std_file(
    state: &mut State,
    lib: Gc<Table>,
    which: StdStream,
    k: Option<&str>,
    fname: &str,
) -> Result<(), LuaError> {
    let u = push_new_file(state, Stream::new(Kind::Std(which)))?;
    if let Some(k) = k {
        state.raw_set_str(state.registry, k, Value::Userdata(u))?;
    }
    state.raw_set_str(lib, fname, Value::Userdata(u))
}

// ---------------------------------------------------------------------------
// The functions
// ---------------------------------------------------------------------------

/// `io.type(obj)`: `"file"`, `"closed file"` or `fail` (`io_type`).
fn io_type(state: &mut State) -> Result<usize, LuaError> {
    state.check_any(1)?;
    let v = match state.test_udata(1, FILEHANDLE)? {
        None => Value::Nil,
        Some(u) if is_closed(state, u)? => state.new_string(b"closed file"),
        Some(_) => state.new_string(b"file"),
    };
    state.push(v)?;
    Ok(1)
}

/// `tostring(file)` (`f_tostring`).
fn f_tostring(state: &mut State) -> Result<usize, LuaError> {
    let u = to_lstream(state)?;
    let text = if is_closed(state, u)? {
        b"file (closed)".to_vec()
    } else {
        alloc::format!("file (0x{:014x})", state.object_id(Value::Userdata(u))).into_bytes()
    };
    let s = state.new_string(&text);
    state.push(s)?;
    Ok(1)
}

/// `file:close()` (`f_close`).
fn f_close(state: &mut State) -> Result<usize, LuaError> {
    let u = to_file(state)?;
    aux_close(state, u)
}

/// `io.close([file])`: closes `file` or the default output (`io_close`).
fn io_close(state: &mut State) -> Result<usize, LuaError> {
    if state.arg_missing(1) {
        let out = state.raw_get_str(state.registry, IO_OUTPUT)?;
        state.push(out)?;
    }
    f_close(state)
}

/// `__gc` and `__close`: closes a file that is still open (`f_gc`).
fn f_gc(state: &mut State) -> Result<usize, LuaError> {
    let u = to_lstream(state)?;
    if !is_closed(state, u)? {
        aux_close(state, u)?;
    }
    Ok(0)
}

/// `io.open(filename [, mode])` (`io_open`).
fn io_open(state: &mut State) -> Result<usize, LuaError> {
    let filename = state.check_string(1)?;
    let mode = state.opt_string(2, Some(b"r"))?.unwrap_or_default();
    if !check_mode(&mode) {
        return Err(state.arg_error(2, b"invalid mode"));
    }
    match fopen(&filename, &mode) {
        Ok(stream) => {
            push_new_file(state, stream)?;
            Ok(1)
        }
        Err(e) => file_result(state, Err(e), Some(&filename)),
    }
}

/// `io.popen(prog [, mode])`: runs `prog` with the shell, connected to the
/// new file (`io_popen`).
fn io_popen(state: &mut State) -> Result<usize, LuaError> {
    let prog = state.check_string(1)?;
    let mode = state.opt_string(2, Some(b"r"))?.unwrap_or_default();
    let mode = c_str(&mode);
    if mode != b"r" && mode != b"w" {
        return Err(state.arg_error(2, b"invalid mode"));
    }
    let reading = mode == b"r";
    // `l_popen` flushes every stream first.
    flush_all(state);
    let mut command = shell_command(&prog);
    if reading {
        command.stdout(Stdio::piped());
    } else {
        // Stdin is the pipe, so only the output streams are redirected.
        redirect_child(state, &mut command, false);
        command.stdin(Stdio::piped());
    }
    match command.spawn() {
        Ok(mut child) => {
            let kind = if reading {
                Kind::PipeRead {
                    pipe: child.stdout.take(),
                    child: Some(child),
                }
            } else {
                let capture = match Capture::start(&mut child) {
                    Ok(capture) => capture,
                    Err(e) => return file_result(state, Err(e), Some(&prog)),
                };
                Kind::PipeWrite {
                    pipe: child.stdin.take(),
                    child: Some(child),
                    capture,
                }
            };
            push_new_file(state, Stream::new(kind))?;
            Ok(1)
        }
        Err(e) => file_result(state, Err(e), Some(&prog)),
    }
}

/// `io.tmpfile()`: a new temporary file, removed when closed
/// (`io_tmpfile`).
fn io_tmpfile(state: &mut State) -> Result<usize, LuaError> {
    match create_temp() {
        Ok((file, path)) => {
            // Where an open file can be removed, it goes at once, as with
            // `tmpfile`; elsewhere when it is closed.
            let temp = if cfg!(unix) && fs::remove_file(&path).is_ok() {
                None
            } else {
                Some(path)
            };
            let kind = Kind::File {
                file,
                temp,
                read: true,
                write: true,
            };
            push_new_file(state, Stream::new(kind))?;
            Ok(1)
        }
        Err(e) => file_result(state, Err(e), None),
    }
}

/// `io.input`/`io.output`: sets the default file from a file name (opened
/// with `mode`) or a handle, and returns the current one (`g_iofile`).
fn g_iofile(state: &mut State, f: &str, mode: &[u8]) -> Result<usize, LuaError> {
    let v = state.arg(1);
    if !v.is_nil() {
        let file = match v {
            Value::String(_) | Value::Integer(_) | Value::Float(_) => {
                let filename = state.check_string(1)?;
                Value::Userdata(open_check(state, &filename, mode)?)
            }
            _ => {
                to_file(state)?;
                v
            }
        };
        state.raw_set_str(state.registry, f, file)?;
    }
    let current = state.raw_get_str(state.registry, f)?;
    state.push(current)?;
    Ok(1)
}

/// `io.input([file])` (`io_input`).
fn io_input(state: &mut State) -> Result<usize, LuaError> {
    g_iofile(state, IO_INPUT, b"r")
}

/// `io.output([file])` (`io_output`).
fn io_output(state: &mut State) -> Result<usize, LuaError> {
    g_iofile(state, IO_OUTPUT, b"w")
}

/// Pushes the iterator of `lines` for the file at argument 1, with the
/// formats after it (`aux_lines`): a closure over [`io_readline`] with the
/// file, the number of formats, whether to close the file at the end, and
/// the formats.
fn aux_lines(state: &mut State, toclose: bool) -> Result<(), LuaError> {
    let n = state.arg_count() - 1;
    if n > MAXARGLINE {
        return Err(state.arg_error(MAXARGLINE + 2, b"too many arguments"));
    }
    let mut upvalues = Vec::with_capacity(3 + n);
    upvalues.push(state.arg(1));
    upvalues.push(Value::Integer(n as i64));
    upvalues.push(Value::Boolean(toclose));
    for i in 2..2 + n {
        upvalues.push(state.arg(i));
    }
    let f = state.new_rust_function(io_readline, upvalues);
    state.push(f)
}

/// `file:lines(...)` (`f_lines`).
fn f_lines(state: &mut State) -> Result<usize, LuaError> {
    to_file(state)?;
    aux_lines(state, false)?;
    Ok(1)
}

/// `io.lines([filename, ...])`: the iterator over the default input, or
/// over a new file that is closed at the end; then also `nil`, `nil` and
/// the file, to be closed by a generic `for` (`io_lines`).
fn io_lines(state: &mut State) -> Result<usize, LuaError> {
    if state.arg_missing(1) {
        state.push(Value::Nil)?;
    }
    let slot = state.ci().func + 1;
    let toclose = if state.arg(1).is_nil() {
        let input = state.raw_get_str(state.registry, IO_INPUT)?;
        state.thread.stack[slot] = input;
        to_file(state)?;
        false
    } else {
        let filename = state.check_string(1)?;
        let u = open_check(state, &filename, b"r")?;
        // `lua_replace(L, 1)`.
        state.thread.stack[slot] = Value::Userdata(u);
        state.thread.top -= 1;
        true
    };
    aux_lines(state, toclose)?;
    if toclose {
        let file = state.arg(1);
        state.push(Value::Nil)?;
        state.push(Value::Nil)?;
        state.push(file)?;
        Ok(4)
    } else {
        Ok(1)
    }
}

/// The iterator of `lines` (`io_readline`): reads with the formats of its
/// upvalues; at the end closes the file if `lines` opened it.
fn io_readline(state: &mut State) -> Result<usize, LuaError> {
    let Value::Userdata(u) = state.rust_upvalue(0)? else {
        return Err(state.l_error(b"file is already closed"));
    };
    let n = match state.rust_upvalue(1)? {
        Value::Integer(n) => n as usize,
        _ => 0,
    };
    if is_closed(state, u)? {
        return Err(state.l_error(b"file is already closed"));
    }
    set_arg_count(state, 1)?;
    state.check_stack(n)?;
    for i in 0..n {
        let format = state.rust_upvalue(3 + i)?;
        state.push(format)?;
    }
    let n = g_read(state, u, 2)?;
    let first = state.thread.stack[state.thread.top - n];
    if truthy(first) {
        return Ok(n);
    }
    if n > 1 {
        // The error message of the failed read.
        let msg = match state.thread.stack[state.thread.top - n + 1] {
            Value::String(s) => state.string_bytes(s)?,
            _ => Vec::new(),
        };
        return Err(state.l_error(&msg));
    }
    if truthy(state.rust_upvalue(2)?) {
        set_arg_count(state, 0)?;
        aux_close(state, u)?;
    }
    Ok(0)
}

/// `io.read(...)`: reads from the default input (`io_read`).
fn io_read(state: &mut State) -> Result<usize, LuaError> {
    let u = get_io_file(state, IO_INPUT)?;
    g_read(state, u, 1)
}

/// `file:read(...)` (`f_read`).
fn f_read(state: &mut State) -> Result<usize, LuaError> {
    let u = to_file(state)?;
    g_read(state, u, 2)
}

/// `io.write(...)`: writes to the default output and returns it
/// (`io_write`).
fn io_write(state: &mut State) -> Result<usize, LuaError> {
    let u = get_io_file(state, IO_OUTPUT)?;
    let nargs = state.arg_count();
    state.push(Value::Userdata(u))?;
    g_write(state, u, 1, nargs)
}

/// `file:write(...)`: writes and returns the file (`f_write`).
fn f_write(state: &mut State) -> Result<usize, LuaError> {
    let u = to_file(state)?;
    let nargs = state.arg_count() - 1;
    state.push(Value::Userdata(u))?;
    g_write(state, u, 2, nargs)
}

/// `file:seek([whence [, offset]])` (`f_seek`).
fn f_seek(state: &mut State) -> Result<usize, LuaError> {
    let u = to_file(state)?;
    let op = state.check_option(2, Some("cur"), &["set", "cur", "end"])?;
    let offset = state.opt_integer(3, 0)?;
    match with_stream(state, u, |s, _| s.seek(op, offset))? {
        Some(Ok(pos)) => {
            state.push(Value::Integer(pos))?;
            Ok(1)
        }
        Some(Err(e)) => file_result(state, Err(e), None),
        None => Err(state.l_error(b"attempt to use a closed file")),
    }
}

/// `file:setvbuf(mode [, size])` (`f_setvbuf`).
fn f_setvbuf(state: &mut State) -> Result<usize, LuaError> {
    const MODES: [BufMode; 3] = [BufMode::No, BufMode::Full, BufMode::Line];
    let u = to_file(state)?;
    let op = state.check_option(2, None, &["no", "full", "line"])?;
    let size = state.opt_integer(3, LUAL_BUFFERSIZE)?;
    let result = with_stream(state, u, |s, _| s.setvbuf(MODES[op], size))?;
    file_result(state, result.unwrap_or(Ok(())), None)
}

/// Flushes the open file `u` (`aux_flush`).
fn aux_flush(state: &mut State, u: Gc<Userdata>) -> Result<usize, LuaError> {
    let result = with_stream(state, u, |s, io| s.flush(io))?;
    file_result(state, result.unwrap_or(Ok(())), None)
}

/// `file:flush()` (`f_flush`).
fn f_flush(state: &mut State) -> Result<usize, LuaError> {
    let u = to_file(state)?;
    aux_flush(state, u)
}

/// `io.flush()`: flushes the default output (`io_flush`).
fn io_flush(state: &mut State) -> Result<usize, LuaError> {
    let u = get_io_file(state, IO_OUTPUT)?;
    aux_flush(state, u)
}
