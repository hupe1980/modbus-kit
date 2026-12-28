//! Modbus/TCP Security (TLS, port 802 in the field) end to end with rustls: mutual TLS,
//! a client certificate carrying the role (OID 1.3.6.1.4.1.50316.802.1, UTF8String),
//! modbus-kit's `TcpClient` and `TcpServer` on either side. This file is also the example
//! the documentation links to.
#![forbid(unsafe_code)]

mod support;

use std::io::{self, Read};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use modbus_kit::server::Memory;
use modbus_kit::{Error, Exception, Request, TcpClient, TcpServer, UnitId};
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::server::WebPkiClientVerifier;
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    SupportedCipherSuite,
};
use support::{Pki, pki};

type Mem = Memory<0, 0, 100, 0>;

fn roots(pki: &Pki) -> Arc<RootCertStore> {
    let mut roots = RootCertStore::empty();
    roots.add(pki.ca.clone()).unwrap();
    Arc::new(roots)
}

/// The role in the peer's certificate, if it carries exactly one ([SEC] R-65). Read from
/// the session at each request, so it is there after a resumed handshake too, in which no
/// certificate is sent ([SEC] §8.4).
fn role(tls: &StreamOwned<ServerConnection, TcpStream>) -> Option<String> {
    let cert = tls.conn.peer_certificates()?.first()?;
    let (_, cert) = x509_parser::parse_x509_certificate(cert).ok()?;
    let mut roles = cert.extensions().iter().filter(|e| e.oid.to_id_string() == "1.3.6.1.4.1.50316.802.1");
    let (Some(ext), None) = (roles.next(), roles.next()) else { return None };
    match ext.value {
        [0x0C, len, text @ ..] if usize::from(*len) == text.len() => String::from_utf8(text.to_vec()).ok(),
        _ => None,
    }
}

/// The device's rule ([SEC] R-24 to R-28): who may do what. A certificate without a role
/// reaches the rule as `None` (R-23) and gets nothing here.
fn allow(role: Option<&str>, unit: UnitId, request: &Request<'_>) -> bool {
    match role {
        Some("Operator" | "GridServiceSunSpec") => true,
        Some("ReadOnly") => unit == 1.into() && request.is_read_only(),
        _ => false,
    }
}

/// aws-lc-rs with every suite, or only `suite` (and only its TLS version).
fn provider(
    suite: Option<SupportedCipherSuite>,
) -> (Arc<CryptoProvider>, Vec<&'static rustls::SupportedProtocolVersion>) {
    let all = aws_lc_rs::default_provider();
    match suite {
        None => (Arc::new(all), rustls::ALL_VERSIONS.to_vec()),
        Some(suite) => {
            (Arc::new(CryptoProvider { cipher_suites: vec![suite], ..all }), vec![suite.version()])
        }
    }
}

fn server_config(pki: &Pki, suite: Option<SupportedCipherSuite>) -> Arc<ServerConfig> {
    let (provider, versions) = provider(suite);
    // Refuses a client without a certificate of this CA ([SEC] R-44).
    let verifier =
        WebPkiClientVerifier::builder_with_provider(roots(pki), Arc::clone(&provider)).build().unwrap();
    let (chain, key) = (pki.server.0.clone(), pki.server.1.clone_key());
    let config = ServerConfig::builder_with_provider(provider).with_protocol_versions(&versions).unwrap();
    Arc::new(config.with_client_cert_verifier(verifier).with_single_cert(chain, key).unwrap())
}

/// A modbus-kit device over mutual TLS: `serve_with` wraps each connection (the handshake
/// runs as the connection reads, under the idle timeout) and asks the rule before each
/// request.
fn tls_device(pki: &Pki, idle: Duration, suite: Option<SupportedCipherSuite>) -> SocketAddr {
    let config = server_config(pki, suite);
    let server = TcpServer::bind("127.0.0.1:0").unwrap().with_idle_timeout(idle);
    let addr = server.local_addr().unwrap();
    let mut memory = Mem::new();
    memory.holding_registers_mut()[..2].copy_from_slice(&[230, 50]);
    let device = Arc::new(Mutex::new(memory));
    thread::spawn(move || {
        let wrap = move |tcp| {
            let tls = ServerConnection::new(Arc::clone(&config)).map_err(io::Error::other)?;
            Ok(StreamOwned::new(tls, tcp))
        };
        server.serve_with(&device, wrap, |tls, unit, request| allow(role(tls).as_deref(), unit, request))
    });
    addr
}

/// The controller's opener: a socket that times out its reads, wrapped in TLS. The client
/// calls it again after the connection is lost. With `suite`: only that suite, and records
/// of at most 512 bytes, as for a constrained Secure SunSpec device.
fn tls_opener(
    pki: &Pki,
    addr: SocketAddr,
    with_certificate: bool,
    suite: Option<SupportedCipherSuite>,
) -> impl FnMut() -> io::Result<StreamOwned<ClientConnection, TcpStream>> + Send + 'static {
    let (provider, versions) = provider(suite);
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&versions)
        .unwrap()
        .with_root_certificates(roots(pki));
    let mut config = if with_certificate {
        let (chain, key) = (pki.client.0.clone(), pki.client.1.clone_key());
        builder.with_client_auth_cert(chain, key).unwrap()
    } else {
        builder.with_no_client_auth()
    };
    if suite.is_some() {
        config.max_fragment_size = Some(512);
    }
    let config = Arc::new(config);
    move || {
        let tcp = TcpStream::connect(addr)?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(Duration::from_millis(50)))?;
        let name = "localhost".try_into().map_err(io::Error::other)?;
        let tls = ClientConnection::new(Arc::clone(&config), name).map_err(io::Error::other)?;
        Ok(StreamOwned::new(tls, tcp))
    }
}

#[test]
fn a_controller_with_a_role_certificate_reads_and_writes_over_mutual_tls() {
    let pki = pki(Some("Operator"));
    let addr = tls_device(&pki, Duration::from_secs(60), None);
    let mut client = TcpClient::connect_with(tls_opener(&pki, addr, true, None), 1).unwrap();

    assert_eq!(client.read_holding_registers(0, 2).unwrap()[..], [230, 50]);
    client.write_single_register(5, 1000).unwrap();
    assert_eq!(client.unit(3).read_holding_registers(5, 1).unwrap()[..], [1000]);
    let peer = client.get_ref().unwrap().conn.peer_certificates().unwrap();
    assert_eq!(peer.len(), 1, "the device's certificate is available to the caller");

    // A lost connection is reopened, TLS included, before the next request.
    client.get_mut().unwrap().sock.shutdown(std::net::Shutdown::Both).unwrap();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Io(_))));
    assert!(client.get_ref().is_none(), "closed until the next request");
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [230], "the role is still known");
    let tls = &client.get_ref().unwrap().conn;
    assert_eq!(tls.handshake_kind(), Some(rustls::HandshakeKind::Resumed));
}

#[test]
fn the_role_decides_and_a_refusal_is_exception_01() {
    let refused = |r: Result<(), Error>| matches!(r, Err(Error::Exception(Exception::IllegalFunction)));
    let read_only = pki(Some("ReadOnly"));
    let addr = tls_device(&read_only, Duration::from_secs(60), None);
    let mut client = TcpClient::connect_with(tls_opener(&read_only, addr, true, None), 1).unwrap();
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [230]);
    assert!(refused(client.write_single_register(0, 1)));
    assert!(refused(client.unit(2).read_holding_registers(0, 1).map(|_| ())), "another unit");
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [230], "nothing was written");

    let no_role = pki(None);
    let addr = tls_device(&no_role, Duration::from_secs(60), None);
    let mut client = TcpClient::connect_with(tls_opener(&no_role, addr, true, None), 1).unwrap();
    assert!(refused(client.read_holding_registers(0, 1).map(|_| ())), "a valid certificate, no role");
}

#[test]
fn a_controller_without_a_certificate_is_refused() {
    let pki = pki(Some("Operator"));
    let addr = tls_device(&pki, Duration::from_secs(60), None);
    let mut client = TcpClient::connect_with(tls_opener(&pki, addr, false, None), 1).unwrap();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Io(_))));
}

#[test]
fn a_peer_that_never_completes_the_handshake_is_closed_at_the_idle_timeout() {
    let pki = pki(Some("Operator"));
    let addr = tls_device(&pki, Duration::from_millis(300), None);
    let mut stalled = TcpStream::connect(addr).unwrap();
    stalled.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let started = Instant::now();
    let mut client = TcpClient::connect_with(tls_opener(&pki, addr, true, None), 1).unwrap();
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [230], "others are served meanwhile");
    assert_eq!(stalled.read(&mut [0; 16]).unwrap_or(0), 0, "closed");
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
}

#[test]
fn a_silent_tls_device_times_out_within_the_timeout_and_one_read_timeout() {
    let pki = pki(Some("Operator"));
    let config = server_config(&pki, None);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        let mut tls = StreamOwned::new(ServerConnection::new(config).unwrap(), tcp);
        let _ = tls.read(&mut [0; 64]); // handshake and the request, never an answer
        thread::sleep(Duration::from_secs(3));
    });
    let mut client = TcpClient::connect_with(tls_opener(&pki, addr, true, None), 1)
        .unwrap()
        .with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Timeout { discarded: None })));
    let took = started.elapsed();
    assert!(took < Duration::from_millis(450), "{took:?}");
}

#[test]
fn the_suites_a_secure_sunspec_device_offers_rustls_work_with_512_byte_records() {
    // Secure SunSpec §3.1: an ECDSA device certificate (rcgen's default key) and the GCM
    // suites; rustls has no CCM suite and does not negotiate the maximum fragment length,
    // so the controller caps the records it sends instead.
    let pki = pki(Some("GridServiceSunSpec"));
    for suite in [
        aws_lc_rs::cipher_suite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
        aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
    ] {
        let addr = tls_device(&pki, Duration::from_secs(60), Some(suite));
        let mut client = TcpClient::connect_with(tls_opener(&pki, addr, true, Some(suite)), 1).unwrap();
        client.write_multiple_registers(0, &[7; 100]).unwrap();
        assert_eq!(client.read_holding_registers(0, 100).unwrap()[..], [7; 100]);
        assert_eq!(client.get_ref().unwrap().conn.negotiated_cipher_suite(), Some(suite), "{suite:?}");
    }
}
