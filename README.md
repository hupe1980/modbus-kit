# modbus-kit

**Modbus TCP (plain or TLS), RTU (RS-485) and RTU over TCP for Rust, client and server: a
sans-I/O, `no_std`, allocation-free core with no dependencies, and blocking clients and
servers on top.**

[![CI](https://github.com/hupe1980/modbus-kit/actions/workflows/ci.yml/badge.svg)](https://github.com/hupe1980/modbus-kit/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)
[![unsafe](https://img.shields.io/badge/unsafe-forbidden-success)](https://github.com/hupe1980/modbus-kit/blob/main/src/lib.rs)

**[Documentation](https://hupe1980.github.io/modbus-kit/) · [API reference](https://docs.rs/modbus-kit)**

> 🚧 **Experimental.** Checked byte for byte against every example of the Modbus
> specification, against [eight other implementations](https://hupe1980.github.io/modbus-kit/docs/interop/)
> as client and as server, and against Wireshark's dissector. The API may still change before 1.0.

```rust,no_run
use modbus_kit::TcpClient;

let mut meter = TcpClient::connect("192.168.1.50:502", 1)?;
let regs = meter.read_holding_registers(0, 2)?; // the manual's 40001 and 40002
meter.write_single_register(10, 50)?;
# Ok::<(), modbus_kit::Error>(())
```

Addresses are the 0-based addresses on the wire: a manual's `40001` is `0`. New to
Modbus? [Modbus in ten minutes](https://hupe1980.github.io/modbus-kit/docs/basics/) explains
tables, units, frames and exceptions; [Troubleshooting](https://hupe1980.github.io/modbus-kit/docs/troubleshooting/)
goes from symptom to fix.

Every limit of the specification is checked before anything is sent:

```rust
use modbus_kit::Request;

let err = Request::read_holding_registers(0, 126).unwrap_err();
assert_eq!(err.to_string(), "read holding registers (0x03): count 126 exceeds the maximum of 125");
```

## What it does

| | |
|---|---|
| **Framings** | Modbus TCP (MBAP), RTU on a serial line, RTU over TCP (serial gateways) |
| **Functions** | 01–06, 15, 16, 22 (mask write), 23 (read/write), 43/14 (device identification); any other code raw |
| **Client** (sans-I/O) | strict matching: on TCP the transaction id *and* the unit must match; a late reply after a timeout is reported as stale, never taken for the next answer |
| **RTU** (RS-485) | frames found by content (function, byte count, CRC), not by timing; noise, a leading `0x00` and contradicting headers skipped; broadcast writes await nothing; t3.5 and turnaround kept |
| **Server** (sans-I/O) | a `Handler` trait with defaults, a ready-made `Memory` store; checks in the specification's order (01 → 03 → 02) before your code runs; `authorize` decides per request; silent on broadcast, other units and bad CRC |
| **Blocking I/O** (`std`, no dependency) | `TcpClient` that reconnects before a request, never repeats one, over a socket or your TLS stream (Modbus/TCP Security); `RtuClient` over any `Read + Write` port; `.unit(n)`, `.broadcast()`, `with_trace`; timeouts that say what was discarded; `TcpServer` and `RtuServer` for devices and simulators, stoppable |
| **Values** | `WordOrder` (ABCD, CDAB, BADC, DCBA) for 32/64-bit integers and floats, text from registers with control characters escaped |
| **Firmware** | the core builds for Cortex-M and RISC-V without allocator (embassy or bare metal); its release build has no panic path, checked in CI |

## RTU

```rust,no_run
# fn open_port() -> std::fs::File { unimplemented!() }
use modbus_kit::RtuClient;

// Any `Read + Write` with a short read timeout, e.g. from the `serialport` crate.
let mut bus = RtuClient::new(open_port(), 9600);
let voltage = bus.unit(17).read_input_registers(0, 1)?;
bus.broadcast().write_single_coil(0, true)?; // every device, no reply
# Ok::<(), modbus_kit::Error>(())
```

For an adapter that may be unplugged, `RtuClient::open_with(open, baud)` opens the port again;
for one that hears its own transmission, add `.with_local_echo()`.

A serial gateway in transparent mode: `RtuClient::over_tcp("192.168.1.20:4001")?`. To
build a Modbus TCP to RTU gateway yourself, see `examples/gateway.rs`.

## A device or simulator

```rust,no_run
use std::sync::{Arc, Mutex};
use modbus_kit::{TcpServer, server::Memory};

let device = Arc::new(Mutex::new(Memory::<0, 0, 100, 0>::new()));
device.lock().unwrap().holding_registers_mut()[0] = 230; // change values while it serves
TcpServer::bind("127.0.0.1:5020")?.serve(&device)?;
# Ok::<(), std::io::Error>(())
```

On a serial port: `RtuServer::new(port, 9600, Server::rtu(17)?).serve(&device)?`.

Write your own device by implementing `Handler` (only the tables it has), or drive the
sans-I/O `Server` yourself, e.g. on a microcontroller:

```rust
use modbus_kit::server::{Memory, Served, Server};

let mut device = Memory::<0, 0, 100, 0>::new().with_device_identification("ACME", "PV-1", "1.0");
let mut server = Server::tcp();
let mut out = [0; modbus_kit::MAX_ADU];

let request = [0, 1, 0, 0, 0, 6, 1, 0x03, 0x00, 0x00, 0x00, 0x02]; // read 2 holding registers
if let Served::Reply { len, .. } = server.receive(&request, &mut device, &mut out) {
    assert_eq!(&out[..len], [0, 1, 0, 0, 0, 7, 1, 0x03, 0x04, 0, 0, 0, 0]);
}
```

`cargo run --example server` runs a simulator whose input register 0 counts seconds.

## Values wider than a register

```rust
use modbus_kit::{WordOrder, words};

assert_eq!(WordOrder::Abcd.f32(&[0x44BB, 0x8000]), Some(1500.0));
assert_eq!(WordOrder::Cdab.f32(&[0x8000, 0x44BB]), Some(1500.0)); // "word swap"
assert_eq!(words::text(&[0x5375, 0x6e53]), "SunS");
```

## Async and firmware

The core never does I/O, so it runs under any runtime or none. `examples/tokio.rs` is the
whole async adapter, forty lines, with a timeout and a late reply handled; on a
microcontroller the same `Client` and `Server` run over your UART driver with
`default-features = false`.

```rust
use modbus_kit::client::{Client, Received};
use modbus_kit::Request;

let mut client = Client::rtu();
let mut frame = [0; modbus_kit::MAX_ADU];
let n = client.send(17, &Request::read_coils(0, 8)?, &mut frame)?;
// write frame[..n] to the UART; feed what comes back:
let reply = [17, 0x01, 0x01, 0x05, 0x91, 0x8B];
if let Received::Reply { reply, .. } = client.receive(&reply) {
    let coils = reply.result()?.bits().unwrap();
    assert_eq!(coils.get(0), Some(true));
}
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Security

**Modbus has no authentication and no encryption.** Anyone who can reach a device's port
can read and write everything it exposes. Keep Modbus on a segmented network or behind a
VPN. For Modbus/TCP Security (mutual
TLS, port 802), `TcpClient::connect_with` and `TcpServer::serve_with` carry the rustls or
native-tls stream you build, and the server asks your rule (by certificate role, unit,
function) before each request.

What the crate guarantees: hostile bytes are errors, never panics (fuzzed); a late or
foreign TCP reply is never taken for the answer; device text is escaped before display. See
[SECURITY.md](https://github.com/hupe1980/modbus-kit/blob/main/SECURITY.md) and [THREAT_MODEL.md](https://github.com/hupe1980/modbus-kit/blob/main/THREAT_MODEL.md).

## Try it

```sh
cargo run --example server &    # a simulator on 127.0.0.1:5020
cargo run --example read        # read and write it (or: -- 192.168.1.50:502 1)
cargo run --example rtu         # RTU over TCP against a built-in device
cargo run --example gateway     # a Modbus TCP to RTU gateway
cargo run --example tokio       # the async recipe, with a timeout and a late reply
```

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/hupe1980/modbus-kit/blob/main/LICENSE-APACHE) or
[MIT license](https://github.com/hupe1980/modbus-kit/blob/main/LICENSE-MIT) at your option.

Not affiliated with the Modbus Organization. "Modbus" is a trademark of Schneider Electric.
