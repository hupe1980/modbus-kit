# Changelog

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
