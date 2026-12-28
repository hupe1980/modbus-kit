+++
title = "Getting started"
description = "Add modbus-kit to a Rust project, read and write registers over Modbus TCP, and handle exceptions, timeouts and late replies."
weight = 10

[extra]
seo_title = "Read and write Modbus TCP registers in Rust"
+++

New to Modbus? [Modbus in ten minutes](@/docs/basics.md) covers the four tables, units
and exceptions. The one thing to know before the first read: **addresses are 0-based on
the wire**, so a manual's register `40001` is `read_holding_registers(0, …)`. If a read is
one off, that is why.

## Add the crate

```toml
[dependencies]
modbus-kit = "0.4"
# For a microcontroller (no std, no allocator):
# modbus-kit = { version = "0.4", default-features = false }
```

## Read and write over TCP

{{ <rust_file path="includes/snippet-tcp.md" /> }}

`connect` takes an address and the default unit. Most devices directly on the network
answer unit 1 or 255; a gateway passes the unit to the serial device with that address.
`.unit(n)` sends one call to another unit over the same connection.

Reads return `Registers` and `Coils`: fixed-size values that index and iterate like
slices (`regs[0]`, `&regs[..]`, `for r in &regs`).

## When something goes wrong

Every call returns `Result<_, modbus_kit::Error>`:

| Variant | Meaning | Retry? |
|---|---|---|
| `Exception(e)` | the device refused, e.g. `IllegalDataAddress` (02) for a register it does not have | only for busy and gateway exceptions |
| `Timeout { discarded }` | no answer within the timeout (1 s by default, `with_timeout` to change); `discarded` says why bytes that did arrive were not it | yes |
| `Invalid(e)` | the request breaks the specification; nothing was sent | no |
| `Protocol(e)` | the answer breaks the protocol | depends on the device |
| `Io(e)` | the connection failed | yes: the client reconnects first |

`error.is_retryable()` answers the last column; nothing is retried for you. Exceptions
compare by their code, so `error.exception() == Some(Exception::IllegalDataAddress)`
tells "no such register" (the end of a SunSpec model walk) from a failing device. Messages
say what happened in words, with the code in hex:

```text
read holding registers (0x03): count 126 exceeds the maximum of 125
device answered illegal data address (0x02)
```

A request that exceeds a limit of the specification never reaches the wire: 126
registers, 1969 coils, an address range past 65535 are all errors before sending.

## A late answer is never the next answer

When a device answers after the timeout, the late reply arrives while the client waits for
the next one. modbus-kit matches the transaction id **and** the unit, and discards a reply
that belongs to an earlier request. The next call gets its own answer or a timeout,
never someone else's values.

## One client, several threads

Many devices accept only one or two TCP connections, so share one client rather than
opening one per task. Clients are `Send`; a mutex makes each call one exchange:

{% <rust> %}
```rust,no_run
use std::sync::{Arc, Mutex};
use std::thread;
use modbus_kit::TcpClient;

let meter = Arc::new(Mutex::new(TcpClient::connect("192.168.1.50:502", 1)?));
let poller = Arc::clone(&meter);
thread::spawn(move || {
    let power = poller.lock().unwrap().read_input_registers(0, 2);
});
meter.lock().unwrap().write_single_register(10, 50)?;
# Ok::<(), modbus_kit::Error>(())
```
{% </rust> %}

## Anything else

`call` sends any `Request`, including functions modbus-kit has no method for:

{% <rust> %}
```rust,no_run
# let mut meter = modbus_kit::TcpClient::connect("127.0.0.1:502", 1)?;
use modbus_kit::{Request, Response};

let request = Request::custom(0x41, &[0x01, 0x02])?;
if let Response::Custom { data, .. } = meter.call(&request)? {
    println!("{data:02x?}");
}
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

Device identification (function 43/14) reads vendor, product code and revision:

{% <rust> %}
```rust,no_run
# let mut meter = modbus_kit::TcpClient::connect("127.0.0.1:502", 1)?;
use modbus_kit::pdu::ReadDeviceIdCode;

let info = meter.unit(1).read_device_identification(ReadDeviceIdCode::Basic)?;
println!("{info}"); // "ACME PV-1 1.0", control characters escaped
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

## Building a crate on top

A protocol crate (a SunSpec reader, a vendor driver) can accept every modbus-kit client
at once: `Link` names them in a bound, and `unit(…)` gives each the same `UnitScope`.

{% <rust> %}
```rust
use modbus_kit::blocking::{Error, Link, UnitScope};

pub trait Registers {
    fn holding(&mut self, address: u16, count: u16) -> Result<Vec<u16>, Error>;
}

// One impl for TcpClient (plain or TLS) and RtuClient alike.
impl<L: Link> Registers for UnitScope<'_, L> {
    fn holding(&mut self, address: u16, count: u16) -> Result<Vec<u16>, Error> {
        Ok(self.read_holding_registers(address, count)?.to_vec())
    }
}
```
{% </rust> %}

Devices on port 802 speak Modbus/TCP Security (TLS): see [Security](@/docs/security.md).
