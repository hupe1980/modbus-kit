//! modbus-kit against independent implementations in both directions, each in a container:
//! the reference peers of OT Fabric's modbus-interop (MIT), pulled by digest, and evcc's
//! Modbus client over TLS. Needs Docker: `just interop`.
//!
//! Every difference from the expected result is listed in [`PEERS`] with its reason; a
//! difference that appears *or disappears* fails the test.
#![forbid(unsafe_code)]

mod support;

use std::io;
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use modbus_kit::blocking::{Link, StopHandle, UnitScope};
use modbus_kit::pdu::{Bits, BitsMut, ReadDeviceIdCode, Words};
use modbus_kit::server::{Handler, Memory, Server};
use modbus_kit::{Error, Exception, Request, RtuClient, Span, TcpClient, TcpServer, UnitId};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};

struct Peer {
    name: &'static str,
    version: &'static str,
    digest: &'static str,
    rtu_over_tcp: bool,
    /// What its server cannot do or does differently.
    server: &'static [(&'static str, &'static str)],
    /// What its client cannot do or does differently.
    client: &'static [(&'static str, &'static str)],
}

const NO_DEVICE_ID: &str = "no device identification in the library or its adapter";

const PEERS: [Peer; 8] = [
    Peer {
        name: "libmodbus",
        version: "3.2.0",
        digest: "d809891b6e64f32209a9d3c30b5248aada47caabad59d13140fe9a92e26c86a0",
        rtu_over_tcp: false,
        server: &[("43/14", NO_DEVICE_ID)],
        client: &[("43/14", NO_DEVICE_ID)],
    },
    Peer {
        name: "pymodbus",
        version: "3.17.0",
        digest: "525bc3ca3d05a65b2ef5e7416e89ab3c24056d94f4d0508557ca72a368350719",
        rtu_over_tcp: false,
        server: &[],
        client: &[],
    },
    Peer {
        name: "digitalpetri",
        version: "2.2.0",
        digest: "e07f9ae226aad9df70056fee49471e94a393af9f8fa24afc26aeeb767f6e5467",
        rtu_over_tcp: false,
        server: &[("43/14", NO_DEVICE_ID)],
        client: &[("43/14", NO_DEVICE_ID)],
    },
    Peer {
        name: "nmodbus",
        version: "3.0.83",
        digest: "2d0512b45c13e476d613bf10d50596bd7956e2b9f249f246854259470b38cf91",
        rtu_over_tcp: false,
        server: &[("22", "not implemented"), ("43/14", NO_DEVICE_ID)],
        client: &[("22", "not implemented")],
    },
    Peer {
        name: "tokiomodbus",
        version: "0.17.0",
        digest: "e2f6eb2860130a5949f4cf42cd90703c0422e1e3c6b6b36c980015593d3c6d28",
        rtu_over_tcp: false,
        server: &[],
        client: &[],
    },
    Peer {
        name: "j2mod",
        version: "3.4.0",
        digest: "4f9d4b44fd7877bd69d029d144ebc7125b72f3f7f7126ad8d1ebf5856e12c9a4",
        rtu_over_tcp: true,
        server: &[
            ("43/14", NO_DEVICE_ID),
            ("exception 01, tcp", "closes the connection on an unknown function (AP 7: exception 01)"),
        ],
        client: &[("exception 01", "its client cannot send an arbitrary function")],
    },
    Peer {
        name: "jsmodbus",
        version: "5.0.0",
        digest: "5c5359a6f5c0274bf8c2a9102991c930c7652f43b588dd3da0511a84c04b5d38",
        rtu_over_tcp: true,
        server: &[
            ("22", "never answers a function it does not know (AP 7: exception 01)"),
            ("23", "never answers a function it does not know (AP 7: exception 01)"),
            ("exception 01", "never answers a function it does not know (AP 7: exception 01)"),
            ("16 with 123 registers, rtu", "does not answer more than 120 registers (AP 6.12: up to 123)"),
        ],
        client: &[
            ("22", "not implemented"),
            ("23", "not implemented"),
            ("exception 01", "its client cannot send an arbitrary function"),
            (
                "16 with 123 registers, tcp",
                "sends quantity 123 with the data of 120 registers (AP 6.12), refused with 03",
            ),
        ],
    },
    Peer {
        name: "modbusesp",
        version: "4.1.1",
        digest: "46d94bcd513c45b296cb9c402bc6a57079af5385d17ed35eed76da61bb324e64",
        rtu_over_tcp: true,
        server: &[
            ("43/14", NO_DEVICE_ID),
            ("address 65535", "answers 02 for the last address (AP 4.4: 65536 addresses)"),
        ],
        client: &[("43/14", NO_DEVICE_ID)],
    },
];

fn docker(args: &[&str]) -> Output {
    Command::new("docker").args(args).output().expect("docker runs")
}

/// A container that is removed when the test ends, however it ends.
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        docker(&["rm", "-f", &self.0]);
    }
}

impl Peer {
    fn image(&self) -> String {
        format!("ghcr.io/otfabric/modbus-interop-{}@sha256:{}", self.name, self.digest)
    }

    /// Its server, ready, and the port it is published on.
    fn serve(&self, transport: &str) -> (Container, SocketAddr) {
        let image = self.image();
        let args = ["run", "-d", "-p", "127.0.0.1:0:1502", &image, "server", "--transport", transport];
        let out = docker(&args);
        assert!(out.status.success(), "{}: {}", self.name, String::from_utf8_lossy(&out.stderr));
        let container = Container(String::from_utf8_lossy(&out.stdout).trim().to_owned());
        let deadline = Instant::now() + Duration::from_secs(60);
        let ready = ["exec", &container.0, "test", "-f", "/run/modbus-interop/ready"];
        while !docker(&ready).status.success() {
            assert!(Instant::now() < deadline, "{} is not ready", self.name);
            thread::sleep(Duration::from_millis(100));
        }
        let port = docker(&["port", &container.0, "1502/tcp"]).stdout;
        let addr = String::from_utf8_lossy(&port).lines().next().unwrap().parse().unwrap();
        (container, addr)
    }

    /// One operation of its client against `port` on this machine: the result document.
    fn ask(&self, port: u16, transport: &str, operation: &str) -> Value {
        let (image, port) = (self.image(), port.to_string());
        let mut args = vec!["run", "--rm", HOST_GATEWAY, &image, "client"];
        args.extend(operation.split(' '));
        args.extend(["--host", "host.docker.internal", "--port", &port]);
        args.extend(["--timeout-ms", "3000", "--transport", transport]);
        let out = docker(&args);
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| json!({ "unsupported": String::from_utf8_lossy(&out.stderr).trim() }))
    }
}

const HOST_GATEWAY: &str = "--add-host=host.docker.internal:host-gateway";

/// Where containers reach this machine: Docker Desktop forwards to loopback, Linux needs
/// the bridge's address.
const BIND: &str = if cfg!(target_os = "linux") { "0.0.0.0" } else { "127.0.0.1" };

// The baseline fixture of modbus-interop, whose values follow rules (its docs/FIXTURES.md).

fn coil(i: usize) -> bool {
    (i * 7 + 3) % 5 < 2
}

fn discrete(i: usize) -> bool {
    (i * 11 + 1) % 3 == 0
}

fn holding(i: usize) -> u16 {
    let first = [0, 1, 32767, 32768, 65535, 4660, 43981, 255];
    first.get(i).copied().unwrap_or(((i * 257 + 13) % 65536) as u16)
}

fn input(i: usize) -> u16 {
    [65535, 0, 32768, 1].get(i).copied().unwrap_or(((i * 263 + 7) % 65536) as u16)
}

/// Compare what differed with what is known to differ, on every transport ("22") or on one
/// ("22, tcp"). A peer's functions 22 and 23 are optional; an answer to them is not.
fn compare(who: &str, transport: &str, differed: &[(String, String)], known: &[(&str, &str)]) {
    let short = transport.split('-').next().unwrap();
    let known: Vec<_> = known
        .iter()
        .filter_map(|(check, why)| match check.split_once(", ") {
            Some((check, only)) => (only == short).then_some((check, why)),
            None => Some((*check, why)),
        })
        .collect();
    println!("{who} over {transport}: known {known:?}");
    let unexpected: Vec<_> = differed.iter().filter(|(c, _)| known.iter().all(|(k, _)| k != c)).collect();
    let gone: Vec<_> = known.iter().filter(|(k, _)| differed.iter().all(|(c, _)| c != k)).collect();
    if !unexpected.is_empty() || !gone.is_empty() {
        println!("{who} over {transport}: UNEXPECTED {unexpected:#?}, GONE {gone:?}");
        FAILED.store(true, Ordering::Release);
    }
}

/// Set by [`compare`], so that a run reports every peer before it fails.
static FAILED: AtomicBool = AtomicBool::new(false);

/// The clients the suite drives: requests to one unit, and a new connection.
trait Driven: Link + Sized {
    fn at(&mut self, unit: u8) -> UnitScope<'_, Self>;
    fn renew(&mut self) -> io::Result<()>;
}

impl Driven for TcpClient {
    fn at(&mut self, unit: u8) -> UnitScope<'_, Self> {
        self.unit(unit)
    }
    fn renew(&mut self) -> io::Result<()> {
        self.reconnect()
    }
}

impl Driven for RtuClient<TcpStream> {
    fn at(&mut self, unit: u8) -> UnitScope<'_, Self> {
        self.unit(unit)
    }
    fn renew(&mut self) -> io::Result<()> {
        self.reconnect()
    }
}

struct Run<'c, C> {
    client: &'c mut C,
    differed: Vec<(String, String)>,
}

impl<C: Driven> Run<'_, C> {
    fn check(
        &mut self,
        name: &str,
        unit: u8,
        ask: impl FnOnce(&mut UnitScope<'_, C>) -> Result<bool, Error>,
    ) {
        let why = match ask(&mut self.client.at(unit)) {
            Ok(true) => return,
            Ok(false) => "other values".to_owned(),
            Err(e) => {
                // A server that lost the thread does so per connection: start the next
                // check on a new one.
                if !matches!(e, Error::Exception(_)) {
                    self.client.renew().unwrap();
                }
                e.to_string()
            }
        };
        self.differed.push((name.to_owned(), why));
    }

    fn refused(&mut self, name: &str, unit: u8, request: &Request<'_>, with: Exception) {
        let why = match self.client.at(unit).call(request) {
            Err(Error::Exception(e)) if e == with => return,
            Ok(r) => format!("{r:?}"),
            Err(e) => e.to_string(),
        };
        self.differed.push((name.to_owned(), why));
        self.client.renew().unwrap();
    }
}

/// Everything modbus-kit's client can ask, against a server with the baseline fixture.
fn exercise(client: &mut impl Driven, tcp: bool) -> Vec<(String, String)> {
    fn all<T: PartialEq + Copy>(got: &[T], rule: fn(usize) -> T) -> bool {
        got.iter().enumerate().all(|(i, v)| *v == rule(i))
    }
    let mut run = Run { client, differed: Vec::new() };
    run.check("01", 1, |c| Ok(all(&c.read_coils(0, 2000)?, coil)));
    run.check("02", 1, |c| Ok(all(&c.read_discrete_inputs(1000, 2000)?, discrete)));
    run.check("03", 1, |c| Ok(all(&c.read_holding_registers(0, 125)?, holding)));
    run.check("04", 1, |c| Ok(all(&c.read_input_registers(65280, 125)?, input)));
    run.check("address 65535", 1, |c| Ok(c.read_input_registers(65535, 1)?[..] == [input(255)]));
    run.check("05", 1, |c| {
        c.write_single_coil(9, true)?;
        Ok(c.read_coils(9, 1)?[0])
    });
    run.check("06", 1, |c| {
        c.write_single_register(9, 0xBEEF)?;
        Ok(c.read_holding_registers(9, 1)?[0] == 0xBEEF)
    });
    run.check("15", 1, |c| {
        let bits: Vec<bool> = (0..1968).map(|i| i % 3 == 0).collect();
        c.write_multiple_coils(16, &bits)?;
        Ok(c.read_coils(16, 1968)?[..] == bits[..])
    });
    for (name, count) in [("16", 120), ("16 with 123 registers", 123)] {
        run.check(name, 1, |c| {
            let words: Vec<u16> = (0..count).map(|i| i * 511).collect();
            c.write_multiple_registers(100, &words)?;
            Ok(c.read_holding_registers(100, count)?[..] == words[..])
        });
    }
    run.check("22", 1, |c| {
        c.write_single_register(30, 0x0012)?;
        c.mask_write_register(30, 0x00F2, 0x0025)?;
        Ok(c.read_holding_registers(30, 1)?[0] == 0x0017)
    });
    run.check("23", 1, |c| Ok(c.read_write_multiple_registers(41, 2, 41, &[7, 8])?[..] == [7, 8]));
    run.check("43/14", 1, |c| {
        let id = c.read_device_identification(ReadDeviceIdCode::Basic)?;
        Ok(id.get(0) == Some(b"otfabric") && id.get(1) == Some(b"MBI-BASELINE"))
    });
    let past = Request::read_holding_registers(60000, 1).unwrap();
    run.refused("exception 02", 1, &past, Exception::IllegalDataAddress);
    let unknown = Request::custom(0x41, &[1, 2]).unwrap();
    run.refused("exception 01", 1, &unknown, Exception::IllegalFunction);
    if tcp {
        let read = Request::read_holding_registers(0, 1).unwrap();
        run.refused("another unit", 9, &read, Exception::GatewayTargetDeviceFailedToRespond);
    }
    run.differed
}

#[test]
#[ignore = "needs docker: just interop"]
fn our_client_against_their_server() {
    let timeout = Duration::from_secs(3);
    thread::scope(|s| {
        for peer in &PEERS {
            s.spawn(move || {
                let (_c, addr) = peer.serve("tcp");
                let mut client = TcpClient::connect(addr, 1).unwrap().with_timeout(timeout);
                let differed = exercise(&mut client, true);
                compare(&format!("client -> {} {}", peer.name, peer.version), "tcp", &differed, peer.server);
                if peer.rtu_over_tcp {
                    let (_c, addr) = peer.serve("rtu-over-tcp");
                    let mut bus = RtuClient::over_tcp(addr).unwrap().with_timeout(timeout);
                    let differed = exercise(&mut bus, false);
                    compare(
                        &format!("client -> {} {}", peer.name, peer.version),
                        "rtu-over-tcp",
                        &differed,
                        peer.server,
                    );
                }
            });
        }
    });
    assert!(!FAILED.load(Ordering::Acquire), "see UNEXPECTED and GONE above");
}

/// The baseline fixture as a modbus-kit device: `Memory`, input registers at their own
/// address.
struct Device(Box<Memory<2000, 3000, 256, 0>>);

impl Device {
    fn new() -> Self {
        let mut m = Memory::new().with_device_identification("otfabric", "MBI-BASELINE", "1.0");
        m.coils_mut().iter_mut().enumerate().for_each(|(i, c)| *c = coil(i));
        m.discrete_inputs_mut()[1000..].iter_mut().enumerate().for_each(|(i, c)| *c = discrete(i));
        m.holding_registers_mut().iter_mut().enumerate().for_each(|(i, r)| *r = holding(i));
        Self(Box::new(m))
    }
}

type Done = Result<(), Exception>;

impl Handler for Device {
    fn read_coils(&mut self, u: UnitId, s: Span, out: &mut BitsMut<'_>) -> Done {
        self.0.read_coils(u, s, out)
    }
    fn read_discrete_inputs(&mut self, u: UnitId, s: Span, out: &mut BitsMut<'_>) -> Done {
        self.0.read_discrete_inputs(u, s, out)
    }
    fn read_holding_registers(&mut self, u: UnitId, s: Span, out: &mut [u16]) -> Done {
        self.0.read_holding_registers(u, s, out)
    }
    fn read_input_registers(&mut self, _: UnitId, s: Span, out: &mut [u16]) -> Done {
        let from = usize::from(s.address()).checked_sub(65280).ok_or(Exception::IllegalDataAddress)?;
        out.iter_mut().enumerate().for_each(|(i, r)| *r = input(from + i));
        Ok(())
    }
    fn write_coils(&mut self, u: UnitId, a: u16, v: Bits<'_>) -> Done {
        self.0.write_coils(u, a, v)
    }
    fn write_registers(&mut self, u: UnitId, a: u16, v: Words<'_>) -> Done {
        self.0.write_registers(u, a, v)
    }
    fn device_object(&self, u: UnitId, id: u8) -> Option<&[u8]> {
        self.0.device_object(u, id)
    }
}

/// `device` served for containers to reach; stopped with the handle.
fn serve(server: Server) -> (u16, StopHandle) {
    let listener = TcpServer::bind((BIND, 0)).unwrap().with_server(server);
    let (port, stop) = (listener.local_addr().unwrap().port(), listener.stop_handle());
    let device = Arc::new(Mutex::new(Device::new()));
    thread::spawn(move || listener.serve(&device));
    (port, stop)
}

/// Every operation of a peer's client against a modbus-kit device.
fn exercised_by(peer: &Peer, server: Server, transport: &str) -> Vec<(String, String)> {
    let (port, stop) = serve(server);
    let mut differed = Vec::new();
    let mut check = |name: &str, operation: &str, wanted: Value| {
        let result = peer.ask(port, transport, operation);
        let got = if wanted.get("code").is_some() { &result["exception"] } else { &result["response"] };
        let same = wanted.as_object().unwrap().iter().all(|(key, value)| got[key] == *value);
        if !same && differed.iter().all(|(c, _)| c != name) {
            differed.push((name.to_owned(), result.to_string()));
        }
    };
    let bits = |f: fn(usize) -> bool, n| (0..n).map(f).collect::<Vec<_>>();
    let words = |f: fn(usize) -> u16, n| (0..n).map(f).collect::<Vec<_>>();
    check("01", "read-coils --address 0 --quantity 2000", json!({ "bits": bits(coil, 2000) }));
    check(
        "02",
        "read-discrete-inputs --address 1000 --quantity 2000",
        json!({ "bits": bits(discrete, 2000) }),
    );
    check(
        "03",
        "read-holding-registers --address 0 --quantity 125",
        json!({ "registers": words(holding, 125) }),
    );
    check(
        "04",
        "read-input-registers --address 65280 --quantity 125",
        json!({ "registers": words(input, 125) }),
    );
    check(
        "address 65535",
        "read-input-registers --address 65535 --quantity 1",
        json!({ "registers": [input(255)] }),
    );
    check("05", "write-single-coil --address 9 --value true", json!({ "address": 9, "value": true }));
    check("05", "read-coils --address 9 --quantity 1", json!({ "bits": [true] }));
    check("06", "write-single-register --address 9 --value 48879", json!({ "address": 9, "value": 48879 }));
    check("06", "read-holding-registers --address 9 --quantity 1", json!({ "registers": [48879] }));
    let values = vec!["1"; 1968].join(",");
    check(
        "15",
        &format!("write-multiple-coils --address 16 --values {values}"),
        json!({ "address": 16, "quantity": 1968 }),
    );
    check("15", "read-coils --address 16 --quantity 1968", json!({ "bits": vec![true; 1968] }));
    let values = vec!["513"; 120].join(",");
    check(
        "16",
        &format!("write-multiple-registers --address 100 --values {values}"),
        json!({ "address": 100, "quantity": 120 }),
    );
    check(
        "16",
        "read-holding-registers --address 100 --quantity 120",
        json!({ "registers": vec![513; 120] }),
    );
    let values = vec!["514"; 123].join(",");
    check(
        "16 with 123 registers",
        &format!("write-multiple-registers --address 100 --values {values}"),
        json!({ "address": 100, "quantity": 123 }),
    );
    check("22", "write-single-register --address 30 --value 18", json!({ "value": 18 }));
    check(
        "22",
        "mask-write-register --address 30 --and-mask 242 --or-mask 37",
        json!({ "andMask": 242, "orMask": 37 }),
    );
    check("22", "read-holding-registers --address 30 --quantity 1", json!({ "registers": [0x17] }));
    check(
        "23",
        "read-write-multiple-registers --read-address 41 --read-quantity 2 --write-address 41 --values 7,8",
        json!({ "registers": [7, 8] }),
    );
    check(
        "43/14",
        "read-device-identification",
        json!({ "objects": [{ "id": 0, "value": "otfabric" }, { "id": 1, "value": "MBI-BASELINE" }, { "id": 2, "value": "1.0" }] }),
    );
    check("exception 02", "read-holding-registers --address 60000 --quantity 1", json!({ "code": 2 }));
    check("exception 01", "raw --function 65 --data 0102", json!({ "code": 1 }));
    stop.stop();
    differed
}

#[test]
#[ignore = "needs docker: just interop"]
fn their_client_against_our_server() {
    thread::scope(|s| {
        for peer in &PEERS {
            s.spawn(move || {
                let differed = exercised_by(peer, Server::tcp(), "tcp");
                compare(&format!("{} {} -> server", peer.name, peer.version), "tcp", &differed, peer.client);
                if peer.rtu_over_tcp {
                    let differed = exercised_by(peer, Server::rtu_over_tcp(1).unwrap(), "rtu-over-tcp");
                    compare(
                        &format!("{} {} -> server", peer.name, peer.version),
                        "rtu-over-tcp",
                        &differed,
                        peer.client,
                    );
                }
            });
        }
    });
    assert!(!FAILED.load(Ordering::Acquire), "see UNEXPECTED and GONE above");
}

/// evcc's `util/modbus`, built from `interop/evcc` at the commit its go.mod names.
fn evcc_image() -> &'static str {
    const TAG: &str = "modbus-kit-interop-evcc";
    let context = concat!(env!("CARGO_MANIFEST_DIR"), "/interop/evcc");
    let out = docker(&["build", "-q", "-t", TAG, context]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    TAG
}

/// A modbus-kit device over TLS on `port`; `mutual`: only for clients with a certificate.
fn tls_device(pki: &support::Pki, port: u16, mutual: bool) -> (u16, StopHandle, Arc<Mutex<Device>>) {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .unwrap();
    let builder = if mutual {
        let mut roots = RootCertStore::empty();
        roots.add(pki.ca.clone()).unwrap();
        let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider);
        builder.with_client_cert_verifier(verifier.build().unwrap())
    } else {
        builder.with_no_client_auth()
    };
    let (chain, key) = (pki.server.0.clone(), pki.server.1.clone_key());
    let config = Arc::new(builder.with_single_cert(chain, key).unwrap());
    // macOS lets anyone bind a port below 1024 on the wildcard address only.
    let bind = if port == 0 { BIND } else { "0.0.0.0" };
    let listener = TcpServer::bind((bind, port)).unwrap_or_else(|e| panic!("port {port}: {e}"));
    let (port, stop) = (listener.local_addr().unwrap().port(), listener.stop_handle());
    let device = Arc::new(Mutex::new(Device::new()));
    let shared = Arc::clone(&device);
    thread::spawn(move || {
        let wrap = move |tcp| {
            let tls = ServerConnection::new(Arc::clone(&config)).map_err(io::Error::other)?;
            Ok(StreamOwned::new(tls, tcp))
        };
        listener.serve_with(&shared, wrap, |_, _, _| true)
    });
    (port, stop, device)
}

#[test]
#[ignore = "needs docker: just interop"]
fn evcc_over_tls_verified_on_802_and_another_port_and_refused_without_a_certificate() {
    let image = evcc_image();
    let pki = support::pki_for("device.test", None);
    let trust = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("evcc-ca.pem");
    std::fs::write(&trust, &pki.ca_pem).unwrap();
    let mount = format!("{}:/ca.pem:ro", trust.display());
    let evcc = |port: u16, mode: &str| {
        let uri = format!("device.test:{port}");
        let mut args = vec!["run", "--rm", "--add-host=device.test:host-gateway", "-v", &mount];
        args.extend(["-e", "SSL_CERT_FILE=/ca.pem", image, &uri, mode]);
        let out = docker(&args);
        (out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };

    for port in [802, 0] {
        let (port, stop, device) = tls_device(&pki, port, false);
        assert_eq!(evcc(port, "verified"), (true, "ok".to_owned()), "port {port}");
        assert_eq!(device.lock().unwrap().0.holding_registers()[20..22], [0x1234, 0xABCD]);
        stop.stop();
    }

    // A device whose certificate evcc cannot verify: evcc refuses, unless told not to look.
    let stranger = support::pki_for("device.test", None);
    let (port, stop, _) = tls_device(&stranger, 0, false);
    let (ok, why) = evcc(port, "verified");
    assert!(!ok && why.contains("certificate"), "{why}");
    assert!(evcc(port, "insecure").0);
    stop.stop();

    // Mutual TLS, as Modbus/TCP Security requires: evcc has no client certificate to show.
    let (port, stop, device) = tls_device(&pki, 0, true);
    let (ok, why) = evcc(port, "verified");
    assert!(!ok && why.contains("certificate required"), "{why}");
    assert_eq!(device.lock().unwrap().0.holding_registers()[20], holding(20), "nothing written");
    stop.stop();
}

/// The published table names every peer with the version tested here.
#[test]
fn the_interoperability_page_lists_every_peer() {
    let page = include_str!("../../site/content/docs/interop.md");
    for peer in &PEERS {
        let row = page.lines().find(|l| l.contains(&format!("`{}`", peer.name)));
        assert!(row.is_some_and(|l| l.contains(peer.version)), "{} {}", peer.name, peer.version);
    }
    let evcc = include_str!("../interop/evcc/go.mod").lines().find(|l| l.contains("evcc-io/evcc v")).unwrap();
    let commit = evcc.trim().rsplit('-').next().unwrap();
    assert!(page.contains(commit), "evcc {commit}");
}
