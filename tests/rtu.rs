//! RTU framing in the client: content framing, resynchronisation, idle, broadcast.

mod support;

use core::time::Duration;

use modbus_kit::client::{Client, Discard, Received};
use modbus_kit::pdu::Problem;
use modbus_kit::rtu::{self, Timing};
use modbus_kit::{MAX_ADU, Request, UnitId};
use support::{Rng, seeds};

fn frame(unit: u8, pdu: &[u8]) -> Vec<u8> {
    let mut out = [0; rtu::MAX_ADU];
    let n = rtu::encode(UnitId(unit), pdu, &mut out).unwrap();
    out[..n].to_vec()
}

fn waiting(unit: u8, request: &Request<'_>) -> Client {
    let mut client = Client::rtu();
    client.send(unit, request, &mut [0; MAX_ADU]).unwrap();
    client
}

fn read() -> Request<'static> {
    Request::read_holding_registers(0, 2).unwrap()
}

/// Feed `bytes` and collect what the client made of them, as a driver loop would.
fn drive(client: &mut Client, bytes: &[u8]) -> Vec<String> {
    let mut seen = Vec::new();
    let mut rest = bytes;
    loop {
        let consumed = match client.receive(rest) {
            Received::NeedMore => break,
            Received::Reply { consumed, .. } => {
                seen.push("reply".to_string());
                consumed
            }
            Received::Invalid { error, consumed } => {
                seen.push(format!("invalid {error}"));
                consumed
            }
            Received::Discarded { consumed, .. } => consumed,
            Received::Broken { .. } => unreachable!("RTU has no length field"),
        };
        rest = &rest[consumed..];
    }
    seen
}

#[test]
fn a_reply_is_found_by_content() {
    let mut client = waiting(17, &read());
    let reply = frame(17, &[0x03, 0x04, 0, 1, 0, 2]);
    for cut in 0..reply.len() {
        assert_eq!(client.receive(&reply[..cut]), Received::NeedMore, "cut {cut}");
    }
    let Received::Reply { reply: r, consumed } = client.receive(&reply) else { panic!() };
    assert_eq!((consumed, r.unit(), r.transaction()), (reply.len(), UnitId(17), None));
}

#[test]
fn every_single_bit_flip_is_not_a_reply() {
    let reply = frame(17, &[0x03, 0x04, 0, 1, 0, 2]);
    for bit in 0..reply.len() * 8 {
        let mut bad = reply.clone();
        bad[bit / 8] ^= 1 << (bit % 8);
        let mut client = waiting(17, &read());
        assert_eq!(drive(&mut client, &bad), Vec::<String>::new(), "bit {bit}");
    }
}

#[test]
fn every_inserted_removed_or_truncated_byte_is_not_a_reply() {
    let reply = frame(17, &[0x03, 0x04, 0, 1, 0, 2]);
    for seed in seeds(200) {
        let mut rng = Rng::new(seed);
        for at in 0..reply.len() {
            let mut inserted = reply.clone();
            inserted.insert(at, rng.u16() as u8);
            let mut client = waiting(17, &read());
            let seen = drive(&mut client, &inserted);
            // An inserted byte in front is noise the client skips, and one equal to the bytes
            // after it only shifts the original frame; anywhere else the CRC fails.
            let original_first = inserted.starts_with(&reply) || at == 0;
            assert!(seen.is_empty() || (original_first && seen == ["reply"]), "insert at {at}: {seen:?}");
        }
    }
    for at in 0..reply.len() {
        let mut removed = reply.clone();
        removed.remove(at);
        let mut client = waiting(17, &read());
        assert_eq!(drive(&mut client, &removed), Vec::<String>::new(), "remove {at}");
    }
}

#[test]
fn noise_and_a_leading_zero_are_skipped() {
    let mut client = waiting(17, &read());
    let mut bytes = vec![0x00, 0xFF, 0x11];
    bytes.extend(frame(17, &[0x03, 0x04, 0, 1, 0, 2]));
    assert_eq!(drive(&mut client, &bytes), ["reply"]);
}

#[test]
fn an_exception_reply_is_five_bytes() {
    let mut client = waiting(17, &read());
    let reply = frame(17, &[0x83, 0x02]);
    assert_eq!(reply.len(), 5);
    let Received::Reply { reply: r, .. } = client.receive(&reply) else { panic!() };
    assert_eq!(r.result(), Err(modbus_kit::Exception::IllegalDataAddress));
}

#[test]
fn a_custom_function_completes_on_idle() {
    let request = Request::custom(0x41, &[1, 2, 3]).unwrap();
    let mut client = waiting(17, &request);
    let reply = frame(17, &[0x41, 9, 8, 7, 6]);
    assert_eq!(client.receive(&reply), Received::NeedMore);
    let Received::Reply { reply: r, consumed } = client.idle(&reply) else { panic!() };
    assert_eq!(consumed, reply.len());
    assert!(matches!(r.result(), Ok(modbus_kit::Response::Custom { function: 0x41, data: [9, 8, 7, 6] })));
}

#[test]
fn idle_clears_a_partial_frame() {
    let mut client = waiting(17, &read());
    let partial = &frame(17, &[0x03, 0x04, 0, 1, 0, 2])[..5];
    assert_eq!(client.receive(partial), Received::NeedMore);
    assert_eq!(client.idle(partial), Received::Discarded { why: Discard::Noise, consumed: 5 });
    assert!(client.is_waiting());
}

#[test]
fn a_broadcast_write_awaits_nothing_and_a_broadcast_read_is_refused() {
    let mut client = Client::rtu();
    let mut out = [0; MAX_ADU];
    client.send(0, &Request::write_single_coil(1, true), &mut out).unwrap();
    assert!(!client.is_waiting());
    let err = client.send(0, &read(), &mut out).unwrap_err();
    assert!(matches!(err, modbus_kit::client::SendError::Invalid(e) if e.problem == Problem::BroadcastRead));
    assert_eq!(drive(&mut client, &frame(0, &[0x05, 0, 1, 0xFF, 0])), Vec::<String>::new());
}

#[test]
fn reserved_addresses_are_refused() {
    let mut client = Client::rtu();
    for unit in 248..=255 {
        let err = client.send(unit, &read(), &mut [0; MAX_ADU]).unwrap_err();
        assert!(
            matches!(err, modbus_kit::client::SendError::Invalid(e) if e.problem == Problem::ReservedUnit(unit))
        );
    }
    assert!(Client::tcp().send(255, &read(), &mut [0; MAX_ADU]).is_ok(), "fine on TCP");
}

#[test]
fn a_late_reply_is_not_taken_for_the_next_identical_request() {
    let mut client = waiting(17, &read());
    client.abandon();
    let late = frame(17, &[0x03, 0x04, 0, 1, 0, 2]);
    assert_eq!(
        client.receive(&late),
        Received::Discarded { why: Discard::NotAwaiting, consumed: late.len() }
    );
}

#[test]
fn a_reply_from_another_address_is_noise() {
    let mut client = waiting(17, &read());
    let other = frame(18, &[0x03, 0x04, 0, 1, 0, 2]);
    assert_eq!(drive(&mut client, &other), Vec::<String>::new());
    assert!(client.is_waiting());
}

#[test]
fn rtu_over_tcp_frames_like_rtu() {
    let mut client = Client::rtu_over_tcp();
    let mut out = [0; MAX_ADU];
    let n = client.send(1, &Request::read_holding_registers(0, 10).unwrap(), &mut out).unwrap();
    assert_eq!(&out[..n], [0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0xC5, 0xCD]);
}

#[test]
fn timing_at_9600_and_38400() {
    let t = Timing::for_baud(9600);
    assert!(t.t3_5 > Duration::from_micros(4000) && t.t3_5 < Duration::from_micros(4020));
    assert_eq!(Timing::for_baud(38_400).t3_5, Duration::from_micros(1750));
    assert_eq!(Timing::for_baud(38_400).turnaround, Duration::from_millis(100));
}

/// MK-2 (ems): a byte count that contradicts the request is noise at once, so a genuine
/// reply right behind it is still found, however the bytes are split across reads.
#[test]
fn a_contradicting_byte_count_is_noise_and_the_real_reply_behind_it_is_found() {
    let request = Request::read_holding_registers(0x6b, 3).unwrap();
    let mut client = waiting(0x11, &request);
    assert_eq!(client.receive(&[0x11, 3, 250]), Received::Discarded { why: Discard::Noise, consumed: 1 });

    let mut bytes = vec![0x11, 3, 250];
    bytes.extend(frame(0x11, &[3, 6, 0, 1, 0, 2, 0, 3]));
    for split in 0..=bytes.len() {
        let mut client = waiting(0x11, &request);
        let mut buf = Vec::new();
        let mut reply = None;
        for chunk in [&bytes[..split], &bytes[split..]] {
            buf.extend_from_slice(chunk);
            loop {
                match client.receive(&buf) {
                    Received::NeedMore => break,
                    Received::Discarded { consumed, .. } => drop(buf.drain(..consumed)),
                    Received::Reply { reply: r, .. } => {
                        let response = r.result().unwrap();
                        reply = Some(response.registers().unwrap().iter().collect::<Vec<_>>());
                        break;
                    }
                    other => panic!("split {split}: {other:?}"),
                }
            }
        }
        assert_eq!(reply, Some(vec![1, 2, 3]), "split {split}");
    }
}

#[test]
fn a_bit_reply_must_carry_the_packed_byte_count() {
    let mut client = waiting(1, &Request::read_coils(0, 10).unwrap());
    assert_eq!(client.receive(&[1, 1, 3]), Received::Discarded { why: Discard::Noise, consumed: 1 });
    assert_eq!(client.receive(&[1, 1, 2]), Received::NeedMore);
    let whole = frame(1, &[1, 3, 0xFF, 0x03, 0x00]);
    assert!(matches!(client.receive(&whole), Received::Discarded { .. }), "never data, CRC or not");
}

#[test]
fn function_23_is_sized_by_its_read_count() {
    let request = Request::read_write_multiple_registers(0, 2, 10, &[7, 8, 9]).unwrap();
    let mut client = waiting(1, &request);
    assert_eq!(client.receive(&[1, 0x17, 6]), Received::Discarded { why: Discard::Noise, consumed: 1 });
    let reply = frame(1, &[0x17, 4, 0, 1, 0, 2]);
    let Received::Reply { reply, .. } = client.receive(&reply) else { panic!() };
    assert_eq!(reply.result().unwrap().registers().unwrap(), [1, 2]);
}

fn echoing(unit: u8, request: &Request<'_>) -> (Client, Vec<u8>) {
    let mut client = Client::rtu().with_local_echo();
    let mut out = [0; MAX_ADU];
    let n = client.send(unit, request, &mut out).unwrap();
    (client, out[..n].to_vec())
}

#[test]
fn a_local_echo_is_taken_off_the_line_and_only_then_an_answer_counts() {
    let write = Request::write_single_register(4, 0x1234);
    let (mut client, sent) = echoing(17, &write);
    for cut in 0..sent.len() {
        assert_eq!(client.receive(&sent[..cut]), Received::NeedMore, "cut {cut}");
    }
    assert_eq!(client.receive(&sent), Received::Discarded { why: Discard::Echo, consumed: sent.len() });
    assert!(client.is_waiting(), "the echo of a write is not its reply");
    // The device's reply is the same frame again.
    assert!(matches!(client.receive(&sent), Received::Reply { .. }));

    // Noise before the echo is skipped; echo and reply may arrive in one piece.
    let (mut client, sent) = echoing(17, &read());
    let mut bytes = vec![0x00, 0xFF];
    bytes.extend(&sent);
    bytes.extend(frame(17, &[0x03, 0x04, 0, 1, 0, 2]));
    assert_eq!(drive(&mut client, &bytes), ["reply"]);
}

#[test]
fn a_standard_function_without_a_type_is_found_by_content_too() {
    let cases: [(u8, &[u8], &[u8]); 8] = [
        (0x07, &[], &[0x6D]),
        (0x08, &[0, 0, 0xA5, 0x37], &[0, 0, 0xA5, 0x37]),
        (0x0B, &[], &[0xFF, 0xFF, 0x01, 0x08]),
        (0x0C, &[], &[8, 0, 0, 1, 8, 1, 0x21, 0x20, 0]),
        (0x11, &[], &[3, 1, 0xFF, 9]),
        (0x14, &[7, 6, 0, 4, 0, 1, 0, 1], &[4, 3, 6, 0x0D, 0xFE]),
        (0x15, &[9, 6, 0, 4, 0, 7, 0, 1, 6, 0xAF], &[9, 6, 0, 4, 0, 7, 0, 1, 6, 0xAF]),
        (0x18, &[4, 0xDE], &[0, 6, 0, 2, 1, 0xB8, 0x12, 0x84]),
    ];
    for (function, request, reply) in cases {
        let mut client = waiting(17, &Request::custom(function, request).unwrap());
        let mut pdu = vec![function];
        pdu.extend(reply);
        let mut bytes = frame(17, &pdu);
        let len = bytes.len();
        for cut in 0..len {
            assert_eq!(client.receive(&bytes[..cut]), Received::NeedMore, "{function:02x} cut {cut}");
        }
        bytes.push(0x55); // whatever follows is not part of it
        let Received::Reply { consumed, .. } = client.receive(&bytes) else { panic!("{function:02x}") };
        assert_eq!(consumed, len, "{function:02x}");
    }
}

#[test]
fn over_tcp_silence_keeps_a_partial_frame_of_any_function() {
    let mut client = Client::rtu_over_tcp();
    client.send(17, &Request::custom(0x41, &[1]).unwrap(), &mut [0; MAX_ADU]).unwrap();
    let reply = frame(17, &[0x41, 9, 8, 7]);
    for cut in 0..reply.len() {
        assert_eq!(client.idle(&reply[..cut]), Received::NeedMore, "cut {cut}");
    }
    assert!(matches!(client.idle(&reply), Received::Reply { .. }));
}

#[test]
fn the_checksum_matches_its_definition_bit_by_bit() {
    for seed in seeds(200) {
        let mut rng = Rng::new(seed);
        let n = rng.range(0, 254) as usize;
        let data = rng.bytes(n);
        let mut crc = 0xFFFF_u16;
        for byte in &data {
            crc ^= u16::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
            }
        }
        assert_eq!(rtu::crc16(&data), crc);
    }
}
