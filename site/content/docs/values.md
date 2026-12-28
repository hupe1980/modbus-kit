+++
title = "Register values"
description = "Decode 32- and 64-bit integers and floats from Modbus registers in any word order (ABCD, CDAB, BADC, DCBA), apply scale factors, read text."
weight = 40

[extra]
seo_title = "Modbus floats and word order (ABCD, CDAB) in Rust"
+++

## Word order

A register holds 16 bits. A 32-bit value spans two registers, a 64-bit value four, and
the order is the device's choice. `WordOrder` names all four in use, after the bytes
`A B C D` of the big-endian value:

| `WordOrder` | Registers for `0x12345678` | Also called |
|---|---|---|
| `Abcd` (default) | `0x1234 0x5678` | big-endian, "high word first" |
| `Cdab` | `0x5678 0x1234` | word swap, "low word first" |
| `Badc` | `0x3412 0x7856` | byte swap |
| `Dcba` | `0x7856 0x3412` | little-endian |

{% <rust> %}
```rust,no_run
# let mut meter = modbus_kit::TcpClient::connect("127.0.0.1:502", 1)?;
use modbus_kit::WordOrder;

let regs = meter.read_holding_registers(40_000, 2)?;
let power = WordOrder::Cdab.f32(&regs);         // Option<f32>: None for fewer than 2
let energy = WordOrder::Abcd.u64(&meter.read_input_registers(30_513, 4)?);
let regs = WordOrder::Abcd.encode_i32(-1500);   // [u16; 2] to write
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

The functions use the first registers of the slice and return `None` when there are too
few, never a value from half of one. When a manual says nothing, try `Abcd` first: the
Modbus specification itself is big-endian.

## Scale factors

Many devices send integers with a scale: `2305` with scale `-1` is 230.5 V. Keep the
integer and apply the scale where you display or store it, so nothing is lost to
floating point. SunSpec devices send the scale factor in its own register (`*_SF`, an
`i16`).

## Text

{% <rust> %}
```rust,no_run
# let mut meter = modbus_kit::TcpClient::connect("127.0.0.1:502", 1)?;
use modbus_kit::words;

let name = meter.read_holding_registers(40_004, 16)?;
let text = words::text(&name);   // two characters per register, trailing NULs trimmed
println!("{text}");              // control characters escaped as \xNN
assert_eq!(words::text(&[0x5375, 0x6e53]), "SunS");
# Ok::<(), Box<dyn std::error::Error>>(())
```
{% </rust> %}

Device text is untrusted: `Display` escapes everything but printable ASCII, so a string
with terminal escape sequences cannot rewrite your console or log. The raw bytes stay
available through `bytes()` and `copy_to`.

## Coils

`read_coils` returns `Coils`, which indexes like `&[bool]`. To write, pass a slice:
`write_multiple_coils(0, &[true, false, true])`.
