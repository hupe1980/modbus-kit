//! The protocol data unit: function codes, requests, responses and exceptions, with every
//! limit of the specification enforced both ways.
//!
//! # Addresses
//!
//! Every address here is the 0-based address that goes on the wire ([AP §4.4]). Vendor
//! manuals often print the data-model number instead, and they disagree on the offset:
//!
//! | Manual says | Space | Address to use |
//! |---|---|---|
//! | 40001 / 4x0001 / "holding register 1" | holding | `0` (most vendors) |
//! | 40001 where the manual also lists 40000 | holding | `1` |
//! | 30001 / 3x0001 | input | `0` |
//! | 00001 / 0x0001 | coil | `0` |
//! | 10001 / 1x0001 | discrete input | `0` |
//!
//! When in doubt, read a register whose value you know (SunSpec's `SunS` marker at
//! address 40000) and adjust by one.
//!
//! [AP §4.4]: https://modbus.org/modbus-specifications

mod device_id;
mod request;
mod response;
mod values;

use core::fmt;

pub use device_id::{DeviceIdentification, Object, Objects, ReadDeviceIdCode};
pub use request::Request;
pub use response::Response;
pub use values::{Bits, BitsIter, BitsMut, Coils, Registers, TooMany, Words, WordsIter};

pub(crate) use response::Expect;

/// The largest PDU: function code and data ([AP §4.1]).
pub const MAX_PDU: usize = 253;
/// Coils or discrete inputs per read (01, 02).
pub const MAX_READ_BITS: u16 = 2000;
/// Coils per write (15).
pub const MAX_WRITE_BITS: u16 = 1968;
/// Registers per read (03, 04).
pub const MAX_READ_REGISTERS: u16 = 125;
/// Registers per write (16).
pub const MAX_WRITE_REGISTERS: u16 = 123;
/// Registers read by function 23.
pub const MAX_READ_WRITE_READ: u16 = 125;
/// Registers written by function 23.
pub const MAX_READ_WRITE_WRITE: u16 = 121;

/// A function code.
///
/// ```
/// use modbus_kit::FunctionCode;
///
/// assert_eq!(FunctionCode::READ_HOLDING_REGISTERS.to_string(), "read holding registers (0x03)");
/// assert_eq!(FunctionCode(0x41).to_string(), "function 0x41");
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct FunctionCode(pub u8);

impl FunctionCode {
    /// 01.
    pub const READ_COILS: Self = Self(0x01);
    /// 02.
    pub const READ_DISCRETE_INPUTS: Self = Self(0x02);
    /// 03.
    pub const READ_HOLDING_REGISTERS: Self = Self(0x03);
    /// 04.
    pub const READ_INPUT_REGISTERS: Self = Self(0x04);
    /// 05.
    pub const WRITE_SINGLE_COIL: Self = Self(0x05);
    /// 06.
    pub const WRITE_SINGLE_REGISTER: Self = Self(0x06);
    /// 15 (0x0F).
    pub const WRITE_MULTIPLE_COILS: Self = Self(0x0F);
    /// 16 (0x10).
    pub const WRITE_MULTIPLE_REGISTERS: Self = Self(0x10);
    /// 22 (0x16).
    pub const MASK_WRITE_REGISTER: Self = Self(0x16);
    /// 23 (0x17).
    pub const READ_WRITE_MULTIPLE_REGISTERS: Self = Self(0x17);
    /// 43 (0x2B), the encapsulated interface; MEI type 14 is device identification.
    pub const ENCAPSULATED_INTERFACE: Self = Self(0x2B);

    /// The specification's name for a function this crate types, if it is one.
    pub const fn name(self) -> Option<&'static str> {
        Some(match self.0 {
            0x01 => "read coils",
            0x02 => "read discrete inputs",
            0x03 => "read holding registers",
            0x04 => "read input registers",
            0x05 => "write single coil",
            0x06 => "write single register",
            0x0F => "write multiple coils",
            0x10 => "write multiple registers",
            0x16 => "mask write register",
            0x17 => "read/write multiple registers",
            0x2B => "encapsulated interface",
            _ => return None,
        })
    }

    /// Whether the exception bit (0x80) is set.
    pub const fn is_exception(self) -> bool {
        self.0 & 0x80 != 0
    }

    /// Whether this crate decodes the function (the rest pass through as raw bytes).
    pub const fn is_typed(self) -> bool {
        self.name().is_some()
    }
}

impl fmt::Display for FunctionCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(name) => write!(f, "{name} ({:#04x})", self.0),
            None => write!(f, "function {:#04x}", self.0),
        }
    }
}

impl From<u8> for FunctionCode {
    fn from(code: u8) -> Self {
        Self(code)
    }
}

/// The device's refusal: an exception response ([AP §7]).
///
/// A refusal is an answer, not a broken frame: `IllegalDataAddress` is how a SunSpec device
/// says "no more models here", and it must be told apart from `ServerDeviceFailure`.
///
/// ```
/// use modbus_kit::Exception;
///
/// assert_eq!(Exception::from(0x02), Exception::IllegalDataAddress);
/// assert_eq!(Exception::IllegalDataAddress.to_string(), "illegal data address (0x02)");
/// assert_eq!(Exception::from(0x42), Exception::Other(0x42));
/// assert_eq!(Exception::Other(0x02), Exception::IllegalDataAddress);
/// ```
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Exception {
    /// 01: the function is not supported, or (Modbus/TCP Security) the client's role may
    /// not make this request, reads included.
    IllegalFunction,
    /// 02: the address, or address + quantity, is outside the device's data.
    IllegalDataAddress,
    /// 03: the request's structure is wrong (quantity, byte count, value).
    IllegalDataValue,
    /// 04: the device failed while performing the action.
    ServerDeviceFailure,
    /// 05: accepted, will take long; poll later.
    Acknowledge,
    /// 06: busy; try again later.
    ServerDeviceBusy,
    /// 07: negative acknowledge (legacy, still sent by some devices).
    NegativeAcknowledge,
    /// 08: memory parity error (file records).
    MemoryParityError,
    /// 0A: the gateway has no path to the target.
    GatewayPathUnavailable,
    /// 0B: the target behind the gateway did not answer (often: wrong unit).
    GatewayTargetDeviceFailedToRespond,
    /// Any other code, kept as its number. Equal to the named variant of the same code:
    /// `Other(2) == IllegalDataAddress`.
    Other(u8),
}

/// Exceptions compare by their code on the wire.
impl PartialEq for Exception {
    fn eq(&self, other: &Self) -> bool {
        self.code() == other.code()
    }
}

impl Eq for Exception {}

impl core::hash::Hash for Exception {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.code().hash(state);
    }
}

impl Exception {
    /// The code on the wire.
    pub const fn code(self) -> u8 {
        match self {
            Self::IllegalFunction => 0x01,
            Self::IllegalDataAddress => 0x02,
            Self::IllegalDataValue => 0x03,
            Self::ServerDeviceFailure => 0x04,
            Self::Acknowledge => 0x05,
            Self::ServerDeviceBusy => 0x06,
            Self::NegativeAcknowledge => 0x07,
            Self::MemoryParityError => 0x08,
            Self::GatewayPathUnavailable => 0x0A,
            Self::GatewayTargetDeviceFailedToRespond => 0x0B,
            Self::Other(code) => code,
        }
    }

    /// The exception for a code.
    pub const fn from_code(code: u8) -> Self {
        match code {
            0x01 => Self::IllegalFunction,
            0x02 => Self::IllegalDataAddress,
            0x03 => Self::IllegalDataValue,
            0x04 => Self::ServerDeviceFailure,
            0x05 => Self::Acknowledge,
            0x06 => Self::ServerDeviceBusy,
            0x07 => Self::NegativeAcknowledge,
            0x08 => Self::MemoryParityError,
            0x0A => Self::GatewayPathUnavailable,
            0x0B => Self::GatewayTargetDeviceFailedToRespond,
            other => Self::Other(other),
        }
    }

    /// Whether asking again later may succeed: busy and the two gateway codes. Not
    /// acknowledge (05): the device accepted the request and is still carrying it out, so
    /// sending a write again would run it twice. The crate never retries by itself.
    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::ServerDeviceBusy | Self::GatewayPathUnavailable | Self::GatewayTargetDeviceFailedToRespond
        )
    }

    const fn description(self) -> &'static str {
        match self {
            Self::IllegalFunction => "illegal function",
            Self::IllegalDataAddress => "illegal data address",
            Self::IllegalDataValue => "illegal data value",
            Self::ServerDeviceFailure => "server device failure",
            Self::Acknowledge => "acknowledge",
            Self::ServerDeviceBusy => "server device busy",
            Self::NegativeAcknowledge => "negative acknowledge",
            Self::MemoryParityError => "memory parity error",
            Self::GatewayPathUnavailable => "gateway path unavailable",
            Self::GatewayTargetDeviceFailedToRespond => "gateway target device failed to respond",
            Self::Other(_) => "exception",
        }
    }
}

impl From<u8> for Exception {
    fn from(code: u8) -> Self {
        Self::from_code(code)
    }
}

impl fmt::Display for Exception {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({:#04x})", self.description(), self.code())
    }
}

impl core::error::Error for Exception {}

/// A start address and a count, validated: `count ≥ 1` and the range stays within
/// `0..=0xFFFF`. The per-function maximum is checked where the function is known.
///
/// ```
/// use modbus_kit::Span;
///
/// let span = Span::new(40_000, 10).unwrap();
/// assert_eq!(span.end(), 40_009);
/// assert!(Span::new(0xFFFF, 2).is_none());
/// assert!(Span::new(0, 0).is_none());
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Span {
    address: u16,
    count: u16,
}

impl Span {
    /// A span, or `None` when `count` is 0 or the range runs past `0xFFFF`.
    pub const fn new(address: u16, count: u16) -> Option<Self> {
        if count == 0 || address as u32 + count as u32 - 1 > 0xFFFF {
            return None;
        }
        Some(Self { address, count })
    }

    /// The first address.
    pub const fn address(self) -> u16 {
        self.address
    }

    /// How many.
    pub const fn count(self) -> u16 {
        self.count
    }

    /// The last address, inclusive.
    pub const fn end(self) -> u16 {
        self.address + (self.count - 1)
    }

    /// Whether `address` lies in the span.
    pub const fn contains(self, address: u16) -> bool {
        address >= self.address && address <= self.end()
    }

    /// The span as a range of `usize` indices, for slicing a store.
    pub fn indices(self) -> core::ops::Range<usize> {
        usize::from(self.address)..usize::from(self.address) + usize::from(self.count)
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.count, self.address)
    }
}

/// A request the specification forbids. Nothing was encoded or sent.
///
/// ```
/// use modbus_kit::Request;
///
/// let err = Request::read_holding_registers(0, 126).unwrap_err();
/// assert_eq!(err.to_string(), "read holding registers (0x03): count 126 exceeds the maximum of 125");
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InvalidRequest {
    /// The function asked for.
    pub function: FunctionCode,
    /// What is wrong with it.
    pub problem: Problem,
}

/// What makes a request invalid.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Problem {
    /// The quantity is outside the function's range.
    Count {
        /// The quantity asked for.
        count: usize,
        /// The smallest allowed.
        min: usize,
        /// The largest allowed.
        max: usize,
    },
    /// Address + count − 1 is past `0xFFFF`.
    AddressOverflow {
        /// The first address.
        address: u16,
        /// The quantity.
        count: usize,
    },
    /// A read device identification code other than 1–4.
    DeviceIdCode(u8),
    /// A custom function code that is 0, has the exception bit, or is typed by this crate.
    CustomFunction(u8),
    /// A custom request longer than the 253-byte PDU.
    PduTooLong {
        /// The PDU length it would have.
        len: usize,
    },
    /// A serial address in the reserved range 248–255.
    ReservedUnit(u8),
    /// A broadcast (serial address 0) of a function that reads: everything but 05, 06,
    /// 15, 16 and 22.
    BroadcastRead,
    /// Serial address 0, the broadcast, asked through a call that waits for an answer:
    /// no device answers a broadcast.
    BroadcastUnit,
}

impl InvalidRequest {
    pub(crate) const fn new(function: FunctionCode, problem: Problem) -> Self {
        Self { function, problem }
    }
}

impl fmt::Display for InvalidRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.function)?;
        match self.problem {
            Problem::Count { count, min, .. } if count < min => {
                write!(f, "count {count} is below the minimum of {min}")
            }
            Problem::Count { count, max, .. } => write!(f, "count {count} exceeds the maximum of {max}"),
            Problem::AddressOverflow { address, count } => {
                write!(f, "address {address} + count {count} runs past 0xFFFF")
            }
            Problem::DeviceIdCode(code) => write!(f, "read device id code {code} is not 1–4"),
            Problem::CustomFunction(code) => write!(
                f,
                "{code:#04x} cannot be sent as a custom function (0, exception bit, or typed by this crate)"
            ),
            Problem::PduTooLong { len } => write!(f, "the PDU would be {len} bytes, more than {MAX_PDU}"),
            Problem::ReservedUnit(unit) => write!(f, "serial address {unit} is reserved (248–255)"),
            Problem::BroadcastRead => {
                f.write_str("only writes that read nothing (05, 06, 15, 16, 22) can be broadcast")
            }
            Problem::BroadcastUnit => {
                f.write_str("address 0 is the broadcast, which no device answers: use broadcast()")
            }
        }
    }
}

impl core::error::Error for InvalidRequest {}

/// A received frame that breaks the protocol.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum ProtocolError {
    /// The PDU is shorter or longer than its function implies.
    Length {
        /// The length the function implies.
        expected: usize,
        /// The length received.
        actual: usize,
    },
    /// The reply's function code is not the request's.
    Function {
        /// The request's function code.
        expected: u8,
        /// The reply's.
        actual: u8,
    },
    /// The byte count disagrees with the quantity asked for.
    ByteCount {
        /// The byte count the quantity implies.
        expected: usize,
        /// The byte count received.
        actual: usize,
    },
    /// A write reply does not echo the request.
    EchoMismatch,
    /// A single-coil value other than `0xFF00` or `0x0000`.
    CoilValue(u16),
    /// A device identification reply whose object list is malformed.
    DeviceIdentification,
    /// A TCP length field outside 2–254: the stream cannot be resynchronised.
    BrokenStream {
        /// The length field.
        length: u16,
    },
    /// TCP: the reply to this request names another unit. The blocking client reports it
    /// instead of waiting out the timeout; the reply is not used.
    Unit {
        /// The unit asked.
        expected: u8,
        /// The unit in the reply.
        actual: u8,
    },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Length { expected, actual } => {
                write!(f, "PDU of {actual} bytes where {expected} were expected")
            }
            Self::Function { expected, actual } => {
                write!(f, "reply to function {actual:#04x} where {expected:#04x} was asked")
            }
            Self::ByteCount { expected, actual } => {
                write!(f, "byte count {actual} where the quantity asked for needs {expected}")
            }
            Self::EchoMismatch => f.write_str("write reply does not echo the request"),
            Self::CoilValue(v) => write!(f, "coil value {v:#06x} is neither 0xff00 nor 0x0000"),
            Self::DeviceIdentification => f.write_str("malformed device identification object list"),
            Self::BrokenStream { length } => {
                write!(f, "MBAP length {length} is outside 2–254; the stream cannot be resynchronised")
            }
            Self::Unit { expected, actual } => {
                write!(f, "the reply names unit {actual}, not unit {expected}, which was asked")
            }
        }
    }
}

impl core::error::Error for ProtocolError {}

/// Why a frame could not be encoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum EncodeError {
    /// The request or response breaks the specification.
    Invalid(InvalidRequest),
    /// The output buffer is too small; [`crate::MAX_ADU`] bytes always suffice.
    BufferTooSmall {
        /// The bytes needed.
        needed: usize,
    },
    /// A PDU outside 1–253 bytes.
    PduLength {
        /// Its length.
        len: usize,
    },
}

impl From<InvalidRequest> for EncodeError {
    fn from(e: InvalidRequest) -> Self {
        Self::Invalid(e)
    }
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(e) => e.fmt(f),
            Self::BufferTooSmall { needed } => write!(f, "output buffer too small: {needed} bytes needed"),
            Self::PduLength { len } => write!(f, "PDU of {len} bytes is outside 1–{MAX_PDU}"),
        }
    }
}

impl core::error::Error for EncodeError {}

/// Writes into a caller's buffer without panicking.
pub(crate) struct Writer<'o> {
    out: &'o mut [u8],
    len: usize,
}

impl<'o> Writer<'o> {
    pub(crate) fn new(out: &'o mut [u8]) -> Self {
        Self { out, len: 0 }
    }

    pub(crate) fn u8(&mut self, b: u8) -> Result<(), EncodeError> {
        match self.out.get_mut(self.len) {
            Some(slot) => {
                *slot = b;
                self.len += 1;
                Ok(())
            }
            None => Err(EncodeError::BufferTooSmall { needed: self.len + 1 }),
        }
    }

    pub(crate) fn u16(&mut self, v: u16) -> Result<(), EncodeError> {
        let [hi, lo] = v.to_be_bytes();
        self.u8(hi)?;
        self.u8(lo)
    }

    pub(crate) fn bytes(&mut self, b: &[u8]) -> Result<(), EncodeError> {
        let end = self.len + b.len();
        match self.out.get_mut(self.len..end) {
            Some(slot) => {
                copy(slot, b);
                self.len = end;
                Ok(())
            }
            None => Err(EncodeError::BufferTooSmall { needed: end }),
        }
    }

    pub(crate) const fn len(&self) -> usize {
        self.len
    }
}

/// Copy `src` into the start of `dst`, as far as both go. Unlike `copy_from_slice` it has
/// no panic path, which keeps the core provably panic-free.
pub(crate) fn copy(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d = *s;
    }
}

/// Big-endian `u16` at `at`, if present.
pub(crate) fn be16(b: &[u8], at: usize) -> Option<u16> {
    match (b.get(at), b.get(at + 1)) {
        (Some(&hi), Some(&lo)) => Some(u16::from_be_bytes([hi, lo])),
        _ => None,
    }
}

/// Bytes needed for `n` packed bits.
pub(crate) const fn packed_len(n: usize) -> usize {
    n.div_ceil(8)
}

pub(crate) fn check_count(function: FunctionCode, count: usize, max: u16) -> Result<(), InvalidRequest> {
    if count == 0 || count > usize::from(max) {
        return Err(InvalidRequest::new(function, Problem::Count { count, min: 1, max: usize::from(max) }));
    }
    Ok(())
}

pub(crate) fn check_range(function: FunctionCode, address: u16, count: usize) -> Result<(), InvalidRequest> {
    if usize::from(address) + count > 0x1_0000 {
        return Err(InvalidRequest::new(function, Problem::AddressOverflow { address, count }));
    }
    Ok(())
}
