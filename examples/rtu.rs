//! Modbus RTU: through a serial gateway (RTU over TCP), or against a built-in simulated
//! device when no address is given.
//!
//! ```sh
//! cargo run --example rtu                       # simulated device at address 17
//! cargo run --example rtu -- 192.168.1.20:4001 17
//! ```
//!
//! On a real serial port, open it with a crate such as `serialport` and a short read
//! timeout, then hand it over; nothing else changes:
//!
//! ```ignore
//! let port = serialport::new("/dev/ttyUSB0", 9600).timeout(Duration::from_millis(10)).open()?;
//! let mut bus = RtuClient::new(port, 9600);
//! ```

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use modbus_kit::server::{Memory, Served, Server};
use modbus_kit::{MAX_ADU, RtuClient};

/// A device at `address` speaking RTU over TCP on a free local port.
fn simulate(address: u8) -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?.to_string();
    thread::spawn(move || {
        let mut device = Memory::<16, 16, 16, 16>::new();
        device.input_registers_mut()[..2].copy_from_slice(&[230, 50]);
        let mut server = Server::rtu_over_tcp(address).expect("1–247");
        let (mut buf, mut have, mut out) = ([0; 2 * MAX_ADU], 0, [0; MAX_ADU]);
        let (mut stream, _) = listener.accept()?;
        loop {
            match server.receive(&buf[..have], &mut device, &mut out) {
                Served::NeedMore => match stream.read(&mut buf[have..])? {
                    0 => return Ok::<_, std::io::Error>(()),
                    n => have += n,
                },
                Served::Reply { consumed, len } => {
                    stream.write_all(&out[..len])?;
                    buf.copy_within(consumed..have, 0);
                    have -= consumed;
                }
                Served::NoReply { consumed, .. } => {
                    buf.copy_within(consumed..have, 0);
                    have -= consumed;
                }
                Served::Broken { .. } => return Ok(()),
            }
        }
    });
    Ok(addr)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let unit: u8 = args.get(1).and_then(|u| u.parse().ok()).unwrap_or(17);
    let addr = match args.first() {
        Some(addr) => addr.clone(),
        None => simulate(unit)?,
    };
    let mut bus = RtuClient::over_tcp(addr.as_str())?.with_timeout(Duration::from_millis(500));
    let regs = bus.unit(unit).read_input_registers(0, 2)?;
    println!("unit {unit}: voltage {} V, frequency {} Hz", regs[0], regs[1]);
    bus.broadcast().write_single_coil(0, true)?;
    println!("coil 0 switched on everywhere (broadcast, no reply)");
    Ok(())
}
