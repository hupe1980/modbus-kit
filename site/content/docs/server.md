+++
title = "Devices and simulators"
description = "Write a Modbus server or simulator in Rust, on TCP or a serial port: the Memory store, the Handler trait, validation and authorization per request."
weight = 30

[extra]
seo_title = "Write a Modbus server or simulator in Rust"
+++

## A simulator in minutes

`Memory` is a complete device: coils, discrete inputs, holding and input registers in
fixed arrays, and optional device identification. `TcpServer` serves it, one thread per
connection; the device stays yours to change while it runs:

{% <rust> %}
```rust,no_run
use std::sync::{Arc, Mutex};
use modbus_kit::{TcpServer, server::Memory};

let device = Memory::<100, 100, 100, 100>::new()
    .with_device_identification("ACME", "PV-1", "1.0");
let device = Arc::new(Mutex::new(device));
device.lock().unwrap().holding_registers_mut()[..4].copy_from_slice(&[1, 2, 3, 4]);

let server = TcpServer::bind("127.0.0.1:5020")?;
std::thread::spawn(move || server.serve(&device));
# Ok::<(), std::io::Error>(())
```
{% </rust> %}

`TcpServer::bind("127.0.0.1:0")` picks a free port (`local_addr()` tells which): the
pattern for tests. `with_server(Server::tcp().units([1]))` restricts units, and
`with_server(Server::rtu_over_tcp(17)?)` simulates a serial device behind a transparent
gateway. At most 32 connections are served at once (`with_max_connections`; 1 behaves
like the many devices that accept a single client); one that sends nothing for 60 s
(`with_idle_timeout` to change) or does not read its replies is closed, so idle peers
cannot hold every slot. `serve` runs until the listener fails or another thread calls
`stop()` on the server's `stop_handle()`. `cargo run --example server` runs a
simulator whose input register 0 counts seconds.

## The server loop

The server never does I/O. Give it the bytes you have, it says what to do:

{{ <rust_file path="includes/snippet-server.md" /> }}

| `Served` | Do |
|---|---|
| `NeedMore` | read more bytes and call again |
| `Reply { consumed, len }` | write `out[..len]`, drop `consumed` bytes from your buffer |
| `NoReply { consumed, why }` | drop `consumed` bytes; `why` says if it was a broadcast, another unit, a bad CRC, a non-Modbus protocol id, a function code no request has (0, 128–255) or noise |
| `Broken { length }` | the TCP stream is out of step (an impossible MBAP length): close the connection |

One `Server` per connection (TCP) or per line (RTU). On a serial line, also call
`server.idle(...)` when the line has been silent for t3.5: it completes requests for
user-defined function codes, whose length nothing in the frame announces.

## A device on a serial line

`RtuServer` is the other end of `RtuClient`: it serves one port on the calling thread,
keeps 3.5 characters of silence before each reply, executes broadcasts without answering,
and stays quiet for other addresses.

{% <rust> %}
```rust,no_run
# fn open_port() -> std::fs::File { unimplemented!() }
use std::sync::{Arc, Mutex};
use modbus_kit::{RtuServer, server::{Memory, Server}};

let device = Arc::new(Mutex::new(Memory::<0, 0, 100, 0>::new()));
RtuServer::new(open_port(), 9600, Server::rtu(17)?).serve(&device)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

Open the port with a read timeout of 10–20 ms.

## Your own device: `Handler`

Implement only what your device has. Every method has a default that answers
`IllegalFunction` (01):

{% <rust> %}
```rust
use modbus_kit::pdu::Words;
use modbus_kit::server::Handler;
use modbus_kit::{Exception, Span, UnitId, WordOrder};

/// Power in input registers 0–1 (u32), a limit in holding register 10 (0–100 %).
struct Inverter {
    power_w: u32,
    limit_percent: u16,
}

impl Handler for Inverter {
    fn read_input_registers(&mut self, _: UnitId, span: Span, out: &mut [u16]) -> Result<(), Exception> {
        let power = WordOrder::Abcd.encode_u32(self.power_w);
        for (slot, address) in out.iter_mut().zip(span.address()..) {
            *slot = *power.get(usize::from(address)).ok_or(Exception::IllegalDataAddress)?;
        }
        Ok(())
    }

    fn read_holding_registers(&mut self, _: UnitId, span: Span, out: &mut [u16]) -> Result<(), Exception> {
        match (span.address(), out) {
            (10, [slot]) => *slot = self.limit_percent,
            _ => return Err(Exception::IllegalDataAddress),
        }
        Ok(())
    }

    fn write_registers(&mut self, _: UnitId, address: u16, values: Words<'_>) -> Result<(), Exception> {
        match (address, values.len(), values.get(0)) {
            (10, 1, Some(limit @ 0..=100)) => self.limit_percent = limit,
            (10, 1, _) => return Err(Exception::IllegalDataValue),
            _ => return Err(Exception::IllegalDataAddress),
        }
        Ok(())
    }
}
```
{% </rust> %}

What the server does before your code runs:

- **Validation in the specification's order**: an unknown function answers 01, a count or
  byte count out of range 03, a range past 65535 02. A handler only sees requests that
  are valid on the wire; `out` already has the requested length.
- **Single and multiple writes share one method.** Function 06 calls `write_registers`
  with one value, 05 calls `write_coils` with one bit.
- **Mask write (22) and read/write (23)** are composed from your read and write methods:
  a mask write reads the register, applies the masks and writes it. A read/write first
  reads the range asked for, to refuse an impossible one before anything is written, then
  writes, then reads again for the answer, which shows the new values as the
  specification requires. A read with a side effect (clear on read) therefore runs twice.
- **Device identification (43/14)** comes from `device_object(unit, id)`: return the
  value of an object or `None`. Streaming, "more follows", conformity level and the
  exceptions are handled for you.
- **Anything else** goes to `custom(unit, function, data, out)`.

Every method gets the unit, so one handler can be a gateway or several devices.

## Who may do what: `authorize`

`Handler::authorize(unit, request)` sees every valid request before anything runs. `Err`
is the exception to answer, and nothing is executed: a device whose configuration can be
locked, or one that never lets coils be switched remotely.

{% <rust> %}
```rust
use modbus_kit::server::Handler;
use modbus_kit::{Exception, Request, UnitId};

struct Meter { locked: bool }

impl Handler for Meter {
    fn authorize(&mut self, _: UnitId, request: &Request<'_>) -> Result<(), Exception> {
        if self.locked && !request.is_read_only() {
            return Err(Exception::IllegalFunction);
        }
        Ok(())
    }
}
```
{% </rust> %}

A rule that depends on *who* asks belongs to the connection: see
[Security](@/docs/security.md#who-may-do-what).

## RTU and unit filters

{% <rust> %}
```rust
# use modbus_kit::server::Server;
let mut server = Server::rtu(17)?;               // answers address 17, executes broadcasts silently
let mut server = Server::tcp().units([1, 2]);    // TCP: only units 1 and 2 answer
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

An RTU server never answers a broadcast, another address or a frame with a bad CRC. A
TCP server answers every unit unless `units` restricts it.

## Security

Modbus has no authentication: a server answers every client that reaches it. Bind to
loopback or a segmented network, or serve Modbus/TCP Security with
`TcpServer::serve_with` and a TLS stream (see [Security](@/docs/security.md)).
