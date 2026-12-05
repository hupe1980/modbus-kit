```rust,no_run
use modbus_kit::TcpClient;

let mut meter = TcpClient::connect("192.168.1.50:502", 1)?;
let regs = meter.read_holding_registers(0, 2)?; // the manual's 40001 and 40002
meter.write_single_register(10, 50)?;
let other = meter.unit(3).read_input_registers(0, 2)?; // unit 3, same link
# Ok::<(), modbus_kit::Error>(())
```
