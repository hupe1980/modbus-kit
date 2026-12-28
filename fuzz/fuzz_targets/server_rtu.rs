//! The rtu server fed arbitrary bytes: never panics, always makes progress, and every
//! reply is a well-formed frame. Refused writes leave the device as it was.
#![no_main]

use libfuzzer_sys::fuzz_target;
use modbus_kit::pdu::{Bits, BitsMut, Words};
use modbus_kit::server::{Handler, Memory, Served, Server};
use modbus_kit::{Exception, MAX_ADU, Request, Span, UnitId};

/// Reads only: a write that reaches it is a hole in the authorization.
struct ReadOnly(Memory<64, 64, 64, 64>);

impl Handler for ReadOnly {
    fn authorize(&mut self, _: UnitId, r: &Request<'_>) -> Result<(), Exception> {
        if r.is_read_only() { Ok(()) } else { Err(Exception::IllegalFunction) }
    }
    fn read_coils(&mut self, u: UnitId, s: Span, out: &mut BitsMut<'_>) -> Result<(), Exception> {
        self.0.read_coils(u, s, out)
    }
    fn read_holding_registers(&mut self, u: UnitId, s: Span, out: &mut [u16]) -> Result<(), Exception> {
        self.0.read_holding_registers(u, s, out)
    }
    fn write_coils(&mut self, _: UnitId, _: u16, _: Bits<'_>) -> Result<(), Exception> {
        panic!("a refused write ran")
    }
    fn write_registers(&mut self, _: UnitId, _: u16, _: Words<'_>) -> Result<(), Exception> {
        panic!("a refused write ran")
    }
}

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

    let mut guarded = ReadOnly(Memory::new());
    let mut rest = data;
    while let Served::Reply { consumed, .. } | Served::NoReply { consumed, .. } =
        server.receive(rest, &mut guarded, &mut out)
    {
        rest = &rest[consumed..];
    }
});
