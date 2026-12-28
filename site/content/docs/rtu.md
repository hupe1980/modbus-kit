+++
title = "Serial lines (RTU)"
description = "Modbus RTU in Rust over RS-485, USB adapters and serial gateways: ports, timing, broadcast, local echo, DE/RE direction and tracing."
weight = 20

[extra]
seo_title = "Modbus RTU in Rust over RS-485 and serial gateways"
+++

## Open a port

`RtuClient` works over anything that is `Read + Write`. A serial port from the
[`serialport`](https://crates.io/crates/serialport) crate is the usual choice; give it a
short read timeout (10–50 ms) so the client can watch the line's silence:

{% <rust> %}
```rust,no_run
# mod serialport {
#     use std::time::Duration;
#     pub struct Builder;
#     pub fn new(_: &str, _: u32) -> Builder { Builder }
#     impl Builder {
#         pub fn timeout(self, _: Duration) -> Self { self }
#         pub fn open(self) -> std::io::Result<std::fs::File> { std::fs::File::open("/dev/null") }
#     }
# }
use std::time::Duration;
use modbus_kit::RtuClient;

let port = serialport::new("/dev/ttyUSB0", 9600).timeout(Duration::from_millis(20)).open()?;
let mut bus = RtuClient::new(port, 9600);

let voltage = bus.unit(17).read_input_registers(0, 1)?;
bus.unit(18).write_single_register(4, 230)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

A USB adapter can be unplugged. `RtuClient::open_with(|| open_port(), 9600)` opens the port
itself and, after an I/O error, closes it and opens it again before the next request. A
silent device never causes that.

There is no default unit on a serial line: every call names the device with `.unit(n)`.
Addresses 1–247 are devices; 248–255 are reserved and `unit(0)` waits for an answer no
device gives, so both are refused before sending. Address 0 is the broadcast: use
`broadcast()`.

## Broadcast

{% <rust> %}
```rust,no_run
# let mut bus = modbus_kit::RtuClient::new(std::fs::File::open("/dev/null")?, 9600);
bus.broadcast().write_single_coil(0, true)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

Every device executes a broadcast and none answers, so `broadcast()` offers only the
writes that read nothing back (05, 06, 15, 16, 22; not 23) and returns once the frame is
sent. The next request waits for the turnaround delay
(100 ms by default, `with_turnaround` to change) so slow devices finish first.

## Timing

`RtuClient::new` takes the baud rate to compute the specification's timing: t1.5 and t3.5
(the silence between frames, fixed at 750 µs and 1.75 ms above 19200 baud). Before each
request it keeps t3.5 of silence. Before the first request, and after a timeout or a
broken reply, it first reads the line until it is quiet and throws those bytes away, so a
straggler from a failed exchange does not end up in the next one.

A PC does not see t1.5 reliably: USB adapters deliver bytes in batches. modbus-kit
therefore does **not** split frames by timing. It finds the reply by its content: the
expected unit and function, the length that the function and byte count imply, and the
CRC. A leading `0x00` some adapters produce, a cut frame, noise, or a byte count that
contradicts the request are skipped one byte at a time until a frame with a correct CRC
appears, so a genuine reply right behind garbage is still found. Only replies to
user-defined function codes, whose length nothing in the frame announces, end on a
silence of t3.5; replies to the standard functions this crate does not type (07, 08, 11,
12, 17, 20, 21, 24) are found by content too.

## Serial gateways

Gateways come in two kinds:

- **Modbus TCP gateways** translate: you speak Modbus TCP to them and they speak RTU to
  the line. Use `TcpClient` and set the unit to the serial device's address.
- **Transparent gateways** (also "RTU over TCP" or "raw TCP server") pass bytes through.
  Use `RtuClient::over_tcp("192.168.1.20:4001")`. Like `TcpClient`, it reconnects
  before the next request after the connection failed, was closed by the gateway or went
  dead, and never repeats a request.

If a gateway answers nothing, it is usually the other kind.

To build one, `examples/gateway.rs` forwards Modbus TCP requests to an RTU line in about
sixty lines, answering exception 0B when a device stays silent.

## RS-485 direction (DE/RE)

Most USB adapters switch the transceiver's direction by themselves, and so does Linux's
RS-485 mode for UARTs that support it. When a GPIO drives DE/RE instead, wrap the port:
drive it before writing, release it once the frame has left the wire.

{% <rust> %}
```rust
use std::io::{Read, Result, Write};

/// A port whose transceiver is enabled by `drive(true)` and released by `drive(false)`.
struct Rs485<P, F: FnMut(bool)> {
    port: P,
    drive: F,
}

impl<P: Read, F: FnMut(bool)> Read for Rs485<P, F> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.port.read(buf)
    }
}

impl<P: Write, F: FnMut(bool)> Write for Rs485<P, F> {
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        (self.drive)(true);
        self.port.write(buf)
    }
    fn flush(&mut self) -> Result<()> {
        // The flush must wait until the last bit is sent (tcdrain on Linux).
        let result = self.port.flush();
        (self.drive)(false);
        result
    }
}
# let _ = Rs485 { port: std::io::sink(), drive: |_| {} };
```
{% </rust> %}

`RtuClient` flushes after every frame, so the line is released before the reply comes.

## Adapters that echo

Some RS-485 adapters hear their own transmission, so every request comes back before the
answer. The specification's answer to a single write (05, 06) or a mask write (22) *is* the
request repeated: with such an adapter **a write to a device that is not there looks
successful**. Reads show it: they time out with "the adapter echoes requests". Then add
`with_local_echo()`:

{% <rust> %}
```rust,no_run
# let port = std::fs::File::open("/dev/null")?;
let mut bus = modbus_kit::RtuClient::new(port, 9600).with_local_echo();
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

It takes the echo of each request off the line and accepts only what follows. On an
adapter that does not echo, every request then times out, so a wrong setting shows at once.

## See the bytes

`with_trace` shows every frame sent and every byte received, noise included; a timeout
also names why received bytes were discarded (see
[Troubleshooting](@/docs/troubleshooting.md#every-request-times-out)).

{% <rust> %}
```rust,no_run
# let port = std::fs::File::open("/dev/null")?;
use modbus_kit::{RtuClient, hex};

let mut bus = RtuClient::new(port, 9600).with_trace(|dir, bytes| eprintln!("{dir} {}", hex(bytes)));
// tx 11 03 00 6b 00 03 76 87
// rx 11 03 06 02 2b 00 00 00 64 c8 ba
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

## Line settings

Modbus RTU uses 8 data bits and even parity by default (8E1); devices often run 8N2 or
8N1 instead. Mismatched settings look like silence or CRC errors. Set them on the port;
modbus-kit only needs the baud rate.
