+++
title = "Supported features"
description = "Framings, function codes, client, server and value types modbus-kit supports, what it was tested against, and what it leaves to other crates."
weight = 80

[extra]
seo_title = "Supported Modbus functions and transports"
+++

modbus-kit is **experimental**: the API may change before 1.0.

## Protocol

| | |
|---|---|
| Framings | Modbus TCP, RTU, RTU over TCP |
| Typed functions | 01 read coils, 02 read discrete inputs, 03 read holding registers, 04 read input registers, 05 write single coil, 06 write single register, 15 write multiple coils, 16 write multiple registers, 22 mask write register, 23 read/write multiple registers, 43/14 read device identification |
| Other codes | sent and served raw (`Request::custom`, `Handler::custom`); on RTU the reply to a user-defined code ends on a silence of t3.5 |
| Client | sans-I/O state machine; blocking `TcpClient` and `RtuClient` |
| Server | sans-I/O state machine, `Handler`, `Memory`, authorization per request; blocking `TcpServer` and `RtuServer` |
| Values | `WordOrder` for 32- and 64-bit integers and floats, text |

## Tested against

- Every example in the Modbus application protocol specification, byte for byte.
- Eight other implementations as client and as server, and evcc over TLS: see
  [Interoperability](@/docs/interop.md).
- rmodbus 0.13 and modbus-core 0.2, encodings compared byte for byte.
- Wireshark's dissector (`tshark`), field by field.
- Fuzzing of every decoder and both state machines.

All of it is software: no real hardware is part of the tests.

## Outside the crate

| | Instead |
|---|---|
| Modbus ASCII | not supported |
| TLS, certificates and roles | your TLS stream and your rule: [Security](@/docs/security.md) |
| Diagnostics (07, 08, 11, 12, 17), file records (20, 21), FIFO (24) | raw, with `Request::custom` |
| An async client | a forty-line adapter: [Async and firmware](@/docs/async-and-embedded.md) |
