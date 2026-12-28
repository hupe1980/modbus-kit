# Security policy

modbus-kit decodes bytes from devices, gateways and networks before anything about them is
known. A panic, an unbounded loop, an out-of-bounds read, or a reply taken for the answer to
a different request, on any input, is a security bug.

Modbus itself has no authentication and no encryption, and a CRC or a matching reply
proves nothing about who sent a frame. Keep Modbus on a segmented network, behind a VPN,
or use Modbus/TCP Security: `TcpClient::connect_with` and `TcpServer::serve_with` carry
a TLS stream you build (rustls, native-tls), with mutual authentication and a rule per
request; see the
[security guide](https://hupe1980.github.io/modbus-kit/docs/security/). See [THREAT_MODEL.md](THREAT_MODEL.md) for what the crate
defends against and what it cannot.

## Reporting

Please report vulnerabilities privately through
[GitHub security advisories](https://github.com/hupe1980/modbus-kit/security/advisories/new)
rather than a public issue. Include the input bytes (hex) and the framing (TCP, RTU, RTU
over TCP) if you can.

## Supported versions

Until 1.0, only the latest release receives fixes.
