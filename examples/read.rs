//! Read and write a device over Modbus TCP.
//!
//! ```sh
//! cargo run --example server &          # a simulator on 127.0.0.1:5020
//! cargo run --example read              # or: cargo run --example read -- 192.168.1.50:502 1
//! ```

use modbus_kit::TcpClient;

fn main() -> Result<(), modbus_kit::Error> {
    let mut args = std::env::args().skip(1);
    let addr = args.next().unwrap_or_else(|| "127.0.0.1:5020".into());
    let unit: u8 = args.next().and_then(|u| u.parse().ok()).unwrap_or(1);

    let mut device = TcpClient::connect(addr.as_str(), unit)?;
    let regs = device.read_holding_registers(0, 4)?;
    println!("holding 0..4: {:?}", &regs[..]);
    device.write_single_register(0, regs[0].wrapping_add(1))?;
    println!("holding 0 is now {}", device.read_holding_registers(0, 1)?[0]);
    Ok(())
}
