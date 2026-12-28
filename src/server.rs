//! The sans-I/O server: give it the bytes you received and a [`Handler`], and it writes the
//! reply into your buffer. Validation follows the specification's order, so a handler only
//! sees well-formed requests.
//!
//! ```
//! use modbus_kit::server::{Memory, Served, Server};
//!
//! let mut server = Server::tcp();
//! let mut memory = Memory::<0, 0, 16, 0>::new();
//! memory.holding_registers_mut()[0] = 0x5375;
//!
//! let rx = [0, 9, 0, 0, 0, 6, 1, 0x03, 0x00, 0x00, 0x00, 0x01];
//! let mut out = [0; modbus_kit::MAX_ADU];
//! let Served::Reply { consumed, len } = server.receive(&rx, &mut memory, &mut out) else { panic!() };
//! assert_eq!(consumed, rx.len());
//! assert_eq!(&out[..len], [0, 9, 0, 0, 0, 5, 1, 0x03, 0x02, 0x53, 0x75]);
//! ```
//!
//! The order of checks ([AP §6], state diagrams): an unknown function answers 01; a wrong
//! quantity or structure 03; a range past `0xFFFF` 02; then the handler decides
//! ([`Handler::authorize`]), and answers 02 for an address it does not have.
//!
//! **Modbus has no authentication.** Every client that reaches a server can read and write
//! everything its handler exposes, and a CRC or a matching transaction id says nothing
//! about who sent a request. Bind to loopback or keep the server on a segmented network
//! or behind a VPN; [`Server::units`] limits which unit ids answer, and
//! [`Handler::authorize`] which requests run, not who sends them.
//!
//! [AP §6]: https://modbus.org/modbus-specifications

use core::fmt;

use crate::pdu::{
    Bits, BitsMut, DeviceIdentification, Exception, MAX_PDU, MAX_READ_REGISTERS, ReadDeviceIdCode, Request,
    Response, Span, Words, packed_len,
};
use crate::unit::{ByteSet, UnitId};
use crate::{MAX_ADU, rtu, tcp};

/// What a server application implements. Every method has a default that answers
/// [`Exception::IllegalFunction`], so implement only what the device has.
///
/// Mask write (22) and read/write (23) are composed from the read and write methods.
/// `unit` is the unit addressed: one server can stand in for several devices. On a serial
/// line it is 0 for a broadcast write, which every device carries out and none answers.
pub trait Handler {
    /// Decide whether a request may run, before anything is executed; the default allows
    /// every one. `Err` is the exception to answer; a refused broadcast is dropped.
    ///
    /// The request is well-formed: unknown structures and impossible ranges were answered
    /// already. Here a device becomes read-only, or a gateway forwards only some units:
    ///
    /// ```
    /// use modbus_kit::server::Handler;
    /// use modbus_kit::{Exception, Request, UnitId};
    ///
    /// struct ReadOnly;
    ///
    /// impl Handler for ReadOnly {
    ///     fn authorize(&mut self, _: UnitId, request: &Request<'_>) -> Result<(), Exception> {
    ///         if request.is_read_only() { Ok(()) } else { Err(Exception::IllegalFunction) }
    ///     }
    ///     // … the tables the device has
    /// }
    /// ```
    fn authorize(&mut self, unit: UnitId, request: &Request<'_>) -> Result<(), Exception> {
        let _ = (unit, request);
        Ok(())
    }

    /// 01: set the coils in `span`; `out` starts all off.
    fn read_coils(&mut self, unit: UnitId, span: Span, out: &mut BitsMut<'_>) -> Result<(), Exception> {
        let _ = (unit, span, out);
        Err(Exception::IllegalFunction)
    }

    /// 02: set the discrete inputs in `span`; `out` starts all off.
    fn read_discrete_inputs(
        &mut self,
        unit: UnitId,
        span: Span,
        out: &mut BitsMut<'_>,
    ) -> Result<(), Exception> {
        let _ = (unit, span, out);
        Err(Exception::IllegalFunction)
    }

    /// 03 (and the read of 22 and 23): fill `out` with the holding registers in `span`.
    /// For 23 it is called once before the write too, so a bad read range answers 02
    /// before anything changes.
    fn read_holding_registers(&mut self, unit: UnitId, span: Span, out: &mut [u16]) -> Result<(), Exception> {
        let _ = (unit, span, out);
        Err(Exception::IllegalFunction)
    }

    /// 04: fill `out` with the input registers in `span`.
    fn read_input_registers(&mut self, unit: UnitId, span: Span, out: &mut [u16]) -> Result<(), Exception> {
        let _ = (unit, span, out);
        Err(Exception::IllegalFunction)
    }

    /// 05 and 15: write coils from `address` on.
    fn write_coils(&mut self, unit: UnitId, address: u16, values: Bits<'_>) -> Result<(), Exception> {
        let _ = (unit, address, values);
        Err(Exception::IllegalFunction)
    }

    /// 06, 16 (and the write of 22 and 23): write holding registers from `address` on.
    /// Return an error before writing anything: an exception tells the client nothing
    /// happened.
    fn write_registers(&mut self, unit: UnitId, address: u16, values: Words<'_>) -> Result<(), Exception> {
        let _ = (unit, address, values);
        Err(Exception::IllegalFunction)
    }

    /// 43/14: the value of device identification object `id`, if the device has it.
    /// Objects 0–2 (vendor name, product code, revision) are mandatory; without object 0
    /// the function answers 01.
    fn device_object(&self, unit: UnitId, id: u8) -> Option<&[u8]> {
        let _ = (unit, id);
        None
    }

    /// Any function this crate does not type: write the reply's data (after the function
    /// code) into `out` and return its length.
    fn custom(
        &mut self,
        unit: UnitId,
        function: u8,
        data: &[u8],
        out: &mut [u8],
    ) -> Result<usize, Exception> {
        let _ = (unit, function, data, out);
        Err(Exception::IllegalFunction)
    }
}

/// Pass every data method on to `$inner`; `authorize` is each implementation's own.
macro_rules! forward {
    ($self:ident => $inner:expr) => {
        fn read_coils(&mut $self, u: UnitId, s: Span, out: &mut BitsMut<'_>) -> Result<(), Exception> {
            $inner.read_coils(u, s, out)
        }
        fn read_discrete_inputs(&mut $self, u: UnitId, s: Span, out: &mut BitsMut<'_>) -> Result<(), Exception> {
            $inner.read_discrete_inputs(u, s, out)
        }
        fn read_holding_registers(&mut $self, u: UnitId, s: Span, out: &mut [u16]) -> Result<(), Exception> {
            $inner.read_holding_registers(u, s, out)
        }
        fn read_input_registers(&mut $self, u: UnitId, s: Span, out: &mut [u16]) -> Result<(), Exception> {
            $inner.read_input_registers(u, s, out)
        }
        fn write_coils(&mut $self, u: UnitId, address: u16, values: Bits<'_>) -> Result<(), Exception> {
            $inner.write_coils(u, address, values)
        }
        fn write_registers(&mut $self, u: UnitId, address: u16, values: Words<'_>) -> Result<(), Exception> {
            $inner.write_registers(u, address, values)
        }
        fn device_object(&$self, u: UnitId, id: u8) -> Option<&[u8]> {
            $inner.device_object(u, id)
        }
        fn custom(&mut $self, u: UnitId, function: u8, data: &[u8], out: &mut [u8]) -> Result<usize, Exception> {
            $inner.custom(u, function, data, out)
        }
    };
}

impl<H: Handler + ?Sized> Handler for &mut H {
    fn authorize(&mut self, unit: UnitId, request: &Request<'_>) -> Result<(), Exception> {
        (**self).authorize(unit, request)
    }
    forward!(self => (**self));
}

/// A handler behind a rule that sees each request first; a refusal answers 01.
#[cfg(feature = "std")]
pub(crate) struct Gate<'h, H: ?Sized, F> {
    pub(crate) handler: &'h mut H,
    pub(crate) allow: F,
}

#[cfg(feature = "std")]
impl<H: Handler + ?Sized, F: FnMut(UnitId, &Request<'_>) -> bool> Handler for Gate<'_, H, F> {
    fn authorize(&mut self, unit: UnitId, request: &Request<'_>) -> Result<(), Exception> {
        if !(self.allow)(unit, request) {
            return Err(Exception::IllegalFunction);
        }
        self.handler.authorize(unit, request)
    }
    forward!(self => self.handler);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Framing {
    Tcp,
    Rtu,
    RtuOverTcp,
}

/// A Modbus server's protocol state. See the [module documentation](self).
#[derive(Clone, Debug)]
pub struct Server {
    framing: Framing,
    units: ByteSet,
}

impl Server {
    /// A Modbus TCP server answering every unit id (restrict with [`Self::units`]).
    pub const fn tcp() -> Self {
        Self { framing: Framing::Tcp, units: ByteSet::ALL }
    }

    /// A Modbus RTU server at serial `address` (1–247). It answers only that address,
    /// executes broadcast writes without answering, and stays silent on a bad CRC.
    pub const fn rtu(address: u8) -> Result<Self, InvalidUnit> {
        if address == 0 || UnitId(address).is_reserved_on_serial() {
            return Err(InvalidUnit(address));
        }
        let mut units = ByteSet::EMPTY;
        units.insert(address);
        Ok(Self { framing: Framing::Rtu, units })
    }

    /// RTU framing over TCP, at `address` (1–247). A pause inside a request is the network,
    /// not the end of the frame: [`Self::idle`] only completes custom functions here.
    pub const fn rtu_over_tcp(address: u8) -> Result<Self, InvalidUnit> {
        match Self::rtu(address) {
            Ok(server) => Ok(Self { framing: Framing::RtuOverTcp, ..server }),
            Err(e) => Err(e),
        }
    }

    /// Answer exactly these units. On the RTU framings 0 (broadcast) and 248–255 are
    /// ignored here: broadcast is always executed and never answered.
    #[must_use]
    pub fn units(mut self, units: impl IntoIterator<Item = u8>) -> Self {
        self.units = ByteSet::EMPTY;
        for unit in units {
            if self.framing != Framing::Tcp && (unit == 0 || UnitId(unit).is_reserved_on_serial()) {
                continue;
            }
            self.units.insert(unit);
        }
        self
    }

    /// Whether the server answers `unit`.
    pub const fn serves(&self, unit: UnitId) -> bool {
        self.units.contains(unit.0)
    }

    /// Handle the request at the start of `buf`. On [`Served::Reply`] send `out[..len]`;
    /// after anything but [`Served::NeedMore`] drop `consumed` bytes.
    pub fn receive<H: Handler + ?Sized>(
        &mut self,
        buf: &[u8],
        handler: &mut H,
        out: &mut [u8; MAX_ADU],
    ) -> Served {
        match self.framing {
            Framing::Tcp => self.receive_tcp(buf, handler, out),
            Framing::Rtu | Framing::RtuOverTcp => self.receive_rtu(buf, handler, out),
        }
    }

    /// The line has been quiet for at least 3.5 characters (RTU): whatever is buffered is
    /// all there is. Serves a request with a custom function (whose length only silence
    /// tells) and, on a serial line, drops bytes that will never form a frame, up to the
    /// next intact request if one is buffered. Over TCP a partial request of known length
    /// keeps waiting. On Modbus TCP the same as [`Self::receive`].
    pub fn idle<H: Handler + ?Sized>(
        &mut self,
        buf: &[u8],
        handler: &mut H,
        out: &mut [u8; MAX_ADU],
    ) -> Served {
        let served = self.receive(buf, handler, out);
        if self.framing == Framing::Tcp || served != Served::NeedMore || buf.is_empty() {
            return served;
        }
        if rtu::intact(buf) && buf.len() <= rtu::MAX_ADU {
            return self.serve_rtu(buf, handler, out);
        }
        if self.framing == Framing::RtuOverTcp && rtu::request_len(buf) != rtu::Length::Unknown {
            return Served::NeedMore;
        }
        // Not one frame: drop bytes up to the first intact request further on, if any
        // (a request heard right after part of another device's reply), else all of it.
        let consumed = (1..buf.len())
            .find(|&at| {
                let rest = buf.get(at..).unwrap_or_default();
                matches!(rtu::request_len(rest), rtu::Length::Known(n)
                    if rest.get(..n).is_some_and(rtu::intact))
            })
            .unwrap_or(buf.len());
        Served::NoReply { consumed, why: NoReply::Noise }
    }

    fn receive_tcp<H: Handler + ?Sized>(
        &mut self,
        buf: &[u8],
        handler: &mut H,
        out: &mut [u8; MAX_ADU],
    ) -> Served {
        let (header, pdu, consumed) = match tcp::decode(buf) {
            tcp::Frame::NeedMore => return Served::NeedMore,
            tcp::Frame::Broken { length } => return Served::Broken { length },
            tcp::Frame::Frame { header, pdu, consumed } => (header, pdu, consumed),
        };
        if header.protocol != 0 {
            return Served::NoReply { consumed, why: NoReply::NotModbus };
        }
        if !self.serves(header.unit) {
            return Served::NoReply { consumed, why: NoReply::OtherUnit };
        }
        if !is_request_function(pdu) {
            return Served::NoReply { consumed, why: NoReply::NotARequest };
        }
        let (_, out_pdu) = out.split_at_mut(tcp::HEADER_LEN);
        let len = answer(header.unit, pdu, handler, out_pdu);
        match tcp::seal(header.transaction, header.unit, len, out) {
            Ok(len) => Served::Reply { consumed, len },
            Err(_) => Served::NoReply { consumed, why: NoReply::Noise },
        }
    }

    fn receive_rtu<H: Handler + ?Sized>(
        &mut self,
        buf: &[u8],
        handler: &mut H,
        out: &mut [u8; MAX_ADU],
    ) -> Served {
        let noise = Served::NoReply { consumed: 1, why: NoReply::Noise };
        // No request starts with function 0 or 128–255: this is not the start of a frame
        // (often the middle of another device's reply), so look one byte further.
        if buf.get(1).is_some_and(|&f| f == 0 || f >= 0x80) {
            return noise;
        }
        let total = match rtu::request_len(buf) {
            rtu::Length::Need(_) | rtu::Length::Unknown => return Served::NeedMore,
            rtu::Length::Known(n) if n > rtu::MAX_ADU => return noise,
            rtu::Length::Known(n) => n,
        };
        let Some(frame) = buf.get(..total) else {
            return Served::NeedMore;
        };
        if !rtu::intact(frame) {
            return Served::NoReply { consumed: 1, why: NoReply::Crc };
        }
        self.serve_rtu(frame, handler, out)
    }

    /// Serve one intact RTU frame.
    fn serve_rtu<H: Handler + ?Sized>(
        &mut self,
        frame: &[u8],
        handler: &mut H,
        out: &mut [u8; MAX_ADU],
    ) -> Served {
        let consumed = frame.len();
        let Some((unit, pdu)) = rtu::parts(frame) else {
            return Served::NoReply { consumed, why: NoReply::Noise };
        };
        let (_, out_pdu) = out.split_at_mut(1);
        if unit.is_broadcast() {
            if Request::decode(pdu).is_ok_and(|r| r.may_broadcast()) {
                answer(unit, pdu, handler, out_pdu);
            }
            return Served::NoReply { consumed, why: NoReply::Broadcast };
        }
        if !self.serves(unit) {
            return Served::NoReply { consumed, why: NoReply::OtherUnit };
        }
        if !is_request_function(pdu) {
            return Served::NoReply { consumed, why: NoReply::NotARequest };
        }
        let len = answer(unit, pdu, handler, out_pdu);
        match rtu::seal(unit, len, out) {
            Ok(len) => Served::Reply { consumed, len },
            Err(_) => Served::NoReply { consumed, why: NoReply::Noise },
        }
    }
}

/// What [`Server::receive`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[must_use]
pub enum Served {
    /// Not enough bytes yet: read more, then call again with all of them.
    NeedMore,
    /// A request was handled: send `out[..len]`.
    Reply {
        /// Bytes the request took.
        consumed: usize,
        /// Length of the reply frame in `out`.
        len: usize,
    },
    /// Bytes handled without a reply.
    NoReply {
        /// Bytes to drop.
        consumed: usize,
        /// Why there is no reply.
        why: NoReply,
    },
    /// TCP: a length field outside 2–254; close the connection.
    Broken {
        /// The length field.
        length: u16,
    },
}

/// Why a request got no reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum NoReply {
    /// RTU broadcast: a write was executed, nothing is answered.
    Broadcast,
    /// Addressed to a unit this server does not answer.
    OtherUnit,
    /// RTU: wrong CRC; one byte dropped to find the next frame.
    Crc,
    /// TCP: a protocol id other than 0.
    NotModbus,
    /// RTU: bytes that do not form a frame.
    Noise,
    /// A function code of 0 or 128–255, which no request has: answering it would look
    /// like an exception.
    NotARequest,
}

impl fmt::Display for NoReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Broadcast => "broadcast executed, not answered",
            Self::OtherUnit => "addressed to another unit",
            Self::Crc => "CRC mismatch",
            Self::NotModbus => "not Modbus",
            Self::Noise => "noise on the line",
            Self::NotARequest => "function code 0 or 128–255 is not a request",
        })
    }
}

/// A serial address outside 1–247.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InvalidUnit(pub u8);

impl fmt::Display for InvalidUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "serial address {} is outside 1–247", self.0)
    }
}

impl core::error::Error for InvalidUnit {}

/// Whether the PDU starts with a function code a request can have (1–127).
fn is_request_function(pdu: &[u8]) -> bool {
    matches!(pdu.first(), Some(1..=0x7F))
}

/// Answer one request PDU into `out` (from the function code on); returns the PDU length.
fn answer<H: Handler + ?Sized>(unit: UnitId, pdu: &[u8], handler: &mut H, out: &mut [u8]) -> usize {
    let function = pdu.first().copied().unwrap_or(0);
    let result = match Request::decode(pdu) {
        Ok(request) => handler.authorize(unit, &request).and_then(|()| execute(unit, &request, handler, out)),
        Err(e) => Err(e),
    };
    match result {
        Ok(len) => len,
        Err(e) => {
            if let Some([f, code]) = out.get_mut(..2).and_then(|s| <&mut [u8; 2]>::try_from(s).ok()) {
                *f = function | 0x80;
                *code = e.code();
            }
            2
        }
    }
}

fn execute<H: Handler + ?Sized>(
    unit: UnitId,
    request: &Request<'_>,
    handler: &mut H,
    out: &mut [u8],
) -> Result<usize, Exception> {
    let mut registers = [0u16; MAX_READ_REGISTERS as usize];
    let encode = |response: Response<'_>, out: &mut [u8]| {
        response.encode(out).map_err(|_| Exception::ServerDeviceFailure)
    };
    match *request {
        Request::ReadCoils(span) | Request::ReadDiscreteInputs(span) => {
            let bytes = packed_len(span.count().into());
            let [f, n, rest @ ..] = out else { return Err(Exception::ServerDeviceFailure) };
            let Some(bits) = rest.get_mut(..bytes) else { return Err(Exception::ServerDeviceFailure) };
            let mut bits = BitsMut::new(bits, span.count().into());
            if matches!(request, Request::ReadCoils(_)) {
                handler.read_coils(unit, span, &mut bits)?;
            } else {
                handler.read_discrete_inputs(unit, span, &mut bits)?;
            }
            *f = request.function().0;
            *n = bytes as u8;
            Ok(2 + bytes)
        }
        Request::ReadHoldingRegisters(span) | Request::ReadInputRegisters(span) => {
            let regs = registers.get_mut(..span.count().into()).ok_or(Exception::ServerDeviceFailure)?;
            if matches!(request, Request::ReadHoldingRegisters(_)) {
                handler.read_holding_registers(unit, span, regs)?;
                encode(Response::ReadHoldingRegisters(Words::from(&*regs)), out)
            } else {
                handler.read_input_registers(unit, span, regs)?;
                encode(Response::ReadInputRegisters(Words::from(&*regs)), out)
            }
        }
        Request::WriteSingleCoil { address, value } => {
            handler.write_coils(unit, address, Bits::from(&[value]))?;
            encode(Response::WriteSingleCoil { address, value }, out)
        }
        Request::WriteSingleRegister { address, value } => {
            handler.write_registers(unit, address, Words::from(&[value]))?;
            encode(Response::WriteSingleRegister { address, value }, out)
        }
        Request::WriteMultipleCoils { address, values } => {
            handler.write_coils(unit, address, values)?;
            encode(Response::WriteMultipleCoils { address, count: values.len() as u16 }, out)
        }
        Request::WriteMultipleRegisters { address, values } => {
            handler.write_registers(unit, address, values)?;
            encode(Response::WriteMultipleRegisters { address, count: values.len() as u16 }, out)
        }
        Request::MaskWriteRegister { address, and_mask, or_mask } => {
            let span = Span::new(address, 1).ok_or(Exception::IllegalDataAddress)?;
            let mut current = [0u16];
            handler.read_holding_registers(unit, span, &mut current)?;
            let value = (current[0] & and_mask) | (or_mask & !and_mask);
            handler.write_registers(unit, address, Words::from(&[value]))?;
            encode(Response::MaskWriteRegister { address, and_mask, or_mask }, out)
        }
        Request::ReadWriteMultipleRegisters { read, write_address, values } => {
            let regs = registers.get_mut(..read.count().into()).ok_or(Exception::ServerDeviceFailure)?;
            // Read first so an invalid read range fails before anything is written (an
            // exception means nothing happened), then write, then read the result.
            handler.read_holding_registers(unit, read, regs)?;
            handler.write_registers(unit, write_address, values)?;
            handler.read_holding_registers(unit, read, regs)?;
            encode(Response::ReadWriteMultipleRegisters(Words::from(&*regs)), out)
        }
        Request::ReadDeviceIdentification { code, object } => {
            device_identification(unit, code, object, handler, out)
        }
        Request::Custom { function, data } => {
            let [f, rest @ ..] = out else { return Err(Exception::ServerDeviceFailure) };
            let room = rest.len().min(MAX_PDU - 1);
            let (rest, _) = rest.split_at_mut(room);
            let len = handler.custom(unit, function, data, rest)?;
            if len > room {
                return Err(Exception::ServerDeviceFailure);
            }
            *f = function;
            Ok(1 + len)
        }
    }
}

/// The room for objects in one device identification reply: the PDU minus function code,
/// MEI type, code, conformity, more follows, next object and count.
const OBJECT_ROOM: usize = MAX_PDU - 7;

fn device_identification<H: Handler + ?Sized>(
    unit: UnitId,
    code: ReadDeviceIdCode,
    object: u8,
    handler: &H,
    out: &mut [u8],
) -> Result<usize, Exception> {
    if handler.device_object(unit, 0).is_none() {
        return Err(Exception::IllegalFunction);
    }
    let has = |ids: core::ops::RangeInclusive<u8>| {
        ids.into_iter().any(|id| handler.device_object(unit, id).is_some())
    };
    let level = if has(0x80..=0xFF) {
        3
    } else if has(0x03..=0x7F) {
        2
    } else {
        1
    };
    let conformity = 0x80 | level;
    let mut list = [0u8; OBJECT_ROOM];
    let mut len = 0;
    let mut count = 0u8;
    let (mut more, mut next) = (false, 0u8);
    if code == ReadDeviceIdCode::Individual {
        let value = handler.device_object(unit, object).ok_or(Exception::IllegalDataAddress)?;
        if !push(&mut list, &mut len, object, value) {
            return Err(Exception::ServerDeviceFailure);
        }
        count = 1;
    } else {
        let end_id: u8 = match code {
            ReadDeviceIdCode::Basic => 0x02,
            ReadDeviceIdCode::Regular => 0x7F,
            _ => 0xFF,
        };
        let start =
            if object <= end_id && handler.device_object(unit, object).is_some() { object } else { 0 };
        for id in start..=end_id {
            let Some(value) = handler.device_object(unit, id) else { continue };
            if !push(&mut list, &mut len, id, value) {
                if count == 0 {
                    return Err(Exception::ServerDeviceFailure);
                }
                (more, next) = (true, id);
                break;
            }
            count += 1;
        }
    }
    let reply =
        DeviceIdentification::new(code, conformity, more, next, count, list.get(..len).unwrap_or_default());
    Response::ReadDeviceIdentification(reply).encode(out).map_err(|_| Exception::ServerDeviceFailure)
}

/// Append one object to the list; `false` when it does not fit.
fn push(list: &mut [u8], len: &mut usize, id: u8, value: &[u8]) -> bool {
    let Ok(n) = u8::try_from(value.len()) else { return false };
    let end = *len + 2 + value.len();
    let Some(slot) = list.get_mut(*len..end) else { return false };
    let [slot_id, slot_len, rest @ ..] = slot else { return false };
    *slot_id = id;
    *slot_len = n;
    crate::pdu::copy(rest, value);
    *len = end;
    true
}

/// A ready-made store: fixed arrays of coils, discrete inputs, holding and input registers,
/// with optional device identification. Addresses start at 0; anything past the end of an
/// array answers 02.
///
/// ```
/// use modbus_kit::server::Memory;
///
/// let mut memory = Memory::<8, 0, 100, 0>::new().with_device_identification("ACME", "PV-1", "1.0");
/// memory.coils_mut()[3] = true;
/// memory.holding_registers_mut()[..2].copy_from_slice(&[0x5375, 0x6e53]);
/// ```
#[derive(Clone, Debug)]
pub struct Memory<const COILS: usize, const DISCRETE: usize, const HOLDING: usize, const INPUT: usize> {
    coils: [bool; COILS],
    discrete_inputs: [bool; DISCRETE],
    holding_registers: [u16; HOLDING],
    input_registers: [u16; INPUT],
    device: Option<[&'static str; 3]>,
}

impl<const C: usize, const D: usize, const H: usize, const I: usize> Memory<C, D, H, I> {
    /// All off and zero, without device identification.
    pub const fn new() -> Self {
        Self {
            coils: [false; C],
            discrete_inputs: [false; D],
            holding_registers: [0; H],
            input_registers: [0; I],
            device: None,
        }
    }

    /// Answer read device identification with vendor name, product code and revision.
    #[must_use]
    pub const fn with_device_identification(
        mut self,
        vendor_name: &'static str,
        product_code: &'static str,
        revision: &'static str,
    ) -> Self {
        self.device = Some([vendor_name, product_code, revision]);
        self
    }

    /// The coils.
    pub const fn coils(&self) -> &[bool; C] {
        &self.coils
    }
    /// The coils, to change.
    pub const fn coils_mut(&mut self) -> &mut [bool; C] {
        &mut self.coils
    }
    /// The discrete inputs.
    pub const fn discrete_inputs(&self) -> &[bool; D] {
        &self.discrete_inputs
    }
    /// The discrete inputs, to change.
    pub const fn discrete_inputs_mut(&mut self) -> &mut [bool; D] {
        &mut self.discrete_inputs
    }
    /// The holding registers.
    pub const fn holding_registers(&self) -> &[u16; H] {
        &self.holding_registers
    }
    /// The holding registers, to change.
    pub const fn holding_registers_mut(&mut self) -> &mut [u16; H] {
        &mut self.holding_registers
    }
    /// The input registers.
    pub const fn input_registers(&self) -> &[u16; I] {
        &self.input_registers
    }
    /// The input registers, to change.
    pub const fn input_registers_mut(&mut self) -> &mut [u16; I] {
        &mut self.input_registers
    }
}

impl<const C: usize, const D: usize, const H: usize, const I: usize> Default for Memory<C, D, H, I> {
    fn default() -> Self {
        Self::new()
    }
}

fn slice<T>(store: &[T], address: u16, count: usize) -> Result<&[T], Exception> {
    let start = usize::from(address);
    store.get(start..start + count).ok_or(Exception::IllegalDataAddress)
}

fn slice_mut<T>(store: &mut [T], address: u16, count: usize) -> Result<&mut [T], Exception> {
    let start = usize::from(address);
    store.get_mut(start..start + count).ok_or(Exception::IllegalDataAddress)
}

impl<const C: usize, const D: usize, const H: usize, const I: usize> Handler for Memory<C, D, H, I> {
    fn read_coils(&mut self, _: UnitId, span: Span, out: &mut BitsMut<'_>) -> Result<(), Exception> {
        out.copy_from(slice(&self.coils, span.address(), span.count().into())?);
        Ok(())
    }

    fn read_discrete_inputs(
        &mut self,
        _: UnitId,
        span: Span,
        out: &mut BitsMut<'_>,
    ) -> Result<(), Exception> {
        out.copy_from(slice(&self.discrete_inputs, span.address(), span.count().into())?);
        Ok(())
    }

    fn read_holding_registers(&mut self, _: UnitId, span: Span, out: &mut [u16]) -> Result<(), Exception> {
        let from = slice(&self.holding_registers, span.address(), span.count().into())?;
        out.iter_mut().zip(from).for_each(|(o, v)| *o = *v);
        Ok(())
    }

    fn read_input_registers(&mut self, _: UnitId, span: Span, out: &mut [u16]) -> Result<(), Exception> {
        let from = slice(&self.input_registers, span.address(), span.count().into())?;
        out.iter_mut().zip(from).for_each(|(o, v)| *o = *v);
        Ok(())
    }

    fn write_coils(&mut self, _: UnitId, address: u16, values: Bits<'_>) -> Result<(), Exception> {
        let to = slice_mut(&mut self.coils, address, values.len())?;
        to.iter_mut().zip(values).for_each(|(t, v)| *t = v);
        Ok(())
    }

    fn write_registers(&mut self, _: UnitId, address: u16, values: Words<'_>) -> Result<(), Exception> {
        let to = slice_mut(&mut self.holding_registers, address, values.len())?;
        to.iter_mut().zip(values).for_each(|(t, v)| *t = v);
        Ok(())
    }

    fn device_object(&self, _: UnitId, id: u8) -> Option<&[u8]> {
        self.device.and_then(|d| d.get(usize::from(id)).map(|s| s.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtu_addresses_outside_1_to_247_are_refused() {
        assert_eq!(Server::rtu(0).unwrap_err(), InvalidUnit(0));
        assert_eq!(Server::rtu(248).unwrap_err(), InvalidUnit(248));
        assert!(Server::rtu(247).unwrap().serves(UnitId(247)));
        assert!(!Server::rtu(17).unwrap().serves(UnitId(18)));
    }

    #[test]
    fn units_restricts_a_tcp_server() {
        let server = Server::tcp().units([1, 255]);
        assert!(server.serves(UnitId(1)) && server.serves(UnitId(255)));
        assert!(!server.serves(UnitId(0)) && !server.serves(UnitId(2)));
    }
}
