# modbus-kit

Modbus for Rust: TCP, RTU and RTU over TCP as a sans-I/O, `no_std` library with no
dependencies. The caller owns the socket or serial port and the clock.

This first release holds one function, the CRC-16 that closes every RTU frame:

```rust
use modbus_kit::crc16;

let request = [0x01, 0x03, 0x00, 0x00, 0x00, 0x0A]; // unit 1, read 10 holding registers
assert_eq!(crc16(&request).to_le_bytes(), [0xC5, 0xCD]);
```

Framing, the common function codes for client and server, and the protocol's limits
checked both ways follow in 0.1.

Dual-licensed under MIT or Apache-2.0.
