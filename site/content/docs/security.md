+++
title = "Security"
description = "Modbus has no authentication. How to deploy it safely, and how to use Modbus/TCP Security (mutual TLS, port 802, roles) from Rust with rustls or native-tls."
weight = 60

[extra]
seo_title = "Modbus/TCP Security (TLS, port 802) in Rust"
+++

## What Modbus cannot do

**Modbus has no authentication, no encryption and no integrity protection.** Whoever can
open a TCP connection to port 502, or drive the serial line, can read and write
everything a device exposes: setpoints, limits, coils that switch relays. A CRC detects
line noise; anyone can compute it, so it says nothing about who sent a frame. A recorded
write can be replayed.

No library can change that. Deploy accordingly:

- Keep Modbus on a segmented network, behind a VPN, or behind a gateway that filters;
  where devices offer it, use Modbus/TCP Security (below).
- Bind servers and simulators to loopback unless they must be reachable.
- Restrict which units a server answers with `Server::units`.
- Treat every value a device returns as a claim, not a fact, if the network is shared.

## Modbus/TCP Security (TLS, port 802)

Modbus/TCP Security ("mbaps", which Secure SunSpec Modbus builds on) carries unchanged
Modbus TCP inside mutual TLS 1.2 or newer, with the client's role in its certificate
(OID `1.3.6.1.4.1.50316.802.1`, a UTF8String). Build the stream with rustls or
native-tls; modbus-kit adds no dependency.

{% <rust> %}
```rust,no_run
# fn tls(tcp: std::net::TcpStream) -> std::io::Result<std::net::TcpStream> { Ok(tcp) }
use std::{net::TcpStream, time::Duration};
use modbus_kit::TcpClient;

let mut inverter = TcpClient::connect_with(|| {
    let tcp = TcpStream::connect("192.168.1.60:802")?;
    tcp.set_read_timeout(Some(Duration::from_millis(100)))?;
    tls(tcp) // rustls::StreamOwned::new(ClientConnection::new(config, name)?, tcp)
}, 1)?;
let power = inverter.read_holding_registers(40_083, 2)?;
# Ok::<(), modbus_kit::Error>(())
```
{% </rust> %}

- **Set a read timeout on the socket** (about 100 ms): the client counts a timed-out
  read as silence and keeps its own deadline, so a silent device ends in
  `Error::Timeout`.
- **The client reconnects through your function** before the next request after a
  loss; a request is never sent twice. `from_stream` takes a stream once and does not
  reconnect.
- **`get_ref()` is the TLS session**, e.g. for the device's certificate; `None` after a
  loss, until the next request.

A device or simulator serves TLS with `TcpServer::serve_with`. Every limit of `serve`
applies, and the idle timeout closes a peer that never finishes its handshake.

### Who may do what

{% <rust> %}
```rust,no_run
# fn tls(tcp: std::net::TcpStream) -> std::io::Result<std::net::TcpStream> { Ok(tcp) }
# fn role(_: &std::net::TcpStream) -> Option<String> { None }
use std::sync::{Arc, Mutex};
use modbus_kit::{TcpServer, server::Memory};

let device = Arc::new(Mutex::new(Memory::<0, 0, 100, 0>::new()));
// e.g. Ok(rustls::StreamOwned::new(ServerConnection::new(config)?, tcp))
TcpServer::bind("0.0.0.0:802")?.serve_with(&device, |tcp| tls(tcp), |tls, unit, request| {
    match role(tls).as_deref() {
        Some("Operator") => true,
        Some("ReadOnly") => request.is_read_only(),
        _ => false, // no role, or an unknown one
    }
})?;
# Ok::<(), std::io::Error>(())
```
{% </rust> %}

The two halves of the specification's rule go in two places:

- **Who may connect** is the TLS configuration: rustls' `WebPkiClientVerifier` refuses a
  client without a certificate of your CA during the handshake.
- **Who may do what** is the third argument of `serve_with`. It sees every request, with
  its connection, before anything runs; `false` answers exception 01. Read the role from
  the certificate in the session at each request, as here: a resumed TLS session sends no
  certificate, but the session still has it. Which role may do what is your
  configuration, never a default of this crate; a peer that may do everything takes
  `|_, _, _| true`.

**Secure SunSpec devices** use an ECDSA certificate and offer TLS 1.2
`ECDHE_ECDSA_WITH_AES_128_GCM_SHA256` or `…_AES_128_CCM_8` (TLS 1.3: `AES_128_GCM_SHA256`,
`AES_128_CCM_SHA256`). rustls speaks the GCM suites; for CCM use OpenSSL (native-tls).
rustls does not negotiate the maximum fragment length a constrained device may ask for;
`config.max_fragment_size = Some(512)` keeps the records it sends at 512 bytes.

**Exception 01 can be a refusal**: a device that authorizes by role answers 01 to a
request the role may not make, reads included, and says nothing more.

The complete rustls example, with a CA, both certificates and a refused peer, runs as a
test: [oracles/tests/tls.rs](https://github.com/hupe1980/modbus-kit/blob/main/oracles/tests/tls.rs).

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
