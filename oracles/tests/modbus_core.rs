//! Byte-for-byte codec comparison with modbus-core (slowtec, MIT/Apache-2.0): every request
//! and response both crates type must decode in both and re-encode to the same bytes.
#![forbid(unsafe_code)]

#[path = "../../tests/support/mod.rs"]
mod support;

use modbus_core::Encode;
use modbus_kit::server::{Memory, Served, Server};
use modbus_kit::{MAX_ADU, Request, tcp};
use support::{Rng, request_pdu, seeds};

/// Functions both crates type.
fn shared(function: u8) -> bool {
    matches!(function, 0x01..=0x06 | 0x0F | 0x10 | 0x17)
}

#[test]
fn requests_match_modbus_core() {
    let mut checked = 0;
    for seed in seeds(3000) {
        let pdu = request_pdu(&mut Rng::new(seed));
        if !shared(pdu[0]) {
            continue;
        }
        let theirs =
            modbus_core::Request::try_from(&pdu[..]).unwrap_or_else(|e| panic!("seed {seed}: {e:?}"));
        let mut out = [0; 256];
        let n = theirs.encode(&mut out).unwrap();
        assert_eq!(out[..n], pdu[..], "seed {seed}: modbus-core re-encodes differently");
        let ours = Request::decode(&pdu).unwrap();
        let fields = match (ours, theirs) {
            (Request::ReadCoils(s), modbus_core::Request::ReadCoils(a, q))
            | (Request::ReadDiscreteInputs(s), modbus_core::Request::ReadDiscreteInputs(a, q))
            | (Request::ReadHoldingRegisters(s), modbus_core::Request::ReadHoldingRegisters(a, q))
            | (Request::ReadInputRegisters(s), modbus_core::Request::ReadInputRegisters(a, q)) => {
                (s.address(), s.count()) == (a, q)
            }
            (
                Request::WriteSingleRegister { address, value },
                modbus_core::Request::WriteSingleRegister(a, v),
            ) => (address, value) == (a, v),
            (Request::WriteSingleCoil { address, value }, modbus_core::Request::WriteSingleCoil(a, v)) => {
                (address, value) == (a, v)
            }
            (
                Request::WriteMultipleRegisters { address, values },
                modbus_core::Request::WriteMultipleRegisters(a, d),
            ) => address == a && values.iter().eq(d),
            (
                Request::WriteMultipleCoils { address, values },
                modbus_core::Request::WriteMultipleCoils(a, c),
            ) => address == a && values.iter().eq(c),
            (
                Request::ReadWriteMultipleRegisters { read, write_address, values },
                modbus_core::Request::ReadWriteMultipleRegisters(ra, rq, wa, d),
            ) => (read.address(), read.count(), write_address) == (ra, rq, wa) && values.iter().eq(d),
            other => panic!("seed {seed}: different functions {other:?}"),
        };
        assert!(fields, "seed {seed}: fields differ");
        checked += 1;
    }
    assert!(checked > 1000, "only {checked} compared");
}

#[test]
fn responses_match_modbus_core() {
    let mut memory = Memory::<0x1_0000, 0x1_0000, 0x1_0000, 0x1_0000>::new();
    let mut rng = Rng::new(7);
    for (i, v) in memory.holding_registers_mut().iter_mut().enumerate() {
        *v = rng.u16() ^ i as u16;
    }
    for c in memory.coils_mut().iter_mut() {
        *c = rng.bool();
    }
    let mut server = Server::tcp();
    let mut checked = 0;
    for seed in seeds(2000) {
        let pdu = request_pdu(&mut Rng::new(seed));
        if !shared(pdu[0]) {
            continue;
        }
        let mut frame = [0; MAX_ADU];
        let n = tcp::encode(1, 1.into(), &pdu, &mut frame).unwrap();
        let mut out = [0; MAX_ADU];
        let Served::Reply { len, .. } = server.receive(&frame[..n], &mut memory, &mut out) else { panic!() };
        let reply = &out[tcp::HEADER_LEN..len];
        if reply[0] & 0x80 != 0 {
            continue;
        }
        let theirs = modbus_core::Response::try_from(reply).unwrap_or_else(|e| panic!("seed {seed}: {e:?}"));
        let mut again = [0; 256];
        let m = theirs.encode(&mut again).unwrap();
        if reply[0] == 0x05 {
            // Known divergence (modbus-core 0.2.0): its WriteSingleCoil response keeps only
            // the address and re-encodes a 3-byte echo; the specification's echo is 5 bytes.
            assert_eq!((m, &again[..3]), (3, &reply[..3]), "seed {seed}");
            continue;
        }
        assert_eq!(again[..m], *reply, "seed {seed}");
        checked += 1;
    }
    assert!(checked > 500, "only {checked} compared");
}

#[test]
fn crc_matches_modbus_core() {
    for seed in seeds(500) {
        let mut rng = Rng::new(seed);
        let len = rng.range(0, 256) as usize;
        let bytes = rng.bytes(len);
        // modbus-core returns the CRC byte-swapped, ready for `to_be_bytes`.
        assert_eq!(modbus_kit::crc16(&bytes), modbus_core::rtu::crc16(&bytes).swap_bytes(), "seed {seed}");
    }
}
