# Threat model

## What modbus-kit trusts

Nothing it decodes. Bytes come from a TCP connection anyone on the network can open, a
serial line any device on the bus can drive, or a gateway in between. A server built with
the crate trusts nothing a client sends; a client trusts nothing a device answers.

## What it defends against

| Threat | Defence |
|---|---|
| Malformed or crafted input crashes the process | No `unsafe`; indexing, `unwrap` and `expect` denied by lint; the `no_std` release build is scanned for panic symbols in CI (none); fuzz targets on requests, responses, both clients, both servers and word decoding |
| Input exhausts memory | No allocation in the core; frames are at most 260 (TCP) or 256 (RTU) bytes and live in fixed buffers; a PDU longer than 253 bytes is refused on decode |
| Input exhausts CPU | Every call to `receive` consumes input or asks for more; RTU resynchronisation drops one byte at a time; device-identification streaming stops on a repeated object id |
| An MBAP length field announces a frame that cannot exist | `Received::Broken` / `Served::Broken`: the stream is out of step and must be closed, never read as a frame |
| A late reply (after a timeout) is taken for the answer to the next request | On TCP the transaction id and the unit must both match; a reply up to 256 ids behind is reported as `Stale`, any other as `Unsolicited`, and both are discarded |
| On RTU, a reply from another unit, an echo or noise is taken for the answer | The reply's unit and function must match the request; a frame is accepted only with a correct CRC and the length its function and byte count imply; a leading `0x00` and other noise are skipped |
| Injected bytes form a reply header with a byte count the request cannot have, and the genuine reply behind it is swallowed while the client waits | The byte count must equal the count the request implies; any other is noise at its third byte, and the search continues |
| A network pause on RTU over TCP cuts a frame in two and both halves are dropped | Over TCP, silence ends only frames whose length nothing announces (custom functions); a known-length frame waits for its bytes |
| A byte inserted on a serial line makes the server execute a different write | A frame executes only with a correct CRC over exactly the bytes it covers; tested by inserting a byte at every position |
| A broadcast is answered, or a client waits for a reply to one | The RTU server executes a broadcast silently; the client refuses to broadcast a function that reads (23 included) and awaits nothing after a broadcast write; a server never answers function codes 0 or 128–255 |
| A request beyond the specification's limits is sent or served (126 registers, a byte count that overflows) | Requests are checked on construction and on encode; the server answers 01, 03, 02 in the specification's order before a handler sees the request |
| A handler is called with a range past `0xFFFF` or past its own storage | The server checks the range before the call; `Memory` answers 02 past its arrays |
| Device-supplied text (identification objects, register strings) carries terminal escape sequences into a log or console | `Display` of `Text` and `DeviceInfo` escapes everything but printable ASCII as `\xNN`; the raw bytes stay available |
| A stuck or babbling device holds a blocking client forever | Every call has a deadline (1 s by default), checked after every read; a serial line is drained of late bytes before the next request |
| The blocking TCP client keeps using a stream that is out of step | After an I/O or framing error it reconnects before the next request; the failed request is never repeated |
| A client without the right to do so writes, or reads what it may not | `serve_with` takes a rule that sees each request with its connection (the certificate's role) before anything runs; a refusal answers 01, a refused broadcast is dropped. The rule is a required argument, so serving everyone is written down, not forgotten. `Handler::authorize` does the same for rules that do not depend on the peer |
| The echo of an RS-485 adapter is taken for the reply to a write | With `with_local_echo` the frame sent is taken off the line first; without it, a read that times out names the echo |
| A connection that died silently (NAT, power loss) makes every request time out | After three timeouts without a byte the TCP client opens a new connection; the old one is closed first. A serial port is never reopened for silence |
| Many connections exhaust a `TcpServer`'s threads | At most 32 connections (`with_max_connections`) are served at once; a slot is given back however its thread ends, and a system out of threads refuses the connection, not the server; a further one is closed on accept. A connection that sends no request for 60 s (bytes that never form a request do not count; broadcasts do), or does not read its replies for 5 s, is closed. A full buffer without a frame is dropped |
| A trace writes device bytes into a log as text | The trace receives bytes, not text, and the documented use prints them as hex; it runs only when the application sets one |
| A handler that panics takes the simulator down | The panic ends that connection's thread only; the shared handler's lock is recovered for the others |

## What it does not defend against

- **Anyone who can reach a device.** Modbus has no authentication. Whoever can open a TCP
  connection to port 502, or drive the serial line, can read and write everything the
  device exposes. A server built with this crate answers every client that reaches it.
  Segment the network, use a VPN or a gateway that filters, and use `Server::units` to
  limit which unit ids answer. The gateway example forwards every request it receives to
  the serial bus.
- **Eavesdropping and tampering on the wire.** Modbus has no encryption and no integrity
  protection beyond a CRC. The CRC detects line noise; it does not say who sent a frame,
  and anyone can compute it. A man in the middle can read and change every value.
- **A device that lies.** A valid reply with wrong values is a valid reply.
- **Replay.** A recorded write can be sent again; Modbus has no counter or nonce.
- **A weak TLS configuration.** Modbus/TCP Security is your TLS stream
  (`TcpClient::connect_with`, `TcpServer::serve_with`): versions, cipher suites,
  certificate checks and the client's role are your TLS library's configuration. The
  tested rustls example (`oracles/tests/tls.rs`) verifies both sides and decides by role.
- **A wrong rule.** Which role may do what, and reading the role from the certificate, are
  the application's (`serve_with`'s last argument). `|_, _, _| true` serves every peer the
  TLS configuration accepts.
- **An RTU reply later than the drain.** RTU has no transaction id. A device that answers
  after the timeout *and* after the line was found quiet can still answer the next request
  if that one is identical in unit, function and length. Choose a timeout longer than the
  device's slowest answer.
- **An echoing adapter used without `with_local_echo`.** The echo of a single or mask
  write is byte for byte the expected reply; nothing on the wire tells them apart.
- **A stream that never times out.** A `TcpClient` over a stream other than a plain
  `TcpStream` keeps its deadline only if the stream's reads time out (set a read timeout
  on the socket beneath); otherwise a silent device blocks the calling thread.
