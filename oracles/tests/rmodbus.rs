//! Comparison with rmodbus (MIT/Apache-2.0): its client's requests against ours, byte for
//! byte, and its server's replies against our server's for the same store.
#![forbid(unsafe_code)]

#[path = "../../tests/support/mod.rs"]
mod support;

use modbus_kit::client::Client;
use modbus_kit::server::{Memory, Served, Server};
use modbus_kit::{MAX_ADU, Request, tcp};
use rmodbus::ModbusProto;
use rmodbus::client::ModbusRequest;
use rmodbus::server::ModbusFrame;
use rmodbus::server::storage::ModbusStorageSmall;
use support::{Rng, request_pdu, seeds};

fn ours(transaction: u16, request: &Request<'_>) -> Vec<u8> {
    let mut out = [0; MAX_ADU];
    let n = Client::tcp().with_first_transaction(transaction).send(1, request, &mut out).unwrap();
    out[..n].to_vec()
}

#[test]
fn client_requests_match_rmodbus() {
    for seed in seeds(500) {
        let mut rng = Rng::new(seed);
        let tr = rng.u16();
        let mut theirs = ModbusRequest::new_tcp_udp(1, tr);
        let mut wire = Vec::new();
        let address = rng.range(0, 60_000) as u16;
        let (request, values16, values_bool);
        match rng.range(0, 7) {
            0 => {
                let n = rng.range(1, 2000) as u16;
                theirs.generate_get_coils(address, n, &mut wire).unwrap();
                request = Request::read_coils(address, n).unwrap();
            }
            1 => {
                let n = rng.range(1, 2000) as u16;
                theirs.generate_get_discretes(address, n, &mut wire).unwrap();
                request = Request::read_discrete_inputs(address, n).unwrap();
            }
            2 => {
                let n = rng.range(1, 125) as u16;
                theirs.generate_get_holdings(address, n, &mut wire).unwrap();
                request = Request::read_holding_registers(address, n).unwrap();
            }
            3 => {
                let n = rng.range(1, 125) as u16;
                theirs.generate_get_inputs(address, n, &mut wire).unwrap();
                request = Request::read_input_registers(address, n).unwrap();
            }
            4 => {
                let on = rng.bool();
                theirs.generate_set_coil(address, u8::from(on), &mut wire).unwrap();
                request = Request::write_single_coil(address, on);
            }
            5 => {
                values16 = (0..rng.range(1, 123)).map(|_| rng.u16()).collect::<Vec<_>>();
                theirs.generate_set_holdings_bulk(address, &values16, &mut wire).unwrap();
                request = Request::write_multiple_registers(address, values16.as_slice()).unwrap();
            }
            _ => {
                values_bool = (0..rng.range(1, 1968)).map(|_| rng.bool()).collect::<Vec<_>>();
                let as_u8: Vec<u8> = values_bool.iter().map(|&b| u8::from(b)).collect();
                theirs.generate_set_coils_bulk(address, &as_u8, &mut wire).unwrap();
                request = Request::write_multiple_coils(address, values_bool.as_slice()).unwrap();
            }
        }
        assert_eq!(ours(tr, &request), wire, "seed {seed}: {request}");
    }
}

/// Answer one TCP frame with rmodbus.
fn rmodbus_answer(frame: &[u8], ctx: &mut ModbusStorageSmall) -> Option<Vec<u8>> {
    let mut response = Vec::new();
    let mut f = ModbusFrame::new(1, frame, ModbusProto::TcpUdp, &mut response);
    f.parse().ok()?;
    if f.processing_required {
        let result = if f.readonly { f.process_read(ctx) } else { f.process_write(ctx) };
        result.ok()?;
    }
    if !f.response_required {
        return None;
    }
    f.finalize_response().ok()?;
    Some(response)
}

#[test]
fn server_replies_match_rmodbus() {
    let mut ctx = ModbusStorageSmall::default();
    let mut memory = Memory::<1000, 1000, 1000, 1000>::new();
    let mut rng = Rng::new(99);
    for i in 0..1000 {
        let (h, n, c, d) = (rng.u16(), rng.u16(), rng.bool(), rng.bool());
        (ctx.holdings[i], ctx.inputs[i], ctx.coils[i], ctx.discretes[i]) = (h, n, c, d);
        memory.holding_registers_mut()[i] = h;
        memory.input_registers_mut()[i] = n;
        memory.coils_mut()[i] = c;
        memory.discrete_inputs_mut()[i] = d;
    }
    let mut server = Server::tcp();
    let mut compared = 0;
    for seed in seeds(3000) {
        let mut rng = Rng::new(seed);
        let mut pdu = request_pdu(&mut rng);
        if !matches!(pdu[0], 0x01..=0x06 | 0x0F | 0x10) {
            continue;
        }
        // Mostly inside the 1000-entry store, sometimes past it.
        let address = rng.range(0, 1100) as u16;
        pdu[1..3].copy_from_slice(&address.to_be_bytes());
        if Request::decode(&pdu).is_err() {
            continue;
        }
        let mut frame = [0; MAX_ADU];
        let n = tcp::encode(rng.u16(), 1.into(), &pdu, &mut frame).unwrap();
        if n - 6 > 250 {
            continue; // rmodbus refuses MBAP lengths 251–254; see the divergence test below
        }
        let theirs = rmodbus_answer(&frame[..n], &mut ctx);
        let mut out = [0; MAX_ADU];
        let Served::Reply { len, .. } = server.receive(&frame[..n], &mut memory, &mut out) else { panic!() };
        assert_eq!(theirs.as_deref(), Some(&out[..len]), "seed {seed}: request {pdu:02x?}");
        compared += 1;
    }
    assert!(compared > 1000, "only {compared}");
}

/// Known divergences: rmodbus's client builds requests the specification forbids; this
/// crate refuses them before anything is sent.
#[test]
fn rmodbus_builds_what_the_specification_forbids() {
    let mut theirs = ModbusRequest::new_tcp_udp(1, 0);
    let mut wire = Vec::new();
    assert!(theirs.generate_set_holdings_bulk(0, &[0u16; 125], &mut wire).is_ok(), "125 > 123 registers");
    assert!(Request::write_multiple_registers(0, &[0u16; 125]).is_err());
    let coils = vec![1u8; 1969];
    assert!(theirs.generate_set_coils_bulk(0, &coils, &mut wire).is_ok(), "1969 > 1968 coils");
    assert!(Request::write_multiple_coils(0, &[true; 1969]).is_err());
    let many = vec![1u8; 2100];
    let panicked = std::panic::catch_unwind(move || {
        let mut wire = Vec::new();
        let _ = ModbusRequest::new_tcp_udp(1, 0).generate_set_coils_bulk(0, &many, &mut wire);
    })
    .is_err();
    assert!(panicked, "2100 coils overrun rmodbus's 256-byte buffer (it accepts up to 4000)");
}

/// Known divergence: rmodbus's server drops frames whose MBAP length is 251–254, so a
/// maximal write (123 registers, length 253) gets no reply; this crate answers it.
#[test]
fn rmodbus_drops_a_maximal_write() {
    let values = [7u16; 123];
    let request = Request::write_multiple_registers(0, &values[..]).unwrap();
    let frame = ours(1, &request);
    assert_eq!(u16::from_be_bytes([frame[4], frame[5]]), 253);
    let mut ctx = ModbusStorageSmall::default();
    assert_eq!(rmodbus_answer(&frame, &mut ctx), None);
    let mut memory = Memory::<0, 0, 200, 0>::new();
    let mut out = [0; MAX_ADU];
    assert!(matches!(Server::tcp().receive(&frame, &mut memory, &mut out), Served::Reply { len: 12, .. }));
}
