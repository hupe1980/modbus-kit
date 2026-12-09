# Changelog

## 0.3.1 (2026-12-09)

Docs, with tests for what they claim:

- Security guide: the TLS suites rustls can use against a Secure SunSpec device (ECDSA
  certificate, GCM; CCM needs OpenSSL) and `max_fragment_size` for 512-byte records,
  negotiated in `oracles/tests/tls.rs`.
- Exception 01 over Modbus/TCP Security can be a refusal for the client's role, reads
  included: troubleshooting, the exception table and `Exception::IllegalFunction`.

## 0.3.0 (2026-12-09)

Modbus/TCP Security (TLS, port 802) over a stream you build; still no dependency.

Breaking changes:

- `TcpClient` is `TcpClient<S = TcpStream>`; `from_stream` takes any `Read + Write`
  stream. Code that writes `TcpClient` without a parameter is unchanged.
- A client made with `from_stream` returns `ErrorKind::NotConnected` once its connection
  is lost, and from `reconnect`.
- `TcpClient` is `Send` but no longer `Sync`; share it through a `Mutex` as before.

Added:

- `TcpClient::connect_with(opener, unit)`: connects, and reconnects before the next
  request after a loss, through your function (a rustls or native-tls stream). A stream
  other than a `TcpStream` must time out its reads (~100 ms on the socket).
- `TcpClient::get_mut`; `get_ref` returns the stream, e.g. the TLS session.
- `TcpServer::serve_with(handler, wrap)`: serve over TLS with every limit of `serve`.
- `blocking::Link`: one `impl<L: Link> Trait for UnitScope<'_, L>` covers every client.
- Docs: Modbus/TCP Security, building a crate on top; a rustls example with mutual TLS
  and the role certificate in `oracles/tests/tls.rs`.

Fixes:

- `TcpServer` flushes after each reply, so a TLS stream sends it at once.
- `cargo deny` checks the whole workspace, test dependencies included.

## 0.2.0 (2026-12-05)

Breaking changes:

- `Error::Timeout` is now `Timeout { discarded: Option<Discard> }`: why bytes that did
  arrive were not the answer (a CRC mismatch or noise points at the baud rate, parity or
  wiring). Match `Error::Timeout { .. }`.
- An RTU reply whose byte count contradicts the request is noise at once (one byte
  dropped, the search goes on) instead of a wait for up to 255 bytes; a genuine reply right
  behind it is found. A device that answers a wrong count with a valid CRC now times out
  instead of returning `ProtocolError::ByteCount` (reported by ems as MK-2).
- `Exception::Acknowledge` is no longer retryable: the device is still carrying out the
  request, and sending a write again would run it twice.
- `words::text` ends at the first NUL.
- `FunctionCode(0x2B)` displays as "encapsulated interface".

Fixes:

- RTU over TCP, client and server: a frame split by a network pause longer than 20 ms is
  no longer dropped; only custom functions end on silence there.
- `TcpServer` counts requests without a reply (broadcasts, other units) as activity; a
  connection that only broadcasts is no longer closed as idle.
- Unused high bits of the last coil byte are sent as zero, whatever bits were given.
- Request display: "write 1 coil", not "write 1 coils".
- `Debug` of device text escapes `"`.

Added:

- `with_trace` on `TcpClient` and `RtuClient`: every byte sent and received.
- `examples/gateway.rs`: a Modbus TCP to RTU gateway.
- `Words` and `Bits` from `&Vec`; `&Registers` and `&Coils` iterate.
- Docs: RS-485 direction control, sharing one client between threads, timeouts by cause.

## 0.1.0 (2026-12-05)

The first complete release: Modbus TCP, RTU and RTU over TCP, client and server.

- **PDU**: typed `Request` and `Response` for 01–06, 15, 16, 22, 23 and 43/14, any other
  code as `Custom`. Every limit is checked, with a message that names the function, the
  limit and the value.
- **Framing**: `tcp` (MBAP) and `rtu` (address, PDU, CRC-16); `rtu::Timing` for t1.5, t3.5
  and turnaround at any baud rate.
- **Client** (sans-I/O): strict matching of transaction id and unit on TCP, late replies
  discarded; RTU frames found by content, noise skipped; broadcasts await nothing.
- **Server** (sans-I/O): a `Handler` trait with defaults and a ready-made `Memory`;
  validation in the specification's order before the handler; device identification with
  streaming; silent on broadcasts, other units, bad CRC and invalid function codes.
- **Blocking I/O** (`std`, no dependency): `TcpClient` and `RtuClient` (serial port or
  RTU over TCP) with timeouts and reconnect, never repeating a request; `.unit(n)`,
  `.broadcast()`; `TcpServer`, so a simulator is `TcpServer::bind(addr)?.serve(&device)`.
- **Values**: `WordOrder` (ABCD, CDAB, BADC, DCBA) for 32- and 64-bit integers and floats;
  `words::text` with escaped display.
- No dependencies, `no_std`, no allocation, no `unsafe`, no panic path in the release
  build. Checked against the specification's examples, tokio-modbus, rmodbus, modbus-core
  and Wireshark's dissector; fuzzed.

## 0.0.1 (2026-12-05)

- `crc16`: the Modbus RTU checksum (CRC-16/MODBUS).
