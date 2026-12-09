use core::any::Any;
use core::fmt;
use std::boxed::Box;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;
use std::vec::Vec;

use super::sealed::Exchange;
use super::{DeviceInfo, Engine, Error, Link, Mbap, UnitScope, as_tcp, mismatch, tcp_open as open};
use crate::pdu::{Coils, ReadDeviceIdCode, Registers};
use crate::{Request, Response, UnitId};

const TIMEOUT: Duration = Duration::from_secs(1);

/// Opens the stream again after the connection was lost.
type Opener<S> = Box<dyn FnMut() -> io::Result<S> + Send>;

/// A blocking Modbus TCP client, over a plain socket or any stream you build (TLS).
///
/// ```no_run
/// use modbus_kit::TcpClient;
///
/// let mut inverter = TcpClient::connect("192.168.1.60:502", 3)?;
/// inverter.write_single_register(40_100, 50)?;
/// let battery = inverter.unit(126).read_input_registers(30_000, 4)?;
/// # Ok::<(), modbus_kit::Error>(())
/// ```
///
/// Timeouts: 3 s to connect and 1 s per request by default. After an I/O error or a
/// broken stream the client reconnects before its next request when it can open the
/// connection itself ([`Self::connect`], [`Self::connect_with`]); a request is never
/// sent twice.
///
/// # Modbus/TCP Security (TLS)
///
/// Hand [`Self::connect_with`] a function that opens your TLS stream (rustls'
/// `StreamOwned`, native-tls' `TlsStream`). A stream other than a plain `TcpStream` must
/// time out its reads: set a read timeout of about 100 ms on the socket beneath. The
/// client counts a read that times out as silence and keeps its own deadline, so a silent
/// device still ends in [`Error::Timeout`].
///
/// ```no_run
/// # fn tls(tcp: std::net::TcpStream) -> std::io::Result<std::net::TcpStream> { Ok(tcp) }
/// use std::{net::TcpStream, time::Duration};
/// use modbus_kit::TcpClient;
///
/// let mut inverter = TcpClient::connect_with(|| {
///     let tcp = TcpStream::connect("192.168.1.60:802")?;
///     tcp.set_read_timeout(Some(Duration::from_millis(100)))?;
///     tls(tcp) // e.g. rustls::StreamOwned::new(connection, tcp)
/// }, 3)?;
/// let power = inverter.read_holding_registers(40_083, 2)?;
/// # Ok::<(), modbus_kit::Error>(())
/// ```
pub struct TcpClient<S = TcpStream> {
    stream: S,
    open: Option<Opener<S>>,
    unit: UnitId,
    lost: bool,
    engine: Engine,
}

impl<S: fmt::Debug> fmt::Debug for TcpClient<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpClient")
            .field("stream", &self.stream)
            .field("unit", &self.unit)
            .field("reconnects", &self.open.is_some())
            .field("lost", &self.lost)
            .finish_non_exhaustive()
    }
}

macro_rules! for_default_unit {
    ($($(#[$doc:meta])* fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {$(
        $(#[$doc])*
        #[doc = concat!("\n\nFor the default unit; see [`UnitScope::", stringify!($name), "`].")]
        pub fn $name(&mut self, $($arg: $ty),*) -> Result<$ret, Error> {
            let unit = self.unit;
            self.unit(unit).$name($($arg),*)
        }
    )*};
}

impl TcpClient {
    /// Connect to `addr`; requests without [`Self::unit`] go to `unit`.
    pub fn connect(addr: impl ToSocketAddrs, unit: impl Into<UnitId>) -> io::Result<Self> {
        let addrs: Vec<SocketAddr> = addr.to_socket_addrs()?.collect();
        Self::connect_with(move || open(&addrs), unit)
    }
}

impl<S: Read + Write + Any> TcpClient<S> {
    /// Open the connection with `open`, and again before the next request after it was
    /// lost: a TLS stream, a connection through a proxy. See the type's documentation
    /// for the read timeout a stream other than a plain `TcpStream` needs.
    pub fn connect_with(
        mut open: impl FnMut() -> io::Result<S> + Send + 'static,
        unit: impl Into<UnitId>,
    ) -> io::Result<Self> {
        let stream = open()?;
        let mut client = Self::build(stream, unit.into());
        client.open = Some(Box::new(open));
        client.prepare()?;
        Ok(client)
    }

    /// Use a connection you opened, plain or TLS. Such a client cannot reconnect: after
    /// the connection is lost, requests fail with [`io::ErrorKind::NotConnected`].
    pub fn from_stream(stream: S, unit: impl Into<UnitId>) -> io::Result<Self> {
        let mut client = Self::build(stream, unit.into());
        client.prepare()?;
        Ok(client)
    }

    const fn build(stream: S, unit: UnitId) -> Self {
        Self { stream, open: None, unit, lost: false, engine: Engine::tcp(TIMEOUT) }
    }

    /// A plain socket gets the write timeout; other streams bring their own.
    fn prepare(&mut self) -> io::Result<()> {
        let timeout = Some(self.engine.timeout).filter(|t| !t.is_zero());
        as_tcp(&mut self.stream).map_or(Ok(()), |tcp| tcp.set_write_timeout(timeout))
    }

    /// Wait at most `timeout` for each answer. A zero timeout refuses every request
    /// before it is sent.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.engine.timeout = timeout;
        let _ = self.prepare();
        self
    }

    /// Show every byte sent and received, for debugging a device or a line:
    /// `.with_trace(|dir, bytes| eprintln!("{dir} {}", modbus_kit::hex(bytes)))`.
    /// Over TLS the trace sees the Modbus bytes, before encryption.
    #[must_use]
    pub fn with_trace(mut self, trace: super::Trace) -> Self {
        self.engine.trace = Some(trace);
        self
    }

    /// Close the connection and open it again. Fails with
    /// [`io::ErrorKind::NotConnected`] for a client made with [`Self::from_stream`].
    pub fn reconnect(&mut self) -> io::Result<()> {
        let Some(open) = self.open.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "connection lost; a client made from a stream cannot reopen it",
            ));
        };
        self.stream = open()?;
        self.engine.reset();
        self.lost = false;
        self.prepare()
    }

    /// The requests of another unit behind the same connection (a gateway).
    pub fn unit(&mut self, unit: impl Into<UnitId>) -> UnitScope<'_, Self> {
        UnitScope::new(self, unit.into())
    }

    /// Send any request to the default unit and get the raw response.
    pub fn call(&mut self, request: &Request<'_>) -> Result<Response<'_>, Error> {
        let unit = self.unit;
        self.exchange(unit, request)?.ok_or_else(|| mismatch(request))
    }

    /// The connection: e.g. the TLS session, to read the peer's certificate.
    pub const fn get_ref(&self) -> &S {
        &self.stream
    }

    /// The connection, to reconfigure it.
    pub const fn get_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    for_default_unit! {
        /// 01: read `count` coils from `address`.
        fn read_coils(address: u16, count: u16) -> Coils;
        /// 02: read `count` discrete inputs from `address`.
        fn read_discrete_inputs(address: u16, count: u16) -> Coils;
        /// 03: read `count` holding registers from `address`.
        fn read_holding_registers(address: u16, count: u16) -> Registers;
        /// 04: read `count` input registers from `address`.
        fn read_input_registers(address: u16, count: u16) -> Registers;
        /// 05: switch one coil on or off.
        fn write_single_coil(address: u16, value: bool) -> ();
        /// 06: write one holding register.
        fn write_single_register(address: u16, value: u16) -> ();
        /// 15: write coils from `address` on.
        fn write_multiple_coils(address: u16, values: &[bool]) -> ();
        /// 16: write holding registers from `address` on.
        fn write_multiple_registers(address: u16, values: &[u16]) -> ();
        /// 22: set one holding register to `(current & and_mask) | (or_mask & !and_mask)`.
        fn mask_write_register(address: u16, and_mask: u16, or_mask: u16) -> ();
        /// 23: write, then read, in one exchange.
        fn read_write_multiple_registers(read_address: u16, read_count: u16, write_address: u16, values: &[u16]) -> Registers;
        /// 43/14: read the device identification objects of `code`.
        fn read_device_identification(code: ReadDeviceIdCode) -> DeviceInfo;
        /// 43/14 individual access: the value of one object.
        fn read_device_object(id: u8) -> Vec<u8>;
    }
}

impl<S: Read + Write + Any> Link for TcpClient<S> {}

impl<S: Read + Write + Any> Exchange for TcpClient<S> {
    fn exchange<'b>(
        &'b mut self,
        unit: UnitId,
        request: &Request<'_>,
    ) -> Result<Option<Response<'b>>, Error> {
        if self.lost {
            self.reconnect()?;
        }
        let result = self.engine.exchange(&mut Mbap(&mut self.stream), unit, request);
        if result.as_ref().is_err_and(Error::loses_connection) {
            self.lost = true;
        }
        result
    }
}
