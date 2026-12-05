//! Modbus TCP framing: the 7-byte MBAP header in front of a PDU ([TCP §3.1.3]).
//!
//! ```text
//! transaction (2) · protocol = 0 (2) · length = 1 + PDU (2) · unit (1) · PDU (1–253)
//! ```
//!
//! [`crate::client::Client`] and [`crate::server::Server`] use this module; call it directly
//! to build a gateway or a sniffer.
//!
//! ```
//! use modbus_kit::tcp::{self, Frame};
//!
//! let mut out = [0; modbus_kit::MAX_ADU];
//! let n = tcp::encode(7, 1.into(), &[0x03, 0x9c, 0x40, 0x00, 0x02], &mut out)?;
//! assert_eq!(&out[..n], [0, 7, 0, 0, 0, 6, 1, 0x03, 0x9c, 0x40, 0x00, 0x02]);
//!
//! let Frame::Frame { header, pdu, consumed } = tcp::decode(&out[..n]) else { panic!() };
//! assert_eq!((header.transaction, header.unit.0, pdu.len(), consumed), (7, 1, 5, n));
//! # Ok::<(), modbus_kit::pdu::EncodeError>(())
//! ```
//!
//! [TCP §3.1.3]: https://modbus.org/modbus-specifications

use crate::pdu::{EncodeError, MAX_PDU, copy};
use crate::unit::UnitId;

/// MBAP header length.
pub const HEADER_LEN: usize = 7;
/// The largest Modbus TCP frame: header and a 253-byte PDU.
pub const MAX_ADU: usize = HEADER_LEN + MAX_PDU;

/// The MBAP header.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Header {
    /// Transaction id, echoed by the server.
    pub transaction: u16,
    /// Protocol id; 0 is Modbus.
    pub protocol: u16,
    /// Bytes that follow the length field: unit and PDU.
    pub length: u16,
    /// Unit id.
    pub unit: UnitId,
}

/// The result of [`decode`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Frame<'b> {
    /// The frame is not complete yet; read more and call again with all bytes so far.
    NeedMore,
    /// One frame, at the start of the buffer.
    Frame {
        /// The header.
        header: Header,
        /// The PDU (function code and data).
        pdu: &'b [u8],
        /// Bytes this frame took; drop them before decoding the next.
        consumed: usize,
    },
    /// A length field outside 2–254: no frame boundary can be found any more, and the
    /// connection has to be closed.
    Broken {
        /// The length field.
        length: u16,
    },
}

/// Frame `pdu` for `unit` with `transaction` into `out`; returns the frame length.
pub fn encode(transaction: u16, unit: UnitId, pdu: &[u8], out: &mut [u8]) -> Result<usize, EncodeError> {
    if pdu.is_empty() || pdu.len() > MAX_PDU {
        return Err(EncodeError::PduLength { len: pdu.len() });
    }
    let end = HEADER_LEN + pdu.len();
    let Some(slot) = out.get_mut(HEADER_LEN..end) else {
        return Err(EncodeError::BufferTooSmall { needed: end });
    };
    copy(slot, pdu);
    seal(transaction, unit, pdu.len(), out)
}

/// Write the header in front of a PDU already at `out[HEADER_LEN..]`.
pub(crate) fn seal(
    transaction: u16,
    unit: UnitId,
    pdu_len: usize,
    out: &mut [u8],
) -> Result<usize, EncodeError> {
    if pdu_len == 0 || pdu_len > MAX_PDU {
        return Err(EncodeError::PduLength { len: pdu_len });
    }
    let end = HEADER_LEN + pdu_len;
    let Some(head) = out.get_mut(..HEADER_LEN) else {
        return Err(EncodeError::BufferTooSmall { needed: end });
    };
    let [t0, t1] = transaction.to_be_bytes();
    let [l0, l1] = ((pdu_len + 1) as u16).to_be_bytes();
    copy(head, &[t0, t1, 0, 0, l0, l1, unit.0]);
    Ok(end)
}

/// Find the frame at the start of `buf`.
pub fn decode(buf: &[u8]) -> Frame<'_> {
    let [t0, t1, p0, p1, l0, l1, unit, ..] = *buf else {
        return Frame::NeedMore;
    };
    let length = u16::from_be_bytes([l0, l1]);
    if !(2..=(MAX_PDU as u16 + 1)).contains(&length) {
        return Frame::Broken { length };
    }
    let consumed = 6 + usize::from(length);
    let Some(pdu) = buf.get(HEADER_LEN..consumed) else {
        return Frame::NeedMore;
    };
    let header = Header {
        transaction: u16::from_be_bytes([t0, t1]),
        protocol: u16::from_be_bytes([p0, p1]),
        length,
        unit: UnitId(unit),
    };
    Frame::Frame { header, pdu, consumed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_outside_2_to_254_breaks_the_stream() {
        for length in [0u16, 1, 255, 0xFFFF] {
            let [hi, lo] = length.to_be_bytes();
            assert_eq!(decode(&[0, 1, 0, 0, hi, lo, 1, 3]), Frame::Broken { length });
        }
    }

    #[test]
    fn a_partial_frame_needs_more() {
        let frame = [0, 1, 0, 0, 0, 6, 1, 3, 0, 0, 0, 1];
        for n in 0..frame.len() {
            assert_eq!(decode(&frame[..n]), Frame::NeedMore, "{n} bytes");
        }
        assert!(matches!(decode(&frame), Frame::Frame { consumed: 12, .. }));
    }

    #[test]
    fn encode_refuses_an_empty_or_long_pdu_and_a_small_buffer() {
        let mut out = [0; MAX_ADU + 1];
        assert_eq!(encode(0, UnitId(1), &[], &mut out), Err(EncodeError::PduLength { len: 0 }));
        assert_eq!(encode(0, UnitId(1), &[1; 254], &mut out), Err(EncodeError::PduLength { len: 254 }));
        assert_eq!(
            encode(0, UnitId(1), &[3, 0], &mut out[..8]),
            Err(EncodeError::BufferTooSmall { needed: 9 })
        );
        assert_eq!(encode(0, UnitId(1), &[1; 253], &mut out), Ok(MAX_ADU));
    }
}
