//! Values in the vendor's word order, and text from registers.

use modbus_kit::WordOrder::{self, Abcd, Badc, Cdab, Dcba};
use modbus_kit::words::text;

#[test]
fn f32_1500_in_all_four_orders() {
    // 1500.0 = 0x44BB8000
    let cases: [(WordOrder, [u16; 2]); 4] = [
        (Abcd, [0x44BB, 0x8000]),
        (Cdab, [0x8000, 0x44BB]),
        (Badc, [0xBB44, 0x0080]),
        (Dcba, [0x0080, 0xBB44]),
    ];
    for (order, regs) in cases {
        assert_eq!(order.f32(&regs), Some(1500.0), "{order:?}");
        assert_eq!(order.encode_f32(1500.0), regs, "{order:?}");
    }
}

#[test]
fn u32_0x12345678_in_all_four_orders() {
    let cases: [(WordOrder, [u16; 2]); 4] = [
        (Abcd, [0x1234, 0x5678]),
        (Cdab, [0x5678, 0x1234]),
        (Badc, [0x3412, 0x7856]),
        (Dcba, [0x7856, 0x3412]),
    ];
    for (order, regs) in cases {
        assert_eq!(order.u32(&regs), Some(0x1234_5678), "{order:?}");
        assert_eq!(order.encode_u32(0x1234_5678), regs);
        assert_eq!(order.i32(&order.encode_i32(-5)), Some(-5));
    }
}

#[test]
fn sixty_four_bits() {
    assert_eq!(Abcd.u64(&[0x0102, 0x0304, 0x0506, 0x0708]), Some(0x0102_0304_0506_0708));
    assert_eq!(Cdab.u64(&[0x0708, 0x0506, 0x0304, 0x0102]), Some(0x0102_0304_0506_0708));
    assert_eq!(Dcba.f64(&Dcba.encode_f64(core::f64::consts::PI)), Some(core::f64::consts::PI));
    assert_eq!(Badc.i64(&Badc.encode_i64(i64::MIN)), Some(i64::MIN));
}

#[test]
fn wrong_lengths_are_none() {
    assert_eq!(Abcd.f32(&[]), None);
    assert_eq!(Abcd.f32(&[1]), None);
    assert_eq!(Abcd.f64(&[1, 2, 3]), None);
}

#[test]
fn text_is_escaped_and_trimmed() {
    assert_eq!(text(&[0x5375, 0x6e53]), "SunS");
    assert_eq!(text(&[0x4142, 0x0000, 0x0000]).len(), 2);
    let hostile = [0x1B5B, 0x324A, 0x0A41];
    assert_eq!(text(&hostile).to_string(), r"\x1b[2J\x0aA");
    let mut out = [0; 8];
    assert_eq!(text(&hostile).copy_to(&mut out), 6);
    assert_eq!(&out[..6], b"\x1b[2J\nA", "raw bytes stay available");
}

#[test]
fn quotes_are_escaped_in_debug_only() {
    let text = modbus_kit::words::text(&[0x2241, 0x2200]);
    assert_eq!(text.to_string(), "\"A\"");
    assert_eq!(format!("{text:?}"), r#""\"A\"""#);
    assert_eq!(format!("{:?}", modbus_kit::Escaped(b"a\"b")), r#""a\"b""#);
}
