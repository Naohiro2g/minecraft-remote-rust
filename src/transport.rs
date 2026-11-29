//! Clock and transport abstractions with the standard TCP implementation.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use socket2::{SockRef, TcpKeepalive};

/// Monotonic clock and sleep abstraction for deterministic testing.
pub trait Clock: Send + Sync + 'static {
    /// Returns elapsed milliseconds since an arbitrary monotonic epoch.
    fn now_millis(&self) -> u64;

    /// Blocks the current thread for `duration`.
    fn sleep(&self, duration: Duration);

    /// Maximum real-time sleep step when waiting on a condition variable for a
    /// clock-based deadline. Real clocks return `remaining` (zero polling);
    /// virtual test clocks can return a small step (e.g. 2ms) to notice `advance()`.
    fn wait_step(&self, remaining: Duration) -> Duration {
        remaining
    }
}

/// Default [`Clock`] backed by `std::time::Instant` and `std::thread::sleep`.
#[derive(Debug)]
pub struct SystemClock {
    start: Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClock {
    /// Creates a new [`SystemClock`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now_millis(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// TCP keepalive configuration used by [`TcpTransportConnector`].
///
/// Defaults target liveness detection within a few minutes (`2026-11-13-02`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpKeepaliveConfig {
    /// Idle duration before sending the first keepalive probe.
    pub idle: Duration,
    /// Interval between subsequent keepalive probes.
    pub interval: Duration,
    /// Optional probe retry count (applied on supported Unix targets).
    pub retries: Option<u32>,
}

impl Default for TcpKeepaliveConfig {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(60),
            interval: Duration::from_secs(30),
            retries: Some(6),
        }
    }
}

/// Inbound byte stream half of an open connection.
pub trait TransportReader: Send + 'static {
    /// Reads up to `buf.len()` bytes; `Ok(0)` indicates EOF.
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

/// Outbound byte stream half of an open connection.
pub trait TransportWriter: Send + Sync + 'static {
    /// Writes all `bytes` to the underlying transport.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;

    /// Closes the transport so any blocked reader wakes up with EOF or error.
    fn close(&self) -> io::Result<()>;
}

/// Split reader/writer pair representing a single established connection.
pub struct TransportSplit {
    /// Inbound byte reader.
    pub reader: Box<dyn TransportReader>,
    /// Outbound byte writer.
    pub writer: Box<dyn TransportWriter>,
}

/// Factory establishing new transport connections.
pub trait TransportConnector: Send + Sync + 'static {
    /// Opens a fresh connection to `host:port`.
    fn connect(&self, host: &str, port: u16) -> io::Result<TransportSplit>;
}

/// Standard `std::net::TcpStream` connector with TCP keepalive (`socket2`).
#[derive(Debug, Clone, Copy)]
pub struct TcpTransportConnector {
    keepalive: TcpKeepaliveConfig,
}

impl Default for TcpTransportConnector {
    fn default() -> Self {
        Self::new(TcpKeepaliveConfig::default())
    }
}

impl TcpTransportConnector {
    /// Creates a [`TcpTransportConnector`] with the specified keepalive settings.
    #[must_use]
    pub const fn new(keepalive: TcpKeepaliveConfig) -> Self {
        Self { keepalive }
    }
}

impl TransportConnector for TcpTransportConnector {
    fn connect(&self, host: &str, port: u16) -> io::Result<TransportSplit> {
        let stream = TcpStream::connect((host, port))?;
        let _ = stream.set_nodelay(true);
        apply_keepalive(&stream, self.keepalive)?;

        let read_half = stream.try_clone()?;
        Ok(TransportSplit {
            reader: Box::new(TcpReader { stream: read_half }),
            writer: Box::new(TcpWriter {
                stream: Mutex::new(stream),
            }),
        })
    }
}

fn apply_keepalive(stream: &TcpStream, config: TcpKeepaliveConfig) -> io::Result<()> {
    let ka = TcpKeepalive::new()
        .with_time(config.idle)
        .with_interval(config.interval);

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "android",
        target_os = "freebsd"
    ))]
    let ka = match config.retries {
        Some(retries) => ka.with_retries(retries),
        None => ka,
    };

    SockRef::from(stream).set_tcp_keepalive(&ka)
}

struct TcpReader {
    stream: TcpStream,
}

impl TransportReader for TcpReader {
    fn read_bytes(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

struct TcpWriter {
    stream: Mutex<TcpStream>,
}

impl TransportWriter for TcpWriter {
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        let mut guard = self
            .stream
            .lock()
            .map_err(|_| io::Error::other("tcp writer mutex poisoned"))?;
        guard.write_all(bytes)?;
        guard.flush()
    }

    fn close(&self) -> io::Result<()> {
        let guard = self
            .stream
            .lock()
            .map_err(|_| io::Error::other("tcp writer mutex poisoned"))?;
        match guard.shutdown(Shutdown::Both) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotConnected => Ok(()),
            Err(err) => Err(err),
        }
    }
}
