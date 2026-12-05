//! The server: validation order, the handler's answers, broadcast, other units, CRC.

mod support;

use modbus_kit::pdu::{Bits, BitsMut, Words};
use modbus_kit::server::{Handler, Memory, NoReply, Served, Server};
use modbus_kit::{Exception, MAX_ADU, Span, UnitId, rtu, tcp};
use support::hex;

type Mem = Memory<16, 16, 100, 16>;

/// Serve one TCP request PDU for unit 1; returns the reply PDU.
fn ask<H: Handler>(handler: &mut H, pdu: &str) -> Vec<u8> {
    let pdu = hex(pdu);
    let mut frame = [0; MAX_ADU];
    let n = tcp::encode(5, UnitId(1), &pdu, &mut frame).unwrap();
    let mut out = [0; MAX_ADU];
    let Served::Reply { consumed, len } = Server::tcp().receive(&frame[..n], handler, &mut out) else {
        panic!("no reply")
    };
    assert_eq!(consumed, n);
    assert_eq!(&out[..2], [0, 5], "transaction echoed");
    out[tcp::HEADER_LEN..len].to_vec()
}

/// A handler that records whether it was called.
#[derive(Default)]
struct Spy {
    called: bool,
}

impl Handler for Spy {
    fn read_holding_registers(&mut self, _: UnitId, _: Span, _: &mut [u16]) -> Result<(), Exception> {
        self.called = true;
        Ok(())
    }
}

#[test]
fn validation_order_01_03_02_then_the_handler() {
    let mut spy = Spy::default();
    assert_eq!(ask(&mut spy, "41"), hex("C1 01"), "unknown function");
    assert_eq!(ask(&mut spy, "03 00 00 00 7E"), hex("83 03"), "126 registers");
    assert_eq!(ask(&mut spy, "03 FF FF 00 02"), hex("83 02"), "range past 0xFFFF");
    assert!(!spy.called, "the handler sees only valid requests");
    assert_eq!(ask(&mut spy, "01 00 00 00 01"), hex("81 01"), "default method answers 01");
}

#[test]
fn memory_answers_02_past_its_arrays() {
    let mut memory = Mem::new();
    assert_eq!(ask(&mut memory, "03 00 60 00 05"), hex("83 02"), "read 5 at 96 of 100");
    assert_eq!(ask(&mut memory, "03 00 60 00 04"), hex("03 08 00 00 00 00 00 00 00 00"));
    assert_eq!(ask(&mut memory, "06 00 64 00 01"), hex("86 02"));
}

#[test]
fn reads_and_writes_through_memory() {
    let mut memory = Mem::new();
    assert_eq!(ask(&mut memory, "05 00 03 FF 00"), hex("05 00 03 FF 00"));
    assert_eq!(ask(&mut memory, "0F 00 08 00 03 01 05"), hex("0F 00 08 00 03"));
    assert_eq!(ask(&mut memory, "01 00 00 00 0B"), hex("01 02 08 05"));
    assert_eq!(ask(&mut memory, "10 00 00 00 02 04 12 34 56 78"), hex("10 00 00 00 02"));
    assert_eq!(ask(&mut memory, "03 00 00 00 02"), hex("03 04 12 34 56 78"));
    memory.discrete_inputs_mut()[1] = true;
    memory.input_registers_mut()[2] = 0xBEEF;
    assert_eq!(ask(&mut memory, "02 00 00 00 03"), hex("02 01 02"));
    assert_eq!(ask(&mut memory, "04 00 02 00 01"), hex("04 02 BE EF"));
}

#[test]
fn mask_write_masks_and_read_write_writes_first() {
    let mut memory = Mem::new();
    memory.holding_registers_mut()[4] = 0x12;
    assert_eq!(ask(&mut memory, "16 00 04 00 F2 00 25"), hex("16 00 04 00 F2 00 25"));
    assert_eq!(memory.holding_registers()[4], 0x17);
    assert_eq!(ask(&mut memory, "17 00 00 00 02 00 01 00 01 02 AB CD"), hex("17 04 00 00 AB CD"));
}

#[test]
fn device_identification_stream_and_individual() {
    let mut memory = Mem::new().with_device_identification("ACME", "PV-1", "1.0");
    let reply = ask(&mut memory, "2B 0E 01 00");
    assert_eq!(reply, hex("2B 0E 01 81 00 00 03 00 04 41 43 4D 45 01 04 50 56 2D 31 02 03 31 2E 30"));
    assert_eq!(ask(&mut memory, "2B 0E 04 01"), hex("2B 0E 04 81 00 00 01 01 04 50 56 2D 31"));
    assert_eq!(ask(&mut memory, "2B 0E 04 05"), hex("AB 02"), "missing object, individual");
    assert_eq!(ask(&mut memory, "2B 0E 01 09")[7..9], [0x00, 0x04], "unknown start object restarts at 0");
    assert_eq!(ask(&mut Mem::new(), "2B 0E 01 00"), hex("AB 01"), "no identification at all");
}

/// Objects too large for one reply chain with more follows.
struct Big;

impl Handler for Big {
    fn device_object(&self, _: UnitId, id: u8) -> Option<&[u8]> {
        const VALUE: [u8; 100] = [b'x'; 100];
        (id <= 6).then_some(&VALUE[..])
    }
}

#[test]
fn device_identification_chains_with_more_follows() {
    let reply = ask(&mut Big, "2B 0E 02 00");
    assert_eq!(&reply[..7], hex("2B 0E 02 82 FF 02 02"), "two objects, then continue at 2");
    let reply = ask(&mut Big, "2B 0E 02 02");
    assert_eq!(&reply[..7], hex("2B 0E 02 82 FF 04 02"));
    let reply = ask(&mut Big, "2B 0E 02 06");
    assert_eq!(&reply[..7], hex("2B 0E 02 82 00 00 01"));
}

fn rtu_frame(address: u8, pdu: &str) -> Vec<u8> {
    let mut out = [0; rtu::MAX_ADU];
    let n = rtu::encode(UnitId(address), &hex(pdu), &mut out).unwrap();
    out[..n].to_vec()
}

#[test]
fn rtu_broadcast_is_executed_without_a_reply() {
    let mut memory = Mem::new();
    let mut server = Server::rtu(17).unwrap();
    let frame = rtu_frame(0, "06 00 01 00 2A");
    let served = server.receive(&frame, &mut memory, &mut [0; MAX_ADU]);
    assert_eq!(served, Served::NoReply { consumed: frame.len(), why: NoReply::Broadcast });
    assert_eq!(memory.holding_registers()[1], 42);
}

#[test]
fn rtu_other_units_and_bad_crc_get_silence() {
    let mut memory = Mem::new();
    let mut server = Server::rtu(17).unwrap();
    let frame = rtu_frame(18, "06 00 01 00 2A");
    let served = server.receive(&frame, &mut memory, &mut [0; MAX_ADU]);
    assert_eq!(served, Served::NoReply { consumed: frame.len(), why: NoReply::OtherUnit });
    let mut bad = rtu_frame(17, "06 00 01 00 2A");
    bad[4] ^= 0x10;
    assert_eq!(
        server.receive(&bad, &mut memory, &mut [0; MAX_ADU]),
        Served::NoReply { consumed: 1, why: NoReply::Crc }
    );
    assert_eq!(memory.holding_registers()[1], 0, "nothing executed");
}

#[test]
fn rtu_an_inserted_byte_is_never_executed() {
    let good = rtu_frame(17, "06 00 01 00 2A");
    for at in 1..good.len() {
        let mut memory = Mem::new();
        let mut server = Server::rtu(17).unwrap();
        let mut bad = good.clone();
        bad.insert(at, 0x55);
        let mut rest = &bad[..];
        while let Served::NoReply { consumed, .. } | Served::Reply { consumed, .. } =
            server.receive(rest, &mut memory, &mut [0; MAX_ADU])
        {
            rest = &rest[consumed..];
        }
        assert_eq!(memory.holding_registers()[1], 0, "insert at {at}");
    }
}

#[test]
fn rtu_reply_and_custom_function_on_idle() {
    struct Echo;
    impl Handler for Echo {
        fn custom(
            &mut self,
            _: UnitId,
            function: u8,
            data: &[u8],
            out: &mut [u8],
        ) -> Result<usize, Exception> {
            assert_eq!(function, 0x41);
            out[..data.len()].copy_from_slice(data);
            Ok(data.len())
        }
    }
    let mut server = Server::rtu(17).unwrap();
    let frame = rtu_frame(17, "41 01 02 03");
    let mut out = [0; MAX_ADU];
    assert_eq!(server.receive(&frame, &mut Echo, &mut out), Served::NeedMore);
    let Served::Reply { consumed, len } = server.idle(&frame, &mut Echo, &mut out) else { panic!() };
    assert_eq!((consumed, &out[..len]), (frame.len(), &frame[..]));
}

#[test]
fn tcp_units_and_protocol_filters() {
    let mut memory = Mem::new();
    let mut server = Server::tcp().units([1]);
    let mut frame = [0; MAX_ADU];
    let n = tcp::encode(1, UnitId(2), &hex("03 00 00 00 01"), &mut frame).unwrap();
    assert_eq!(
        server.receive(&frame[..n], &mut memory, &mut [0; MAX_ADU]),
        Served::NoReply { consumed: n, why: NoReply::OtherUnit }
    );
    let n = tcp::encode(1, UnitId(1), &hex("03 00 00 00 01"), &mut frame).unwrap();
    frame[2] = 0x12;
    assert_eq!(
        server.receive(&frame[..n], &mut memory, &mut [0; MAX_ADU]),
        Served::NoReply { consumed: n, why: NoReply::NotModbus }
    );
    assert_eq!(
        server.receive(&hex("00 00 00 00 00 01 01"), &mut memory, &mut [0; MAX_ADU]),
        Served::Broken { length: 1 }
    );
}

#[test]
fn a_handler_sees_the_unit_and_the_values() {
    #[derive(Default)]
    struct Recorder(Vec<(u8, u16, Vec<bool>)>);
    impl Handler for Recorder {
        fn write_coils(&mut self, unit: UnitId, address: u16, values: Bits<'_>) -> Result<(), Exception> {
            self.0.push((unit.0, address, values.iter().collect()));
            Ok(())
        }
        fn read_coils(&mut self, _: UnitId, span: Span, out: &mut BitsMut<'_>) -> Result<(), Exception> {
            out.set(usize::from(span.count()) - 1, true);
            Ok(())
        }
        fn write_registers(&mut self, _: UnitId, _: u16, values: Words<'_>) -> Result<(), Exception> {
            if values.get(0) == Some(0xDEAD) { Err(Exception::ServerDeviceBusy) } else { Ok(()) }
        }
    }
    let mut rec = Recorder::default();
    ask(&mut rec, "0F 00 08 00 03 01 05");
    assert_eq!(rec.0, [(1, 8, vec![true, false, true])]);
    assert_eq!(ask(&mut rec, "01 00 00 00 09"), hex("01 02 00 01"));
    assert_eq!(ask(&mut rec, "06 00 00 DE AD"), hex("86 06"));
}

#[test]
fn huge_quantities_with_a_small_byte_count_answer_03_without_overflow() {
    let mut memory = Mem::new();
    assert_eq!(ask(&mut memory, "10 00 00 FF FF FE 00 00"), hex("90 03"));
    assert_eq!(ask(&mut memory, "0F 00 00 FF FF FE 00 00"), hex("8F 03"));
    assert_eq!(ask(&mut memory, "17 00 00 FF FF 00 00 FF FF FE 00 00"), hex("97 03"));
}

#[test]
fn read_write_with_a_bad_read_range_writes_nothing() {
    let mut memory = Memory::<0, 0, 4, 0>::new();
    // Read 2 at 10 (past the map), write 0xABCD at 0.
    assert_eq!(ask(&mut memory, "17 00 0A 00 02 00 00 00 01 02 AB CD"), hex("97 02"));
    assert_eq!(memory.holding_registers()[0], 0, "an exception means nothing happened");
}

#[test]
fn function_codes_no_request_has_get_silence() {
    for pdu in ["83 00 00 00 01", "00 00 00 00 01"] {
        let pdu = hex(pdu);
        let mut frame = [0; MAX_ADU];
        let n = tcp::encode(5, UnitId(1), &pdu, &mut frame).unwrap();
        let served = Server::tcp().receive(&frame[..n], &mut Mem::new(), &mut [0; MAX_ADU]);
        assert_eq!(served, Served::NoReply { consumed: n, why: NoReply::NotARequest }, "{pdu:02X?}");
    }
}

#[test]
fn rtu_read_write_broadcast_is_not_executed() {
    let mut memory = Mem::new();
    let frame = rtu_frame(0, "17 00 00 00 01 00 00 00 01 02 AB CD");
    let served = Server::rtu(17).unwrap().receive(&frame, &mut memory, &mut [0; MAX_ADU]);
    assert_eq!(served, Served::NoReply { consumed: frame.len(), why: NoReply::Broadcast });
    assert_eq!(memory.holding_registers()[0], 0, "23 reads, so it cannot be broadcast");
}

#[test]
fn rtu_a_request_after_another_devices_reply_is_served() {
    // On a shared bus the server hears unit 2's reply, then the request for itself.
    let mut bus = rtu_frame(2, "03 04 00 01 00 02");
    bus.extend(rtu_frame(17, "03 00 00 00 01"));
    let (mut memory, mut server, mut out) = (Mem::new(), Server::rtu(17).unwrap(), [0; MAX_ADU]);
    let mut rest = &bus[..];
    loop {
        let mut served = server.receive(rest, &mut memory, &mut out);
        if served == Served::NeedMore {
            served = server.idle(rest, &mut memory, &mut out); // the bus fell silent
        }
        match served {
            Served::NoReply { consumed, .. } => rest = &rest[consumed..],
            Served::Reply { len, .. } => {
                assert_eq!(&out[..len], rtu_frame(17, "03 02 00 00"));
                return;
            }
            other => panic!("{other:?} with {} bytes left", rest.len()),
        }
    }
}
