#![no_std]
#![doc = include_str!("../README.md")]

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
    let mut i = 0;
    while i < data.len() {
        crc ^= data[i] as u16;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
            bit += 1;
        }
        i += 1;
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::crc16;

    #[test]
    fn empty_input_is_the_initial_value() {
        assert_eq!(crc16(&[]), 0xFFFF);
    }

    #[test]
    fn a_flipped_bit_is_detected() {
        let mut frame = [0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0xC5, 0xCD];
        frame[3] ^= 0x01;
        assert_ne!(crc16(&frame), 0);
    }
}
