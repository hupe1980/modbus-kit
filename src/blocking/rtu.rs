use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use super::Link;
use super::sealed::Exchange;
use super::{Engine, Error, Port, UnitScope};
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
#[derive(Debug)]
pub struct RtuClient<P> {
    port: Port<P>,
    engine: Engine,
    /// RTU over TCP: how to open the connection again after it failed.
    reopen: Option<Reopen<P>>,
}

#[derive(Debug)]
struct Reopen<P> {
    addrs: std::vec::Vec<SocketAddr>,
    open: fn(&[SocketAddr]) -> io::Result<P>,
    lost: bool,
}

impl<P: Read + Write> RtuClient<P> {
    /// A client on `port`, which runs at `baud` (for the line timing).
    pub fn new(port: P, baud: u32) -> Self {
        Self::build(port, false, Client::rtu(), Timing::for_baud(baud))
    }

    fn build(port: P, eof_is_closed: bool, client: Client, timing: Timing) -> Self {
        Self {
            port: Port { inner: port, eof_is_closed },
            engine: Engine::rtu(client, timing, TIMEOUT),
            reopen: None,
        }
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

    /// The port.
    pub const fn get_ref(&self) -> &P {
        &self.port.inner
    }

    /// The port, to reconfigure it.
    pub const fn get_mut(&mut self) -> &mut P {
        &mut self.port.inner
    }

    /// Give the port back.
    pub fn into_inner(self) -> P {
        self.port.inner
    }
}

impl RtuClient<TcpStream> {
    /// RTU frames over a TCP connection: a serial gateway in transparent mode. After an
    /// I/O error the client reconnects before its next request; a request is never sent
    /// twice.
    pub fn over_tcp(addr: impl ToSocketAddrs) -> io::Result<Self> {
        let addrs: std::vec::Vec<_> = addr.to_socket_addrs()?.collect();
        let stream = open_over_tcp(&addrs)?;
        let mut timing = Timing::for_baud(u32::MAX);
        timing.t3_5 = Duration::ZERO;
        let mut client = Self::build(stream, true, Client::rtu_over_tcp(), timing);
        client.reopen = Some(Reopen { addrs, open: open_over_tcp, lost: false });
        Ok(client)
    }

    /// Close the connection and open it again.
    pub fn reconnect(&mut self) -> io::Result<()> {
        if let Some(reopen) = &mut self.reopen {
            self.port.inner = (reopen.open)(&reopen.addrs)?;
            reopen.lost = false;
            self.engine.reset();
        }
        Ok(())
    }
}

fn open_over_tcp(addrs: &[SocketAddr]) -> io::Result<TcpStream> {
    let stream = super::tcp_open(addrs)?;
    stream.set_read_timeout(Some(Duration::from_millis(10)))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    Ok(stream)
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
    /// One exchange; over TCP, reopen a lost connection first.
    fn send<'b>(&'b mut self, unit: UnitId, request: &Request<'_>) -> Result<Option<Response<'b>>, Error> {
        if let Some(reopen) = self.reopen.as_mut().filter(|r| r.lost) {
            self.port.inner = (reopen.open)(&reopen.addrs).map_err(Error::Io)?;
            reopen.lost = false;
            self.engine.reset();
        }
        let result = self.engine.exchange(&mut self.port, unit, request);
        if let Some(reopen) = &mut self.reopen {
            reopen.lost |= result.as_ref().is_err_and(Error::loses_connection);
        }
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
