use core::fmt;
use std::boxed::Box;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::string::ToString;
use std::time::Duration;

use super::Link;
use super::sealed::Exchange;
use super::{Engine, Error, Port, Session, UnitScope};
use crate::client::Client;
use crate::pdu::{InvalidRequest, Problem};
use crate::rtu::Timing;
use crate::{Request, Response, UnitId};

const TIMEOUT: Duration = Duration::from_secs(1);

/// A blocking Modbus RTU client over any serial port (`Read + Write`).
///
/// The port must return from a read after a short timeout when nothing arrives (10–20 ms
/// suits most lines); the client keeps its own per-request timeout (1 s by default) and
/// the line timing: 3.5 characters of silence before each request, a turnaround after a
/// broadcast.
///
/// ```no_run
/// # fn open(path: &str, baud: u32) -> std::fs::File { unimplemented!() }
/// use modbus_kit::RtuClient;
///
/// // e.g. serialport::new("/dev/ttyUSB0", 9600).timeout(Duration::from_millis(10)).open()?
/// let port = open("/dev/ttyUSB0", 9600);
/// let mut bus = RtuClient::new(port, 9600);
/// let meter = bus.unit(1).read_input_registers(0, 2)?;
/// let pump = bus.unit(2).read_coils(0, 4)?;
/// # Ok::<(), modbus_kit::Error>(())
/// ```
///
/// For a USB adapter that may be unplugged, use [`Self::open_with`].
pub struct RtuClient<P> {
    session: Session<Port<P>>,
    engine: Engine,
    /// RTU over TCP: whether the peer has closed the connection.
    peer_closed: Option<fn(&mut Engine, &mut P) -> bool>,
}

impl<P: fmt::Debug> fmt::Debug for RtuClient<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RtuClient")
            .field("port", &self.session.stream.as_ref().map(|p| &p.inner))
            .field("reopens", &self.session.open.is_some())
            .finish_non_exhaustive()
    }
}

impl<P: Read + Write> RtuClient<P> {
    /// A client on `port`, which runs at `baud` (for the line timing).
    pub fn new(port: P, baud: u32) -> Self {
        let port = Port { inner: port, eof_is_closed: false };
        let engine = Engine::rtu(Client::rtu(), Timing::for_baud(baud), TIMEOUT);
        Self { session: Session::new(port, None, false), engine, peer_closed: None }
    }

    /// Open the port with `open`, and again before the next request after it failed: a USB
    /// adapter that was unplugged, a pseudo-terminal that went away. The failed port is
    /// closed first; a request is never sent twice.
    ///
    /// ```no_run
    /// # fn open(path: &str, baud: u32) -> std::io::Result<std::fs::File> { unimplemented!() }
    /// use modbus_kit::RtuClient;
    ///
    /// let mut bus = RtuClient::open_with(|| open("/dev/ttyUSB0", 9600), 9600)?;
    /// # Ok::<(), modbus_kit::Error>(())
    /// ```
    pub fn open_with(
        mut open: impl FnMut() -> io::Result<P> + Send + 'static,
        baud: u32,
    ) -> io::Result<Self> {
        let mut open = move || Ok(Port { inner: open()?, eof_is_closed: false });
        let port = open()?;
        let engine = Engine::rtu(Client::rtu(), Timing::for_baud(baud), TIMEOUT);
        Ok(Self { session: Session::new(port, Some(Box::new(open)), false), engine, peer_closed: None })
    }

    /// Close the port or connection and open it again. Fails with
    /// [`io::ErrorKind::NotConnected`] for a client made with [`Self::new`].
    pub fn reconnect(&mut self) -> io::Result<()> {
        self.session.close()?;
        self.ensure_open()
    }

    fn ensure_open(&mut self) -> io::Result<()> {
        let (_, fresh) = self.session.ready()?;
        if fresh {
            self.engine.reset();
        }
        Ok(())
    }

    /// The RS-485 adapter hears its own transmission: take the echo of each request off
    /// the line, and only what follows as the answer.
    ///
    /// Without this, a single write (05, 06) or mask write (22) to an absent device looks
    /// successful on such an adapter, because the reply repeats the request. A read shows
    /// it: it times out with [`Discard::Echo`](crate::client::Discard::Echo). Set on an
    /// adapter that does not echo, every request times out.
    #[must_use]
    pub fn with_local_echo(mut self) -> Self {
        self.engine.set_local_echo();
        self
    }

    /// Wait at most `timeout` for each answer. A zero timeout refuses every request
    /// before it is sent.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.engine.timeout = timeout;
        self
    }

    /// Show every byte sent and received, for debugging a device or a line:
    /// `.with_trace(|dir, bytes| eprintln!("{dir} {}", modbus_kit::hex(bytes)))`.
    #[must_use]
    pub fn with_trace(mut self, trace: super::Trace) -> Self {
        self.engine.trace = Some(trace);
        self
    }

    /// How long devices get to act on a broadcast (default 100 ms).
    #[must_use]
    pub fn with_turnaround(mut self, delay: Duration) -> Self {
        self.engine.set_turnaround(delay);
        self
    }

    /// The requests of the device at serial `address` (1–247). Address 0 is refused with
    /// [`Problem::BroadcastUnit`]: use [`Self::broadcast`].
    pub fn unit(&mut self, address: impl Into<UnitId>) -> UnitScope<'_, Self> {
        UnitScope::new(self, address.into())
    }

    /// Writes to every device on the line (address 0); nothing is answered.
    pub fn broadcast(&mut self) -> Broadcast<'_, P> {
        Broadcast { client: self }
    }

    /// The port; `None` after it was lost, until the next request opens it again.
    pub fn get_ref(&self) -> Option<&P> {
        self.session.stream.as_ref().map(|p| &p.inner)
    }

    /// The port, to reconfigure it; `None` after it was lost.
    pub fn get_mut(&mut self) -> Option<&mut P> {
        self.session.stream.as_mut().map(|p| &mut p.inner)
    }

    /// Give the port back, if it is open.
    pub fn into_inner(self) -> Option<P> {
        self.session.stream.map(|p| p.inner)
    }
}

impl RtuClient<TcpStream> {
    /// RTU frames over a TCP connection: a serial gateway in transparent mode. It
    /// reconnects like a [`TcpClient`](super::TcpClient#reconnecting): after an error,
    /// after the gateway closed the connection, and after three timeouts in a row without
    /// a byte. A request is never sent twice.
    #[allow(clippy::needless_pass_by_value)] // an address reads best by value
    pub fn over_tcp(addr: impl ToSocketAddrs + ToString) -> io::Result<Self> {
        let addr = addr.to_string();
        let open = move || {
            let stream = super::tcp_open(&addr)?;
            stream.set_read_timeout(Some(Duration::from_millis(10)))?;
            stream.set_write_timeout(Some(TIMEOUT))?;
            Ok(Port { inner: stream, eof_is_closed: true })
        };
        let port = open()?;
        let mut timing = Timing::for_baud(u32::MAX);
        timing.t3_5 = Duration::ZERO;
        Ok(Self {
            session: Session::new(port, Some(Box::new(open)), true),
            engine: Engine::rtu(Client::rtu_over_tcp(), timing, TIMEOUT),
            peer_closed: Some(Engine::peer_closed),
        })
    }
}

impl<P: Read + Write> Link for RtuClient<P> {}

impl<P: Read + Write> Exchange for RtuClient<P> {
    fn exchange<'b>(
        &'b mut self,
        unit: UnitId,
        request: &Request<'_>,
    ) -> Result<Option<Response<'b>>, Error> {
        if unit.is_broadcast() {
            return Err(Error::Invalid(InvalidRequest::new(request.function(), Problem::BroadcastUnit)));
        }
        self.send(unit, request)
    }
}

impl<P: Read + Write> RtuClient<P> {
    /// One exchange, on a port that is open.
    fn send<'b>(&'b mut self, unit: UnitId, request: &Request<'_>) -> Result<Option<Response<'b>>, Error> {
        if let (Some(peer_closed), Some(port)) = (self.peer_closed, &mut self.session.stream) {
            if peer_closed(&mut self.engine, &mut port.inner) {
                self.session.stream = None;
            }
        }
        self.ensure_open()?;
        let (port, _) = self.session.ready()?;
        let result = self.engine.exchange(port, unit, request);
        self.session.observe(&result);
        result
    }
}

/// Writes to every device on a serial line. Only writes that read nothing can be
/// broadcast, so only those are here; each returns once the frame is sent and the
/// turnaround has passed.
#[derive(Debug)]
pub struct Broadcast<'c, P: Read + Write> {
    client: &'c mut RtuClient<P>,
}

impl<P: Read + Write> Broadcast<'_, P> {
    fn send(&mut self, request: &Request<'_>) -> Result<(), Error> {
        self.client.send(UnitId::BROADCAST, request).map(|_| ())
    }

    /// 05: switch one coil on or off everywhere.
    pub fn write_single_coil(&mut self, address: u16, value: bool) -> Result<(), Error> {
        self.send(&Request::write_single_coil(address, value))
    }

    /// 06: write one holding register everywhere.
    pub fn write_single_register(&mut self, address: u16, value: u16) -> Result<(), Error> {
        self.send(&Request::write_single_register(address, value))
    }

    /// 15: write coils everywhere.
    pub fn write_multiple_coils(&mut self, address: u16, values: &[bool]) -> Result<(), Error> {
        self.send(&Request::write_multiple_coils(address, values)?)
    }

    /// 16: write holding registers everywhere.
    pub fn write_multiple_registers(&mut self, address: u16, values: &[u16]) -> Result<(), Error> {
        self.send(&Request::write_multiple_registers(address, values)?)
    }

    /// 22: mask one holding register everywhere.
    pub fn mask_write_register(&mut self, address: u16, and_mask: u16, or_mask: u16) -> Result<(), Error> {
        self.send(&Request::mask_write_register(address, and_mask, or_mask))
    }
}
