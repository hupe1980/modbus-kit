+++
title = "Troubleshooting"
description = "Modbus timeouts, exception 02, values shifted by one, garbage floats, CRC errors, refused connections: what each symptom means and how to fix it."
weight = 75

[extra]
seo_title = "Modbus troubleshooting: timeouts, exception 02, CRC"
+++

Most Modbus problems are configuration, not code. Work from the symptom.

## Every request times out

`Error::Timeout`: the request went out and nothing valid came back. Its message says
whether anything arrived: `discarded: None` is a silent line; a `CRC mismatch` or `noise`
means bytes came but not a valid frame, which points at the serial settings or wiring
below, not at the device.

{% <rust> %}
```rust
# use modbus_kit::{Error, client::Discard};
# fn check(err: Error) {
match err {
    Error::Timeout { discarded: None } => println!("silence: unit, address or power"),
    Error::Timeout { discarded: Some(Discard::Crc | Discard::Noise) } => {
        println!("garbled: baud rate, parity or wiring")
    }
    other => println!("{other}"),
}
# }
```
{% </rust> %}

- **Wrong unit.** On TCP, try 1, 255 and 0 (a device that answers under another unit is
  reported at once, see below); behind a gateway the unit must be the serial
  device's address. On RTU every device ignores requests for other addresses.
- **Modbus is off.** Many inverters and meters ship with Modbus TCP disabled, or allow it
  only from configured IP addresses.
- **Wrong gateway kind.** A Modbus TCP gateway needs `TcpClient`; a transparent ("raw",
  "RTU over TCP") gateway needs `RtuClient::over_tcp`. The wrong one is silence.
- **Serial settings.** Baud rate, parity and stop bits must match the device (8E1 is the
  default, 8N1 and 8N2 are common). A mismatch looks like silence or noise.
- **RS-485 wiring.** A and B swapped (vendors disagree on the labels: try swapping),
  no 120 Ω termination at both ends of a long line, or no common ground.
- **An RS-485 adapter that echoes.** "The adapter echoes requests": use
  [`with_local_echo`](@/docs/rtu.md#adapters-that-echo).
- **Cut short.** "The reply was cut short": a frame began and never ended, which points at
  wiring, a gateway that splits frames, or too short a timeout.
- **Too short a timeout.** The default is 1 s. Gateways and slow devices may need
  `with_timeout(Duration::from_secs(3))`.

## "The reply names unit 255, not unit 1"

`Error::Protocol` with this message: the device answered, but under another unit than
the one asked, so the answer is not used. Ask with the unit it answers to:
`TcpClient::connect(addr, 255)` (0 and 1 are the other common choices).

## Exception 02, illegal data address

The device has no such register, or the range runs past its map.

- **Off by one or by 40001.** A manual's `40001` is wire address 0. See
  [Modbus in ten minutes](@/docs/basics.md#addresses-0-based-on-the-wire).
- **Wrong table.** Read-only values are often input registers (04), not holding
  registers (03).
- **A gap in the map.** Many devices refuse a read that spans an unmapped register. Read
  the blocks separately.

## Exception 01, illegal function

The device does not support that function: often 23 (read/write), 22 (mask write) or 15
and 16 on devices that only accept single writes (05, 06). Over Modbus/TCP Security (TLS)
it can also mean your certificate's role may not do this, reads included: check the role
before asking for a broader one.

## Values look wrong

- **Shifted by one register**: the 0-based address, as above.
- **Huge or tiny floats, negative counters**: the word order. Try
  `WordOrder::Cdab` instead of `Abcd`; see [Register values](@/docs/values.md).
- **Ten or a hundred times too large**: a scale factor. The manual gives it, or a
  separate register does (SunSpec `*_SF`).
- **`0x8000`, `0xFFFF` or `0x7FFF`**: many devices use these for "not available".

## Intermittent errors on a serial line

`Error::Protocol` or timeouts that come and go: noise on the line. Check termination and
biasing, keep the cable away from power wiring, lower the baud rate, and make sure only one
client drives the bus. modbus-kit skips noise and checks every CRC, so a bad frame is never
taken for data; it only shows up as a retry-worthy error.

## Connection refused, reset or closed

Many devices accept only one or two TCP connections at a time: close the vendor's own
tool, or poll through one shared client. `TcpClient` closes the old connection before it
opens a new one, and does so before the next request when the last one failed, when the
device closed the connection while it was idle, or after three requests in a row without a
single byte back (a NAT or firewall that forgot the connection). It never repeats a
request.

**Retry reads, think about writes.** `error.is_retryable()` says that asking again may
succeed. A write that timed out may still have been carried out: repeat it only if doing it
twice is harmless (setting a value, not adding to one), or read back first.

## A late reply in the log

With the sans-I/O `Client`, `Received::Discarded { why: Discard::Stale { .. }, .. }` means
an answer arrived after you gave up on its request. That is the device being slow, not an
error: modbus-kit drops it so the next request gets its own answer. Lengthen the timeout
if it happens often.

## Polling is slow

Each call is one request and one reply. Read neighbouring registers in one call (up to
125) instead of one by one; on RTU the line speed sets the pace (9600 baud is roughly
1 ms per byte). `TcpClient` already disables Nagle's algorithm.
