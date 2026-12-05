//! A blocking Modbus TCP server: one thread per connection over the sans-I/O [`Server`].

use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::MAX_ADU;
use crate::server::{Handler, NoReply, Served, Server};

/// Connections served at once; a further one is closed at once.
const MAX_CONNECTIONS: usize = 32;
/// A peer that does not read its replies for this long is closed.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// A Modbus TCP device or simulator on a socket, for tests, simulators and small gateways.
///
/// Each connection gets a thread; the handler is shared and locked for one request at a
/// time, so you can change its values from another thread while it serves. At most 32
/// connections are served at once; one that sends no request for 60 s
/// ([`Self::with_idle_timeout`]), or does not read its replies for 5 s, is closed.
///
/// **Modbus has no authentication**: every client that reaches the address can read and
/// write everything the handler exposes. Bind to `127.0.0.1` unless the network is yours.
///
/// ```no_run
/// use std::sync::{Arc, Mutex};
/// use modbus_kit::blocking::TcpServer;
/// use modbus_kit::server::Memory;
///
/// let device = Arc::new(Mutex::new(Memory::<0, 0, 100, 0>::new()));
/// device.lock().unwrap().holding_registers_mut()[0] = 230;
/// TcpServer::bind("127.0.0.1:5020")?.serve(&device)?; // runs until the listener fails
/// # Ok::<(), std::io::Error>(())
/// ```
#[derive(Debug)]
pub struct TcpServer {
    listener: TcpListener,
    server: Server,
    idle: Duration,
}

impl TcpServer {
    /// Listen on `addr` (port 0 picks a free one) with [`Server::tcp`], answering every unit.
    pub fn bind(addr: impl ToSocketAddrs) -> io::Result<Self> {
        Ok(Self { listener: TcpListener::bind(addr)?, server: Server::tcp(), idle: Duration::from_secs(60) })
    }

    /// Close a connection that sends no request for this long (default 60 s), so silent
    /// peers cannot hold every slot. A client that polls less often reconnects;
    /// `TcpClient` does that on its own.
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

    /// Serve until the listener fails. Run it on its own thread to keep going.
    pub fn serve<H: Handler + Send + 'static>(self, handler: &Arc<Mutex<H>>) -> io::Result<()> {
        let open = Arc::new(AtomicUsize::new(0));
        loop {
            let stream = match self.listener.accept() {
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
            if open.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                open.fetch_sub(1, Ordering::AcqRel);
                continue; // dropping the stream closes it
            }
            let (server, handler, open) = (self.server.clone(), Arc::clone(handler), Arc::clone(&open));
            let idle = self.idle;
            thread::spawn(move || {
                let _ = connection(stream, server, &handler, idle);
                open.fetch_sub(1, Ordering::AcqRel);
            });
        }
    }
}

/// One connection until the peer closes it, the stream breaks or an I/O error occurs.
fn connection<H: Handler>(
    mut stream: TcpStream,
    mut server: Server,
    handler: &Mutex<H>,
    idle: Duration,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    // Short reads let RTU-over-TCP framing see the silence that ends a custom function.
    stream.set_read_timeout(Some(Duration::from_millis(20)))?;
    let (mut buf, mut have, mut out) = ([0; 2 * MAX_ADU], 0, [0; MAX_ADU]);
    let (mut quiet, mut last) = (false, Instant::now());
    loop {
        let pending = buf.get(..have).unwrap_or_default();
        let served = if pending.is_empty() {
            Served::NeedMore // nothing to look at: do not take the handler's lock
        } else {
            let mut h = handler.lock().unwrap_or_else(PoisonError::into_inner);
            if quiet {
                server.idle(pending, &mut *h, &mut out)
            } else {
                server.receive(pending, &mut *h, &mut out)
            }
        };
        quiet = false;
        let consumed = match served {
            Served::NeedMore => {
                if have == buf.len() {
                    have = 0; // a full buffer without a frame is noise
                }
                match stream.read(buf.get_mut(have..).unwrap_or_default()) {
                    Ok(0) => return Ok(()),
                    Ok(n) => have += n,
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        quiet = have > 0;
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
                // Checked after every read: a peer trickling bytes that never form a
                // request must not hold its slot.
                if last.elapsed() >= idle {
                    return Ok(());
                }
                continue;
            }
            Served::Reply { consumed, len } => {
                stream.write_all(out.get(..len).unwrap_or_default())?;
                last = Instant::now();
                consumed
            }
            Served::NoReply { consumed, why } => {
                // A request without an answer (a broadcast, another unit) is activity too;
                // bytes that never form a frame are not.
                if !matches!(why, NoReply::Noise | NoReply::Crc) {
                    last = Instant::now();
                }
                consumed
            }
            Served::Broken { .. } => return Ok(()),
        };
        let consumed = consumed.min(have);
        buf.copy_within(consumed..have, 0);
        have -= consumed;
    }
}

/// An accept error that passes once connections close or memory frees up.
fn is_transient(e: &io::Error) -> bool {
    // Too many open files (EMFILE, ENFILE), no buffer space (ENOBUFS: 55 on BSD and macOS,
    // 105 on Linux), no memory (ENOMEM), and Windows' WSAEMFILE and WSAENOBUFS. These have
    // no ErrorKind of their own.
    matches!(e.raw_os_error(), Some(12 | 23 | 24 | 55 | 105 | 10024 | 10055))
        || e.kind() == ErrorKind::OutOfMemory
}
