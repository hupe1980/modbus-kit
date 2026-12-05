//! The tcp client fed arbitrary bytes after a request: never panics, always makes
//! progress, and only a whole frame is ever an answer.
#![no_main]

use libfuzzer_sys::fuzz_target;
use modbus_kit::client::{Client, Received};
use modbus_kit::{MAX_ADU, Request};

fuzz_target!(|data: &[u8]| {
    let Some((&pick, bytes)) = data.split_first() else { return };
    let requests = [
        Request::read_holding_registers(0, u16::from(pick % 125) + 1).unwrap(),
        Request::read_coils(0, u16::from(pick) + 1).unwrap(),
        Request::write_single_register(1, 2),
        Request::write_multiple_coils(0, &[true; 9]).unwrap(),
        Request::custom(0x41, &[1]).unwrap(),
    ];
    let request = requests[usize::from(pick) % requests.len()];
    let mut client = Client::tcp();
    client.send(1, &request, &mut [0; MAX_ADU]).unwrap();
    let mut rest = bytes;
    loop {
        let consumed = match client.receive(rest) {
            Received::NeedMore | Received::Broken { .. } => break,
            Received::Reply { consumed, .. } | Received::Invalid { consumed, .. } => {
                assert!(!client.is_waiting());
                consumed
            }
            Received::Discarded { consumed, .. } => consumed,
        };
        assert!(consumed > 0 && consumed <= rest.len());
        rest = &rest[consumed..];
    }
    let _ = client.idle(rest);
});
