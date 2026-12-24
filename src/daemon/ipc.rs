//! Zero-crate, safe local IPC transport built strictly on `std`.
//!
//! Uses Unix domain sockets on Unix and loopback TCP with a port file on non-Unix platforms.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::error::{Result, SetuError};

/// Local IPC listener bound to a repository endpoint file.
pub(crate) struct LocalListener {
    endpoint_path: PathBuf,
    #[cfg(unix)]
    inner: std::os::unix::net::UnixListener,
    #[cfg(not(unix))]
    inner: std::net::TcpListener,
}

/// Connected bidirectional local IPC stream.
pub(crate) struct LocalStream {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixStream,
    #[cfg(not(unix))]
    inner: std::net::TcpStream,
}

impl LocalListener {
    /// Binds a listener at `endpoint_path`.
    ///
    /// On Unix, probes any pre-existing socket: if live, returns `SetuError::InvalidInput`; if
    /// stale, removes it and binds cleanly.
    pub(crate) fn bind(endpoint_path: &Path) -> Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::net::{UnixListener, UnixStream};

            if endpoint_path.exists() {
                if UnixStream::connect(endpoint_path).is_ok() {
                    return Err(SetuError::InvalidInput(format!(
                        "daemon already running at {}",
                        endpoint_path.display()
                    )));
                }
                let _ = fs::remove_file(endpoint_path);
            }

            let inner = UnixListener::bind(endpoint_path)?;
            Ok(Self {
                endpoint_path: endpoint_path.to_path_buf(),
                inner,
            })
        }

        #[cfg(not(unix))]
        {
            use std::net::{TcpListener, TcpStream};

            if endpoint_path.exists()
                && let Ok(port_str) = fs::read_to_string(endpoint_path)
                && let Ok(port) = port_str.trim().parse::<u16>()
                && TcpStream::connect(("127.0.0.1", port)).is_ok()
            {
                return Err(SetuError::InvalidInput(format!(
                    "daemon already running on 127.0.0.1:{port}"
                )));
            }

            let inner = TcpListener::bind(("127.0.0.1", 0))?;
            let port = inner.local_addr()?.port();
            fs::write(endpoint_path, port.to_string())?;
            Ok(Self {
                endpoint_path: endpoint_path.to_path_buf(),
                inner,
            })
        }
    }

    /// Toggles non-blocking accept mode.
    pub(crate) fn set_nonblocking(&self, nonblocking: bool) -> Result<()> {
        self.inner.set_nonblocking(nonblocking)?;
        Ok(())
    }

    /// Accepts a pending client connection, returning `ErrorKind::WouldBlock` in non-blocking mode.
    pub(crate) fn accept(&self) -> io::Result<LocalStream> {
        let (stream, _) = self.inner.accept()?;
        Ok(LocalStream { inner: stream })
    }

    /// Removes the endpoint file on clean daemon exit.
    pub(crate) fn cleanup(&self) {
        let _ = fs::remove_file(&self.endpoint_path);
    }
}

impl LocalStream {
    /// Connects to a listener registered at `endpoint_path`.
    pub(crate) fn connect(endpoint_path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let inner = std::os::unix::net::UnixStream::connect(endpoint_path)?;
            Ok(Self { inner })
        }

        #[cfg(not(unix))]
        {
            let raw = fs::read_to_string(endpoint_path)?;
            let port = raw
                .trim()
                .parse::<u16>()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid daemon port"))?;
            let inner = std::net::TcpStream::connect(("127.0.0.1", port))?;
            Ok(Self { inner })
        }
    }

    /// Duplicates the underlying stream handle for independent read/write threads.
    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            inner: self.inner.try_clone()?,
        })
    }

    /// Shuts down the write half so the peer observes EOF while responses finish draining.
    pub(crate) fn shutdown_write(&self) -> io::Result<()> {
        self.inner.shutdown(std::net::Shutdown::Write)
    }
}

impl Read for LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
