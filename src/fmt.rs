//! Showing bytes safely: device text escaped, frames as hex.

use core::fmt;

/// Bytes from a device, shown as text with everything outside printable ASCII escaped.
///
/// Device identification strings and register text come from a device nobody in your
/// project controls. Written raw to a terminal, an `ESC [ 2 J` clears the screen; written
/// to a log, a newline forges a line. `Escaped` writes printable ASCII as itself, a
/// backslash as `\\`, and every other byte as `\xNN`.
///
/// ```
/// use modbus_kit::Escaped;
///
/// assert_eq!(Escaped(b"SMA\x1b[2J\n").to_string(), r"SMA\x1b[2J\x0a");
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Escaped<'a>(pub &'a [u8]);

impl fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        escape(f, self.0.iter().copied(), false)
    }
}

impl fmt::Debug for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        escape(f, self.0.iter().copied(), true)
    }
}

/// Write `bytes` escaped; `quoted` wraps them in quotes and escapes `"` too (`Debug`).
pub(crate) fn escape(
    f: &mut fmt::Formatter<'_>,
    bytes: impl Iterator<Item = u8>,
    quoted: bool,
) -> fmt::Result {
    if quoted {
        f.write_str("\"")?;
    }
    for b in bytes {
        match b {
            b'\\' => f.write_str("\\\\")?,
            b'"' if quoted => f.write_str("\\\"")?,
            0x20..=0x7e => fmt::Write::write_char(f, char::from(b))?,
            _ => write!(f, "\\x{b:02x}")?,
        }
    }
    if quoted {
        f.write_str("\"")?;
    }
    Ok(())
}

/// Bytes as space-separated hex, the way frames appear in a protocol analyser.
///
/// ```
/// assert_eq!(modbus_kit::hex(&[0x01, 0x03, 0x9c]).to_string(), "01 03 9c");
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hex<'a>(pub &'a [u8]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// Format bytes as hex: `hex(&frame)` displays `00 07 00 00 00 06 01 03 9c 40 00 02`.
pub const fn hex(bytes: &[u8]) -> Hex<'_> {
    Hex(bytes)
}
