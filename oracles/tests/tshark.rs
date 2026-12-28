//! Wireshark as an independent oracle: frames from our client and server are written to a
//! pcap (raw IPv4/TCP, port 502 for Modbus TCP, 5020 decoded as RTU over TCP) and dissected
//! by tshark; its fields must agree with ours and nothing may be malformed. Skipped when
//! tshark is not installed.
#![forbid(unsafe_code)]

#[path = "../../tests/support/mod.rs"]
mod support;

use std::process::Command;

use modbus_kit::client::{Client, Received};
use modbus_kit::server::{Memory, Served, Server};
use modbus_kit::{MAX_ADU, Request, Response};
use support::{Rng, request_pdu, seeds};

fn tshark() -> bool {
    Command::new("tshark").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn ip_tcp(src_port: u16, dst_port: u16, payload: &[u8]) -> Vec<u8> {
    let total = (40 + payload.len()) as u16;
    let mut p = vec![0x45, 0];
    p.extend(total.to_be_bytes());
    p.extend([0, 0, 0, 0, 64, 6, 0, 0, 127, 0, 0, 1, 127, 0, 0, 2]);
    p.extend(src_port.to_be_bytes());
    p.extend(dst_port.to_be_bytes());
    p.extend([0, 0, 0, 1, 0, 0, 0, 1, 0x50, 0x18, 0xFF, 0xFF, 0, 0, 0, 0]);
    p.extend(payload);
    p
}

fn pcap(packets: &[Vec<u8>]) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend(0xA1B2_C3D4u32.to_le_bytes());
    f.extend(2u16.to_le_bytes());
    f.extend(4u16.to_le_bytes());
    for v in [0u32, 0, 65_535, 101] {
        f.extend(v.to_le_bytes());
    }
    for (i, p) in packets.iter().enumerate() {
        for v in [i as u32, 0, p.len() as u32, p.len() as u32] {
            f.extend(v.to_le_bytes());
        }
        f.extend(p);
    }
    f
}

/// What we expect tshark to report for one frame.
struct Expect {
    function: u8,
    reference: Option<u16>,
    count: Option<u16>,
    registers: Option<Vec<u16>>,
}

fn expect_request(request: &Request<'_>) -> Expect {
    let span = match *request {
        Request::ReadCoils(s)
        | Request::ReadDiscreteInputs(s)
        | Request::ReadHoldingRegisters(s)
        | Request::ReadInputRegisters(s) => Some(s),
        _ => None,
    };
    Expect {
        function: request.function().0,
        reference: span.map(|s| s.address()),
        count: span.map(|s| s.count()),
        registers: None,
    }
}

fn expect_response(pdu: &[u8], request: &Request<'_>) -> Expect {
    let registers = match Response::decode(pdu, request) {
        Ok(Ok(Response::ReadHoldingRegisters(w) | Response::ReadInputRegisters(w))) => {
            Some(w.iter().collect())
        }
        _ => None,
    };
    Expect { function: pdu[0] & 0x7F, reference: None, count: None, registers }
}

fn run(serial: bool, n: u64) {
    let mut memory = Memory::<0x1_0000, 0x1_0000, 0x1_0000, 0x1_0000>::new();
    let mut rng = Rng::new(3);
    for v in memory.holding_registers_mut() {
        *v = rng.u16();
    }
    for v in memory.input_registers_mut() {
        *v = rng.u16();
    }
    let port = if serial { 5020 } else { 502 };
    let (mut packets, mut expected) = (Vec::new(), Vec::new());
    for (i, seed) in seeds(n).enumerate() {
        let pdu = request_pdu(&mut Rng::new(seed));
        if !matches!(pdu[0], 0x01..=0x06 | 0x0F | 0x10 | 0x16 | 0x17) {
            continue;
        }
        let request = Request::decode(&pdu).unwrap();
        let mut client = if serial { Client::rtu() } else { Client::tcp().with_first_transaction(i as u16) };
        let mut server = if serial { Server::rtu(1).unwrap() } else { Server::tcp() };
        let mut frame = [0; MAX_ADU];
        let len = client.send(1, &request, &mut frame).unwrap();
        let mut out = [0; MAX_ADU];
        let Served::Reply { len: reply_len, .. } = server.receive(&frame[..len], &mut memory, &mut out)
        else {
            panic!()
        };
        let Received::Reply { .. } = client.receive(&out[..reply_len]) else { panic!() };
        let client_port = 30_000 + i as u16;
        packets.push(ip_tcp(client_port, port, &frame[..len]));
        packets.push(ip_tcp(port, client_port, &out[..reply_len]));
        let reply_pdu = if serial { &out[1..reply_len - 2] } else { &out[7..reply_len] };
        expected.push(expect_request(&request));
        expected.push(expect_response(reply_pdu, &request));
    }
    let path = std::env::temp_dir().join(format!("modbus-kit-oracle-{}-{serial}.pcap", std::process::id()));
    std::fs::write(&path, pcap(&packets)).unwrap();
    let mut cmd = Command::new("tshark");
    cmd.arg("-r").arg(&path).args(["-o", "tcp.desegment_tcp_streams:FALSE"]);
    if serial {
        cmd.args(["-d", "tcp.port==5020,mbrtu", "-o", "mbrtu.crc_verification:TRUE"]);
    }
    cmd.args(["-T", "fields", "-E", "occurrence=a", "-E", "aggregator=,"]);
    for field in [
        "modbus.func_code",
        "modbus.reference_num",
        "modbus.word_cnt",
        "modbus.bit_cnt",
        "modbus.regval_uint16",
    ] {
        cmd.args(["-e", field]);
    }
    cmd.args(["-e", "_ws.malformed", "-e", "_ws.expert.severity"]);
    let output = cmd.output().unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), expected.len());
    for (k, (line, want)) in lines.iter().zip(&expected).enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        let num = |s: &str| s.split(',').next().and_then(|v| v.parse::<u16>().ok());
        assert_eq!(num(f[0]), Some(u16::from(want.function)), "frame {k}: {line}");
        if let Some(r) = want.reference {
            assert_eq!(num(f[1]), Some(r), "frame {k} reference: {line}");
        }
        if let Some(c) = want.count {
            assert_eq!(num(f[2]).or(num(f[3])), Some(c), "frame {k} count: {line}");
        }
        if let Some(regs) = &want.registers {
            let theirs: Vec<u16> =
                f[4].split(',').filter(|s| !s.is_empty()).map(|s| s.parse().unwrap()).collect();
            assert_eq!(&theirs, regs, "frame {k} registers");
        }
        assert!(f[5].is_empty(), "frame {k} malformed: {line}");
        // Severity 8388608 = error (6291456 = warning, e.g. "response in frame" notes are chat).
        assert!(!f[6].split(',').any(|s| s == "8388608"), "frame {k} expert error: {line}");
    }
}

#[test]
fn tshark_agrees_on_modbus_tcp() {
    if !tshark() {
        eprintln!("tshark not installed; skipped");
        return;
    }
    run(false, 600);
}

#[test]
fn tshark_agrees_on_rtu_over_tcp() {
    if !tshark() {
        eprintln!("tshark not installed; skipped");
        return;
    }
    run(true, 600);
}
