//! A Modbus TCP to RTU gateway: TCP clients reach the devices on a serial line, each
//! request forwarded unchanged to the unit it names.
//!
//! ```sh
//! cargo run --example gateway                                  # self-contained demo
//! cargo run --example gateway -- 127.0.0.1:5020 192.168.1.20:4001
//! ```
//!
//! The second form listens on the first address and forwards to a serial gateway in
//! transparent mode (RTU over TCP). On a real serial port, build the bus with
//! `RtuClient::new(port, baud)` instead; nothing else changes. Modbus has no
//! authentication: bind the listener to loopback or a protected network.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use modbus_kit::server::{Memory, Served, Server};
use modbus_kit::tcp::{self, Frame};
use modbus_kit::{Error, Exception, MAX_ADU, MAX_PDU, Request, RtuClient, TcpClient, UnitId};

/// Answer one request PDU for `unit` from the serial bus; returns the response PDU length.
fn forward<P: Read + Write>(bus: &mut RtuClient<P>, unit: UnitId, pdu: &[u8], out: &mut [u8]) -> usize {
    let exception = match Request::decode(pdu) {
        Err(exception) => exception,
        Ok(request) => match bus.unit(unit).call(&request) {
            Ok(response) => return response.encode(out).unwrap_or(0),
            Err(Error::Exception(e)) => e,
            Err(Error::Timeout { .. }) => Exception::GatewayTargetDeviceFailedToRespond,
            Err(_) => Exception::GatewayPathUnavailable,
        },
    };
    out[0] = pdu.first().copied().unwrap_or(0) | 0x80;
    out[1] = exception.code();
    2
}

/// Serve one TCP client at a time: the serial line carries one request at a time anyway.
fn gateway<P: Read + Write>(listener: &TcpListener, mut bus: RtuClient<P>) -> std::io::Result<()> {
    for stream in listener.incoming() {
        let mut stream = stream?;
        let (mut buf, mut have) = ([0; 2 * MAX_ADU], 0);
        loop {
            match tcp::decode(&buf[..have]) {
                Frame::NeedMore => match stream.read(&mut buf[have..])? {
                    0 => break,
                    n => have += n,
                },
                Frame::Frame { header, pdu, consumed } => {
                    let mut reply = [0; MAX_PDU];
                    let len = forward(&mut bus, header.unit, pdu, &mut reply);
                    let mut out = [0; MAX_ADU];
                    if let Ok(n) = tcp::encode(header.transaction, header.unit, &reply[..len], &mut out) {
                        stream.write_all(&out[..n])?;
                    }
                    buf.copy_within(consumed..have, 0);
                    have -= consumed;
                }
                Frame::Broken { .. } => break,
            }
        }
    }
    Ok(())
}

/// A device at serial address 17 speaking RTU over TCP on a free local port.
fn simulate_device() -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?.to_string();
    thread::spawn(move || {
        let mut device = Memory::<0, 0, 16, 0>::new();
        device.holding_registers_mut()[..2].copy_from_slice(&[230, 50]);
        let mut server = Server::rtu_over_tcp(17).expect("1–247");
        let (mut buf, mut have, mut out) = ([0; 2 * MAX_ADU], 0, [0; MAX_ADU]);
        let (mut stream, _) = listener.accept()?;
        loop {
            let consumed = match server.receive(&buf[..have], &mut device, &mut out) {
                Served::NeedMore => match stream.read(&mut buf[have..])? {
                    0 => return Ok::<_, std::io::Error>(()),
                    n => {
                        have += n;
                        continue;
                    }
                },
                Served::Reply { consumed, len } => {
                    stream.write_all(&out[..len])?;
                    consumed
                }
                Served::NoReply { consumed, .. } => consumed,
                Served::Broken { .. } => return Ok(()),
            };
            buf.copy_within(consumed..have, 0);
            have -= consumed;
        }
    });
    Ok(addr)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [listen, downstream] = args.as_slice() {
        let bus = RtuClient::over_tcp(downstream.as_str())?;
        println!("forwarding {listen} to {downstream}");
        return Ok(gateway(&TcpListener::bind(listen.as_str())?, bus)?);
    }

    let bus = RtuClient::over_tcp(simulate_device()?.as_str())?.with_timeout(Duration::from_millis(300));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    thread::spawn(move || gateway(&listener, bus));

    let mut client = TcpClient::connect(addr, 17)?;
    let regs = client.read_holding_registers(0, 2)?;
    println!("through the gateway, unit 17: {} V, {} Hz", regs[0], regs[1]);
    let err = client.unit(18).read_holding_registers(0, 1).unwrap_err();
    println!("unit 18, not on the line: {err}");
    Ok(())
}
