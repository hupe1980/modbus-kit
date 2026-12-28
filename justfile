# CI sets this for every job. A local gate that does not deny warnings cannot
# reproduce a CI failure.
export RUSTFLAGS := "-D warnings"

default: ci

# Everything CI gates on, runnable locally (fuzz and site aside).
ci: test lint no-std panic-free deny oracles

# Check the tools the recipes need.
doctor:
    #!/usr/bin/env bash
    set -uo pipefail
    for tool in cargo rustup just zola tshark cargo-deny cargo-fuzz; do
        if command -v "$tool" >/dev/null; then echo "ok       $tool"; else echo "missing  $tool"; fi
    done
    rustup toolchain list | grep -q 1.85 && echo "ok       rust 1.85 (MSRV)" || echo "missing  rustup toolchain install 1.85"
    for t in thumbv7em-none-eabihf riscv32imac-unknown-none-elf; do
        rustup target list --installed | grep -q "$t" && echo "ok       $t" || echo "missing  rustup target add $t"
    done

test:
    cargo test --locked -p modbus-kit
    cargo test --locked -p modbus-kit --no-default-features --lib
    cargo +1.85 test --locked -p modbus-kit
    cargo run -q --locked --example rtu
    cargo run -q --locked --example gateway
    cargo run -q --locked --example tokio

lint:
    cargo fmt --all -- --check
    cargo clippy --locked --workspace --all-targets
    # As docs.rs builds it: nightly, every feature, `--cfg docsrs`.
    RUSTDOCFLAGS="-D warnings --cfg docsrs" cargo +nightly doc --locked --all-features --no-deps -p modbus-kit

fmt:
    cargo fmt --all

# The core builds for microcontrollers with no allocator and no std.
no-std:
    cargo build --locked --no-default-features --target thumbv7em-none-eabihf
    cargo build --locked --no-default-features --target riscv32imac-unknown-none-elf

# A release build for a Cortex-M may contain no panic machinery at all. `--cfg panic_check`
# adds monomorphic instances of the generic server and client, so they are scanned too.
panic-free:
    #!/usr/bin/env bash
    set -euo pipefail
    rm -f target/thumbv7em-none-eabihf/release/libmodbus_kit.rlib
    RUSTFLAGS="-D warnings --cfg panic_check" CARGO_PROFILE_RELEASE_LTO=false \
        cargo build --locked --release --target thumbv7em-none-eabihf --no-default-features
    lib=target/thumbv7em-none-eabihf/release/libmodbus_kit.rlib
    nm=$(ls "$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-nm 2>/dev/null | head -1 || true)
    nm=${nm:-nm}
    "$nm" "$lib" | grep panic_check_server >/dev/null || { echo "the panic_check instances are missing"; exit 1; }
    if "$nm" -C "$lib" 2>/dev/null | grep -iE 'panicking|panic_fmt|panic_bounds|slice_index_fail|unwrap_failed|len_mismatch_fail'; then
        echo "a panic path is reachable from the library"; exit 1
    fi
    echo "no panic symbols"

# Licences, advisories, sources; and the published crate has no dependency at all.
deny:
    cargo deny --workspace --all-features check
    test -z "$(cargo tree --locked -p modbus-kit -e normal --prefix none | tail -n +2)"

# Differential tests against modbus-core, rmodbus, tokio-modbus and tshark.
oracles:
    cargo test --locked --release -p modbus-kit-oracles

# Independent peers in containers, both directions, and evcc over TLS (needs Docker).
interop:
    cargo test --locked --release -p modbus-kit-oracles --test interop -- --ignored --nocapture

# Fuzz each target (nightly + cargo-fuzz).
fuzz seconds="60":
    cd fuzz && for t in request response tcp_client rtu_client server_tcp server_rtu words; do cargo +nightly fuzz run "$t" -- -max_total_time={{seconds}} -timeout=20 || exit 1; done

site:
    zola --root site serve
