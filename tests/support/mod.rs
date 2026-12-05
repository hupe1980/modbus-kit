//! Shared test helpers: a seeded generator, request generators, a loopback server and
//! scripted peers. Each test binary uses a different subset.
#![allow(dead_code)]

use std::io::Read;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use modbus_kit::pdu::ReadDeviceIdCode;
use modbus_kit::server::{Handler, Server};
use modbus_kit::{Request, TcpServer};

/// xorshift64*: deterministic, seedable, no dependency.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `lo..=hi`.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next_u64() % (hi - lo + 1)
    }

    pub fn u16(&mut self) -> u16 {
        self.next_u64() as u16
    }

    pub fn bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }

    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next_u64() as u8).collect()
    }
}

/// Seeds: fixed by default, `MODBUS_KIT_SEED` to reproduce or explore.
pub fn seeds(n: u64) -> impl Iterator<Item = u64> {
    let base = std::env::var("MODBUS_KIT_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x5EED_u64);
    (0..n).map(move |i| base.wrapping_add(i.wrapping_mul(0x9E37_79B9_7F4A_7C15)))
}

/// A valid request PDU of any typed function, encoded.
pub fn request_pdu(rng: &mut Rng) -> Vec<u8> {
    let mut out = [0u8; 253];
    let address = |rng: &mut Rng, count: u64| rng.range(0, 0x1_0000 - count) as u16;
    let n = match rng.range(0, 11) {
        0..=3 => {
            let (max, f): (u64, fn(u16, u16) -> _) = match rng.range(0, 3) {
                0 => (2000, Request::read_coils),
                1 => (2000, Request::read_discrete_inputs),
                2 => (125, Request::read_holding_registers),
                _ => (125, Request::read_input_registers),
            };
            let count = rng.range(1, max);
            f(address(rng, count), count as u16).unwrap().encode(&mut out)
        }
        4 => Request::write_single_coil(rng.u16(), rng.bool()).encode(&mut out),
        5 => Request::write_single_register(rng.u16(), rng.u16()).encode(&mut out),
        6 => {
            let values: Vec<bool> = (0..rng.range(1, 1968)).map(|_| rng.bool()).collect();
            let a = address(rng, values.len() as u64);
            Request::write_multiple_coils(a, values.as_slice()).unwrap().encode(&mut out)
        }
        7 => {
            let values: Vec<u16> = (0..rng.range(1, 123)).map(|_| rng.u16()).collect();
            let a = address(rng, values.len() as u64);
            Request::write_multiple_registers(a, values.as_slice()).unwrap().encode(&mut out)
        }
        8 => Request::mask_write_register(rng.u16(), rng.u16(), rng.u16()).encode(&mut out),
        9 => {
            let values: Vec<u16> = (0..rng.range(1, 121)).map(|_| rng.u16()).collect();
            let count = rng.range(1, 125);
            let (ra, wa) = (address(rng, count), address(rng, values.len() as u64));
            Request::read_write_multiple_registers(ra, count as u16, wa, values.as_slice())
                .unwrap()
                .encode(&mut out)
        }
        10 => {
            let code = ReadDeviceIdCode::from_u8(rng.range(1, 4) as u8).unwrap();
            Request::read_device_identification(code, rng.u16() as u8).encode(&mut out)
        }
        _ => {
            let function = [0x41, 0x48, 0x64, 0x6E][rng.range(0, 3) as usize]; // user-defined codes
            let len = rng.range(0, 252) as usize;
            let data = rng.bytes(len);
            Request::custom(function, &data).unwrap().encode(&mut out)
        }
    }
    .unwrap();
    out[..n].to_vec()
}

/// A loopback server on 127.0.0.1 (the crate's own `TcpServer`), sharing `handler`.
pub fn spawn_server<H: Handler + Send + 'static>(server: Server, handler: H) -> (SocketAddr, Arc<Mutex<H>>) {
    let listener = TcpServer::bind("127.0.0.1:0").unwrap().with_server(server);
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(Mutex::new(handler));
    let shared = Arc::clone(&handler);
    thread::spawn(move || listener.serve(&shared));
    (addr, handler)
}

/// A peer that runs `script` on each accepted connection, in order.
pub fn scripted(scripts: Vec<Box<dyn FnOnce(TcpStream) + Send>>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for script in scripts {
            let Ok((stream, _)) = listener.accept() else { return };
            thread::spawn(move || script(stream));
        }
    });
    addr
}

/// Read exactly `n` bytes (a request of known length).
pub fn read_n(stream: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut buf = vec![0; n];
    stream.read_exact(&mut buf).unwrap();
    buf
}

/// Hex string to bytes: "01 03 00" → [1, 3, 0].
pub fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
}
