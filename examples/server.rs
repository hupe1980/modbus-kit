//! A Modbus TCP simulator on 127.0.0.1:5020: 100 coils and 100 registers of each kind, and
//! an input register that counts seconds.
//!
//! Modbus has no authentication: every client that reaches this port can read and write
//! everything. Bind to loopback, or put it behind a firewall or a VPN.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use modbus_kit::TcpServer;
use modbus_kit::server::Memory;

fn main() -> std::io::Result<()> {
    let device = Memory::<100, 100, 100, 100>::new().with_device_identification(
        "modbus-kit",
        "simulator",
        env!("CARGO_PKG_VERSION"),
    );
    let device = Arc::new(Mutex::new(device));
    device.lock().unwrap().holding_registers_mut()[..4].copy_from_slice(&[1, 2, 3, 4]);

    let ticker = Arc::clone(&device);
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(1));
            let mut device = ticker.lock().unwrap();
            device.input_registers_mut()[0] = device.input_registers()[0].wrapping_add(1);
        }
    });

    let server = TcpServer::bind("127.0.0.1:5020")?;
    println!("simulating on {}", server.local_addr()?);
    server.serve(&device)
}
