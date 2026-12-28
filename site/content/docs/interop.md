+++
title = "Interoperability"
description = "modbus-kit tested as client and server against libmodbus, pymodbus, digitalpetri, NModbus, tokio-modbus, j2mod, jsmodbus, modbus-esp8266 and evcc."
weight = 72

[extra]
seo_title = "Modbus interoperability test results"
+++

modbus-kit interoperates with eight independent implementations in seven languages, as
client and as server. CI runs each in its own container. Differences are listed with the
clause of the Modbus application protocol (AP) they concern; a new or vanished one fails
the test.

## Results

| Peer | Version | Language | modbus-kit as client | modbus-kit as server |
|---|---|---|---|---|
| `libmodbus` | 3.2.0 | C | passes | passes |
| `pymodbus` | 3.17.0 | Python | passes | passes |
| `digitalpetri` | 2.2.0 | Java | passes | passes |
| `nmodbus` | 3.0.83 | C# | passes | passes |
| `tokiomodbus` | 0.17.0 | Rust | passes | passes |
| `j2mod` (also RTU over TCP) | 3.4.0 | Java | passes, 1 difference | passes |
| `jsmodbus` (also RTU over TCP) | 5.0.0 | JavaScript | passes, 2 differences | passes, 1 difference |
| `modbusesp` (also RTU over TCP) | 4.1.1 | C++ | passes, 1 difference | passes |

"Passes" covers functions 01–06, 15, 16, 22, 23 and 43/14 at their largest sizes (2000
bits, 125 registers read, 1968 coils and 123 registers written), values read back, the last
address (65535), exception 02 past the map, exception 01 for an unknown function and, with
modbus-kit as client over TCP, 0B for a unit that is not there. Not
tested, because the peer lacks it: 43/14 in the servers of libmodbus, digitalpetri,
NModbus, j2mod and modbus-esp8266 and the clients of libmodbus, digitalpetri and
modbus-esp8266; 22 in NModbus; 22 and 23 in jsmodbus; an arbitrary function in the clients
of j2mod and jsmodbus.

## The differences, all on the peer's side

| Peer | What happens | Clause |
|---|---|---|
| j2mod server, TCP | closes the connection on an unknown function instead of answering 01 | AP 7 |
| jsmodbus server | never answers a function it does not know; modbus-kit times out | AP 7 |
| jsmodbus server, RTU over TCP | does not answer a write of 123 registers (120 work) | AP 6.12 |
| jsmodbus client, TCP | writes 123 registers with the data of 120; modbus-kit answers 03 | AP 6.12 |
| modbus-esp8266 server | answers 02 for address 65535 | AP 4.4 |

## evcc over Modbus/TCP Security

evcc's Modbus client (`tls: true`, commit `4d313e3414c3`) against a modbus-kit device:

| Case | Result |
|---|---|
| certificate verified, port 802 | writes and reads |
| certificate verified, another port | writes and reads |
| device certificate from an unknown CA | evcc refuses; with `insecure: true` it connects |
| device that requires a client certificate | refused in the handshake, nothing written |

evcc has no setting for a client certificate, so it cannot use a device that requires
mutual TLS, as Modbus/TCP Security does. A device that admits it admits everyone who
reaches the port: TLS then proves the device, not the client. evcc's default port is 502;
name 802 in the address.

## Run it

With Docker: `just interop`. The peers are the reference images of
[modbus-interop](https://github.com/otfabric/modbus-interop), pulled by digest; the suite
is [oracles/tests/interop.rs](https://github.com/hupe1980/modbus-kit/blob/main/oracles/tests/interop.rs).
