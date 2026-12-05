//! A late or foreign reply is never taken for the answer (TCP).

mod support;

use modbus_kit::client::{Client, Discard, Received, SendError};
use modbus_kit::pdu::ProtocolError;
use modbus_kit::{MAX_ADU, Request, UnitId, tcp};

const READ_REPLY: [u8; 4] = [0x03, 0x02, 0x12, 0x34];

fn frame_of(transaction: u16, unit: u8, pdu: &[u8]) -> Vec<u8> {
    let mut out = [0; MAX_ADU];
    let n = tcp::encode(transaction, UnitId(unit), pdu, &mut out).unwrap();
    out[..n].to_vec()
}

fn read() -> Request<'static> {
    Request::read_holding_registers(0, 1).unwrap()
}

fn send(client: &mut Client, unit: u8) {
    let mut out = [0; MAX_ADU];
    client.send(unit, &read(), &mut out).unwrap();
}

#[test]
fn the_matching_reply_is_the_answer() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    let frame = frame_of(0, 1, &READ_REPLY);
    let Received::Reply { reply, consumed } = client.receive(&frame) else { panic!() };
    assert_eq!((reply.transaction(), reply.unit(), consumed), (Some(0), UnitId(1), frame.len()));
    assert_eq!(reply.result().unwrap().registers().unwrap(), [0x1234]);
    assert!(!client.is_waiting());
}

#[test]
fn a_second_send_while_waiting_is_busy() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    let mut out = [0; MAX_ADU];
    assert_eq!(client.send(1, &read(), &mut out), Err(SendError::Busy));
    client.abandon();
    assert!(client.send(1, &read(), &mut out).is_ok());
}

#[test]
fn a_late_reply_after_abandon_is_stale() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    client.abandon();
    send(&mut client, 1);
    let late = frame_of(0, 1, &READ_REPLY);
    assert_eq!(
        client.receive(&late),
        Received::Discarded { why: Discard::Stale { transaction: 0 }, consumed: late.len() }
    );
    assert!(client.is_waiting(), "still waiting for transaction 1");
    let frame = frame_of(1, 1, &READ_REPLY);
    let Received::Reply { reply, .. } = client.receive(&frame) else { panic!() };
    assert_eq!(reply.transaction(), Some(1));
}

#[test]
fn a_reply_nobody_asked_for_is_unsolicited() {
    let mut client = Client::tcp().with_first_transaction(1000);
    send(&mut client, 1);
    for transaction in [1001, 5000, 0] {
        let frame = frame_of(transaction, 1, &READ_REPLY);
        assert_eq!(
            client.receive(&frame),
            Received::Discarded { why: Discard::Unsolicited { transaction }, consumed: frame.len() }
        );
    }
    let frame = frame_of(999, 1, &READ_REPLY);
    assert!(matches!(client.receive(&frame), Received::Discarded { why: Discard::Stale { .. }, .. }));
}

#[test]
fn the_right_transaction_from_another_unit_is_foreign() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    let frame = frame_of(0, 2, &READ_REPLY);
    assert_eq!(
        client.receive(&frame),
        Received::Discarded {
            why: Discard::ForeignUnit { unit: UnitId(2), expected: UnitId(1) },
            consumed: frame.len()
        }
    );
    assert!(client.is_waiting());
}

#[test]
fn coalesced_and_split_frames() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    client.abandon();
    send(&mut client, 1);
    let mut stream = frame_of(0, 1, &READ_REPLY);
    stream.extend(frame_of(1, 1, &READ_REPLY));
    let Received::Discarded { consumed, .. } = client.receive(&stream) else { panic!() };
    let rest = &stream[consumed..];
    for cut in 0..rest.len() {
        assert_eq!(client.receive(&rest[..cut]), Received::NeedMore);
    }
    assert!(matches!(client.receive(rest), Received::Reply { .. }));
}

#[test]
fn a_duplicated_reply_is_stale() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    let frame = frame_of(0, 1, &READ_REPLY);
    assert!(matches!(client.receive(&frame), Received::Reply { .. }));
    assert!(matches!(
        client.receive(&frame),
        Received::Discarded { why: Discard::Stale { transaction: 0 }, .. }
    ));
}

#[test]
fn a_protocol_id_other_than_0_is_not_modbus() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    let mut frame = frame_of(0, 1, &READ_REPLY);
    frame[3] = 1;
    assert!(matches!(
        client.receive(&frame),
        Received::Discarded { why: Discard::NotModbus { protocol: 1 }, .. }
    ));
}

#[test]
fn transaction_ids_wrap_from_ffff_to_0() {
    let mut client = Client::tcp().with_first_transaction(0xFFFF);
    send(&mut client, 1);
    assert!(matches!(client.receive(&frame_of(0xFFFF, 1, &READ_REPLY)), Received::Reply { .. }));
    let mut out = [0; MAX_ADU];
    client.send(1, &read(), &mut out).unwrap();
    assert_eq!(&out[..2], [0, 0]);
    let late = frame_of(0xFFFF, 1, &READ_REPLY);
    assert!(matches!(
        client.receive(&late),
        Received::Discarded { why: Discard::Stale { transaction: 0xFFFF }, .. }
    ));
}

#[test]
fn a_wrong_echo_or_count_is_invalid_and_ends_the_wait() {
    let mut client = Client::tcp();
    let mut out = [0; MAX_ADU];
    client.send(1, &Request::write_single_register(7, 9), &mut out).unwrap();
    let frame = frame_of(0, 1, &[0x06, 0x00, 0x07, 0x00, 0x08]);
    assert!(matches!(client.receive(&frame), Received::Invalid { error: ProtocolError::EchoMismatch, .. }));
    assert!(!client.is_waiting());

    send(&mut client, 1);
    let frame = frame_of(1, 1, &[0x03, 0x04, 0, 1, 0, 2]);
    assert!(matches!(
        client.receive(&frame),
        Received::Invalid { error: ProtocolError::ByteCount { expected: 2, actual: 4 }, .. }
    ));
}

#[test]
fn an_exception_is_a_reply_and_a_long_exception_is_invalid() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    let frame = frame_of(0, 1, &[0x83, 0x02]);
    let Received::Reply { reply, .. } = client.receive(&frame) else { panic!() };
    assert_eq!(reply.result(), Err(modbus_kit::Exception::IllegalDataAddress));
    send(&mut client, 1);
    assert!(matches!(client.receive(&frame_of(1, 1, &[0x83, 0x02, 0x00])), Received::Invalid { .. }));
}

#[test]
fn a_broken_length_breaks_the_stream() {
    let mut client = Client::tcp();
    send(&mut client, 1);
    assert_eq!(client.receive(&[0, 0, 0, 0, 0x01, 0x00, 1, 3]), Received::Broken { length: 256 });
    let mut client = Client::tcp();
    send(&mut client, 1);
    assert_eq!(client.receive(&[0, 0, 0, 0, 0xFF, 0xFF, 1, 3]), Received::Broken { length: 0xFFFF });
}

#[test]
fn unit_0_on_tcp_is_an_ordinary_unit() {
    let mut client = Client::tcp();
    let mut out = [0; MAX_ADU];
    client.send(0, &read(), &mut out).unwrap();
    assert!(client.is_waiting(), "a reply is awaited from unit 0 on TCP");
}

#[test]
fn a_reply_with_nothing_outstanding_is_discarded() {
    for client in [Client::tcp(), Client::tcp().with_first_transaction(7)] {
        let mut client = client;
        for transaction in [0, 7, 300] {
            let frame = frame_of(transaction, 1, &READ_REPLY);
            let received = client.receive(&frame);
            assert!(
                matches!(received, Received::Discarded { consumed, .. } if consumed == frame.len()),
                "transaction {transaction}: {received:?}"
            );
        }
        assert!(!client.is_waiting());
    }
}

#[test]
fn a_device_identification_reply_must_echo_the_code_and_the_object() {
    use modbus_kit::pdu::ReadDeviceIdCode;
    let ask = |code, object, reply: &str| {
        let mut client = Client::tcp();
        let mut out = [0; MAX_ADU];
        client.send(1, &Request::read_device_identification(code, object), &mut out).unwrap();
        let frame = frame_of(0, 1, &support::hex(reply));
        matches!(client.receive(&frame), Received::Reply { .. })
    };
    // 2B 0E code conformity more next count, then id len value.
    assert!(ask(ReadDeviceIdCode::Basic, 0, "2B 0E 01 01 00 00 01 00 01 41"));
    assert!(!ask(ReadDeviceIdCode::Basic, 0, "2B 0E 03 01 00 00 01 00 01 41"), "code 3 for code 1");
    assert!(ask(ReadDeviceIdCode::Individual, 1, "2B 0E 04 81 00 00 01 01 01 41"));
    assert!(!ask(ReadDeviceIdCode::Individual, 1, "2B 0E 04 81 00 00 01 02 01 41"), "object 2 for 1");
}
