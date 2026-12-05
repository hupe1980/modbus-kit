//! Requests: validated when built, validated again when encoded, and decoded by a server
//! into either a request or the exception to answer.

use core::fmt;

use super::device_id::{MEI_DEVICE_ID, ReadDeviceIdCode};
use super::values::{Bits, Words};
use super::{
    EncodeError, Exception, FunctionCode, InvalidRequest, MAX_PDU, MAX_READ_BITS, MAX_READ_REGISTERS,
    MAX_READ_WRITE_READ, MAX_READ_WRITE_WRITE, MAX_WRITE_BITS, MAX_WRITE_REGISTERS, Problem, Span, Writer,
    be16, check_count, check_range, packed_len,
};

/// One request, as a client sends it or a server receives it.
///
/// Build requests with the constructors, which refuse anything the specification forbids:
///
/// ```
/// use modbus_kit::Request;
///
/// let read = Request::read_holding_registers(40_000, 10)?;
/// let write = Request::write_multiple_registers(40_100, &[50, 1])?;
/// assert!(read.is_read_only());
/// assert!(!write.is_read_only());
/// assert_eq!(write.to_string(), "write 2 holding registers at 40100");
/// # Ok::<(), modbus_kit::pdu::InvalidRequest>(())
/// ```
///
/// The fields are public so a server can match on them. A request built by hand is checked
/// again when it is encoded, so an invalid one is never sent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Request<'a> {
    /// 01: read coils.
    ReadCoils(Span),
    /// 02: read discrete inputs.
    ReadDiscreteInputs(Span),
    /// 03: read holding registers.
    ReadHoldingRegisters(Span),
    /// 04: read input registers.
    ReadInputRegisters(Span),
    /// 05: write a single coil.
    WriteSingleCoil {
        /// Coil address.
        address: u16,
        /// On or off.
        value: bool,
    },
    /// 06: write a single holding register.
    WriteSingleRegister {
        /// Register address.
        address: u16,
        /// The value.
        value: u16,
    },
    /// 15: write consecutive coils.
    WriteMultipleCoils {
        /// First coil.
        address: u16,
        /// 1–1968 values.
        values: Bits<'a>,
    },
    /// 16: write consecutive holding registers.
    WriteMultipleRegisters {
        /// First register.
        address: u16,
        /// 1–123 values.
        values: Words<'a>,
    },
    /// 22: set a register to `(current AND and_mask) OR (or_mask AND NOT and_mask)`.
    MaskWriteRegister {
        /// Register address.
        address: u16,
        /// Bits to keep.
        and_mask: u16,
        /// Bits to set among those not kept.
        or_mask: u16,
    },
    /// 23: write, then read, holding registers in one transaction.
    ReadWriteMultipleRegisters {
        /// What to read (1–125), after the write.
        read: Span,
        /// First register to write.
        write_address: u16,
        /// 1–121 values.
        values: Words<'a>,
    },
    /// 43/14: read device identification.
    ReadDeviceIdentification {
        /// Which objects.
        code: ReadDeviceIdCode,
        /// The first object (stream access) or the one object (individual access).
        object: u8,
    },
    /// Any other function, as raw bytes after the function code.
    Custom {
        /// The function code: not 0, no exception bit, and not one this crate types
        /// (43 is allowed for MEI types other than 14).
        function: u8,
        /// The data after the function code.
        data: &'a [u8],
    },
}

impl<'a> Request<'a> {
    /// 01: read `count` (1–2000) coils from `address`.
    pub fn read_coils(address: u16, count: u16) -> Result<Self, InvalidRequest> {
        Ok(Self::ReadCoils(span(FunctionCode::READ_COILS, address, count, MAX_READ_BITS)?))
    }

    /// 02: read `count` (1–2000) discrete inputs from `address`.
    pub fn read_discrete_inputs(address: u16, count: u16) -> Result<Self, InvalidRequest> {
        Ok(Self::ReadDiscreteInputs(span(FunctionCode::READ_DISCRETE_INPUTS, address, count, MAX_READ_BITS)?))
    }

    /// 03: read `count` (1–125) holding registers from `address`.
    pub fn read_holding_registers(address: u16, count: u16) -> Result<Self, InvalidRequest> {
        Ok(Self::ReadHoldingRegisters(span(
            FunctionCode::READ_HOLDING_REGISTERS,
            address,
            count,
            MAX_READ_REGISTERS,
        )?))
    }

    /// 04: read `count` (1–125) input registers from `address`.
    pub fn read_input_registers(address: u16, count: u16) -> Result<Self, InvalidRequest> {
        Ok(Self::ReadInputRegisters(span(
            FunctionCode::READ_INPUT_REGISTERS,
            address,
            count,
            MAX_READ_REGISTERS,
        )?))
    }

    /// 05: switch one coil on or off.
    pub const fn write_single_coil(address: u16, value: bool) -> Self {
        Self::WriteSingleCoil { address, value }
    }

    /// 06: write one holding register.
    pub const fn write_single_register(address: u16, value: u16) -> Self {
        Self::WriteSingleRegister { address, value }
    }

    /// 15: write 1–1968 coils from `address`.
    pub fn write_multiple_coils(address: u16, values: impl Into<Bits<'a>>) -> Result<Self, InvalidRequest> {
        let r = Self::WriteMultipleCoils { address, values: values.into() };
        r.validate()?;
        Ok(r)
    }

    /// 16: write 1–123 holding registers from `address`.
    pub fn write_multiple_registers(
        address: u16,
        values: impl Into<Words<'a>>,
    ) -> Result<Self, InvalidRequest> {
        let r = Self::WriteMultipleRegisters { address, values: values.into() };
        r.validate()?;
        Ok(r)
    }

    /// 22: change some bits of one holding register.
    pub const fn mask_write_register(address: u16, and_mask: u16, or_mask: u16) -> Self {
        Self::MaskWriteRegister { address, and_mask, or_mask }
    }

    /// 23: write `values` (1–121) at `write_address`, then read `read_count` (1–125) from
    /// `read_address`.
    pub fn read_write_multiple_registers(
        read_address: u16,
        read_count: u16,
        write_address: u16,
        values: impl Into<Words<'a>>,
    ) -> Result<Self, InvalidRequest> {
        let f = FunctionCode::READ_WRITE_MULTIPLE_REGISTERS;
        let read = span(f, read_address, read_count, MAX_READ_WRITE_READ)?;
        let r = Self::ReadWriteMultipleRegisters { read, write_address, values: values.into() };
        r.validate()?;
        Ok(r)
    }

    /// 43/14: read device identification objects.
    pub const fn read_device_identification(code: ReadDeviceIdCode, object: u8) -> Self {
        Self::ReadDeviceIdentification { code, object }
    }

    /// Any function this crate does not type, as raw bytes.
    pub fn custom(function: u8, data: &'a [u8]) -> Result<Self, InvalidRequest> {
        let r = Self::Custom { function, data };
        r.validate()?;
        Ok(r)
    }

    /// The function code.
    pub const fn function(&self) -> FunctionCode {
        match self {
            Self::ReadCoils(_) => FunctionCode::READ_COILS,
            Self::ReadDiscreteInputs(_) => FunctionCode::READ_DISCRETE_INPUTS,
            Self::ReadHoldingRegisters(_) => FunctionCode::READ_HOLDING_REGISTERS,
            Self::ReadInputRegisters(_) => FunctionCode::READ_INPUT_REGISTERS,
            Self::WriteSingleCoil { .. } => FunctionCode::WRITE_SINGLE_COIL,
            Self::WriteSingleRegister { .. } => FunctionCode::WRITE_SINGLE_REGISTER,
            Self::WriteMultipleCoils { .. } => FunctionCode::WRITE_MULTIPLE_COILS,
            Self::WriteMultipleRegisters { .. } => FunctionCode::WRITE_MULTIPLE_REGISTERS,
            Self::MaskWriteRegister { .. } => FunctionCode::MASK_WRITE_REGISTER,
            Self::ReadWriteMultipleRegisters { .. } => FunctionCode::READ_WRITE_MULTIPLE_REGISTERS,
            Self::ReadDeviceIdentification { .. } => FunctionCode::ENCAPSULATED_INTERFACE,
            Self::Custom { function, .. } => FunctionCode(*function),
        }
    }

    /// Whether the request changes nothing on the device (01–04, 43/14), so repeating it
    /// after a lost reply is harmless. The crate never retries; this is for your policy.
    pub const fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::ReadCoils(_)
                | Self::ReadDiscreteInputs(_)
                | Self::ReadHoldingRegisters(_)
                | Self::ReadInputRegisters(_)
                | Self::ReadDeviceIdentification { .. }
        )
    }

    /// Whether the request changes the device (05, 06, 15, 16, 22, 23).
    pub const fn is_write(&self) -> bool {
        matches!(
            self,
            Self::WriteSingleCoil { .. }
                | Self::WriteSingleRegister { .. }
                | Self::WriteMultipleCoils { .. }
                | Self::WriteMultipleRegisters { .. }
                | Self::MaskWriteRegister { .. }
                | Self::ReadWriteMultipleRegisters { .. }
        )
    }

    /// Whether the request may be broadcast on a serial line: a write that reads nothing
    /// back (05, 06, 15, 16, 22). 23 reads, and a broadcast is never answered.
    pub const fn may_broadcast(&self) -> bool {
        self.is_write() && !matches!(self, Self::ReadWriteMultipleRegisters { .. })
    }

    /// Check every limit of the specification.
    pub fn validate(&self) -> Result<(), InvalidRequest> {
        let f = self.function();
        match *self {
            Self::ReadCoils(s) | Self::ReadDiscreteInputs(s) => {
                check_count(f, s.count().into(), MAX_READ_BITS)
            }
            Self::ReadHoldingRegisters(s) | Self::ReadInputRegisters(s) => {
                check_count(f, s.count().into(), MAX_READ_REGISTERS)
            }
            Self::WriteSingleCoil { .. }
            | Self::WriteSingleRegister { .. }
            | Self::MaskWriteRegister { .. }
            | Self::ReadDeviceIdentification { .. } => Ok(()),
            Self::WriteMultipleCoils { address, values } => {
                check_count(f, values.len(), MAX_WRITE_BITS)?;
                check_range(f, address, values.len())
            }
            Self::WriteMultipleRegisters { address, values } => {
                check_count(f, values.len(), MAX_WRITE_REGISTERS)?;
                check_range(f, address, values.len())
            }
            Self::ReadWriteMultipleRegisters { read, write_address, values } => {
                check_count(f, read.count().into(), MAX_READ_WRITE_READ)?;
                check_count(f, values.len(), MAX_READ_WRITE_WRITE)?;
                check_range(f, write_address, values.len())
            }
            Self::Custom { function, data } => {
                let typed = FunctionCode(function).is_typed()
                    && !(function == FunctionCode::ENCAPSULATED_INTERFACE.0
                        && data.first() != Some(&MEI_DEVICE_ID));
                if function == 0 || function & 0x80 != 0 || typed {
                    return Err(InvalidRequest::new(f, Problem::CustomFunction(function)));
                }
                if 1 + data.len() > MAX_PDU {
                    return Err(InvalidRequest::new(f, Problem::PduTooLong { len: 1 + data.len() }));
                }
                Ok(())
            }
        }
    }

    /// Encode the PDU (function code and data) into `out`; returns its length.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        self.validate()?;
        let mut w = Writer::new(out);
        w.u8(self.function().0)?;
        match *self {
            Self::ReadCoils(s)
            | Self::ReadDiscreteInputs(s)
            | Self::ReadHoldingRegisters(s)
            | Self::ReadInputRegisters(s) => {
                w.u16(s.address())?;
                w.u16(s.count())?;
            }
            Self::WriteSingleCoil { address, value } => {
                w.u16(address)?;
                w.u16(if value { 0xFF00 } else { 0x0000 })?;
            }
            Self::WriteSingleRegister { address, value } => {
                w.u16(address)?;
                w.u16(value)?;
            }
            Self::WriteMultipleCoils { address, values } => {
                w.u16(address)?;
                w.u16(values.len() as u16)?;
                w.u8(packed_len(values.len()) as u8)?;
                values.write_packed(&mut w)?;
            }
            Self::WriteMultipleRegisters { address, values } => {
                w.u16(address)?;
                w.u16(values.len() as u16)?;
                w.u8((values.len() * 2) as u8)?;
                values.write_be(&mut w)?;
            }
            Self::MaskWriteRegister { address, and_mask, or_mask } => {
                w.u16(address)?;
                w.u16(and_mask)?;
                w.u16(or_mask)?;
            }
            Self::ReadWriteMultipleRegisters { read, write_address, values } => {
                w.u16(read.address())?;
                w.u16(read.count())?;
                w.u16(write_address)?;
                w.u16(values.len() as u16)?;
                w.u8((values.len() * 2) as u8)?;
                values.write_be(&mut w)?;
            }
            Self::ReadDeviceIdentification { code, object } => {
                w.u8(MEI_DEVICE_ID)?;
                w.u8(code as u8)?;
                w.u8(object)?;
            }
            Self::Custom { data, .. } => w.bytes(data)?,
        }
        Ok(w.len())
    }

    /// Decode a request PDU, as a server does. `Err` is the exception to answer, chosen in
    /// the specification's order: unknown function → 01, structure or quantity → 03,
    /// address range → 02 ([AP §6], state diagrams).
    ///
    /// A function this crate does not type decodes as [`Request::Custom`].
    ///
    /// [AP §6]: https://modbus.org/modbus-specifications
    pub fn decode(pdu: &'a [u8]) -> Result<Self, Exception> {
        let Some((&function, data)) = pdu.split_first() else {
            return Err(Exception::IllegalFunction);
        };
        if function == 0 || function & 0x80 != 0 {
            return Err(Exception::IllegalFunction);
        }
        if pdu.len() > MAX_PDU {
            return Err(Exception::IllegalDataValue);
        }
        let f = FunctionCode(function);
        let exact = |n: usize| if data.len() == n { Ok(()) } else { Err(Exception::IllegalDataValue) };
        let word = |at: usize| be16(data, at).ok_or(Exception::IllegalDataValue);
        let read = |max: u16| -> Result<Span, Exception> {
            exact(4)?;
            span_for_server(word(0)?, word(2)?, max)
        };
        Ok(match f {
            FunctionCode::READ_COILS => Self::ReadCoils(read(MAX_READ_BITS)?),
            FunctionCode::READ_DISCRETE_INPUTS => Self::ReadDiscreteInputs(read(MAX_READ_BITS)?),
            FunctionCode::READ_HOLDING_REGISTERS => Self::ReadHoldingRegisters(read(MAX_READ_REGISTERS)?),
            FunctionCode::READ_INPUT_REGISTERS => Self::ReadInputRegisters(read(MAX_READ_REGISTERS)?),
            FunctionCode::WRITE_SINGLE_COIL => {
                exact(4)?;
                let value = match word(2)? {
                    0xFF00 => true,
                    0x0000 => false,
                    _ => return Err(Exception::IllegalDataValue),
                };
                Self::WriteSingleCoil { address: word(0)?, value }
            }
            FunctionCode::WRITE_SINGLE_REGISTER => {
                exact(4)?;
                Self::WriteSingleRegister { address: word(0)?, value: word(2)? }
            }
            FunctionCode::WRITE_MULTIPLE_COILS => {
                let (address, count) = (word(0)?, word(2)?);
                let byte_count = usize::from(*data.get(4).ok_or(Exception::IllegalDataValue)?);
                if count == 0 || count > MAX_WRITE_BITS || byte_count != packed_len(count.into()) {
                    return Err(Exception::IllegalDataValue);
                }
                exact(5 + byte_count)?;
                span_for_server(address, count, MAX_WRITE_BITS)?;
                let values = Bits::from_packed(data.get(5..).unwrap_or_default(), count)
                    .ok_or(Exception::IllegalDataValue)?;
                Self::WriteMultipleCoils { address, values }
            }
            FunctionCode::WRITE_MULTIPLE_REGISTERS => {
                let (address, count) = (word(0)?, word(2)?);
                let byte_count = usize::from(*data.get(4).ok_or(Exception::IllegalDataValue)?);
                if count == 0 || count > MAX_WRITE_REGISTERS || byte_count != usize::from(count) * 2 {
                    return Err(Exception::IllegalDataValue);
                }
                exact(5 + byte_count)?;
                span_for_server(address, count, MAX_WRITE_REGISTERS)?;
                let values = Words::from_be_bytes(data.get(5..).unwrap_or_default())
                    .ok_or(Exception::IllegalDataValue)?;
                Self::WriteMultipleRegisters { address, values }
            }
            FunctionCode::MASK_WRITE_REGISTER => {
                exact(6)?;
                Self::MaskWriteRegister { address: word(0)?, and_mask: word(2)?, or_mask: word(4)? }
            }
            FunctionCode::READ_WRITE_MULTIPLE_REGISTERS => {
                let (ra, rc, wa, wc) = (word(0)?, word(2)?, word(4)?, word(6)?);
                let byte_count = usize::from(*data.get(8).ok_or(Exception::IllegalDataValue)?);
                if rc == 0
                    || rc > MAX_READ_WRITE_READ
                    || wc == 0
                    || wc > MAX_READ_WRITE_WRITE
                    || byte_count != usize::from(wc) * 2
                {
                    return Err(Exception::IllegalDataValue);
                }
                exact(9 + byte_count)?;
                let read = span_for_server(ra, rc, MAX_READ_WRITE_READ)?;
                span_for_server(wa, wc, MAX_READ_WRITE_WRITE)?;
                let values = Words::from_be_bytes(data.get(9..).unwrap_or_default())
                    .ok_or(Exception::IllegalDataValue)?;
                Self::ReadWriteMultipleRegisters { read, write_address: wa, values }
            }
            FunctionCode::ENCAPSULATED_INTERFACE if data.first() == Some(&MEI_DEVICE_ID) => {
                exact(3)?;
                let &[_, code, object] = data else { return Err(Exception::IllegalDataValue) };
                let code = ReadDeviceIdCode::from_u8(code).ok_or(Exception::IllegalDataValue)?;
                Self::ReadDeviceIdentification { code, object }
            }
            _ => Self::Custom { function, data },
        })
    }
}

fn span(function: FunctionCode, address: u16, count: u16, max: u16) -> Result<Span, InvalidRequest> {
    check_count(function, count.into(), max)?;
    check_range(function, address, count.into())?;
    Span::new(address, count)
        .ok_or(InvalidRequest::new(function, Problem::AddressOverflow { address, count: 0 }))
}

/// The server's order: quantity (03) before address range (02).
fn span_for_server(address: u16, count: u16, max: u16) -> Result<Span, Exception> {
    if count == 0 || count > max {
        return Err(Exception::IllegalDataValue);
    }
    Span::new(address, count).ok_or(Exception::IllegalDataAddress)
}

impl fmt::Display for Request<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::ReadCoils(s) => write!(f, "read {}", Plural(s, "coil")),
            Self::ReadDiscreteInputs(s) => write!(f, "read {}", Plural(s, "discrete input")),
            Self::ReadHoldingRegisters(s) => write!(f, "read {}", Plural(s, "holding register")),
            Self::ReadInputRegisters(s) => write!(f, "read {}", Plural(s, "input register")),
            Self::WriteSingleCoil { address, value } => {
                write!(f, "switch coil {address} {}", if value { "on" } else { "off" })
            }
            Self::WriteSingleRegister { address, value } => {
                write!(f, "write {value} to holding register {address}")
            }
            Self::WriteMultipleCoils { address, values } => {
                write!(f, "write {} at {address}", Count(values.len(), "coil"))
            }
            Self::WriteMultipleRegisters { address, values } => {
                write!(f, "write {} at {address}", Count(values.len(), "holding register"))
            }
            Self::MaskWriteRegister { address, and_mask, or_mask } => {
                write!(f, "mask holding register {address} with and {and_mask:#06x} or {or_mask:#06x}")
            }
            Self::ReadWriteMultipleRegisters { read, write_address, values } => write!(
                f,
                "write {} at {write_address}, then read {}",
                Count(values.len(), "holding register"),
                Plural(read, "holding register")
            ),
            Self::ReadDeviceIdentification { code, object } => {
                write!(f, "read device identification ({code}) from object {object:#04x}")
            }
            Self::Custom { function, data } => {
                write!(f, "function {function:#04x} with {} data bytes", data.len())
            }
        }
    }
}

/// `n` and the noun, plural unless `n` is 1.
struct Count(usize, &'static str);

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = if self.0 == 1 { "" } else { "s" };
        write!(f, "{} {}{s}", self.0, self.1)
    }
}

/// A span's count and noun, and its address.
struct Plural(Span, &'static str);

impl fmt::Display for Plural {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", Count(self.0.count().into(), self.1), self.0.address())
    }
}
