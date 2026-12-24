//! Deadlock-free LSP stdio transport and `Content-Length` framing codec.
//!
//! Spawns dedicated reader and `stderr`-drain threads per child server so pipe buffers never
//! stall bidirectional JSON-RPC exchanges and child diagnostics never leak to `stdout`.
//! Wire codec functions and `LspTransport::from_io` are pure/process-free for deterministic tests.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::{Result, SetuError};
use crate::lsp::config::LspServerSpec;

/// Hard upper bound on a single LSP JSON-RPC frame body (32 MiB).
pub(crate) const MAX_LSP_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

const TERMINATE_GRACE_PERIOD: Duration = Duration::from_millis(200);
const TERMINATE_POLL_INTERVAL: Duration = Duration::from_millis(10);
const STDERR_DRAIN_BUF_BYTES: usize = 4096;

/// Encodes `payload` with an LSP `Content-Length` header and flushes `writer`.
pub(crate) fn write_lsp_frame<W: Write>(writer: &mut W, payload: &[u8]) -> Result<()> {
    write!(writer, "Content-Length: {}\r\n\r\n", payload.len())?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}

/// Reads a single LSP `Content-Length`-framed message from `reader`.
///
/// Returns `Ok(None)` on clean EOF before any header bytes are read. Rejects missing,
/// non-numeric, conflicting, or oversized `Content-Length` headers and truncated bodies with
/// `SetuError::Lsp`.
pub(crate) fn read_lsp_frame<R: BufRead>(reader: &mut R) -> Result<Option<Vec<u8>>> {
    let mut line = String::new();
    let mut saw_any_byte = false;
    let mut content_length: Option<usize> = None;

    loop {
        line.clear();
        let bytes_read = reader
            .read_line(&mut line)
            .map_err(|err| SetuError::Lsp(format!("error reading LSP frame header: {err}")))?;
        if bytes_read == 0 {
            if !saw_any_byte {
                return Ok(None);
            }
            return Err(SetuError::Lsp(
                "unexpected EOF while reading LSP frame headers".to_string(),
            ));
        }
        saw_any_byte = true;

        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }

        let (name, raw_value) = trimmed
            .split_once(':')
            .ok_or_else(|| SetuError::Lsp(format!("malformed LSP header line: {trimmed}")))?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            let value = raw_value.trim();
            let parsed = value.parse::<usize>().map_err(|_| {
                SetuError::Lsp(format!("invalid Content-Length header value: {value}"))
            })?;
            if parsed > MAX_LSP_MESSAGE_BYTES {
                return Err(SetuError::Lsp(format!(
                    "LSP frame exceeds {MAX_LSP_MESSAGE_BYTES} bytes: {parsed}"
                )));
            }
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err(SetuError::Lsp(format!(
                    "conflicting Content-Length headers: {prev} vs {parsed}"
                )));
            }
            content_length = Some(parsed);
        }
    }

    let length = content_length
        .ok_or_else(|| SetuError::Lsp("missing Content-Length header in LSP frame".to_string()))?;

    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .map_err(|err| SetuError::Lsp(format!("unexpected EOF reading LSP frame body: {err}")))?;
    Ok(Some(body))
}

type FrameRx = Receiver<Result<Vec<u8>>>;

/// Thread-safe bidirectional LSP stdio transport with optional child-process ownership.
pub(crate) struct LspTransport {
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    rx: Mutex<FrameRx>,
    child: Option<Mutex<Child>>,
    _reader_thread: Mutex<Option<JoinHandle<()>>>,
    _stderr_thread: Mutex<Option<JoinHandle<()>>>,
}

impl LspTransport {
    /// Spawns a language server subprocess rooted at `root_dir` with piped stdio.
    pub(crate) fn spawn(spec: &LspServerSpec, root_dir: &Path) -> Result<Self> {
        let mut child = Command::new(&spec.binary)
            .args(&spec.args)
            .current_dir(root_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| {
                SetuError::Lsp(format!(
                    "failed to spawn LSP server '{}': {err}",
                    spec.binary.display()
                ))
            })?;

        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SetuError::Lsp(format!(
                "failed to capture stdio pipes for LSP server '{}'",
                spec.binary.display()
            )));
        };

        let (rx, reader_handle) = spawn_reader_thread(stdout)?;
        let stderr_handle = spawn_stderr_drain_thread(stderr)?;

        Ok(Self {
            writer: Mutex::new(Some(Box::new(stdin))),
            rx: Mutex::new(rx),
            child: Some(Mutex::new(child)),
            _reader_thread: Mutex::new(Some(reader_handle)),
            _stderr_thread: Mutex::new(Some(stderr_handle)),
        })
    }

    /// Constructs a process-free transport over arbitrary streams for in-process testing.
    #[cfg_attr(not(test), allow(dead_code))] // Used by client tests and future harnesses
    pub(crate) fn from_io<R: Read + Send + 'static, W: Write + Send + 'static>(
        reader: R,
        writer: W,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let reader_handle = thread::spawn(move || run_reader_loop(reader, tx));
        Self {
            writer: Mutex::new(Some(Box::new(writer))),
            rx: Mutex::new(rx),
            child: None,
            _reader_thread: Mutex::new(Some(reader_handle)),
            _stderr_thread: Mutex::new(None),
        }
    }

    /// Writes and flushes one framed payload under the writer mutex.
    pub(crate) fn send_raw(&self, payload: &[u8]) -> Result<()> {
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| SetuError::Lsp("LSP writer mutex poisoned".to_string()))?;
        let writer = guard
            .as_mut()
            .ok_or_else(|| SetuError::Lsp("LSP transport stdin is closed".to_string()))?;
        write_lsp_frame(writer, payload)
    }

    /// Receives the next framed payload before `deadline`.
    pub(crate) fn recv_raw(&self, deadline: Instant) -> Result<Vec<u8>> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let guard = self
            .rx
            .lock()
            .map_err(|_| SetuError::Lsp("LSP reader mutex poisoned".to_string()))?;
        match guard.recv_timeout(remaining) {
            Ok(Ok(payload)) => Ok(payload),
            Ok(Err(err)) => Err(err),
            Err(RecvTimeoutError::Timeout) => Err(SetuError::Lsp(
                "LSP transport timed out waiting for response".to_string(),
            )),
            Err(RecvTimeoutError::Disconnected) => Err(SetuError::Lsp(
                "LSP server closed stdout unexpectedly".to_string(),
            )),
        }
    }

    /// Returns `true` when the backing child process has not exited (always `true` for `from_io`).
    #[allow(dead_code)] // Staged for Task 9c/10
    pub(crate) fn is_alive(&self) -> bool {
        let Some(ref child_mutex) = self.child else {
            return true;
        };
        let Ok(mut child) = child_mutex.lock() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    /// Closes `stdin`, waits briefly for graceful exit, then kills and reaps any child process.
    pub(crate) fn terminate(&self) {
        if let Ok(mut guard) = self.writer.lock() {
            *guard = None;
        }

        let Some(ref child_mutex) = self.child else {
            return;
        };
        let Ok(mut child) = child_mutex.lock() else {
            return;
        };

        let deadline = Instant::now() + TERMINATE_GRACE_PERIOD;
        loop {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(TERMINATE_POLL_INTERVAL);
                }
            }
        }

        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for LspTransport {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn spawn_reader_thread<R: Read + Send + 'static>(reader: R) -> Result<(FrameRx, JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("setu-lsp-reader".to_string())
        .spawn(move || run_reader_loop(reader, tx))
        .map_err(|err| SetuError::Lsp(format!("failed to spawn LSP reader thread: {err}")))?;
    Ok((rx, handle))
}

fn run_reader_loop<R: Read>(reader: R, tx: mpsc::Sender<Result<Vec<u8>>>) {
    let mut buf_reader = BufReader::new(reader);
    loop {
        match read_lsp_frame(&mut buf_reader) {
            Ok(Some(payload)) => {
                if tx.send(Ok(payload)).is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(err) => {
                let _ = tx.send(Err(err));
                break;
            }
        }
    }
}

fn spawn_stderr_drain_thread<R: Read + Send + 'static>(stderr: R) -> Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("setu-lsp-stderr".to_string())
        .spawn(move || {
            let mut reader = stderr;
            let mut buf = [0u8; STDERR_DRAIN_BUF_BYTES];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .map_err(|err| SetuError::Lsp(format!("failed to spawn LSP stderr thread: {err}")))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{LspTransport, MAX_LSP_MESSAGE_BYTES, read_lsp_frame, write_lsp_frame};
    use crate::error::SetuError;
    use crate::lsp::config::{LspServerKind, LspServerSpec};

    #[test]
    fn frame_round_trip_utf8_and_optional_headers() {
        let payload = "hello 日本語 🦀 {\"k\":\"v\"}".as_bytes();
        let mut wire = Vec::new();
        write_lsp_frame(&mut wire, payload).unwrap();

        let mut cursor = Cursor::new(&wire);
        let decoded = read_lsp_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(decoded, payload);
        assert_eq!(read_lsp_frame(&mut cursor).unwrap(), None);

        // Lowercase header name, extra Content-Type header, and LF-only line endings
        let custom = format!(
            "content-type: application/vscode-jsonrpc; charset=utf-8\ncontent-length: {}\n\n",
            payload.len()
        );
        let mut bytes = custom.into_bytes();
        bytes.extend_from_slice(payload);
        let mut cursor = Cursor::new(&bytes);
        let decoded = read_lsp_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(decoded, payload);
        assert_eq!(read_lsp_frame(&mut cursor).unwrap(), None);
    }

    #[test]
    fn frame_errors_and_clean_eof() {
        let mut empty = Cursor::new(Vec::<u8>::new());
        assert_eq!(read_lsp_frame(&mut empty).unwrap(), None);

        let missing_cl = b"Content-Type: application/json\r\n\r\n{}";
        assert!(matches!(
            read_lsp_frame(&mut Cursor::new(missing_cl)),
            Err(SetuError::Lsp(_))
        ));

        let non_numeric = b"Content-Length: abc\r\n\r\n{}";
        assert!(matches!(
            read_lsp_frame(&mut Cursor::new(non_numeric)),
            Err(SetuError::Lsp(_))
        ));

        let oversized = format!("Content-Length: {}\r\n\r\n", MAX_LSP_MESSAGE_BYTES + 1);
        assert!(matches!(
            read_lsp_frame(&mut Cursor::new(oversized.as_bytes())),
            Err(SetuError::Lsp(_))
        ));

        let truncated = b"Content-Length: 10\r\n\r\nshort";
        assert!(matches!(
            read_lsp_frame(&mut Cursor::new(truncated)),
            Err(SetuError::Lsp(_))
        ));

        let mid_header_eof = b"Content-Length: 4\r\n";
        assert!(matches!(
            read_lsp_frame(&mut Cursor::new(mid_header_eof)),
            Err(SetuError::Lsp(_))
        ));

        let conflicting = b"Content-Length: 2\r\nContent-Length: 4\r\n\r\n{}";
        assert!(matches!(
            read_lsp_frame(&mut Cursor::new(conflicting)),
            Err(SetuError::Lsp(_))
        ));
    }

    #[test]
    fn child_process_spawn_and_terminate_cleanly() {
        #[cfg(unix)]
        let spec = LspServerSpec {
            kind: LspServerKind::RustAnalyzer,
            binary: PathBuf::from("sh"),
            args: vec!["-c".to_string(), "sleep 30".to_string()],
            default_language_id: "rust",
        };
        #[cfg(windows)]
        let spec = LspServerSpec {
            kind: LspServerKind::RustAnalyzer,
            binary: PathBuf::from("cmd"),
            args: vec!["/C".to_string(), "timeout /T 30 /NOBREAK > NUL".to_string()],
            default_language_id: "rust",
        };

        let cwd = std::env::temp_dir();
        let transport = LspTransport::spawn(&spec, &cwd).unwrap();
        assert!(transport.is_alive());

        let start = Instant::now();
        transport.terminate();
        assert!(!transport.is_alive());
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(transport);
    }
}
