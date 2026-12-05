//! Round-trip properties over generated requests and responses, and random bytes that must
//! never panic. Seeds are fixed; set `MODBUS_KIT_SEED` to explore.

mod support;

use modbus_kit::client::{Client, Received};
use modbus_kit::server::{Memory, Server};
use modbus_kit::{MAX_ADU, Request, Response, rtu, tcp};
use support::{Rng, request_pdu, seeds};

#[test]
fn every_valid_request_decodes_and_re_encodes_to_itself() {
    for seed in seeds(2000) {
        let mut rng = Rng::new(seed);
        let pdu = request_pdu(&mut rng);
        let request = Request::decode(&pdu).unwrap_or_else(|e| panic!("seed {seed}: {e} for {pdu:02x?}"));
        let mut out = [0; 253];
        let n = request.encode(&mut out).unwrap();
        assert_eq!(out[..n], pdu, "seed {seed}");
    }
}

#[test]
fn every_server_reply_decodes_against_its_request() {
    let mut memory = Memory::<0x1_0000, 0x1_0000, 0x1_0000, 0x1_0000>::new();
    let mut server = Server::tcp();
    for seed in seeds(500) {
        let mut rng = Rng::new(seed);
        let pdu = request_pdu(&mut rng);
        let request = Request::decode(&pdu).unwrap();
        let mut frame = [0; MAX_ADU];
        let n = tcp::encode(1, 1.into(), &pdu, &mut frame).unwrap();
        let mut out = [0; MAX_ADU];
        let modbus_kit::server::Served::Reply { len, .. } =
            server.receive(&frame[..n], &mut memory, &mut out)
        else {
            panic!("seed {seed}: no reply")
        };
        let reply = &out[tcp::HEADER_LEN..len];
        let decoded = Response::decode(reply, &request).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        if let Ok(response) = decoded {
            let mut again = [0; 253];
            let m = response.encode(&mut again).unwrap();
            assert_eq!(again[..m], *reply, "seed {seed}");
        }
    }
}

#[test]
fn every_truncation_needs_more() {
    for seed in seeds(300) {
        let mut rng = Rng::new(seed);
        let pdu = request_pdu(&mut rng);
        let request = Request::decode(&pdu).unwrap();
        let mut frame = [0; MAX_ADU];
        for serial in [false, true] {
            let mut client = if serial { Client::rtu() } else { Client::tcp() };
            let n = client.send(1, &request, &mut frame).unwrap();
            // A server's echo is the same length as a write request; use the request
            // frame as a stand-in byte stream for the framing layer.
            if serial {
                for cut in 0..n {
                    assert!(
                        !matches!(rtu::request_len(&frame[..cut]), rtu::Length::Known(k) if k <= cut),
                        "seed {seed}: cut {cut} of {n}"
                    );
                }
            } else {
                for cut in 0..n {
                    assert_eq!(tcp::decode(&frame[..cut]), tcp::Frame::NeedMore, "seed {seed}: cut {cut}");
                }
            }
        }
    }
}

#[test]
fn rtu_request_len_matches_every_encoded_request() {
    for seed in seeds(1000) {
        let mut rng = Rng::new(seed);
        let pdu = request_pdu(&mut rng);
        let mut frame = [0; rtu::MAX_ADU];
        let n = rtu::encode(1.into(), &pdu, &mut frame).unwrap();
        match rtu::request_len(&frame[..n]) {
            rtu::Length::Known(k) => assert_eq!(k, n, "seed {seed}: {:02x?}", &frame[..n]),
            rtu::Length::Unknown => {}
            rtu::Length::Need(k) => panic!("seed {seed}: need {k} of a whole frame of {n}"),
        }
    }
}

#[test]
fn random_bytes_never_panic_anywhere() {
    let mut memory = Memory::<16, 16, 16, 16>::new().with_device_identification("a", "b", "c");
    for seed in seeds(3000) {
        let mut rng = Rng::new(seed);
        let len = rng.range(0, 300) as usize;
        let bytes = rng.bytes(len);
        let _ = Request::decode(&bytes);
        let pdu = request_pdu(&mut rng);
        let request = Request::decode(&pdu).unwrap();
        let _ = Response::decode(&bytes, &request);
        let mut out = [0; MAX_ADU];
        for mut server in [Server::tcp(), Server::rtu(1).unwrap()] {
            let _ = server.receive(&bytes, &mut memory, &mut out);
            let _ = server.idle(&bytes, &mut memory, &mut out);
        }
        for mut client in [Client::tcp(), Client::rtu(), Client::rtu_over_tcp()] {
            client.send(1, &request, &mut out).unwrap();
            let mut rest = &bytes[..];
            for _ in 0..400 {
                let consumed = match client.receive(rest) {
                    Received::NeedMore | Received::Broken { .. } => break,
                    Received::Reply { consumed, .. }
                    | Received::Invalid { consumed, .. }
                    | Received::Discarded { consumed, .. } => consumed,
                };
                assert!(consumed > 0 && consumed <= rest.len(), "seed {seed}");
                rest = &rest[consumed..];
            }
            let _ = client.idle(rest);
        }
    }
}
