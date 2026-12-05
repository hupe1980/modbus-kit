//! Modbus RTU framing: address, PDU and CRC-16 ([Serial §2.5.1]), and the line timing.
//!
//! ```text
//! address (1) · PDU (1–253) · CRC low · CRC high
//! ```
//!
//! RTU has no length field. The specification delimits frames by silence (3.5 characters);
//! a PC behind a USB adapter cannot see silence that short, so this crate finds frames by
//! their content instead: the function code and byte count give the length, the CRC
//! confirms it. Silence is still used where content cannot tell: a custom function code,
//! and, on a serial line, a partial frame that never completes
//! ([`crate::client::Client::idle`]).
//!
//! The same framing runs over TCP as "RTU over TCP" (serial gateways in transparent mode).
//!
//! [Serial §2.5.1]: https://modbus.org/modbus-specifications

use core::time::Duration;

use crate::pdu::{EncodeError, MAX_PDU, copy};
use crate::unit::UnitId;

/// The largest RTU frame: address, 253-byte PDU, CRC.
pub const MAX_ADU: usize = 1 + MAX_PDU + 2;

/// The CRC-16 that closes every Modbus RTU frame (CRC-16/MODBUS).
///
/// Polynomial 0xA001 (0x8005 reflected), initial value 0xFFFF, no final XOR. The
/// checksum goes on the wire low byte first, so append `crc16(frame).to_le_bytes()`.
/// A received frame, checksum included, is intact when `crc16` over all of it is 0.
///
/// ```
/// use modbus_kit::crc16;
///
/// assert_eq!(crc16(b"123456789"), 0x4B37);
///
/// // Read 10 holding registers from address 0 of unit 1.
/// let request = [0x01, 0x03, 0x00, 0x00, 0x00, 0x0A];
/// assert_eq!(crc16(&request).to_le_bytes(), [0xC5, 0xCD]);
/// assert_eq!(crc16(&[0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0xC5, 0xCD]), 0);
/// ```
#[must_use]
pub const fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    let mut rest = data;
    while let [byte, tail @ ..] = rest {
        rest = tail;
        crc ^= *byte as u16;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
            bit += 1;
        }
    }
    crc
}

/// Frame `pdu` for `unit` into `out`; returns the frame length.
///
/// ```
/// use modbus_kit::rtu;
///
/// let mut out = [0; rtu::MAX_ADU];
/// let n = rtu::encode(1.into(), &[0x03, 0x00, 0x00, 0x00, 0x0A], &mut out)?;
/// assert_eq!(&out[..n], [0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0xC5, 0xCD]);
/// # Ok::<(), modbus_kit::pdu::EncodeError>(())
/// ```
pub fn encode(unit: UnitId, pdu: &[u8], out: &mut [u8]) -> Result<usize, EncodeError> {
    if pdu.is_empty() || pdu.len() > MAX_PDU {
        return Err(EncodeError::PduLength { len: pdu.len() });
    }
    let Some(slot) = out.get_mut(1..1 + pdu.len()) else {
        return Err(EncodeError::BufferTooSmall { needed: pdu.len() + 3 });
    };
    copy(slot, pdu);
    seal(unit, pdu.len(), out)
}

/// Write the address in front of and the CRC behind a PDU already at `out[1..]`.
pub(crate) fn seal(unit: UnitId, pdu_len: usize, out: &mut [u8]) -> Result<usize, EncodeError> {
    if pdu_len == 0 || pdu_len > MAX_PDU {
        return Err(EncodeError::PduLength { len: pdu_len });
    }
    let end = pdu_len + 3;
    let Some((body, crc)) = out.get_mut(..end).and_then(<[u8]>::split_last_chunk_mut::<2>) else {
        return Err(EncodeError::BufferTooSmall { needed: end });
    };
    if let Some(address) = body.first_mut() {
        *address = unit.0;
    }
    *crc = crc16(body).to_le_bytes();
    Ok(end)
}

/// The address and PDU of a frame (its CRC not checked here).
pub(crate) fn parts(frame: &[u8]) -> Option<(UnitId, &[u8])> {
    let (&address, rest) = frame.split_first()?;
    let (pdu, _crc) = rest.split_last_chunk::<2>()?;
    Some((UnitId(address), pdu))
}

/// Whether a whole frame, CRC included, is intact.
pub(crate) const fn intact(frame: &[u8]) -> bool {
    frame.len() >= 4 && crc16(frame) == 0
}

/// How long a frame is, as far as its first bytes tell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Length {
    /// At least this many bytes are needed before the length is known.
    Need(usize),
    /// The whole frame, CRC included, is this long.
    Known(usize),
    /// The function's length cannot be told from its content; only silence ends it.
    Unknown,
}

/// The length of the request frame at the start of `adu`: what a server or a sniffer needs
/// to cut a serial byte stream into requests.
///
/// ```
/// use modbus_kit::rtu::{request_len, Length};
///
/// assert_eq!(request_len(&[0x01]), Length::Need(2));
/// assert_eq!(request_len(&[0x01, 0x03]), Length::Known(8));
/// assert_eq!(request_len(&[0x01, 0x10, 0x00, 0x00, 0x00, 0x02]), Length::Need(7));
/// assert_eq!(request_len(&[0x01, 0x10, 0x00, 0x00, 0x00, 0x02, 0x04]), Length::Known(13));
/// assert_eq!(request_len(&[0x01, 0x41]), Length::Unknown);
/// ```
pub fn request_len(adu: &[u8]) -> Length {
    let Some(&function) = adu.get(1) else {
        return Length::Need(2);
    };
    let counted = |at: usize, fixed: usize| match adu.get(at) {
        Some(&n) => Length::Known(fixed + usize::from(n)),
        None => Length::Need(at + 1),
    };
    match function {
        0x01..=0x06 | 0x08 => Length::Known(8),
        0x07 | 0x0B | 0x0C | 0x11 => Length::Known(4),
        0x0F | 0x10 => counted(6, 9),
        0x14 | 0x15 => counted(2, 5),
        0x16 => Length::Known(10),
        0x17 => counted(10, 13),
        0x18 => Length::Known(6),
        0x2B => match adu.get(2) {
            Some(&0x0E) => Length::Known(7),
            Some(_) => Length::Unknown,
            None => Length::Need(3),
        },
        _ => Length::Unknown,
    }
}

/// Serial line timing ([Serial §2.5.1.1]): one character is 11 bits (start, 8 data, parity
/// or a second stop bit, stop).
///
/// ```
/// use core::time::Duration;
/// use modbus_kit::rtu::Timing;
///
/// let t = Timing::for_baud(9600);
/// assert_eq!(t.character, Duration::from_nanos(1_145_833));
/// assert_eq!(Timing::for_baud(115_200).t3_5, Duration::from_micros(1750));
/// ```
///
/// [Serial §2.5.1.1]: https://modbus.org/modbus-specifications
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Timing {
    /// One character on the line.
    pub character: Duration,
    /// The longest gap allowed inside a frame.
    pub t1_5: Duration,
    /// The silence that ends a frame and must precede the next.
    pub t3_5: Duration,
    /// How long devices get to act on a broadcast before the next request.
    pub turnaround: Duration,
}

impl Timing {
    /// The timing for `baud`. Above 19 200 baud the specification fixes 750 µs and 1.75 ms.
    pub const fn for_baud(baud: u32) -> Self {
        let baud = if baud == 0 { 1 } else { baud as u64 };
        let character = Duration::from_nanos(11 * 1_000_000_000 / baud);
        let (t1_5, t3_5) = if baud > 19_200 {
            (Duration::from_micros(750), Duration::from_micros(1750))
        } else {
            (Duration::from_nanos(11 * 1_500_000_000 / baud), Duration::from_nanos(11 * 3_500_000_000 / baud))
        };
        Self { character, t1_5, t3_5, turnaround: Duration::from_millis(100) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_is_the_initial_value() {
        assert_eq!(crc16(&[]), 0xFFFF);
    }

    #[test]
    fn a_flipped_bit_is_detected() {
        let mut frame = [0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0xC5, 0xCD];
        assert!(intact(&frame));
        frame[3] ^= 0x01;
        assert!(!intact(&frame));
    }

    #[test]
    fn slow_lines_scale_and_fast_lines_are_fixed() {
        let t = Timing::for_baud(9600);
        assert_eq!(t.t3_5, Duration::from_nanos(4_010_416));
        assert_eq!(t.t1_5, Duration::from_nanos(1_718_750));
        let t = Timing::for_baud(38_400);
        assert_eq!((t.t1_5, t.t3_5), (Duration::from_micros(750), Duration::from_micros(1750)));
        assert_eq!(Timing::for_baud(0), Timing::for_baud(1));
    }

    #[test]
    fn encode_refuses_a_small_buffer() {
        let mut out = [0; 4];
        assert_eq!(encode(UnitId(1), &[3, 0], &mut out), Err(EncodeError::BufferTooSmall { needed: 5 }));
        assert_eq!(encode(UnitId(1), &[3, 0], &mut [0; 5]), Ok(5));
    }
}
