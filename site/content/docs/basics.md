+++
title = "Modbus in ten minutes"
description = "The Modbus protocol explained: four data tables, 0-based addresses (40001 is 0), units, TCP and RTU frames, function codes with limits, exception codes."
weight = 5

[extra]
seo_title = "Modbus explained: registers, function codes, exceptions"
+++

Modbus is a request/response protocol from 1979 that most industrial and energy devices
still speak: PLCs, inverters, batteries, heat pumps, energy meters, drives. One side, the
**client** (formerly "master"), asks; the other, the **server** ("slave"), answers. A
server never speaks unasked.

## Four tables

Every device exposes up to four tables. Each has its own address space, 0 to 65535:

| Table | Element | Access | Read with | Write with |
|---|---|---|---|---|
| Coils | 1 bit | read/write | 01 | 05 (one), 15 (many) |
| Discrete inputs | 1 bit | read-only | 02 | |
| Holding registers | 16-bit word | read/write | 03 | 06 (one), 16 (many), 22 (mask), 23 (read and write) |
| Input registers | 16-bit word | read-only | 04 | |

What the registers mean is the device's business: its manual (the "register map") says,
for example, that input registers 10 and 11 hold the AC power in watts as one signed
32-bit value. A value wider than 16 bits spans several registers, in an order the device
chooses: see [Register values](@/docs/values.md).

## Addresses: 0-based on the wire

Manuals often number from 1 and prefix the table: `40001` is the first holding register,
`30001` the first input register, `00001` the first coil. On the wire that is address 0.
modbus-kit always uses the wire address, so `40001` in a manual is
`read_holding_registers(0, …)`. If every value you read looks shifted by one register,
this is why. Some manuals already give wire addresses (often in hex): read their
introduction.

## Units

Each request names a **unit**, one byte:

- **On a serial line** it is the device's address: 1–247. 0 is broadcast (every device
  executes a write, none answers); 248–255 are reserved.
- **On TCP** a device directly on the network usually ignores it or wants 1 or 255; a
  **gateway** uses it to pick the serial device behind it. The manual says which.

## The PDU and the frames around it

The **PDU** is the same on every transport: a function code (1 byte) and data, at most 253
bytes. A transport wraps it into an **ADU**:

| Framing | ADU | Integrity |
|---|---|---|
| Modbus TCP (port 502) | 7-byte MBAP header: transaction id, protocol id 0, length, unit; then the PDU | TCP's |
| RTU (RS-485, RS-232) | unit address, PDU, CRC-16 (low byte first); frames separated by 3.5 characters of silence | CRC-16 |
| RTU over TCP | the RTU frame unchanged, sent over a TCP connection (transparent gateways) | CRC-16 |

The **transaction id** lets a TCP client tell replies apart; on RTU there is none, so a
client knows which reply is which only by order, unit, function and timing.

## Function codes and their limits

| Code | Function | Limits |
|---|---|---|
| 01 / 02 | read coils / discrete inputs | 1–2000 bits |
| 03 / 04 | read holding / input registers | 1–125 registers |
| 05 | write single coil | value on (`0xFF00`) or off (`0x0000`) |
| 06 | write single register | any 16-bit value |
| 15 | write multiple coils | 1–1968 bits |
| 16 | write multiple registers | 1–123 registers |
| 22 | mask write register | (current AND and) OR (or AND NOT and) |
| 23 | read/write multiple registers | read 1–125, write 1–121; writes first |
| 43 / 14 | read device identification | vendor, product code, revision and more, as text |

The address plus the count may not run past 65535. modbus-kit checks every limit when a
request is built and again when a server receives one. Other function codes (diagnostics,
file records, vendor-specific ones) travel as raw bytes with `Request::custom`.

## Exceptions

A server that cannot carry out a request answers with the function code plus `0x80` and
an exception code:

| Code | Name | Usually means |
|---|---|---|
| 01 | illegal function | the device does not support this function, or (over TLS) your role may not |
| 02 | illegal data address | the address, or address + count, is not in its map |
| 03 | illegal data value | a count or value is out of range |
| 04 | server device failure | the device failed while handling the request |
| 05 | acknowledge | accepted, still working: do not send it again |
| 06 | server device busy | busy: ask again later |
| 0A | gateway path unavailable | the gateway has no route to that unit |
| 0B | gateway target device failed to respond | the device behind the gateway did not answer |

In modbus-kit an exception is `Error::Exception(e)`, and `error.is_retryable()` is true
for 06, 0A and 0B, not for 05: the device is still carrying the request out. The
specifications are free from the [Modbus Organization](https://modbus.org/modbus-specifications).
