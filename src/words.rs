//! Values that span several registers: 32- and 64-bit integers and floats in the four word
//! orders devices use, and text packed two characters per register.
//!
//! The specification defines only 16-bit registers, sent high byte first. How a device
//! spreads a wider value over them is its own choice, documented in its register map:
//!
//! | Order | `0xAABBCCDD` in two registers | Seen in |
//! |---|---|---|
//! | [`WordOrder::Abcd`] | `AABB CCDD` | SunSpec, most meters (big-endian) |
//! | [`WordOrder::Cdab`] | `CCDD AABB` | many PLCs ("word swap") |
//! | [`WordOrder::Badc`] | `BBAA DDCC` | some meters ("byte swap") |
//! | [`WordOrder::Dcba`] | `DDCC BBAA` | little-endian devices |
//!
//! ```
//! use modbus_kit::words::{self, WordOrder};
//!
//! let regs = [0x4148, 0x0000];
//! assert_eq!(WordOrder::Abcd.f32(&regs), Some(12.5));
//! assert_eq!(WordOrder::Cdab.encode_u32(0xAABB_CCDD), [0xCCDD, 0xAABB]);
//! assert_eq!(words::text(&[0x5375, 0x6e53]), "SunS");
//! ```

use core::fmt;

/// How a device orders the bytes of a value wider than one register. See the
/// [module documentation](self).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum WordOrder {
    /// Big-endian: high word first, high byte first.
    #[default]
    Abcd,
    /// Low word first, high byte first ("word swap").
    Cdab,
    /// High word first, low byte first ("byte swap").
    Badc,
    /// Little-endian: low word first, low byte first.
    Dcba,
}

impl WordOrder {
    /// Big-endian bytes from the first `out.len() / 2` registers; `false` if too few.
    fn gather(self, regs: &[u16], out: &mut [u8]) -> bool {
        let n = out.len() / 2;
        let Some(regs) = regs.get(..n) else { return false };
        for (i, chunk) in out.chunks_exact_mut(2).enumerate() {
            let at = match self {
                Self::Abcd | Self::Badc => i,
                Self::Cdab | Self::Dcba => n - 1 - i,
            };
            let word = regs.get(at).copied().unwrap_or(0);
            let bytes = match self {
                Self::Abcd | Self::Cdab => word.to_be_bytes(),
                Self::Badc | Self::Dcba => word.to_le_bytes(),
            };
            crate::pdu::copy(chunk, &bytes);
        }
        true
    }

    /// Registers from big-endian bytes.
    fn scatter(self, bytes: &[u8], out: &mut [u16]) {
        let n = out.len();
        for (i, chunk) in bytes.chunks_exact(2).enumerate().take(n) {
            let &[a, b] = chunk else { continue };
            let pair = [a, b];
            let word = match self {
                Self::Abcd | Self::Cdab => u16::from_be_bytes(pair),
                Self::Badc | Self::Dcba => u16::from_le_bytes(pair),
            };
            let at = match self {
                Self::Abcd | Self::Badc => i,
                Self::Cdab | Self::Dcba => n - 1 - i,
            };
            if let Some(slot) = out.get_mut(at) {
                *slot = word;
            }
        }
    }

    /// A `u32` from the first two registers; `None` if there are fewer.
    pub fn u32(self, regs: &[u16]) -> Option<u32> {
        let mut b = [0; 4];
        self.gather(regs, &mut b).then(|| u32::from_be_bytes(b))
    }

    /// An `i32` from the first two registers.
    pub fn i32(self, regs: &[u16]) -> Option<i32> {
        self.u32(regs).map(|v| v as i32)
    }

    /// An `f32` from the first two registers.
    pub fn f32(self, regs: &[u16]) -> Option<f32> {
        self.u32(regs).map(f32::from_bits)
    }

    /// A `u64` from the first four registers; `None` if there are fewer.
    pub fn u64(self, regs: &[u16]) -> Option<u64> {
        let mut b = [0; 8];
        self.gather(regs, &mut b).then(|| u64::from_be_bytes(b))
    }

    /// An `i64` from the first four registers.
    pub fn i64(self, regs: &[u16]) -> Option<i64> {
        self.u64(regs).map(|v| v as i64)
    }

    /// An `f64` from the first four registers.
    pub fn f64(self, regs: &[u16]) -> Option<f64> {
        self.u64(regs).map(f64::from_bits)
    }

    /// Two registers for a `u32`.
    pub fn encode_u32(self, value: u32) -> [u16; 2] {
        let mut out = [0; 2];
        self.scatter(&value.to_be_bytes(), &mut out);
        out
    }

    /// Two registers for an `i32`.
    pub fn encode_i32(self, value: i32) -> [u16; 2] {
        self.encode_u32(value as u32)
    }

    /// Two registers for an `f32`.
    pub fn encode_f32(self, value: f32) -> [u16; 2] {
        self.encode_u32(value.to_bits())
    }

    /// Four registers for a `u64`.
    pub fn encode_u64(self, value: u64) -> [u16; 4] {
        let mut out = [0; 4];
        self.scatter(&value.to_be_bytes(), &mut out);
        out
    }

    /// Four registers for an `i64`.
    pub fn encode_i64(self, value: i64) -> [u16; 4] {
        self.encode_u64(value as u64)
    }

    /// Four registers for an `f64`.
    pub fn encode_f64(self, value: f64) -> [u16; 4] {
        self.encode_u64(value.to_bits())
    }
}

/// Text packed two characters per register, high byte first, as SunSpec and most register
/// maps store it. The text ends at the first NUL, and trailing spaces are trimmed;
/// `Display` escapes anything outside printable ASCII, so a device cannot inject control
/// characters into your logs.
///
/// ```
/// use modbus_kit::words::text;
///
/// let regs = [0x4143, 0x4d45, 0x0000];
/// assert_eq!(text(&regs), "ACME");
/// assert_eq!(text(&regs).to_string(), "ACME");
/// assert_eq!(text(&[0x411b, 0x5b32]).to_string(), r"A\x1b[2");
/// assert_eq!(text(&[0x4142, 0x0058, 0x5858]), "AB"); // stale bytes after the NUL
/// ```
pub fn text(regs: &[u16]) -> Text<'_> {
    let mut len = (0..regs.len() * 2).find(|&i| byte(regs, i) == 0).unwrap_or(regs.len() * 2);
    while len > 0 && byte(regs, len - 1) == b' ' {
        len -= 1;
    }
    Text { regs, len }
}

fn byte(regs: &[u16], i: usize) -> u8 {
    let [hi, lo] = regs.get(i / 2).copied().unwrap_or(0).to_be_bytes();
    if i % 2 == 0 { hi } else { lo }
}

/// Text read from registers; see [`text`].
#[derive(Clone, Copy)]
pub struct Text<'a> {
    regs: &'a [u16],
    len: usize,
}

impl Text<'_> {
    /// The bytes, padding trimmed.
    pub fn bytes(&self) -> impl Iterator<Item = u8> + '_ {
        (0..self.len).map(|i| byte(self.regs, i))
    }

    /// The length in bytes, padding trimmed.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether only padding was found.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Copy the bytes into `out`; returns how many were copied.
    pub fn copy_to(&self, out: &mut [u8]) -> usize {
        let mut n = 0;
        for (o, b) in out.iter_mut().zip(self.bytes()) {
            *o = b;
            n += 1;
        }
        n
    }
}

impl fmt::Display for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::fmt::escape(f, self.bytes(), false)
    }
}

impl fmt::Debug for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        crate::fmt::escape(f, self.bytes(), true)
    }
}

impl PartialEq<str> for Text<'_> {
    fn eq(&self, other: &str) -> bool {
        self.len == other.len() && self.bytes().eq(other.bytes())
    }
}

impl PartialEq<&str> for Text<'_> {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    const ORDERS: [WordOrder; 4] = [WordOrder::Abcd, WordOrder::Cdab, WordOrder::Badc, WordOrder::Dcba];

    #[test]
    fn the_four_orders_of_0xaabbccdd() {
        assert_eq!(WordOrder::Abcd.encode_u32(0xAABB_CCDD), [0xAABB, 0xCCDD]);
        assert_eq!(WordOrder::Cdab.encode_u32(0xAABB_CCDD), [0xCCDD, 0xAABB]);
        assert_eq!(WordOrder::Badc.encode_u32(0xAABB_CCDD), [0xBBAA, 0xDDCC]);
        assert_eq!(WordOrder::Dcba.encode_u32(0xAABB_CCDD), [0xDDCC, 0xBBAA]);
        assert_eq!(WordOrder::Dcba.encode_u64(0x1122_3344_5566_7788), [0x8877, 0x6655, 0x4433, 0x2211]);
        assert_eq!(WordOrder::Cdab.encode_u64(0x1122_3344_5566_7788), [0x7788, 0x5566, 0x3344, 0x1122]);
    }

    #[test]
    fn every_order_round_trips() {
        for order in ORDERS {
            for v in [0, 1, 0xAABB_CCDD, u32::MAX] {
                assert_eq!(order.u32(&order.encode_u32(v)), Some(v), "{order:?}");
            }
            assert_eq!(order.i64(&order.encode_i64(-2)), Some(-2));
            assert_eq!(order.f64(&order.encode_f64(-1.5)), Some(-1.5));
            assert_eq!(order.f32(&order.encode_f32(230.1)), Some(230.1));
        }
    }

    #[test]
    fn too_few_registers_is_none() {
        assert_eq!(WordOrder::Abcd.u32(&[1]), None);
        assert_eq!(WordOrder::Abcd.u64(&[1, 2, 3]), None);
        assert_eq!(WordOrder::Abcd.u32(&[0, 1, 2]), Some(1));
    }

    #[test]
    fn text_trims_padding_and_escapes() {
        assert_eq!(text(&[0x2020, 0x0000]), "");
        assert!(text(&[]).is_empty());
        assert_eq!(text(&[0x4100]), "A");
        assert_eq!(text(&[0x4142, 0x4320]).len(), 3);
        assert_eq!(text(&[0x0a41]).to_string(), r"\x0aA");
    }
}
