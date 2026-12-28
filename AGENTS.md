# AGENTS.md — modbus-kit

Modbus TCP, RTU and RTU over TCP for Rust, client and server. A sans-I/O, `no_std`,
allocation-free core with **no dependencies**, plus a blocking client and server behind `std`.

`README.md` (which is also the crate documentation) describes the product and
`site/content/docs/` the guides; neither is restated here. This file is the standing
facts and traps an agent needs before touching code.

## Ground rules

- **Breaking changes are fine** until 1.0: hard cuts, no compatibility shims, a note in
  `CHANGELOG.md`.
- **Some working directories are gitignored** (design notes, specifications, local
  feedback files). A clean `git status` does not mean nothing happened. Nothing published
  (code, doc comments, `README.md`, `site/`, this file) may point into them.
- **Docs and comments state current truth only.** History goes in `CHANGELOG.md`.
- **rodbus is off limits.** Its licence forbids using it as a reference, oracle or test
  peer, and forbids sending its code to an AI service. Do not read it, depend on it or
  quote it. GPL crates are not read for code either.
- **The Modbus specifications are copyrighted.** Cite section numbers; do not copy text.

## Invariants the gate enforces

- **No dependencies.** `just deny` fails if `cargo tree` shows any normal dependency.
  Test peers live in the separate `oracles/` crate (`publish = false`).
- **No panic path.** `clippy::indexing_slicing`, `unwrap_used`, `expect_used` and `panic`
  are denied outside tests (`src/lib.rs`). Use `get`, `split_first`, `split_at_checked`,
  slice patterns and `pdu::copy` (not `copy_from_slice`, which panics on a length
  mismatch). `just panic-free` builds the release rlib for thumbv7em with
  `--cfg panic_check` and fails on any panic symbol; `src/panic_check.rs` holds the
  monomorphic entry points it scans. A new public decoding path belongs in there.
- **MSRV 1.85.** `<[T]>::as_chunks` and other newer APIs are not available.
- **Limits are refused, never clamped**, and every refusal names the function, the limit
  and the value (`tests/limits.rs`).

## Build and test

```bash
just ci          # test, lint, no-std, panic-free, deny, oracles: the gate
just test        # tests and README doctests, no_std lib tests, MSRV 1.85, examples
just oracles     # tokio-modbus, rmodbus, modbus-core as peers; tshark if installed
just interop     # eight peers in containers and evcc over TLS (Docker); not in `just ci`
just fuzz 60     # every fuzz target for 60 s (nightly, cargo-fuzz)
just site        # serve site/ with zola
just doctor      # which of the tools above are missing
```

Run `cargo fmt` after any scripted edit. Read a verdict from a log, not a pipe:
`just ci > ci.log 2>&1; echo EXIT:$?`.

## Where things are

| Path | What |
|---|---|
| `src/pdu/` | `Request`, `Response`, limits, values (`Bits`, `Words`), device identification |
| `src/tcp.rs`, `src/rtu.rs` | framing: MBAP; address + PDU + CRC, `Timing` |
| `src/client.rs` | sans-I/O client: send, receive, idle, matching |
| `src/server.rs` | sans-I/O server, `Handler`, `Memory` |
| `src/blocking/` | `TcpClient`, `RtuClient` over the shared `Session` (open, closed, reopen) and `Engine` (one exchange); `TcpServer`, `RtuServer` over one serving loop |
| `src/words.rs` | `WordOrder`, text from registers |
| `tests/regressions.rs` | failures reported against other crates, named after the public issue |
| `tests/sessions.rs` | what happens between requests: idle close, dead paths, slots, stopping |
| `oracles/` | tests against other implementations; `tests/interop.rs` lists every peer's known differences, which the interop page repeats |

## Traps

- **Site examples are doctests.** `src/lib.rs` includes every page under
  `site/content/docs/` and `site/includes/` as a doctest module, so a ```` ```rust ```` block
  there must compile. Wrap it in `{% <rust> %}…{% </rust> %}` (Zola 0.23 component in
  `site/templates/components.html`) to hide rustdoc's `# ` setup lines on the site;
  includes go through `{{ <rust_file path="…" /> }}`. The package ships these folders so
  `cargo test --doc` works from the tarball.

- **RTU frames are found by content**, not by timing: `Expect::pdu_len` gives the length
  from the function and byte count. A custom function's length is unknown, so its reply
  completes only on `idle()` (a silence of t3.5). Keep both paths when changing RTU.
- **TCP matching is strict:** transaction id *and* unit. Do not relax it for a device
  that echoes a different unit; that is how a late reply becomes the next answer.
- **A client closes the old stream before it opens the next** (single-connection devices,
  exclusive serial ports) and never resends a request. Silence reopens TCP only, never a
  serial port.
- **`UnitScope::call` consumes the scope** so its `Response` can borrow the client's
  buffer; internal callers use the private `reply`.
- **The server validates in the specification's order** (01, then 03, then 02) before the
  handler, `authorize` between validation and execution. Tests pin the order; a handler
  never sees an invalid request.
