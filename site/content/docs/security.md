+++
title = "Security"
description = "What Modbus can and cannot protect, what modbus-kit guarantees on hostile input, and how to deploy it."
weight = 60
+++

## What Modbus cannot do

**Modbus has no authentication, no encryption and no integrity protection.** Whoever can
open a TCP connection to port 502, or drive the serial line, can read and write
everything a device exposes: setpoints, limits, coils that switch relays. A CRC detects
line noise; anyone can compute it, so it says nothing about who sent a frame. A recorded
write can be replayed.

No library can change that. Deploy accordingly:

- Keep Modbus on a segmented network, behind a VPN, or behind a gateway that filters.
- Bind servers and simulators to loopback unless they must be reachable.
- Restrict which units a server answers with `Server::units`.
- Treat every value a device returns as a claim, not a fact, if the network is shared.

Modbus/TCP Security (TLS on port 802) is not implemented. Because the core is sans-I/O,
you can drive `Client` or `Server` over a TLS stream of your choice.

## What modbus-kit guarantees

On any input, from any peer:

- **No panic, no unbounded loop, no allocation.** No `unsafe`; indexing, `unwrap` and
  `expect` are denied by lint; the firmware release build contains no panic symbol
  (checked in CI); every decoder and both state machines are fuzzed.
- **No mismatched answer.** On TCP a reply must match the transaction id and the unit; a
  late reply after a timeout is discarded as stale. On RTU it must match unit, function,
  length and CRC.
- **No partial execution.** A server executes a request only when the whole frame is
  valid; a byte inserted anywhere on a serial line is never executed as a different
  write (tested at every position).
- **Limits before the wire.** A request beyond the specification is an error before it
  is sent, and a server refuses one before your handler sees it.
- **Escaped text.** Device identification and register strings display with control
  characters escaped, so a device cannot inject terminal escape sequences into your logs.

The full threat model is in the repository's
[THREAT_MODEL.md](https://github.com/hupe1980/modbus-kit/blob/main/THREAT_MODEL.md).
Report vulnerabilities privately through
[GitHub security advisories](https://github.com/hupe1980/modbus-kit/security/advisories/new).
