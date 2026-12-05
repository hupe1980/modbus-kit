//! Register and bit values: views over wire bytes or over the caller's slices, and owned
//! fixed-capacity results.

use core::fmt;
use core::ops::Deref;

use super::{MAX_READ_BITS, MAX_READ_REGISTERS, packed_len};

/// Register values: a view over big-endian wire bytes (decoded) or over a `&[u16]` (to
/// encode). Nothing is copied until you ask.
///
/// ```
/// use modbus_kit::pdu::Words;
///
/// let wire = Words::from_be_bytes(&[0x53, 0x75, 0x6e, 0x53]).unwrap();
/// let mine = Words::from(&[0x5375, 0x6e53]);
/// assert_eq!(wire, mine);
/// assert_eq!(wire.get(1), Some(0x6e53));
/// assert_eq!(wire.iter().collect::<Vec<_>>(), [0x5375, 0x6e53]);
/// ```
#[derive(Clone, Copy)]
pub struct Words<'a>(WordsRepr<'a>);

#[derive(Clone, Copy)]
enum WordsRepr<'a> {
    Wire(&'a [u8]),
    Native(&'a [u16]),
}

impl<'a> Words<'a> {
    /// A view over big-endian bytes; `None` for an odd length.
    pub const fn from_be_bytes(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() % 2 != 0 {
            return None;
        }
        Some(Self(WordsRepr::Wire(bytes)))
    }

    /// The number of registers.
    pub const fn len(&self) -> usize {
        match self.0 {
            WordsRepr::Wire(b) => b.len() / 2,
            WordsRepr::Native(w) => w.len(),
        }
    }

    /// Whether there are none.
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The register at `index`.
    pub fn get(&self, index: usize) -> Option<u16> {
        match self.0 {
            WordsRepr::Wire(b) => super::be16(b, index.checked_mul(2)?),
            WordsRepr::Native(w) => w.get(index).copied(),
        }
    }

    /// The registers in order.
    pub fn iter(&self) -> WordsIter<'a> {
        WordsIter { words: *self, front: 0, back: self.len() }
    }

    /// Copy into `out`, which must hold at least [`Self::len`] values; returns how many were
    /// copied (the smaller of the two lengths).
    pub fn copy_to(&self, out: &mut [u16]) -> usize {
        let mut n = 0;
        for (slot, value) in out.iter_mut().zip(self.iter()) {
            *slot = value;
            n += 1;
        }
        n
    }

    pub(crate) fn write_be(&self, w: &mut super::Writer<'_>) -> Result<(), super::EncodeError> {
        match self.0 {
            WordsRepr::Wire(b) => w.bytes(b),
            WordsRepr::Native(values) => {
                for &v in values {
                    w.u16(v)?;
                }
                Ok(())
            }
        }
    }
}

impl<'a> From<&'a [u16]> for Words<'a> {
    fn from(values: &'a [u16]) -> Self {
        Self(WordsRepr::Native(values))
    }
}

impl<'a, const N: usize> From<&'a [u16; N]> for Words<'a> {
    fn from(values: &'a [u16; N]) -> Self {
        Self(WordsRepr::Native(values))
    }
}

#[cfg(feature = "std")]
impl<'a> From<&'a std::vec::Vec<u16>> for Words<'a> {
    fn from(values: &'a std::vec::Vec<u16>) -> Self {
        Self(WordsRepr::Native(values))
    }
}

impl PartialEq for Words<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for Words<'_> {}

impl PartialEq<[u16]> for Words<'_> {
    fn eq(&self, other: &[u16]) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter().copied())
    }
}

impl<const N: usize> PartialEq<[u16; N]> for Words<'_> {
    fn eq(&self, other: &[u16; N]) -> bool {
        *self == other[..]
    }
}

impl fmt::Debug for Words<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<'a> IntoIterator for &Words<'a> {
    type Item = u16;
    type IntoIter = WordsIter<'a>;
    fn into_iter(self) -> WordsIter<'a> {
        self.iter()
    }
}

impl<'a> IntoIterator for Words<'a> {
    type Item = u16;
    type IntoIter = WordsIter<'a>;
    fn into_iter(self) -> WordsIter<'a> {
        self.iter()
    }
}

/// Iterator over [`Words`].
#[derive(Clone, Debug)]
pub struct WordsIter<'a> {
    words: Words<'a>,
    front: usize,
    back: usize,
}

impl Iterator for WordsIter<'_> {
    type Item = u16;
    fn next(&mut self) -> Option<u16> {
        if self.front >= self.back {
            return None;
        }
        let v = self.words.get(self.front);
        self.front += 1;
        v
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.back.saturating_sub(self.front);
        (n, Some(n))
    }
}

impl DoubleEndedIterator for WordsIter<'_> {
    fn next_back(&mut self) -> Option<u16> {
        if self.front >= self.back {
            return None;
        }
        self.back -= 1;
        self.words.get(self.back)
    }
}

impl ExactSizeIterator for WordsIter<'_> {}

/// Coil or discrete-input values: packed wire bytes with a bit count (decoded) or a
/// `&[bool]` (to encode).
///
/// ```
/// use modbus_kit::pdu::Bits;
///
/// // 10 coils, LSB first: 0xCD = 1011_0011 → on, off, on, on, off, off, on, on.
/// let bits = Bits::from_packed(&[0xCD, 0x01], 10).unwrap();
/// assert_eq!(bits.get(0), Some(true));
/// assert_eq!(bits.get(1), Some(false));
/// assert_eq!(bits.get(8), Some(true));
/// assert_eq!(bits.len(), 10);
/// ```
#[derive(Clone, Copy)]
pub struct Bits<'a>(BitsRepr<'a>);

#[derive(Clone, Copy)]
enum BitsRepr<'a> {
    Wire { bytes: &'a [u8], len: usize },
    Native(&'a [bool]),
}

impl<'a> Bits<'a> {
    /// A view over packed bytes holding `count` bits; `None` unless `bytes` is exactly
    /// `⌈count / 8⌉` long.
    pub const fn from_packed(bytes: &'a [u8], count: u16) -> Option<Self> {
        if bytes.len() != packed_len(count as usize) {
            return None;
        }
        Some(Self(BitsRepr::Wire { bytes, len: count as usize }))
    }

    /// The number of bits.
    pub const fn len(&self) -> usize {
        match self.0 {
            BitsRepr::Wire { len, .. } => len,
            BitsRepr::Native(b) => b.len(),
        }
    }

    /// Whether there are none.
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bit at `index`.
    pub fn get(&self, index: usize) -> Option<bool> {
        match self.0 {
            BitsRepr::Wire { bytes, len } => {
                if index >= len {
                    return None;
                }
                bytes.get(index / 8).map(|b| b >> (index % 8) & 1 == 1)
            }
            BitsRepr::Native(b) => b.get(index).copied(),
        }
    }

    /// The bits in order.
    pub fn iter(&self) -> BitsIter<'a> {
        BitsIter { bits: *self, front: 0, back: self.len() }
    }

    pub(crate) fn write_packed(&self, w: &mut super::Writer<'_>) -> Result<(), super::EncodeError> {
        match self.0 {
            // The unused high bits of the last byte go out as zero ([AP §6.1]).
            BitsRepr::Wire { bytes, len } => {
                let Some((&last, whole)) = bytes.split_last() else { return Ok(()) };
                let used = len % 8;
                w.bytes(whole)?;
                w.u8(if used == 0 { last } else { last & ((1 << used) - 1) })
            }
            BitsRepr::Native(values) => {
                for chunk in values.chunks(8) {
                    let mut byte = 0u8;
                    for (i, &on) in chunk.iter().enumerate() {
                        if on {
                            byte |= 1 << i;
                        }
                    }
                    w.u8(byte)?;
                }
                Ok(())
            }
        }
    }
}

impl<'a> From<&'a [bool]> for Bits<'a> {
    fn from(values: &'a [bool]) -> Self {
        Self(BitsRepr::Native(values))
    }
}

impl<'a, const N: usize> From<&'a [bool; N]> for Bits<'a> {
    fn from(values: &'a [bool; N]) -> Self {
        Self(BitsRepr::Native(values))
    }
}

#[cfg(feature = "std")]
impl<'a> From<&'a std::vec::Vec<bool>> for Bits<'a> {
    fn from(values: &'a std::vec::Vec<bool>) -> Self {
        Self(BitsRepr::Native(values))
    }
}

impl PartialEq for Bits<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for Bits<'_> {}

impl PartialEq<[bool]> for Bits<'_> {
    fn eq(&self, other: &[bool]) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter().copied())
    }
}

impl<const N: usize> PartialEq<[bool; N]> for Bits<'_> {
    fn eq(&self, other: &[bool; N]) -> bool {
        *self == other[..]
    }
}

impl fmt::Debug for Bits<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<'a> IntoIterator for &Bits<'a> {
    type Item = bool;
    type IntoIter = BitsIter<'a>;
    fn into_iter(self) -> BitsIter<'a> {
        self.iter()
    }
}

impl<'a> IntoIterator for Bits<'a> {
    type Item = bool;
    type IntoIter = BitsIter<'a>;
    fn into_iter(self) -> BitsIter<'a> {
        self.iter()
    }
}

/// Iterator over [`Bits`].
#[derive(Clone, Debug)]
pub struct BitsIter<'a> {
    bits: Bits<'a>,
    front: usize,
    back: usize,
}

impl Iterator for BitsIter<'_> {
    type Item = bool;
    fn next(&mut self) -> Option<bool> {
        if self.front >= self.back {
            return None;
        }
        let v = self.bits.get(self.front);
        self.front += 1;
        v
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.back.saturating_sub(self.front);
        (n, Some(n))
    }
}

impl DoubleEndedIterator for BitsIter<'_> {
    fn next_back(&mut self) -> Option<bool> {
        if self.front >= self.back {
            return None;
        }
        self.back -= 1;
        self.bits.get(self.back)
    }
}

impl ExactSizeIterator for BitsIter<'_> {}

/// Where a server's handler writes the coils or discrete inputs it reads: packed bits in the
/// response, all off to begin with.
pub struct BitsMut<'a> {
    bytes: &'a mut [u8],
    len: usize,
}

impl<'a> BitsMut<'a> {
    pub(crate) fn new(bytes: &'a mut [u8], len: usize) -> Self {
        bytes.fill(0);
        Self { bytes, len }
    }

    /// How many bits were asked for.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether none were asked for (never, for a validated request).
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Set bit `index`; an index past [`Self::len`] is ignored.
    pub fn set(&mut self, index: usize, on: bool) {
        if index >= self.len {
            return;
        }
        if let Some(byte) = self.bytes.get_mut(index / 8) {
            let mask = 1 << (index % 8);
            if on {
                *byte |= mask;
            } else {
                *byte &= !mask;
            }
        }
    }

    /// Set every bit from `values`, in order.
    pub fn copy_from(&mut self, values: &[bool]) {
        for (i, &v) in values.iter().enumerate().take(self.len) {
            self.set(i, v);
        }
    }
}

impl fmt::Debug for BitsMut<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BitsMut").field("len", &self.len).finish_non_exhaustive()
    }
}

/// Up to 125 registers, owned, on the stack: what a read returns when the frame is gone.
///
/// ```
/// use modbus_kit::pdu::{Registers, Words};
///
/// let regs = Registers::try_from(Words::from(&[1, 2, 3])).unwrap();
/// assert_eq!(regs[..], [1, 2, 3]);
/// assert_eq!(regs.len(), 3);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Registers {
    values: [u16; MAX_READ_REGISTERS as usize],
    len: u8,
}

impl Registers {
    /// The values as a slice.
    pub fn as_slice(&self) -> &[u16] {
        self.values.get(..usize::from(self.len)).unwrap_or_default()
    }
}

impl TryFrom<Words<'_>> for Registers {
    type Error = TooMany;
    fn try_from(words: Words<'_>) -> Result<Self, TooMany> {
        if words.len() > MAX_READ_REGISTERS as usize {
            return Err(TooMany);
        }
        let mut values = [0; MAX_READ_REGISTERS as usize];
        let n = words.copy_to(&mut values);
        Ok(Self { values, len: n as u8 })
    }
}

impl Deref for Registers {
    type Target = [u16];
    fn deref(&self) -> &[u16] {
        self.as_slice()
    }
}

impl<'a> IntoIterator for &'a Registers {
    type Item = &'a u16;
    type IntoIter = core::slice::Iter<'a, u16>;
    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

impl AsRef<[u16]> for Registers {
    fn as_ref(&self) -> &[u16] {
        self.as_slice()
    }
}

impl fmt::Debug for Registers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// Up to 2000 coils or discrete inputs, owned, as `bool`s.
///
/// ```
/// use modbus_kit::pdu::{Bits, Coils};
///
/// let coils = Coils::try_from(Bits::from(&[true, false, true])).unwrap();
/// assert!(coils[2]);
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Coils {
    values: [bool; MAX_READ_BITS as usize],
    len: u16,
}

impl Coils {
    /// The values as a slice.
    pub fn as_slice(&self) -> &[bool] {
        self.values.get(..usize::from(self.len)).unwrap_or_default()
    }
}

impl TryFrom<Bits<'_>> for Coils {
    type Error = TooMany;
    fn try_from(bits: Bits<'_>) -> Result<Self, TooMany> {
        if bits.len() > MAX_READ_BITS as usize {
            return Err(TooMany);
        }
        let mut values = [false; MAX_READ_BITS as usize];
        let mut n = 0u16;
        for (slot, v) in values.iter_mut().zip(bits.iter()) {
            *slot = v;
            n += 1;
        }
        Ok(Self { values, len: n })
    }
}

impl Deref for Coils {
    type Target = [bool];
    fn deref(&self) -> &[bool] {
        self.as_slice()
    }
}

impl<'a> IntoIterator for &'a Coils {
    type Item = &'a bool;
    type IntoIter = core::slice::Iter<'a, bool>;
    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

impl AsRef<[bool]> for Coils {
    fn as_ref(&self) -> &[bool] {
        self.as_slice()
    }
}

impl fmt::Debug for Coils {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_slice().fmt(f)
    }
}

/// More values than a single read can return.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TooMany;

impl fmt::Display for TooMany {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("more values than one read returns")
    }
}

impl core::error::Error for TooMany {}
