+++
title = "Async and firmware"
description = "Run Modbus under tokio, embassy or bare metal with a sans-I/O core: the client loop, timeouts, and builds without std or an allocator."
weight = 50

[extra]
seo_title = "Modbus with tokio, embassy or no_std Rust"
+++

## Sans-I/O

`modbus_kit::client::Client` and `modbus_kit::server::Server` never read, write, sleep or
allocate. They turn a request into bytes and bytes into a reply; you move the bytes. That
is why the same code runs under tokio, embassy, a thread per connection or a main loop on
a microcontroller, and why modbus-kit has no dependencies.

## The client loop

{% <rust> %}
```rust
use modbus_kit::client::{Client, Received};
use modbus_kit::Request;

let mut client = Client::tcp();          // or Client::rtu(), Client::rtu_over_tcp()
let mut frame = [0; modbus_kit::MAX_ADU];
let n = client.send(1, &Request::read_holding_registers(0, 2)?, &mut frame)?;
# let buf = [0u8; 0];
// write frame[..n]; then, with every chunk you read appended to buf:
match client.receive(&buf) {
    Received::NeedMore => { /* read more */ }
    Received::Reply { reply, consumed } => { /* reply.result()?; drop consumed bytes */ }
    Received::Discarded { why, consumed } => { /* stale, unsolicited or noise: drop and go on */ }
    Received::Invalid { error, consumed } => { /* the answer broke the protocol */ }
    Received::Broken { length } => { /* TCP stream out of step: reconnect */ }
}
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

Your timeout is yours: when it fires, call `client.abandon()`. A reply that arrives later
is then `Discarded` as stale instead of being taken for the next answer. On RTU, call
`client.idle(&buf)` when the line has been silent for t3.5 (`rtu::Timing::for_baud`).

## tokio

`examples/tokio.rs` is the whole adapter, about forty lines, with a timeout and a peer
that answers late. Run it:

```sh
cargo run --example tokio
```

```text
first:  Err(Timeout)
  discarded: late reply to abandoned transaction 0
second: Ok([1])
```

## Firmware

```toml
modbus-kit = { version = "0.4", default-features = false }
```

Without `std` you get the whole core: requests and responses, TCP and RTU framing, the
client, the server and `Memory`, `WordOrder` and `crc16`. No allocator, no `unsafe`, no
dependencies. CI builds it for `thumbv7em-none-eabihf` and `riscv32imac-unknown-none-elf`
and scans the release build for panic symbols: there are none, so a malformed frame
cannot reset your device through a panic handler.

Memory: a request or reply frame is at most 260 bytes on TCP and 256 on RTU; a server
needs one receive buffer and one output buffer of `MAX_ADU` bytes.
