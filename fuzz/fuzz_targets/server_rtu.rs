//! The rtu server fed arbitrary bytes: never panics, always makes progress, and every
//! reply is a well-formed frame.
#![no_main]

use libfuzzer_sys::fuzz_target;
use modbus_kit::server::{Memory, Served, Server};
use modbus_kit::MAX_ADU;

fuzz_target!(|data: &[u8]| {
    let mut memory = Memory::<64, 64, 64, 64>::new().with_device_identification("a", "b", "c");
    let mut server = Server::rtu(1).unwrap();
    let mut out = [0; MAX_ADU];
    let mut rest = data;
    loop {
        let consumed = match server.receive(rest, &mut memory, &mut out) {
            Served::NeedMore | Served::Broken { .. } => break,
            Served::Reply { consumed, len } => {
                assert!(len >= 4 && len <= MAX_ADU);
                consumed
            }
            Served::NoReply { consumed, .. } => consumed,
        };
        assert!(consumed > 0 && consumed <= rest.len());
        rest = &rest[consumed..];
    }
    let _ = server.idle(rest, &mut memory, &mut out);
});
