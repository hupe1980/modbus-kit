//! Read device identification (43/14, [AP §6.21]).
//!
//! [AP §6.21]: https://modbus.org/modbus-specifications

use core::fmt;

use super::{EncodeError, ProtocolError, Writer};
use crate::fmt::Escaped;

/// The MEI type of read device identification.
pub(crate) const MEI_DEVICE_ID: u8 = 0x0E;

/// Which device identification objects to read.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum ReadDeviceIdCode {
    /// Vendor name, product code, revision (objects 0x00–0x02), as a stream.
    Basic = 1,
    /// Basic plus vendor URL, product name, model name, user application name (0x03–0x06).
    Regular = 2,
    /// Regular plus the product-specific objects 0x80–0xFF.
    Extended = 3,
    /// One object, named by the request's object id.
    Individual = 4,
}

impl ReadDeviceIdCode {
    /// The code for a byte, if it is 1–4.
    pub const fn from_u8(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Basic,
            2 => Self::Regular,
            3 => Self::Extended,
            4 => Self::Individual,
            _ => return None,
        })
    }
}

impl fmt::Display for ReadDeviceIdCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Basic => "basic",
            Self::Regular => "regular",
            Self::Extended => "extended",
            Self::Individual => "individual",
        })
    }
}

/// A device identification reply: a header and a list of objects, borrowed from the frame.
///
/// A device may need several replies for all objects: while `more_follows` is set, ask
/// again from `next_object`. The blocking clients do that for you.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DeviceIdentification<'a> {
    /// The read device id code of the reply.
    pub code: ReadDeviceIdCode,
    /// The device's conformity level (0x01–0x03, or 0x81–0x83 with individual access).
    pub conformity: u8,
    /// Whether more objects follow in another reply.
    pub more_follows: bool,
    /// The object to ask for next when `more_follows`.
    pub next_object: u8,
    count: u8,
    list: &'a [u8],
}

impl<'a> DeviceIdentification<'a> {
    pub(crate) fn new(
        code: ReadDeviceIdCode,
        conformity: u8,
        more_follows: bool,
        next_object: u8,
        count: u8,
        list: &'a [u8],
    ) -> Self {
        Self { code, conformity, more_follows, next_object, count, list }
    }

    /// The objects in this reply, in order.
    pub fn objects(&self) -> Objects<'a> {
        Objects { rest: self.list, left: self.count }
    }

    /// The value of object `id`, if this reply carries it.
    pub fn get(&self, id: u8) -> Option<&'a [u8]> {
        self.objects().find(|o| o.id == id).map(|o| o.value)
    }

    /// Decode from the data after the function code (starting with the MEI type).
    pub(crate) fn decode(data: &'a [u8]) -> Result<Self, ProtocolError> {
        let bad = ProtocolError::DeviceIdentification;
        let [mei, code, conformity, more, next, count, ..] = *data else {
            return Err(bad);
        };
        if mei != MEI_DEVICE_ID {
            return Err(bad);
        }
        let code = ReadDeviceIdCode::from_u8(code).ok_or(bad)?;
        let more_follows = match more {
            0x00 => false,
            0xFF => true,
            _ => return Err(bad),
        };
        let list = data.get(6..).unwrap_or_default();
        if list_len(list, count) != Some(list.len()) {
            return Err(bad);
        }
        Ok(Self { code, conformity, more_follows, next_object: next, count, list })
    }

    pub(crate) fn encode(&self, w: &mut Writer<'_>) -> Result<(), EncodeError> {
        w.u8(MEI_DEVICE_ID)?;
        w.u8(self.code as u8)?;
        w.u8(self.conformity)?;
        w.u8(if self.more_follows { 0xFF } else { 0x00 })?;
        w.u8(self.next_object)?;
        w.u8(self.count)?;
        w.bytes(self.list)
    }
}

/// The length of `count` objects at the start of `list`, or `None` if they do not fit.
fn list_len(list: &[u8], count: u8) -> Option<usize> {
    let mut at = 0usize;
    for _ in 0..count {
        let len = usize::from(*list.get(at + 1)?);
        at = at.checked_add(2 + len)?;
        if at > list.len() {
            return None;
        }
    }
    Some(at)
}

/// For RTU framing: the total length of a device identification reply's data (from the MEI
/// type on), `Ok(None)` while more bytes are needed, `Err` when it cannot be one.
pub(crate) fn data_len(data: &[u8]) -> Result<Option<usize>, ()> {
    if let Some(&mei) = data.first() {
        if mei != MEI_DEVICE_ID {
            return Err(());
        }
    }
    let Some(&count) = data.get(5) else {
        return Ok(None);
    };
    let mut at = 6usize;
    for _ in 0..count {
        let Some(&len) = data.get(at + 1) else {
            return Ok(None);
        };
        at += 2 + usize::from(len);
        if at > super::MAX_PDU {
            return Err(());
        }
    }
    Ok(Some(at))
}

/// One device identification object.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Object<'a> {
    /// Object id: 0x00 vendor name, 0x01 product code, 0x02 revision, 0x03 vendor URL,
    /// 0x04 product name, 0x05 model name, 0x06 user application name, 0x80–0xFF
    /// product-specific.
    pub id: u8,
    /// The raw value.
    pub value: &'a [u8],
}

impl<'a> Object<'a> {
    /// The value for display, with anything outside printable ASCII escaped.
    pub const fn value_text(&self) -> Escaped<'a> {
        Escaped(self.value)
    }
}

/// Iterator over the objects of a [`DeviceIdentification`].
#[derive(Clone, Debug)]
pub struct Objects<'a> {
    rest: &'a [u8],
    left: u8,
}

impl<'a> Iterator for Objects<'a> {
    type Item = Object<'a>;
    fn next(&mut self) -> Option<Object<'a>> {
        if self.left == 0 {
            return None;
        }
        let (&id, rest) = self.rest.split_first()?;
        let (&len, rest) = rest.split_first()?;
        let (value, rest) = rest.split_at_checked(usize::from(len))?;
        self.rest = rest;
        self.left -= 1;
        Some(Object { id, value })
    }
}
