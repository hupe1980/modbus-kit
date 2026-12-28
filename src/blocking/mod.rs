//! Blocking I/O over `std`, with no dependency: [`TcpClient`] for Modbus TCP (plain or
//! over a TLS stream you build) and [`RtuClient`] for a serial port (or RTU over TCP) add
//! timeouts, reconnection and line timing to the sans-I/O [`Client`]; [`TcpServer`] and
//! [`RtuServer`] serve a [`Handler`] on a socket or a serial port.
//!
//! [`Client`]: crate::client::Client
//! [`Handler`]: crate::server::Handler
//!
//! ```no_run
//! use modbus_kit::TcpClient;
//!
//! let mut meter = TcpClient::connect("192.168.1.50:502", 1)?;
//! let regs = meter.read_holding_registers(40_000, 2)?;
//! println!("{:04x?}", &regs[..]);
//! # Ok::<(), modbus_kit::Error>(())
//! ```
//!
//! Every request method lives on [`UnitScope`]; `TcpClient` also has them directly, for its
//! default unit. On a serial bus there is no default: name the unit per call.
//!
//! ```no_run
//! # fn port() -> std::fs::File { unimplemented!() }
//! use modbus_kit::RtuClient;
//!
//! let mut bus = RtuClient::new(port(), 9600);
//! let regs = bus.unit(17).read_input_registers(0, 4)?;
//! bus.broadcast().write_single_coil(0, true)?;
//! # Ok::<(), modbus_kit::Error>(())
//! ```

mod rtu;
mod server;
mod tcp;

use core::any::Any;
use core::fmt;
use std::boxed::Box;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::thread;
use std::time::{Duration, Instant};
use std::vec::Vec;

use crate::client::{Client, Discard, Received};
use crate::fmt::Escaped;
use crate::pdu::{Coils, ReadDeviceIdCode, Registers};
use crate::rtu::Timing;
use crate::unit::ByteSet;
use crate::{Exception, InvalidRequest, MAX_ADU, ProtocolError, Request, Response, UnitId};

pub use rtu::{Broadcast, RtuClient};
pub use server::{RtuServer, StopHandle, TcpServer};
pub use tcp::TcpClient;

/// Why a blocking request failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The device answered with an exception.
    Exception(Exception),
    /// No answer within the timeout. The request is abandoned; a late answer is discarded.
    Timeout {
        /// Why bytes that did arrive meanwhile were not the answer; `None` if none came.
        /// A CRC mismatch or noise points at the baud rate, parity or wiring, not at a
        /// silent device.
        discarded: Option<Discard>,
    },
    /// The request breaks the specification; nothing was sent.
    Invalid(InvalidRequest),
    /// The answer breaks the protocol.
    Protocol(ProtocolError),
    /// The connection or port failed. A client that can open it again does so before its
    /// next request; one that cannot answers [`io::ErrorKind::NotConnected`] from then on.
    Io(io::Error),
}

impl Error {
    /// The device's exception, if that is what this is. Exceptions compare by their code,
    /// so no number is needed:
    ///
    /// ```
    /// use modbus_kit::{Error, Exception};
    ///
    /// // A SunSpec walk ends where the device has no more models: 02, not a failure.
    /// let end = Error::Exception(Exception::from(0x02));
    /// assert_eq!(end.exception(), Some(Exception::IllegalDataAddress));
    /// assert!(!matches!(end.exception(), Some(Exception::ServerDeviceFailure)));
    /// ```
    pub const fn exception(&self) -> Option<Exception> {
        match self {
            Self::Exception(e) => Some(*e),
            _ => None,
        }
    }

    /// Whether asking again may succeed: a timeout, or a busy or gateway exception. Nothing
    /// is retried for you. After a timeout or exception 0B a *write* may have been carried
    /// out all the same: repeat only what [`Request::is_read_only`], or a write that may
    /// run twice.
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Exception(e) => e.is_retryable(),
            Self::Timeout { .. } => true,
            _ => false,
        }
    }

    /// Whether the connection is lost and has to be opened again.
    const fn loses_connection(&self) -> bool {
        matches!(self, Self::Io(_) | Self::Protocol(ProtocolError::BrokenStream { .. }))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exception(e) => write!(f, "device answered {e}"),
            Self::Timeout { discarded: None } => f.write_str("no answer within the timeout"),
            Self::Timeout { discarded: Some(why) } => {
                write!(f, "no answer within the timeout; bytes received were discarded: {why}")
            }
            Self::Invalid(e) => e.fmt(f),
            Self::Protocol(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Exception(e) => Some(e),
            Self::Invalid(e) => Some(e),
            Self::Protocol(e) => Some(e),
            Self::Io(e) => Some(e),
            Self::Timeout { .. } => None,
        }
    }
}

impl From<Exception> for Error {
    fn from(e: Exception) -> Self {
        Self::Exception(e)
    }
}

impl From<InvalidRequest> for Error {
    fn from(e: InvalidRequest) -> Self {
        Self::Invalid(e)
    }
}

impl From<ProtocolError> for Error {
    fn from(e: ProtocolError) -> Self {
        Self::Protocol(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// A device's identification objects, gathered over as many replies as it needed.
///
/// ```no_run
/// # let mut client = modbus_kit::TcpClient::connect("192.0.2.1:502", 1)?;
/// use modbus_kit::pdu::ReadDeviceIdCode;
///
/// let info = client.read_device_identification(ReadDeviceIdCode::Basic)?;
/// println!("{info}"); // e.g. "ACME PV-1 1.0", device text escaped
/// # Ok::<(), modbus_kit::Error>(())
/// ```
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct DeviceInfo {
    conformity: u8,
    objects: Vec<(u8, Vec<u8>)>,
}

impl DeviceInfo {
    /// The conformity level the device reported.
    pub const fn conformity(&self) -> u8 {
        self.conformity
    }

    /// The raw value of object `id`.
    pub fn get(&self, id: u8) -> Option<&[u8]> {
        self.objects.iter().find(|(i, _)| *i == id).map(|(_, v)| v.as_slice())
    }

    /// Object 0, escaped for display.
    pub fn vendor_name(&self) -> Option<Escaped<'_>> {
        self.get(0).map(Escaped)
    }

    /// Object 1, escaped for display.
    pub fn product_code(&self) -> Option<Escaped<'_>> {
        self.get(1).map(Escaped)
    }

    /// Object 2, escaped for display.
    pub fn revision(&self) -> Option<Escaped<'_>> {
        self.get(2).map(Escaped)
    }

    /// Every object, in the order received.
    pub fn objects(&self) -> impl Iterator<Item = (u8, &[u8])> {
        self.objects.iter().map(|(id, v)| (*id, v.as_slice()))
    }
}

impl fmt::Display for DeviceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (_, value)) in self.objects.iter().filter(|(id, _)| *id <= 2).enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            Escaped(value).fmt(f)?;
        }
        Ok(())
    }
}

pub(crate) mod sealed {
    use super::{Error, Request, Response, UnitId};

    /// The exchange behind [`Link`](super::Link); unreachable from other crates.
    pub trait Exchange {
        /// Send `request` to `unit` and wait for the answer; `None` after a broadcast.
        fn exchange<'b>(
            &'b mut self,
            unit: UnitId,
            request: &Request<'_>,
        ) -> Result<Option<Response<'b>>, Error>;
    }
}

use sealed::Exchange;

/// A modbus-kit client: [`TcpClient`] or [`RtuClient`]. Name it in a bound to write one
/// impl for every client's [`UnitScope`]; it cannot be implemented outside this crate.
///
/// ```
/// use modbus_kit::blocking::{Error, Link, UnitScope};
///
/// trait Holding {
///     fn holding(&mut self, address: u16, count: u16) -> Result<Vec<u16>, Error>;
/// }
///
/// impl<L: Link> Holding for UnitScope<'_, L> {
///     fn holding(&mut self, address: u16, count: u16) -> Result<Vec<u16>, Error> {
///         Ok(self.read_holding_registers(address, count)?.to_vec())
///     }
/// }
/// ```
///
/// ```compile_fail
/// struct Mine;
/// impl modbus_kit::blocking::Link for Mine {} // sealed: does not compile
/// ```
pub trait Link: Exchange {}

/// The requests of one unit, borrowed from a client: `client.unit(17).read_coils(0, 8)`.
#[derive(Debug)]
pub struct UnitScope<'c, L: Link> {
    link: &'c mut L,
    unit: UnitId,
}

/// A reply where the request's shape guarantees one: reaching this is a bug.
fn mismatch(request: &Request<'_>) -> Error {
    let f = request.function().0;
    Error::Protocol(ProtocolError::Function { expected: f, actual: f })
}

impl<'c, L: Link> UnitScope<'c, L> {
    pub(crate) fn new(link: &'c mut L, unit: UnitId) -> Self {
        Self { link, unit }
    }

    /// The unit this scope talks to.
    pub const fn unit_id(&self) -> UnitId {
        self.unit
    }

    /// Send any request, a custom function included, and get the raw response, which
    /// borrows the client until its next request. The exception of a refusing device is
    /// [`Error::Exception`].
    ///
    /// ```no_run
    /// # let mut client = modbus_kit::TcpClient::connect("192.0.2.1:502", 1)?;
    /// use modbus_kit::{Request, Response};
    ///
    /// let request = Request::custom(0x41, &[0x01])?;
    /// if let Response::Custom { data, .. } = client.unit(3).call(&request)? {
    ///     println!("{data:02x?}");
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn call(self, request: &Request<'_>) -> Result<Response<'c>, Error> {
        self.link.exchange(self.unit, request)?.ok_or_else(|| mismatch(request))
    }

    fn reply(&mut self, request: &Request<'_>) -> Result<Response<'_>, Error> {
        self.link.exchange(self.unit, request)?.ok_or_else(|| mismatch(request))
    }

    fn write(&mut self, request: &Request<'_>) -> Result<(), Error> {
        self.link.exchange(self.unit, request).map(|_| ())
    }

    /// 01: read `count` coils from `address`.
    pub fn read_coils(&mut self, address: u16, count: u16) -> Result<Coils, Error> {
        let request = Request::read_coils(address, count)?;
        let bits = self.reply(&request)?.bits().ok_or_else(|| mismatch(&request))?;
        Coils::try_from(bits).map_err(|_| mismatch(&request))
    }

    /// 02: read `count` discrete inputs from `address`.
    pub fn read_discrete_inputs(&mut self, address: u16, count: u16) -> Result<Coils, Error> {
        let request = Request::read_discrete_inputs(address, count)?;
        let bits = self.reply(&request)?.bits().ok_or_else(|| mismatch(&request))?;
        Coils::try_from(bits).map_err(|_| mismatch(&request))
    }

    /// 03: read `count` holding registers from `address`.
    pub fn read_holding_registers(&mut self, address: u16, count: u16) -> Result<Registers, Error> {
        let request = Request::read_holding_registers(address, count)?;
        self.registers(&request)
    }

    /// 04: read `count` input registers from `address`.
    pub fn read_input_registers(&mut self, address: u16, count: u16) -> Result<Registers, Error> {
        let request = Request::read_input_registers(address, count)?;
        self.registers(&request)
    }

    fn registers(&mut self, request: &Request<'_>) -> Result<Registers, Error> {
        let words = self.reply(request)?.registers().ok_or_else(|| mismatch(request))?;
        Registers::try_from(words).map_err(|_| mismatch(request))
    }

    /// 05: switch one coil on or off.
    pub fn write_single_coil(&mut self, address: u16, value: bool) -> Result<(), Error> {
        self.write(&Request::write_single_coil(address, value))
    }

    /// 06: write one holding register.
    pub fn write_single_register(&mut self, address: u16, value: u16) -> Result<(), Error> {
        self.write(&Request::write_single_register(address, value))
    }

    /// 15: write coils from `address` on.
    pub fn write_multiple_coils(&mut self, address: u16, values: &[bool]) -> Result<(), Error> {
        self.write(&Request::write_multiple_coils(address, values)?)
    }

    /// 16: write holding registers from `address` on.
    pub fn write_multiple_registers(&mut self, address: u16, values: &[u16]) -> Result<(), Error> {
        self.write(&Request::write_multiple_registers(address, values)?)
    }

    /// 22: set one holding register to `(current & and_mask) | (or_mask & !and_mask)`.
    pub fn mask_write_register(&mut self, address: u16, and_mask: u16, or_mask: u16) -> Result<(), Error> {
        self.write(&Request::mask_write_register(address, and_mask, or_mask))
    }

    /// 23: write `values` from `write_address` on, then read `read_count` registers from
    /// `read_address`, in one exchange.
    pub fn read_write_multiple_registers(
        &mut self,
        read_address: u16,
        read_count: u16,
        write_address: u16,
        values: &[u16],
    ) -> Result<Registers, Error> {
        let request =
            Request::read_write_multiple_registers(read_address, read_count, write_address, values)?;
        self.registers(&request)
    }

    /// 43/14: read the device identification objects of `code`, following "more follows"
    /// until the device has sent them all. [`ReadDeviceIdCode::Individual`] reads object 0
    /// alone.
    pub fn read_device_identification(&mut self, code: ReadDeviceIdCode) -> Result<DeviceInfo, Error> {
        let mut info = DeviceInfo::default();
        let mut asked = ByteSet::EMPTY;
        let mut object = 0u8;
        loop {
            if !asked.insert(object) {
                return Err(Error::Protocol(ProtocolError::DeviceIdentification));
            }
            let request = Request::read_device_identification(code, object);
            let Response::ReadDeviceIdentification(reply) = self.reply(&request)? else {
                return Err(mismatch(&request));
            };
            info.conformity = reply.conformity;
            for o in reply.objects() {
                if info.get(o.id).is_none() {
                    info.objects.push((o.id, o.value.to_vec()));
                }
            }
            if !reply.more_follows || code == ReadDeviceIdCode::Individual {
                return Ok(info);
            }
            object = reply.next_object;
        }
    }

    /// 43/14 individual access: the value of one object.
    pub fn read_device_object(&mut self, id: u8) -> Result<Vec<u8>, Error> {
        let request = Request::read_device_identification(ReadDeviceIdCode::Individual, id);
        let Response::ReadDeviceIdentification(reply) = self.reply(&request)? else {
            return Err(mismatch(&request));
        };
        reply.get(id).map(<[u8]>::to_vec).ok_or(Error::Protocol(ProtocolError::DeviceIdentification))
    }
}

/// Which way traced bytes went: see `with_trace` on [`TcpClient`] and [`RtuClient`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Direction {
    /// A request frame, as written.
    Sent,
    /// Bytes as read, before framing: noise and late replies included.
    Received,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sent => "tx",
            Self::Received => "rx",
        })
    }
}

/// A function that sees every byte sent and received; a closure that captures nothing.
pub type Trace = fn(Direction, &[u8]);

/// What one read from the connection or port gave.
pub(crate) enum Recv {
    Bytes(usize),
    Silence,
    Closed,
}

/// The I/O under an [`Engine`].
pub(crate) trait Transport {
    fn send(&mut self, frame: &[u8], deadline: Instant) -> io::Result<()>;
    fn recv(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<Recv>;
}

/// A Modbus TCP stream. A plain `TcpStream` gets the exact time left before each read;
/// any other stream (TLS) must time out its reads, which count as silence.
pub(crate) struct Mbap<'s, S>(pub(crate) &'s mut S);

/// The plain socket inside `stream`, if that is what it is.
pub(crate) fn as_tcp<S: Any>(stream: &mut S) -> Option<&mut TcpStream> {
    (stream as &mut dyn Any).downcast_mut::<TcpStream>()
}

impl<S: Read + Write + Any> Transport for Mbap<'_, S> {
    fn send(&mut self, frame: &[u8], deadline: Instant) -> io::Result<()> {
        // A write that fails wrote nothing (`io::Write`), so a write that timed out (a TLS
        // handshake still waiting for the peer) is tried again until the deadline.
        let mut rest = frame;
        while !rest.is_empty() {
            match self.0.write(rest) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => rest = rest.get(n..).unwrap_or_default(),
                Err(e) if silent(&e) && Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
                Err(e) => return Err(e),
            }
        }
        loop {
            match self.0.flush() {
                Err(e) if silent(&e) && Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
                other => return other,
            }
        }
    }

    fn recv(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<Recv> {
        let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
            return Ok(Recv::Silence);
        };
        let started = Instant::now();
        if let Some(tcp) = as_tcp(self.0) {
            tcp.set_read_timeout(Some(left))?;
        }
        match self.0.read(buf) {
            Ok(0) => Ok(Recv::Closed),
            Ok(n) => Ok(Recv::Bytes(n)),
            Err(e) if silent(&e) => {
                // A non-blocking stream returns at once; do not spin on it.
                if started.elapsed() < Duration::from_micros(200) {
                    thread::sleep(Duration::from_millis(1));
                }
                Ok(Recv::Silence)
            }
            Err(e) => Err(e),
        }
    }
}

/// A serial port, or a stream carrying RTU frames: reads return after the port's own
/// timeout, which counts as silence.
#[derive(Debug)]
pub(crate) struct Port<P> {
    pub(crate) inner: P,
    /// A read of 0 bytes means the peer closed (a TCP stream), not silence (a serial port).
    pub(crate) eof_is_closed: bool,
}

impl<P: Read + Write> Transport for Port<P> {
    fn send(&mut self, frame: &[u8], _deadline: Instant) -> io::Result<()> {
        self.inner.write_all(frame)?;
        self.inner.flush()
    }

    fn recv(&mut self, buf: &mut [u8], _deadline: Instant) -> io::Result<Recv> {
        let started = Instant::now();
        let got = match self.inner.read(buf) {
            Ok(0) if self.eof_is_closed => return Ok(Recv::Closed),
            Ok(0) => Recv::Silence,
            Ok(n) => return Ok(Recv::Bytes(n)),
            Err(e) if silent(&e) => Recv::Silence,
            Err(e) => return Err(e),
        };
        // A port that returns at once when nothing is there would spin.
        if started.elapsed() < Duration::from_micros(200) {
            thread::sleep(Duration::from_micros(500));
        }
        Ok(got)
    }
}

/// Resolve `addr` and connect to the first address that answers within 3 s, Nagle off.
pub(crate) fn tcp_open(addr: &str) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::InvalidInput, "no address to connect to");
    for addr in addr.to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn silent(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

/// Opens the stream or port again after it was lost.
type Opener<S> = Box<dyn FnMut() -> io::Result<S> + Send>;

/// Timeouts in a row without a single byte after which a TCP path counts as dead (a NAT
/// entry expired, a device gone without a word): the operating system itself keeps such a
/// connection for many minutes.
const SILENT_LIMIT: u8 = 3;

/// A client's stream over its lifetime: open, or closed until the next request.
pub(crate) struct Session<S> {
    /// `None` while closed. A lost stream is dropped at once: many devices accept one
    /// connection, and a serial port is held exclusively, so the old one has to be gone
    /// before the next is opened.
    stream: Option<S>,
    open: Option<Opener<S>>,
    /// Whether silence can mean a dead path: true for TCP, false on a serial port, where
    /// it means an absent device (and opening the port may reset the others).
    silence_counts: bool,
    silent: u8,
}

impl<S> Session<S> {
    pub(crate) fn new(stream: S, open: Option<Opener<S>>, silence_counts: bool) -> Self {
        Self { stream: Some(stream), open, silence_counts, silent: 0 }
    }

    /// The stream, opened again if it was lost; whether it is a new one.
    fn ready(&mut self) -> io::Result<(&mut S, bool)> {
        let mut fresh = false;
        if self.stream.is_none() {
            let Some(open) = self.open.as_mut() else {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "connection lost; a client made from a stream or port cannot reopen it",
                ));
            };
            self.stream = Some(open()?);
            self.silent = 0;
            fresh = true;
        }
        self.stream.as_mut().map(|s| (s, fresh)).ok_or_else(|| io::ErrorKind::NotConnected.into())
    }

    /// Close, if it can be opened again.
    fn close(&mut self) -> io::Result<()> {
        if self.open.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "a client made from a stream or port cannot reopen it",
            ));
        }
        self.stream = None;
        Ok(())
    }

    /// Learn from an exchange whether the stream is still good.
    fn observe(&mut self, result: &Result<Option<Response<'_>>, Error>) {
        match result {
            Err(e) if e.loses_connection() => {
                // A serial port handed over stays in use: an error may pass.
                if self.open.is_some() || self.silence_counts {
                    self.stream = None;
                }
            }
            Err(Error::Timeout { discarded: None }) if self.silence_counts && self.open.is_some() => {
                self.silent += 1;
                if self.silent >= SILENT_LIMIT {
                    self.stream = None;
                }
            }
            Err(Error::Invalid(_)) | Ok(None) => {} // nothing learnt: not sent, or a broadcast
            _ => self.silent = 0,
        }
    }
}

/// Serial line state.
#[derive(Debug)]
struct Line {
    timing: Timing,
    /// The silence after which buffered bytes are all there is. At least 20 ms: USB serial
    /// adapters deliver in bursts with gaps far longer than 3.5 characters.
    gap: Duration,
    last_rx: Option<Instant>,
    quiet_until: Option<Instant>,
    /// Bytes from a failed exchange may still arrive; drain them before sending.
    dirty: bool,
}

const BUF: usize = 2 * MAX_ADU;

/// Notices when the first bytes to arrive are the request itself, so that a timeout can
/// say the adapter echoes.
struct EchoWatch<'f> {
    sent: &'f [u8],
    seen: usize,
}

impl EchoWatch<'_> {
    fn watch(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.complete() {
                return;
            }
            // Something else came first: start over, as after a stray byte.
            let at = if self.sent.get(self.seen) == Some(&b) { self.seen + 1 } else { 0 };
            self.seen = if at == 0 && self.sent.first() == Some(&b) { 1 } else { at };
        }
    }

    fn complete(&self) -> bool {
        self.seen == self.sent.len()
    }
}

/// The exchange loop shared by the blocking clients.
#[derive(Debug)]
pub(crate) struct Engine {
    client: Client,
    buf: [u8; BUF],
    have: usize,
    pending: usize,
    pub(crate) timeout: Duration,
    pub(crate) trace: Option<Trace>,
    line: Option<Line>,
}

impl Engine {
    pub(crate) const fn tcp(timeout: Duration) -> Self {
        Self { client: Client::tcp(), buf: [0; BUF], have: 0, pending: 0, timeout, trace: None, line: None }
    }

    pub(crate) fn rtu(client: Client, timing: Timing, timeout: Duration) -> Self {
        let gap = timing.t3_5.max(Duration::from_millis(20));
        let line = Line { timing, gap, last_rx: None, quiet_until: None, dirty: true };
        Self { client, buf: [0; BUF], have: 0, pending: 0, timeout, trace: None, line: Some(line) }
    }

    pub(crate) fn set_local_echo(&mut self) {
        self.client = self.client.clone().with_local_echo();
    }

    /// Whether the peer has closed `tcp`, seen without waiting. Bytes found on the way are
    /// answers nobody waits for any more; they are matched (and dropped) as usual.
    pub(crate) fn peer_closed(&mut self, tcp: &mut TcpStream) -> bool {
        self.consume(self.pending);
        self.pending = 0;
        if tcp.set_nonblocking(true).is_err() {
            return true;
        }
        let mut closed = false;
        for _ in 0..16 {
            if self.have == BUF {
                self.have = 0;
            }
            match tcp.read(self.buf.get_mut(self.have..).unwrap_or_default()) {
                Ok(0) => closed = true,
                Ok(n) => {
                    self.received(n);
                    while let Received::Discarded { consumed, .. } =
                        self.client.receive(self.buf.get(..self.have).unwrap_or_default())
                    {
                        self.consume(consumed);
                    }
                    continue;
                }
                Err(e) => closed = !silent(&e),
            }
            break;
        }
        closed || tcp.set_nonblocking(false).is_err()
    }

    /// `n` bytes were read behind those already buffered.
    fn received(&mut self, n: usize) {
        if let Some(trace) = self.trace {
            trace(Direction::Received, self.buf.get(self.have..self.have + n).unwrap_or_default());
        }
        self.have += n;
        if let Some(line) = &mut self.line {
            line.last_rx = Some(Instant::now());
        }
    }

    pub(crate) fn set_turnaround(&mut self, turnaround: Duration) {
        if let Some(line) = &mut self.line {
            line.timing.turnaround = turnaround;
        }
    }

    /// Forget everything buffered and outstanding (a new connection).
    pub(crate) fn reset(&mut self) {
        self.client.abandon();
        self.have = 0;
        self.pending = 0;
    }

    fn consume(&mut self, n: usize) {
        let n = n.min(self.have);
        self.buf.copy_within(n..self.have, 0);
        self.have -= n;
    }

    fn fail(&mut self) {
        self.client.abandon();
        if let Some(line) = &mut self.line {
            line.dirty = true;
        }
    }

    /// Serial: wait out the turnaround after a broadcast, drain a failed exchange's late
    /// bytes, and keep 3.5 characters of silence before sending.
    fn settle<T: Transport>(&mut self, io: &mut T) -> Result<(), Error> {
        let (timeout, trace) = (self.timeout, self.trace);
        let Some(line) = &mut self.line else { return Ok(()) };
        self.have = 0;
        if let Some(until) = line.quiet_until.take() {
            if let Some(wait) = until.checked_duration_since(Instant::now()) {
                thread::sleep(wait);
            }
        }
        if line.dirty {
            let cap = Instant::now() + timeout;
            let mut scratch = [0; 64];
            loop {
                match io.recv(&mut scratch, cap)? {
                    Recv::Bytes(n) => {
                        line.last_rx = Some(Instant::now());
                        if let Some(trace) = trace {
                            trace(Direction::Received, scratch.get(..n).unwrap_or_default());
                        }
                    }
                    Recv::Closed => return Err(Error::Io(io::ErrorKind::UnexpectedEof.into())),
                    Recv::Silence if line.last_rx.is_none_or(|t| t.elapsed() >= line.gap) => break,
                    Recv::Silence => {}
                }
                if Instant::now() >= cap {
                    break;
                }
            }
            line.dirty = false;
        } else if let Some(since) = line.last_rx.map(|t| t.elapsed()) {
            if let Some(wait) = line.timing.t3_5.checked_sub(since) {
                thread::sleep(wait);
            }
        }
        Ok(())
    }

    /// Read what the line delivers next; returns whether it has been quiet long enough
    /// that the buffered bytes are all there is (RTU).
    fn read_more<T: Transport>(&mut self, io: &mut T, deadline: Instant) -> Result<bool, Error> {
        let free = self.buf.get_mut(self.have..).unwrap_or_default();
        match io.recv(free, deadline) {
            Ok(Recv::Bytes(n)) => {
                self.received(n);
                Ok(false)
            }
            Ok(Recv::Silence) => Ok(self
                .line
                .as_ref()
                .is_some_and(|line| self.have > 0 && line.last_rx.is_some_and(|t| t.elapsed() >= line.gap))),
            Ok(Recv::Closed) => {
                self.fail();
                Err(Error::Io(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed")))
            }
            Err(e) => {
                self.fail();
                Err(Error::Io(e))
            }
        }
    }

    /// One request, one answer. The answer borrows the receive buffer until the next call.
    pub(crate) fn exchange<'b, T: Transport>(
        &'b mut self,
        io: &mut T,
        unit: UnitId,
        request: &Request<'_>,
    ) -> Result<Option<Response<'b>>, Error> {
        if self.timeout.is_zero() {
            // Refused before sending: the request would run on the device and then fail.
            return Err(Error::Io(io::Error::new(io::ErrorKind::InvalidInput, "the timeout is zero")));
        }
        self.consume(self.pending);
        self.pending = 0;
        self.settle(io)?;
        let mut frame = [0; MAX_ADU];
        let n = self.client.send(unit, request, &mut frame).map_err(|e| match e {
            crate::client::SendError::Invalid(e) => Error::Invalid(e),
            other => Error::Io(io::Error::other(other)),
        })?;
        let frame = frame.get(..n).unwrap_or_default();
        if let Some(trace) = self.trace {
            trace(Direction::Sent, frame);
        }
        if let Err(e) = io.send(frame, Instant::now() + self.timeout) {
            self.fail();
            return Err(Error::Io(e));
        }
        if !self.client.is_waiting() {
            if let Some(line) = &mut self.line {
                line.quiet_until = Some(Instant::now() + line.timing.turnaround);
                line.dirty = true; // an adapter that echoes delivers the broadcast itself
            }
            return Ok(None);
        }
        let deadline = Instant::now() + self.timeout;
        let mut quiet = false;
        let mut discarded = None;
        let mut echo = EchoWatch { sent: frame, seen: 0 };
        let consumed = loop {
            let buf = self.buf.get(..self.have).unwrap_or_default();
            let received = if quiet { self.client.idle(buf) } else { self.client.receive(buf) };
            quiet = false;
            match received {
                Received::Reply { consumed, .. } => break consumed,
                // TCP: the device answered this very request, under another unit. On
                // RTU another device may share the line, so keep listening there.
                Received::Discarded { consumed, why: Discard::ForeignUnit { unit, expected } }
                    if self.line.is_none() =>
                {
                    self.consume(consumed);
                    self.fail();
                    return Err(Error::Protocol(ProtocolError::Unit {
                        expected: expected.0,
                        actual: unit.0,
                    }));
                }
                Received::Discarded { consumed, why } => {
                    // Noise follows every bad frame byte by byte; keep the telling reason.
                    if discarded.is_none() || !matches!(why, Discard::Noise | Discard::NotAwaiting) {
                        discarded = Some(why);
                    }
                    self.consume(consumed);
                    continue;
                }
                Received::Invalid { error, consumed } => {
                    self.consume(consumed);
                    self.fail();
                    return Err(Error::Protocol(error));
                }
                Received::Broken { length } => {
                    self.have = 0;
                    self.fail();
                    return Err(Error::Protocol(ProtocolError::BrokenStream { length }));
                }
                Received::NeedMore => {}
            }
            if self.have == BUF {
                self.have = 0;
            }
            if Instant::now() >= deadline {
                self.fail();
                if self.line.is_some() && echo.complete() {
                    discarded = Some(Discard::Echo);
                } else if discarded.is_none() && self.have > 0 {
                    discarded = Some(Discard::Incomplete);
                }
                return Err(Error::Timeout { discarded });
            }
            let had = self.have;
            quiet = self.read_more(io, deadline)?;
            echo.watch(self.buf.get(had..self.have).unwrap_or_default());
        };
        self.pending = consumed;
        let pdu = match self.line {
            Some(_) => self.buf.get(1..consumed.saturating_sub(2)),
            None => self.buf.get(crate::tcp::HEADER_LEN..consumed),
        };
        match Response::decode(pdu.unwrap_or_default(), request) {
            Ok(Ok(response)) => Ok(Some(response)),
            Ok(Err(exception)) => Err(Error::Exception(exception)),
            Err(error) => Err(Error::Protocol(error)),
        }
    }
}
