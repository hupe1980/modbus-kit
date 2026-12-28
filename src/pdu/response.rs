//! Responses, decoded against the request they answer.

use super::device_id::{DeviceIdentification, ReadDeviceIdCode};
use super::values::{Bits, Words};
use super::{
    EncodeError, Exception, FunctionCode, InvalidRequest, MAX_PDU, MAX_READ_BITS, MAX_READ_REGISTERS,
    MAX_WRITE_BITS, MAX_WRITE_REGISTERS, Problem, ProtocolError, Request, Writer, be16, packed_len,
};

/// One response, borrowed from the received frame.
///
/// ```
/// use modbus_kit::{Request, Response};
///
/// let request = Request::read_holding_registers(40_000, 2)?;
/// let pdu = [0x03, 0x04, 0x53, 0x75, 0x6e, 0x53];
/// let response = Response::decode(&pdu, &request)?.expect("not an exception");
/// assert_eq!(response.registers().unwrap(), [0x5375, 0x6e53]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Response<'a> {
    /// 01: the coils asked for.
    ReadCoils(Bits<'a>),
    /// 02: the discrete inputs asked for.
    ReadDiscreteInputs(Bits<'a>),
    /// 03: the holding registers asked for.
    ReadHoldingRegisters(Words<'a>),
    /// 04: the input registers asked for.
    ReadInputRegisters(Words<'a>),
    /// 05: the echo of a single-coil write.
    WriteSingleCoil {
        /// Coil address.
        address: u16,
        /// Value written.
        value: bool,
    },
    /// 06: the echo of a single-register write.
    WriteSingleRegister {
        /// Register address.
        address: u16,
        /// Value written.
        value: u16,
    },
    /// 15: address and count written. A write reply never carries the values: "accepted"
    /// is not "applied"; read back if it matters.
    WriteMultipleCoils {
        /// First coil.
        address: u16,
        /// How many.
        count: u16,
    },
    /// 16: address and count written (never the values).
    WriteMultipleRegisters {
        /// First register.
        address: u16,
        /// How many.
        count: u16,
    },
    /// 22: the echo of a mask write.
    MaskWriteRegister {
        /// Register address.
        address: u16,
        /// And mask.
        and_mask: u16,
        /// Or mask.
        or_mask: u16,
    },
    /// 23: the registers read after the write.
    ReadWriteMultipleRegisters(Words<'a>),
    /// 43/14: device identification objects.
    ReadDeviceIdentification(DeviceIdentification<'a>),
    /// Any other function, raw.
    Custom {
        /// Function code.
        function: u8,
        /// Data after the function code.
        data: &'a [u8],
    },
}

impl<'a> Response<'a> {
    /// Decode a response PDU against the request it answers: `Ok(Err(_))` is the device's
    /// exception, `Err(_)` a reply that breaks the protocol.
    pub fn decode(pdu: &'a [u8], request: &Request<'_>) -> Result<Result<Self, Exception>, ProtocolError> {
        Expect::of(request).decode(pdu)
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
            Self::ReadWriteMultipleRegisters(_) => FunctionCode::READ_WRITE_MULTIPLE_REGISTERS,
            Self::ReadDeviceIdentification(_) => FunctionCode::ENCAPSULATED_INTERFACE,
            Self::Custom { function, .. } => FunctionCode(*function),
        }
    }

    /// The registers of a 03, 04 or 23 response.
    pub const fn registers(&self) -> Option<Words<'a>> {
        match *self {
            Self::ReadHoldingRegisters(w)
            | Self::ReadInputRegisters(w)
            | Self::ReadWriteMultipleRegisters(w) => Some(w),
            _ => None,
        }
    }

    /// The bits of a 01 or 02 response.
    pub const fn bits(&self) -> Option<Bits<'a>> {
        match *self {
            Self::ReadCoils(b) | Self::ReadDiscreteInputs(b) => Some(b),
            _ => None,
        }
    }

    /// Encode the PDU into `out`; returns its length. A quantity outside the function's
    /// range (1–2000 bits, 1–125 registers, 1–1968 and 1–123 for the writes) is refused.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        self.check_count()?;
        let mut w = Writer::new(out);
        w.u8(self.function().0)?;
        match *self {
            Self::ReadCoils(b) | Self::ReadDiscreteInputs(b) => {
                w.u8(packed_len(b.len()) as u8)?;
                b.write_packed(&mut w)?;
            }
            Self::ReadHoldingRegisters(r)
            | Self::ReadInputRegisters(r)
            | Self::ReadWriteMultipleRegisters(r) => {
                w.u8((r.len() * 2) as u8)?;
                r.write_be(&mut w)?;
            }
            Self::WriteSingleCoil { address, value } => {
                w.u16(address)?;
                w.u16(if value { 0xFF00 } else { 0 })?;
            }
            Self::WriteSingleRegister { address, value } => {
                w.u16(address)?;
                w.u16(value)?;
            }
            Self::WriteMultipleCoils { address, count } | Self::WriteMultipleRegisters { address, count } => {
                w.u16(address)?;
                w.u16(count)?;
            }
            Self::MaskWriteRegister { address, and_mask, or_mask } => {
                w.u16(address)?;
                w.u16(and_mask)?;
                w.u16(or_mask)?;
            }
            Self::ReadDeviceIdentification(d) => d.encode(&mut w)?,
            Self::Custom { data, .. } => w.bytes(data)?,
        }
        if w.len() > MAX_PDU {
            return Err(EncodeError::PduLength { len: w.len() });
        }
        Ok(w.len())
    }
}

impl Response<'_> {
    fn check_count(&self) -> Result<(), InvalidRequest> {
        let (count, max) = match *self {
            Self::ReadCoils(b) | Self::ReadDiscreteInputs(b) => (b.len(), MAX_READ_BITS),
            Self::ReadHoldingRegisters(r)
            | Self::ReadInputRegisters(r)
            | Self::ReadWriteMultipleRegisters(r) => (r.len(), MAX_READ_REGISTERS),
            Self::WriteMultipleCoils { count, .. } => (count.into(), MAX_WRITE_BITS),
            Self::WriteMultipleRegisters { count, .. } => (count.into(), MAX_WRITE_REGISTERS),
            _ => return Ok(()),
        };
        if (1..=usize::from(max)).contains(&count) {
            return Ok(());
        }
        Err(InvalidRequest::new(self.function(), Problem::Count { count, min: 1, max: max.into() }))
    }
}

/// What a reply must look like, kept by a client while a request is outstanding (the request
/// itself borrows the caller's data and cannot be kept).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Expect {
    Bits {
        function: u8,
        count: u16,
    },
    Registers {
        function: u8,
        count: u16,
    },
    Echo {
        function: u8,
        first: u16,
        second: u16,
    },
    Mask {
        address: u16,
        and_mask: u16,
        or_mask: u16,
    },
    DeviceId {
        code: ReadDeviceIdCode,
        object: u8,
    },
    /// `len`: the request PDU's length, which a diagnostics (08) reply repeats.
    Custom {
        function: u8,
        len: u8,
    },
}

impl Expect {
    pub(crate) fn of(request: &Request<'_>) -> Self {
        let function = request.function().0;
        match *request {
            Request::ReadCoils(s) | Request::ReadDiscreteInputs(s) => {
                Self::Bits { function, count: s.count() }
            }
            Request::ReadHoldingRegisters(s) | Request::ReadInputRegisters(s) => {
                Self::Registers { function, count: s.count() }
            }
            Request::ReadWriteMultipleRegisters { read, .. } => {
                Self::Registers { function, count: read.count() }
            }
            Request::WriteSingleCoil { address, value } => {
                Self::Echo { function, first: address, second: if value { 0xFF00 } else { 0 } }
            }
            Request::WriteSingleRegister { address, value } => {
                Self::Echo { function, first: address, second: value }
            }
            Request::WriteMultipleCoils { address, values } => {
                Self::Echo { function, first: address, second: values.len() as u16 }
            }
            Request::WriteMultipleRegisters { address, values } => {
                Self::Echo { function, first: address, second: values.len() as u16 }
            }
            Request::MaskWriteRegister { address, and_mask, or_mask } => {
                Self::Mask { address, and_mask, or_mask }
            }
            Request::ReadDeviceIdentification { code, object } => Self::DeviceId { code, object },
            Request::Custom { function, data } => Self::Custom { function, len: (1 + data.len()) as u8 },
        }
    }

    pub(crate) const fn function(self) -> u8 {
        match self {
            Self::Bits { function, .. }
            | Self::Registers { function, .. }
            | Self::Echo { function, .. }
            | Self::Custom { function, .. } => function,
            Self::Mask { .. } => FunctionCode::MASK_WRITE_REGISTER.0,
            Self::DeviceId { .. } => FunctionCode::ENCAPSULATED_INTERFACE.0,
        }
    }

    /// The byte count a read reply must carry, or `None` if the reply has no byte count.
    const fn byte_count(self) -> Option<usize> {
        match self {
            Self::Bits { count, .. } => Some(packed_len(count as usize)),
            Self::Registers { count, .. } => Some(2 * count as usize),
            _ => None,
        }
    }

    /// For RTU framing: the reply's total PDU length once enough of it is known.
    /// `Ok(None)` = need more bytes; `Err` = this cannot be the reply, including a byte
    /// count that contradicts the request (refused at once, so a real reply right behind it
    /// is not swallowed while waiting for bytes that never come).
    pub(crate) fn pdu_len(self, pdu: &[u8]) -> Result<Option<usize>, ()> {
        let Some(&function) = pdu.first() else {
            return Ok(None);
        };
        if function == self.function() | 0x80 {
            return Ok(Some(2));
        }
        if function != self.function() {
            return Err(());
        }
        match self {
            Self::Bits { .. } | Self::Registers { .. } => match pdu.get(1) {
                None => Ok(None),
                Some(&n) if Some(usize::from(n)) == self.byte_count() => Ok(Some(2 + usize::from(n))),
                Some(_) => Err(()),
            },
            Self::Echo { .. } => Ok(Some(5)),
            Self::Mask { .. } => Ok(Some(7)),
            Self::DeviceId { .. } => {
                super::device_id::data_len(pdu.get(1..).unwrap_or_default()).map(|n| n.map(|n| n + 1))
            }
            Self::Custom { len, .. } => Ok(custom_len(function, len, pdu)),
        }
    }

    pub(crate) fn decode(self, pdu: &[u8]) -> Result<Result<Response<'_>, Exception>, ProtocolError> {
        let Some((&function, data)) = pdu.split_first() else {
            return Err(ProtocolError::Length { expected: 2, actual: 0 });
        };
        if pdu.len() > MAX_PDU {
            return Err(ProtocolError::Length { expected: MAX_PDU, actual: pdu.len() });
        }
        let expected = self.function();
        if function == expected | 0x80 {
            return match *data {
                [code] => Ok(Err(Exception::from_code(code))),
                _ => Err(ProtocolError::Length { expected: 2, actual: pdu.len() }),
            };
        }
        if function != expected {
            return Err(ProtocolError::Function { expected, actual: function });
        }
        let exact = |n: usize| {
            if data.len() == n {
                Ok(())
            } else {
                Err(ProtocolError::Length { expected: n + 1, actual: pdu.len() })
            }
        };
        let byte_counted = |needed: usize| -> Result<&[u8], ProtocolError> {
            let Some((&count, rest)) = data.split_first() else {
                return Err(ProtocolError::Length { expected: needed + 2, actual: pdu.len() });
            };
            if usize::from(count) != needed {
                return Err(ProtocolError::ByteCount { expected: needed, actual: count.into() });
            }
            if rest.len() != needed {
                return Err(ProtocolError::Length { expected: needed + 2, actual: pdu.len() });
            }
            Ok(rest)
        };
        let word = |at: usize| be16(data, at).unwrap_or(0);
        let response = match self {
            Self::Bits { count, .. } => {
                let bytes = byte_counted(packed_len(count.into()))?;
                let bits = Bits::from_packed(bytes, count).ok_or(ProtocolError::ByteCount {
                    expected: packed_len(count.into()),
                    actual: bytes.len(),
                })?;
                if function == FunctionCode::READ_COILS.0 {
                    Response::ReadCoils(bits)
                } else {
                    Response::ReadDiscreteInputs(bits)
                }
            }
            Self::Registers { count, .. } => {
                let bytes = byte_counted(usize::from(count) * 2)?;
                let words = Words::from_be_bytes(bytes).ok_or(ProtocolError::EchoMismatch)?;
                match FunctionCode(function) {
                    FunctionCode::READ_HOLDING_REGISTERS => Response::ReadHoldingRegisters(words),
                    FunctionCode::READ_INPUT_REGISTERS => Response::ReadInputRegisters(words),
                    _ => Response::ReadWriteMultipleRegisters(words),
                }
            }
            Self::Echo { first, second, .. } => {
                exact(4)?;
                let (a, b) = (word(0), word(2));
                if a != first || b != second {
                    if function == FunctionCode::WRITE_SINGLE_COIL.0 && b != 0xFF00 && b != 0 {
                        return Err(ProtocolError::CoilValue(b));
                    }
                    return Err(ProtocolError::EchoMismatch);
                }
                match FunctionCode(function) {
                    FunctionCode::WRITE_SINGLE_COIL => {
                        Response::WriteSingleCoil { address: a, value: b == 0xFF00 }
                    }
                    FunctionCode::WRITE_SINGLE_REGISTER => {
                        Response::WriteSingleRegister { address: a, value: b }
                    }
                    FunctionCode::WRITE_MULTIPLE_COILS => {
                        Response::WriteMultipleCoils { address: a, count: b }
                    }
                    _ => Response::WriteMultipleRegisters { address: a, count: b },
                }
            }
            Self::Mask { address, and_mask, or_mask } => {
                exact(6)?;
                if (word(0), word(2), word(4)) != (address, and_mask, or_mask) {
                    return Err(ProtocolError::EchoMismatch);
                }
                Response::MaskWriteRegister { address, and_mask, or_mask }
            }
            Self::DeviceId { code, object } => {
                Response::ReadDeviceIdentification(device_id(data, code, object)?)
            }
            Self::Custom { function, .. } => Response::Custom { function, data },
        };
        Ok(Ok(response))
    }
}

/// The PDU length of a reply to a function this crate does not type, where the
/// specification fixes or announces it. `None`: more bytes are needed, or only silence
/// ends the reply (user-defined functions, other MEI types).
fn custom_len(function: u8, request_len: u8, pdu: &[u8]) -> Option<usize> {
    match function {
        0x07 => Some(2),
        0x08 => Some(request_len.into()),
        0x0B => Some(5),
        0x0C | 0x11 | 0x14 | 0x15 => pdu.get(1).map(|&n| 2 + usize::from(n)),
        0x18 => be16(pdu, 1).map(|n| 3 + usize::from(n)),
        _ => None,
    }
}

/// A device identification reply to a request with `code` and `object`: it echoes the
/// code, and individual access returns exactly the object asked for, so a reply about
/// another object is never taken for it.
fn device_id(
    data: &[u8],
    code: ReadDeviceIdCode,
    object: u8,
) -> Result<DeviceIdentification<'_>, ProtocolError> {
    let id = DeviceIdentification::decode(data)?;
    let individual = code == ReadDeviceIdCode::Individual;
    if id.code != code
        || (individual && (id.more_follows || id.objects().map(|o| o.id).ne(core::iter::once(object))))
    {
        return Err(ProtocolError::DeviceIdentification);
    }
    Ok(id)
}
