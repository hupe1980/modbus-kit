use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;
use std::vec::Vec;

use super::sealed::Link;
use super::{DeviceInfo, Engine, Error, UnitScope, mismatch, tcp_open as open};
use crate::pdu::{Coils, ReadDeviceIdCode, Registers};
use crate::{Request, Response, UnitId};

const TIMEOUT: Duration = Duration::from_secs(1);

/// A blocking Modbus TCP client.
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
/// broken stream the client reconnects before its next request (when it made the
/// connection itself); a request is never sent twice.
#[derive(Debug)]
pub struct TcpClient {
    stream: TcpStream,
    addrs: Vec<SocketAddr>,
    unit: UnitId,
    lost: bool,
    engine: Engine,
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
        let stream = open(&addrs)?;
        Self::with_stream(stream, addrs, unit.into())
    }

    /// Use a connection you opened. Such a client cannot reconnect by itself.
    pub fn from_stream(stream: TcpStream, unit: impl Into<UnitId>) -> io::Result<Self> {
        Self::with_stream(stream, Vec::new(), unit.into())
    }

    fn with_stream(stream: TcpStream, addrs: Vec<SocketAddr>, unit: UnitId) -> io::Result<Self> {
        stream.set_write_timeout(Some(TIMEOUT))?;
        Ok(Self { stream, addrs, unit, lost: false, engine: Engine::tcp(TIMEOUT) })
    }

    /// Wait at most `timeout` for each answer. A zero timeout refuses every request
    /// before it is sent.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.engine.timeout = timeout;
        let _ = self.stream.set_write_timeout(Some(timeout).filter(|t| !t.is_zero()));
        self
    }

    /// Show every byte sent and received, for debugging a device or a line:
    /// `.with_trace(|dir, bytes| eprintln!("{dir} {}", modbus_kit::hex(bytes)))`.
    #[must_use]
    pub fn with_trace(mut self, trace: super::Trace) -> Self {
        self.engine.trace = Some(trace);
        self
    }

    /// Close the connection and open it again.
    pub fn reconnect(&mut self) -> io::Result<()> {
        self.stream = open(&self.addrs)?;
        self.stream.set_write_timeout(Some(self.engine.timeout).filter(|t| !t.is_zero()))?;
        self.engine.reset();
        self.lost = false;
        Ok(())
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

    /// The connection.
    pub const fn get_ref(&self) -> &TcpStream {
        &self.stream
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

impl Link for TcpClient {
    fn exchange<'b>(
        &'b mut self,
        unit: UnitId,
        request: &Request<'_>,
    ) -> Result<Option<Response<'b>>, Error> {
        if self.lost {
            if self.addrs.is_empty() {
                return Err(Error::Io(io::Error::new(io::ErrorKind::NotConnected, "connection lost")));
            }
            self.reconnect()?;
        }
        let result = self.engine.exchange(&mut self.stream, unit, request);
        if result.as_ref().is_err_and(Error::loses_connection) {
            self.lost = true;
        }
        result
    }
}
