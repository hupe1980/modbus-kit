//! Word orders round-trip and text never panics.
#![no_main]

use libfuzzer_sys::fuzz_target;
use modbus_kit::words::{WordOrder, text};

fuzz_target!(|data: &[u8]| {
    let regs: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    for order in [WordOrder::Abcd, WordOrder::Cdab, WordOrder::Badc, WordOrder::Dcba] {
        if let Some(v) = order.u32(&regs) {
            assert_eq!(order.encode_u32(v)[..], regs[..2]);
        }
        if let Some(v) = order.u64(&regs) {
            assert_eq!(order.encode_u64(v)[..], regs[..4]);
        }
    }
    let t = text(&regs);
    let _ = t.to_string();
    assert!(t.len() <= regs.len() * 2);
});
