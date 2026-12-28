+++
title = "Comparison"
description = "modbus-kit next to tokio-modbus, rmodbus and modbus-core: I/O model, no_std, servers, TLS and dependencies, and how they were tested together."
weight = 70

[extra]
seo_title = "Rust Modbus crates compared: tokio-modbus alternatives"
+++

**In short:** use tokio-modbus for a ready-made async client on tokio; use modbus-kit for
blocking code, firmware, your own runtime, authorization per request, or no dependencies.
Versions as named, read in December 2026.

| | modbus-kit 0.4 | tokio-modbus 0.17 | rmodbus 0.13 | modbus-core 0.2 |
|---|---|---|---|---|
| I/O | sans-I/O core, blocking clients and server | async on tokio, sync wrapper | none (frames) | none (codec) |
| `no_std` without allocator | yes | no | yes | yes |
| Client | yes, with request/reply matching | yes | frame builder and parser | codec only |
| Server | `Handler` + `Memory`, TCP and serial | service trait, TCP and serial | context store | codec only |
| Modbus/TCP Security (TLS) | client and server over your stream, a rule per request and role, tested with mutual TLS | async client over your stream (`attach`) | not applicable (frames) | not applicable (codec) |
| Required dependencies | none | tokio, bytes, byteorder, crc, log, thiserror, async-trait | ieee754 (others optional) | byteorder |

The `modbus` crate (1.1) is a blocking client with two dependencies.

## What modbus-kit adds

- **Strict matching.** A reply must carry the transaction id and unit of the request; a
  late one is reported as stale. Failure modes reported against other crates are kept as
  regression tests (`tests/regressions.rs`, each named after its public issue).
- **Limits as errors with words.** Every limit of the specification is checked when a
  request is built, and the message names the function, the limit and the value.
- **RTU by content.** Replies on a serial line are found by unit, function, length and
  CRC, not by inter-character timing a PC cannot see.
- **No panic path**, proved on the firmware build in CI.

## Tested together

tokio-modbus runs as client and as server against modbus-kit, and every exchange
interoperates; encodings are compared with rmodbus and modbus-core byte for byte, and
Wireshark's `tshark` dissects every frame. Where another crate disagrees with the
specification, the tests follow the specification. For other languages, see
[Interoperability](@/docs/interop.md).
