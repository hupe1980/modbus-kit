+++
title = "Compared"
description = "A tokio-modbus alternative? modbus-kit next to tokio-modbus, rmodbus, modbus-core and modbus: I/O model, no_std, dependencies, TLS, RTU over TCP, and how they were tested together."
weight = 70
+++

Other Rust Modbus crates are good at what they set out to do. This page says where
modbus-kit differs, as read in December 2026 for the versions named.

| | modbus-kit 0.3 | tokio-modbus 0.17 | rmodbus 0.13 | modbus-core 0.2 |
|---|---|---|---|---|
| I/O | sans-I/O core, blocking clients and server | async on tokio, sync wrapper | none (frames) | none (codec) |
| `no_std` without allocator | yes | no | yes | yes |
| Client | yes, with request/reply matching | yes | frame builder and parser | codec only |
| Server | `Handler` + `Memory` | service trait | context store | codec only |
| Modbus/TCP Security (TLS) | client and server over your stream, tested with mutual TLS and a role certificate | async client over your stream (`attach`) | not applicable (frames) | not applicable (codec) |
| Required dependencies | none | tokio, bytes, byteorder, crc, log, thiserror, async-trait | ieee754 (others optional) | byteorder |

tokio-modbus is community-maintained since November 2026, after a pause for lack of
funding ([issue 380](https://github.com/slowtec/tokio-modbus/issues/380)). The `modbus`
crate (1.1) is a blocking client with two dependencies.

What modbus-kit adds on top:

- **Strict matching.** A reply must carry the transaction id and unit of the request; a
  late one is reported as stale. Failure modes reported against other crates are kept as
  regression tests (`tests/regressions.rs`, each named after its public issue).
- **Limits as errors with words.** Every limit of the specification is checked when a
  request is built, and the message names the function, the limit and the value.
- **RTU by content.** Replies on a serial line are found by unit, function, length and
  CRC, not by inter-character timing a PC cannot see.
- **No panic path**, proved on the firmware build in CI.

## Tested together

modbus-kit is tested against the others, not only described next to them: the oracle
suite in `oracles/` runs tokio-modbus's client against modbus-kit's server and the
reverse, and compares encodings with rmodbus and modbus-core, byte for byte. Every frame
is also dissected by Wireshark's `tshark`. With tokio-modbus 0.17 every exchange
interoperates. Where the others disagree with the specification, the tests pin what the
specification says.
