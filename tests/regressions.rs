//! Failure modes reported against other Modbus crates, kept as tests so this one never
//! acquires them. Each test is named after the public issue that describes the failure.

mod support;

use std::io::Read;
use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

use modbus_kit::client::{Client, Discard, Received};
use modbus_kit::pdu::ProtocolError;
use modbus_kit::server::{Memory, Server};
use modbus_kit::{Error, Exception, MAX_ADU, Request, Response, TcpClient, UnitId, rtu, tcp};
use support::{hex, scripted};

fn rtu_frame(unit: u8, pdu: &[u8]) -> Vec<u8> {
    let mut out = [0; rtu::MAX_ADU];
    let n = rtu::encode(UnitId(unit), pdu, &mut out).unwrap();
    out[..n].to_vec()
}

#[test]
fn tokio_modbus_324_late_reply_is_stale() {
    let mut client = Client::tcp();
    let read = Request::read_holding_registers(0, 1).unwrap();
    let mut out = [0; MAX_ADU];
    client.send(1, &read, &mut out).unwrap();
    client.abandon(); // timed out
    client.send(1, &read, &mut out).unwrap();
    let n = tcp::encode(0, UnitId(1), &[0x03, 0x02, 0xAA, 0xAA], &mut out).unwrap();
    assert!(matches!(client.receive(&out[..n]), Received::Discarded { why: Discard::Stale { .. }, .. }));
}

#[test]
fn tokio_modbus_113_silence_is_the_callers_timeout() {
    let addr = scripted(vec![Box::new(|mut s: TcpStream| {
        let _ = s.read(&mut [0; 64]);
        thread::sleep(Duration::from_secs(3));
    })]);
    let mut client = TcpClient::connect(addr, 1).unwrap();
    let started = Instant::now();
    assert!(matches!(client.read_coils(0, 1), Err(Error::Timeout { .. })), "a default timeout exists");
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn tokio_modbus_331_broadcast_waits_for_nothing() {
    let mut client = Client::rtu();
    let mut out = [0; MAX_ADU];
    client.send(0, &Request::write_single_register(1, 2), &mut out).unwrap();
    assert!(!client.is_waiting());
    assert!(client.send(1, &Request::read_coils(0, 1).unwrap(), &mut out).is_ok(), "not busy");
}

#[test]
fn tokio_modbus_374_leading_zero_is_skipped() {
    let mut client = Client::rtu();
    client.send(1, &Request::read_coils(0, 1).unwrap(), &mut [0; MAX_ADU]).unwrap();
    let mut bytes = vec![0x00];
    bytes.extend(rtu_frame(1, &[0x01, 0x01, 0x01]));
    assert_eq!(client.receive(&bytes), Received::Discarded { why: Discard::Noise, consumed: 1 });
    assert!(matches!(client.receive(&bytes[1..]), Received::Reply { .. }));
}

#[test]
fn tokio_modbus_60_exception_without_crc_recovers() {
    let mut client = Client::rtu();
    let read = Request::read_coils(0, 1).unwrap();
    client.send(1, &read, &mut [0; MAX_ADU]).unwrap();
    let broken = [0x01, 0x81, 0x02];
    assert_eq!(client.receive(&broken), Received::NeedMore);
    assert_eq!(client.idle(&broken), Received::Discarded { why: Discard::Noise, consumed: 3 });
    client.abandon();
    client.send(1, &read, &mut [0; MAX_ADU]).unwrap();
    assert!(matches!(client.receive(&rtu_frame(1, &[0x81, 0x02])), Received::Reply { .. }));
}

/// Serve one request PDU and return the reply PDU.
fn serve(pdu: &[u8]) -> Vec<u8> {
    let mut memory = Memory::<2000, 0, 200, 0>::new();
    let mut frame = [0; MAX_ADU];
    let n = tcp::encode(1, UnitId(1), pdu, &mut frame).unwrap();
    let mut out = [0; MAX_ADU];
    let modbus_kit::server::Served::Reply { len, .. } =
        Server::tcp().receive(&frame[..n], &mut memory, &mut out)
    else {
        panic!()
    };
    out[tcp::HEADER_LEN..len].to_vec()
}

#[test]
fn tokio_modbus_386_server_refuses_126_registers() {
    assert_eq!(serve(&hex("03 00 00 00 7E")), hex("83 03"));
    assert_eq!(serve(&hex("03 00 00 00 7D"))[..2], [0x03, 0xFA]);
}

#[test]
fn tokio_modbus_387_byte_count_does_not_overflow() {
    // 128 registers would need 256 bytes: the byte count cannot hold it.
    let mut pdu = hex("10 00 00 00 80 00");
    pdu.extend([0; 200]);
    assert_eq!(serve(&pdu), hex("90 03"));
    assert!(Request::write_multiple_registers(0, &[0u16; 128]).is_err());
}

#[test]
fn tokio_modbus_298_short_coil_bytes_do_not_panic() {
    let read = Request::read_coils(0, 16).unwrap();
    assert_eq!(
        Response::decode(&hex("01 01 FF"), &read),
        Err(ProtocolError::ByteCount { expected: 2, actual: 1 })
    );
    assert_eq!(
        Response::decode(&hex("01 02 FF"), &read),
        Err(ProtocolError::Length { expected: 4, actual: 3 })
    );
    assert_eq!(serve(&hex("0F 00 00 00 10 02 FF")), hex("8F 03"));
    assert_eq!(Request::decode(&hex("0F 00 00 00 10 01 FF")), Err(Exception::IllegalDataValue));
}

#[test]
fn tokio_modbus_27_coils_are_as_many_as_asked_not_eight_per_byte() {
    let read = Request::read_coils(0, 3).unwrap();
    let pdu = hex("01 01 05");
    let response = Response::decode(&pdu, &read).unwrap().unwrap();
    let bits = response.bits().unwrap();
    assert_eq!(bits.len(), 3);
    assert_eq!(bits.iter().collect::<Vec<_>>(), [true, false, true]);
}

#[test]
fn tokio_modbus_44_write_single_coil_reply_echoes_address_and_value() {
    assert_eq!(serve(&hex("05 00 07 FF 00")), hex("05 00 07 FF 00"));
    let write = Request::write_single_coil(7, true);
    assert!(Response::decode(&hex("05"), &write).is_err(), "a reply without data is malformed");
}

#[test]
fn tokio_modbus_180_back_to_back_rtu_reads_each_get_their_own_frame() {
    // The second request leaves right after the first reply: no silence separates the
    // reply from whatever follows it, so the reply's end comes from its content.
    let mut client = Client::rtu();
    let mut out = [0; MAX_ADU];
    for (address, value) in [(32000u16, 0x0102u16), (32300, 0x0304)] {
        client.send(1, &Request::read_holding_registers(address, 1).unwrap(), &mut out).unwrap();
        let mut bytes = rtu_frame(1, &[0x03, 0x02, (value >> 8) as u8, value as u8]);
        let len = bytes.len();
        bytes.extend([0x01, 0x03]); // the start of the next frame on the line
        let Received::Reply { reply, consumed } = client.receive(&bytes) else { panic!() };
        assert_eq!(consumed, len, "the reply ends where its content says");
        assert_eq!(reply.result().unwrap().registers().unwrap(), [value]);
    }
}

#[test]
fn tokio_modbus_356_encapsulated_interface_with_another_mei_type_passes_through() {
    // CANopen general reference (MEI type 0x0D) over function 43.
    let request = Request::custom(0x2B, &[0x0D, 0x00, 0x01]).unwrap();
    let pdu = hex("2B 0D 00 01 AA");
    let response = Response::decode(&pdu, &request).unwrap().unwrap();
    assert!(matches!(response, Response::Custom { function: 0x2B, data } if data == hex("0D 00 01 AA")));
    assert!(Request::custom(0x2B, &[0x0E, 0x01, 0x00]).is_err(), "MEI 14 is typed");
}

#[test]
fn tokio_modbus_345_a_typed_function_cannot_be_sent_as_custom() {
    // Sending 03 as a custom request made its typed reply look like a mismatch; here the
    // request is refused up front and the typed constructor is the only way to send 03.
    let err = Request::custom(0x03, &[0x01, 0x52, 0x00, 0x01]).unwrap_err();
    assert!(err.to_string().contains("cannot be sent as a custom function"), "{err}");
}

/// Serve `bytes` as they arrive on a line; the frames answered.
fn serve_line(server: &mut Server, bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut memory = Memory::<16, 16, 16, 16>::new();
    let (mut rest, mut replies, mut out) = (bytes, Vec::new(), [0; MAX_ADU]);
    loop {
        let mut served = server.receive(rest, &mut memory, &mut out);
        if served == modbus_kit::server::Served::NeedMore {
            served = server.idle(rest, &mut memory, &mut out); // the client awaits its reply
        }
        rest = match served {
            modbus_kit::server::Served::NeedMore => return replies,
            modbus_kit::server::Served::Reply { consumed, len } => {
                replies.push(out[..len].to_vec());
                &rest[consumed..]
            }
            modbus_kit::server::Served::NoReply { consumed, .. } => &rest[consumed..],
            other @ modbus_kit::server::Served::Broken { .. } => panic!("{other:?}"),
        };
    }
}

#[test]
fn pymodbus_3191_a_stray_byte_before_an_rtu_request_does_not_lose_it() {
    for address in 1..=247 {
        let request = rtu_frame(address, &hex("03 00 00 00 01"));
        for stray in [0x00, 0xFF, address] {
            let mut bytes = vec![stray];
            bytes.extend(&request);
            let mut server = Server::rtu(address).unwrap();
            let replies = serve_line(&mut server, &bytes);
            assert_eq!(replies, [rtu_frame(address, &hex("03 02 00 00"))], "{stray:02x} before {address}");
        }
    }
}

#[test]
fn pymodbus_3112_a_request_for_another_device_does_not_hide_the_next_one() {
    let mut bytes = rtu_frame(2, &hex("10 00 01 00 02 04 00 0A 01 02"));
    bytes.extend(rtu_frame(2, &hex("10 00 01 00 02"))); // the other device's reply
    bytes.extend(rtu_frame(1, &hex("06 00 01 00 03")));
    let replies = serve_line(&mut Server::rtu(1).unwrap(), &bytes);
    assert_eq!(replies, [rtu_frame(1, &hex("06 00 01 00 03"))]);
}

#[test]
fn nanomodbus_cve_2026_54410_an_mbap_length_past_the_limit_breaks_the_stream() {
    for length in [0u16, 1, 255, 256, 0xFFFF] {
        let mut frame = hex("00 01 00 00 00 00 01");
        frame[4..6].copy_from_slice(&length.to_be_bytes());
        frame.resize(MAX_ADU, 0x03);
        let served = Server::tcp().receive(&frame, &mut Memory::<1, 1, 1, 1>::new(), &mut [0; MAX_ADU]);
        assert!(matches!(served, modbus_kit::server::Served::Broken { .. }), "{length}: {served:?}");
        let mut client = Client::tcp();
        client.send(1, &Request::read_holding_registers(0, 1).unwrap(), &mut [0; MAX_ADU]).unwrap();
        assert!(matches!(client.receive(&frame), Received::Broken { .. }), "{length}");
    }
}
