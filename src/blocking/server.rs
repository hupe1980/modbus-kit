//! Blocking servers over the sans-I/O [`Server`]: one thread per TCP connection, or one
//! serial port on the caller's thread.

use core::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::{Port, Recv, Transport};
use crate::rtu::Timing;
use crate::server::{Gate, Handler, NoReply, Served, Server};
use crate::{MAX_ADU, Request, UnitId};

/// Connections served at once by default; a further one is closed at once.
const MAX_CONNECTIONS: usize = 32;
/// The silence after which buffered bytes are all there is: longer than the gaps a USB
/// adapter or a network puts inside a frame.
const GAP: Duration = Duration::from_millis(20);
/// A peer that does not read its replies for this long is closed.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// A Modbus TCP device or simulator on a socket, for tests, simulators and small gateways.
///
/// Each connection gets a thread; the handler is shared and locked for one request at a
/// time, so you can change its values from another thread while it serves. At most 32
/// connections ([`Self::with_max_connections`]) are served at once; one that sends no request for 60 s
/// ([`Self::with_idle_timeout`]), or does not read its replies for 5 s, is closed.
///
/// **Modbus has no authentication**: every client that reaches the address can read and
/// write everything the handler exposes. Bind to `127.0.0.1` unless the network is yours,
/// or serve over TLS with client certificates ([`Self::serve_with`]).
///
/// ```no_run
/// use std::sync::{Arc, Mutex};
/// use modbus_kit::blocking::TcpServer;
/// use modbus_kit::server::Memory;
///
/// let device = Arc::new(Mutex::new(Memory::<0, 0, 100, 0>::new()));
/// device.lock().unwrap().holding_registers_mut()[0] = 230;
/// TcpServer::bind("127.0.0.1:5020")?.serve(&device)?; // runs until stopped
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug)]
pub struct TcpServer {
    listener: TcpListener,
    server: Server,
    idle: Duration,
    max_connections: usize,
    stop: StopHandle,
}

/// Stops a server from another thread: [`TcpServer::stop_handle`],
/// [`RtuServer::stop_handle`].
///
/// ```
/// use std::sync::{Arc, Mutex};
/// use modbus_kit::{TcpServer, server::Memory};
///
/// let server = TcpServer::bind("127.0.0.1:0")?;
/// let stop = server.stop_handle();
/// let device = Arc::new(Mutex::new(Memory::<0, 0, 10, 0>::new()));
/// let serving = std::thread::spawn(move || server.serve(&device));
/// stop.stop();
/// serving.join().unwrap()?; // `serve` returned Ok(()): the port is free
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Clone)]
pub struct StopHandle {
    stopped: Arc<AtomicBool>,
    /// The address that wakes a blocked `accept`.
    wake: Option<SocketAddr>,
}

impl fmt::Debug for StopHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StopHandle").field("stopped", &self.is_stopped()).finish_non_exhaustive()
    }
}

impl StopHandle {
    fn new(wake: Option<SocketAddr>) -> Self {
        Self { stopped: Arc::new(AtomicBool::new(false)), wake }
    }

    /// Stop the server: `serve` returns `Ok(())`, and open connections are closed as soon
    /// as the request they are handling is answered (within about 20 ms).
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(addr) = self.wake {
            let _ = TcpStream::connect_timeout(&addr, Duration::from_secs(1));
        }
    }

    /// Whether [`Self::stop`] was called.
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

/// Counts one open connection for as long as it exists, however its thread ends.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(open: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let slot = Self(Arc::clone(open));
        (open.fetch_add(1, Ordering::AcqRel) < max).then_some(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl TcpServer {
    /// Listen on `addr` (port 0 picks a free one) with [`Server::tcp`], answering every unit.
    pub fn bind(addr: impl ToSocketAddrs) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let mut wake = listener.local_addr()?;
        if wake.ip().is_unspecified() {
            wake.set_ip(if wake.is_ipv4() { Ipv4Addr::LOCALHOST.into() } else { Ipv6Addr::LOCALHOST.into() });
        }
        Ok(Self {
            listener,
            server: Server::tcp(),
            idle: Duration::from_secs(60),
            max_connections: MAX_CONNECTIONS,
            stop: StopHandle::new(Some(wake)),
        })
    }

    /// Serve at most this many connections at once (default 32); a further one is closed at
    /// once. `1` behaves like the many devices that accept a single client.
    #[must_use]
    pub fn with_max_connections(mut self, max: usize) -> Self {
        self.max_connections = max;
        self
    }

    /// Stops this server from another thread.
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }

    /// Close a connection that sends no request for this long (default 60 s), so silent
    /// peers cannot hold every slot. A client that polls less often has to reconnect;
    /// `TcpClient` does that on its own before it sends.
    #[must_use]
    pub fn with_idle_timeout(mut self, idle: Duration) -> Self {
        self.idle = idle;
        self
    }

    /// Use another protocol state: [`Server::tcp`] with [`Server::units`], or
    /// [`Server::rtu_over_tcp`] to simulate a device behind a transparent gateway.
    #[must_use]
    pub fn with_server(mut self, server: Server) -> Self {
        self.server = server;
        self
    }

    /// The address it listens on, e.g. after binding port 0.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Serve until stopped ([`Self::stop_handle`]) or the listener fails. Run it on its own
    /// thread to keep going.
    pub fn serve<H: Handler + Send + 'static>(self, handler: &Arc<Mutex<H>>) -> io::Result<()> {
        self.serve_with(handler, Ok, |_, _, _| true)
    }

    /// Serve each connection through the stream `wrap` makes of it, and each request that
    /// `allow` admits: Modbus/TCP Security (TLS on port 802) with rustls' `StreamOwned` or
    /// native-tls. Every limit of [`Self::serve`] applies.
    ///
    /// `wrap` runs on the connection's thread and must not block: build the TLS stream and
    /// let the handshake run as the connection reads, under the idle timeout. An error
    /// closes the connection. Refuse peers without an acceptable client certificate in
    /// the TLS configuration (rustls' `WebPkiClientVerifier`).
    ///
    /// `allow` sees every request before it runs, with the stream it came on: read the role
    /// from the peer's certificate and decide by unit, function and address. `false`
    /// answers exception 01 and nothing is executed, as Modbus/TCP Security requires.
    /// Whoever may do everything gets `|_, _, _| true`. It runs while the handler is
    /// locked, so it should be quick. A decision that does not depend on the peer belongs
    /// in [`Handler::authorize`].
    ///
    /// ```no_run
    /// # struct Tls(std::net::TcpStream);
    /// # impl std::io::Read for Tls { fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> { self.0.read(b) } }
    /// # impl std::io::Write for Tls {
    /// #     fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { self.0.write(b) }
    /// #     fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    /// # }
    /// # fn tls(tcp: std::net::TcpStream) -> std::io::Result<Tls> { Ok(Tls(tcp)) }
    /// # fn role(_: &Tls) -> Option<String> { None }
    /// use std::sync::{Arc, Mutex};
    /// use modbus_kit::blocking::TcpServer;
    /// use modbus_kit::server::Memory;
    ///
    /// let device = Arc::new(Mutex::new(Memory::<0, 0, 100, 0>::new()));
    /// TcpServer::bind("0.0.0.0:802")?.serve_with(&device, |tcp| tls(tcp), |tls, _unit, request| {
    ///     match role(tls).as_deref() {
    ///         Some("Operator") => true,
    ///         Some("Viewer") => request.is_read_only(),
    ///         _ => false,
    ///     }
    /// })?;
    /// # Ok::<(), std::io::Error>(())
    /// ```
    pub fn serve_with<H, S, W, A>(self, handler: &Arc<Mutex<H>>, wrap: W, allow: A) -> io::Result<()>
    where
        H: Handler + Send + 'static,
        S: Read + Write,
        W: Fn(TcpStream) -> io::Result<S> + Send + Sync + 'static,
        A: Fn(&S, UnitId, &Request<'_>) -> bool + Send + Sync + 'static,
    {
        let hooks = Arc::new((wrap, allow));
        let open = Arc::new(AtomicUsize::new(0));
        loop {
            let accepted = self.listener.accept();
            if self.stop.is_stopped() {
                return Ok(());
            }
            let stream = match accepted {
                Ok((stream, _)) => stream,
                Err(e) if matches!(e.kind(), ErrorKind::ConnectionAborted | ErrorKind::Interrupted) => {
                    continue;
                }
                // Out of file descriptors and the like: wait for connections to close.
                Err(e) if is_transient(&e) => {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                Err(e) => return Err(e),
            };
            let Some(slot) = Slot::take(&open, self.max_connections) else {
                continue; // dropping the stream closes it
            };
            let (handler, hooks, stop) = (Arc::clone(handler), Arc::clone(&hooks), self.stop.clone());
            let (server, idle) = (self.server.clone(), self.idle);
            // `thread::spawn` would panic, and end the server, when the system has no
            // thread left; here the closure is dropped, and with it stream and slot.
            let _ = thread::Builder::new().spawn(move || {
                let _slot = slot;
                let (wrap, allow) = &*hooks;
                let _ = prepare(&stream).and_then(|()| wrap(stream)).and_then(|inner| {
                    let port = Port { inner, eof_is_closed: true };
                    Session { port, server, idle: Some(idle), t3_5: Duration::ZERO, stop }
                        .run(&handler, allow)
                });
            });
        }
    }
}

/// A Modbus RTU device on a serial port: the other end of [`RtuClient`](super::RtuClient).
///
/// It serves on the calling thread until stopped or the port fails, keeps 3.5 characters of
/// silence before each reply, and stays quiet for other addresses, bad checksums and
/// broadcasts. The port must return from a read after a short timeout when nothing arrives
/// (10–20 ms).
///
/// ```no_run
/// # fn open(path: &str, baud: u32) -> std::fs::File { unimplemented!() }
/// use std::sync::{Arc, Mutex};
/// use modbus_kit::blocking::RtuServer;
/// use modbus_kit::server::{Memory, Server};
///
/// let device = Arc::new(Mutex::new(Memory::<0, 0, 100, 0>::new()));
/// RtuServer::new(open("/dev/ttyUSB0", 9600), 9600, Server::rtu(17)?).serve(&device)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct RtuServer<P> {
    port: P,
    timing: Timing,
    server: Server,
    stop: StopHandle,
}

impl<P: Read + Write> RtuServer<P> {
    /// Serve `server` ([`Server::rtu`], several addresses with [`Server::units`]) on `port`,
    /// which runs at `baud`.
    pub fn new(port: P, baud: u32, server: Server) -> Self {
        Self { port, timing: Timing::for_baud(baud), server, stop: StopHandle::new(None) }
    }

    /// Stops this server from another thread, once the port's read returns.
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }

    /// Serve until stopped or the port fails.
    pub fn serve<H: Handler>(self, handler: &Mutex<H>) -> io::Result<()> {
        let port = Port { inner: self.port, eof_is_closed: false };
        let (server, stop, t3_5) = (self.server, self.stop, self.timing.t3_5);
        Session { port, server, idle: None, t3_5, stop }.run(handler, &|_, _, _| true)
    }
}

/// One TCP connection or serial line being served.
struct Session<S> {
    port: Port<S>,
    server: Server,
    /// Close after this long without a request (TCP).
    idle: Option<Duration>,
    /// The silence to keep before a reply (serial).
    t3_5: Duration,
    stop: StopHandle,
}

impl<S: Read + Write> Session<S> {
    /// Until the peer closes, the stream breaks, an I/O error occurs or the server stops.
    fn run<H: Handler>(
        mut self,
        handler: &Mutex<H>,
        allow: &impl Fn(&S, UnitId, &Request<'_>) -> bool,
    ) -> io::Result<()> {
        let (mut buf, mut have, mut out) = ([0; 2 * MAX_ADU], 0, [0; MAX_ADU]);
        let (mut quiet, mut last_request, mut last_byte) = (false, Instant::now(), Instant::now());
        let gap = GAP.max(self.t3_5);
        while !self.stop.is_stopped() {
            let pending = buf.get(..have).unwrap_or_default();
            let served = if pending.is_empty() {
                Served::NeedMore // nothing to look at: do not take the handler's lock
            } else {
                let mut handler = handler.lock().unwrap_or_else(PoisonError::into_inner);
                let stream = &self.port.inner;
                let mut gate =
                    Gate { handler: &mut *handler, allow: |u, r: &Request<'_>| allow(stream, u, r) };
                if quiet {
                    self.server.idle(pending, &mut gate, &mut out)
                } else {
                    self.server.receive(pending, &mut gate, &mut out)
                }
            };
            quiet = false;
            let consumed = match served {
                Served::NeedMore => {
                    if have == buf.len() {
                        have = 0; // a full buffer without a frame is noise
                    }
                    let free = buf.get_mut(have..).unwrap_or_default();
                    match self.port.recv(free, last_byte)? {
                        Recv::Closed => return Ok(()),
                        Recv::Bytes(n) => {
                            have += n;
                            last_byte = Instant::now();
                        }
                        Recv::Silence => quiet = have > 0 && last_byte.elapsed() >= gap,
                    }
                    // Checked after every read: a peer trickling bytes that never form a
                    // request must not hold its slot.
                    if self.idle.is_some_and(|idle| last_request.elapsed() >= idle) {
                        return Ok(());
                    }
                    continue;
                }
                Served::Reply { consumed, len } => {
                    if let Some(wait) = self.t3_5.checked_sub(last_byte.elapsed()) {
                        thread::sleep(wait);
                    }
                    self.port.inner.write_all(out.get(..len).unwrap_or_default())?;
                    self.port.inner.flush()?;
                    last_request = Instant::now();
                    consumed
                }
                Served::NoReply { consumed, why } => {
                    // A request without an answer (a broadcast, another unit) is activity
                    // too; bytes that never form a frame are not.
                    if !matches!(why, NoReply::Noise | NoReply::Crc) {
                        last_request = Instant::now();
                    }
                    consumed
                }
                Served::Broken { .. } => return Ok(()),
            };
            let consumed = consumed.min(have);
            buf.copy_within(consumed..have, 0);
            have -= consumed;
        }
        Ok(())
    }
}

/// The socket's settings, before any wrapping: they hold for a TLS stream on top too.
fn prepare(stream: &TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    // Short reads let RTU-over-TCP framing see the silence that ends a custom function,
    // and let the idle timeout bound a TLS handshake that never completes.
    stream.set_read_timeout(Some(GAP))
}

/// An accept error that passes once connections close or memory frees up.
fn is_transient(e: &io::Error) -> bool {
    // Too many open files (EMFILE, ENFILE), no buffer space (ENOBUFS: 55 on BSD and macOS,
    // 105 on Linux), no memory (ENOMEM), and Windows' WSAEMFILE and WSAENOBUFS. These have
    // no ErrorKind of their own.
    matches!(e.raw_os_error(), Some(12 | 23 | 24 | 55 | 105 | 10024 | 10055))
        || e.kind() == ErrorKind::OutOfMemory
}
