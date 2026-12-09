//! Modbus/TCP Security (TLS, port 802 in the field) end to end with rustls: mutual TLS,
//! a client certificate carrying the role (OID 1.3.6.1.4.1.50316.802.1, UTF8String),
//! modbus-kit's `TcpClient` and `TcpServer` on either side. This file is also the example
//! the documentation links to.

use std::io::{self, Read};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use modbus_kit::server::Memory;
use modbus_kit::{Error, TcpClient, TcpServer};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, CustomExtension, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, RootCertStore, ServerConfig,
    ServerConnection, SignatureScheme, StreamOwned, SupportedCipherSuite,
};

type Mem = Memory<0, 0, 100, 0>;

/// The Modbus.org role extension ([SEC] R-21, R-22).
const ROLE_OID: [u64; 9] = [1, 3, 6, 1, 4, 1, 50316, 802, 1];

/// A throwaway PKI: a CA, the device's certificate and the controller's, with its role.
struct Pki {
    ca: CertificateDer<'static>,
    server: (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
    client: (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
}

fn pki(role: &str) -> Pki {
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::DigitalSignature];
    let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
    let leaf = |names: Vec<String>, usage, role: Option<&str>| {
        let mut params = CertificateParams::new(names).unwrap();
        params.extended_key_usages = vec![usage];
        if let Some(role) = role {
            let mut utf8 = vec![0x0C, u8::try_from(role.len()).unwrap()]; // UTF8String
            utf8.extend_from_slice(role.as_bytes());
            params.custom_extensions.push(CustomExtension::from_oid_content(&ROLE_OID, utf8));
        }
        let key = KeyPair::generate().unwrap();
        let cert = params.signed_by(&key, &ca).unwrap();
        (vec![cert.der().clone()], PrivatePkcs8KeyDer::from(key.serialize_der()).into())
    };
    Pki {
        ca: ca.der().clone(),
        server: leaf(vec!["localhost".into()], ExtendedKeyUsagePurpose::ServerAuth, None),
        client: leaf(vec![], ExtendedKeyUsagePurpose::ClientAuth, Some(role)),
    }
}

fn roots(pki: &Pki) -> Arc<RootCertStore> {
    let mut roots = RootCertStore::empty();
    roots.add(pki.ca.clone()).unwrap();
    Arc::new(roots)
}

/// The role in a client certificate, if it carries exactly one ([SEC] R-65).
fn role_of(cert: &CertificateDer<'_>) -> Option<String> {
    let (_, cert) = x509_parser::parse_x509_certificate(cert).ok()?;
    let ext = cert.extensions().iter().find(|e| e.oid.to_id_string() == "1.3.6.1.4.1.50316.802.1")?;
    match ext.value {
        [0x0C, len, text @ ..] if usize::from(*len) == text.len() => String::from_utf8(text.to_vec()).ok(),
        _ => None,
    }
}

/// WebPKI client verification that also requires a role ([SEC] R-30) and records it.
#[derive(Debug)]
struct RoleVerifier {
    inner: Arc<dyn ClientCertVerifier>,
    roles: Arc<Mutex<Vec<String>>>,
}

impl ClientCertVerifier for RoleVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        self.inner.root_hint_subjects()
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        self.inner.verify_client_cert(end_entity, intermediates, now)?;
        let role = role_of(end_entity).ok_or_else(|| rustls::Error::General("no Modbus role".into()))?;
        self.roles.lock().unwrap().push(role);
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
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

fn server_config(
    pki: &Pki,
    roles: &Arc<Mutex<Vec<String>>>,
    suite: Option<SupportedCipherSuite>,
) -> Arc<ServerConfig> {
    let (provider, versions) = provider(suite);
    let inner =
        WebPkiClientVerifier::builder_with_provider(roots(pki), Arc::clone(&provider)).build().unwrap();
    let verifier = Arc::new(RoleVerifier { inner, roles: Arc::clone(roles) });
    let (chain, key) = (pki.server.0.clone(), pki.server.1.clone_key());
    let config = ServerConfig::builder_with_provider(provider).with_protocol_versions(&versions).unwrap();
    Arc::new(config.with_client_cert_verifier(verifier).with_single_cert(chain, key).unwrap())
}

/// A modbus-kit device over TLS: `serve_with` wraps each connection; the handshake runs
/// as the connection reads, under the idle timeout.
fn tls_device(
    pki: &Pki,
    idle: Duration,
    suite: Option<SupportedCipherSuite>,
) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let roles = Arc::new(Mutex::new(Vec::new()));
    let config = server_config(pki, &roles, suite);
    let server = TcpServer::bind("127.0.0.1:0").unwrap().with_idle_timeout(idle);
    let addr = server.local_addr().unwrap();
    let mut memory = Mem::new();
    memory.holding_registers_mut()[..2].copy_from_slice(&[230, 50]);
    let device = Arc::new(Mutex::new(memory));
    thread::spawn(move || {
        server.serve_with(&device, move |tcp| {
            let tls = ServerConnection::new(Arc::clone(&config)).map_err(io::Error::other)?;
            Ok(StreamOwned::new(tls, tcp))
        })
    });
    (addr, roles)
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
    let pki = pki("Operator");
    let (addr, roles) = tls_device(&pki, Duration::from_secs(60), None);
    let mut client = TcpClient::connect_with(tls_opener(&pki, addr, true, None), 1).unwrap();

    assert_eq!(client.read_holding_registers(0, 2).unwrap()[..], [230, 50]);
    client.write_single_register(5, 1000).unwrap();
    assert_eq!(client.unit(3).read_holding_registers(5, 1).unwrap()[..], [1000]);
    assert_eq!(roles.lock().unwrap().as_slice(), ["Operator"], "the device saw the role");
    let peer = client.get_ref().conn.peer_certificates().unwrap();
    assert_eq!(peer.len(), 1, "the device's certificate is available to the caller");

    // A lost connection is reopened, TLS included, before the next request.
    client.get_mut().sock.shutdown(std::net::Shutdown::Both).unwrap();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Io(_))));
    assert_eq!(client.read_holding_registers(0, 1).unwrap()[..], [230]);
    // The second handshake resumed the TLS session, so no certificate was sent again: a
    // device that authorizes by role must keep the role with the session ([SEC] §8.4).
    assert_eq!(roles.lock().unwrap().len(), 1, "a resumed session");
    assert!(client.get_ref().conn.peer_certificates().is_some());
}

#[test]
fn a_controller_without_a_certificate_is_refused() {
    let pki = pki("Operator");
    let (addr, roles) = tls_device(&pki, Duration::from_secs(60), None);
    let mut client = TcpClient::connect_with(tls_opener(&pki, addr, false, None), 1).unwrap();
    assert!(matches!(client.read_holding_registers(0, 1), Err(Error::Io(_))));
    assert!(roles.lock().unwrap().is_empty());
}

#[test]
fn a_peer_that_never_completes_the_handshake_is_closed_at_the_idle_timeout() {
    let pki = pki("Operator");
    let (addr, _) = tls_device(&pki, Duration::from_millis(300), None);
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
    let pki = pki("Operator");
    let config = server_config(&pki, &Arc::new(Mutex::new(Vec::new())), None);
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
    let pki = pki("GridServiceSunSpec");
    for suite in [
        aws_lc_rs::cipher_suite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
        aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
    ] {
        let (addr, roles) = tls_device(&pki, Duration::from_secs(60), Some(suite));
        let mut client = TcpClient::connect_with(tls_opener(&pki, addr, true, Some(suite)), 1).unwrap();
        client.write_multiple_registers(0, &[7; 100]).unwrap();
        assert_eq!(client.read_holding_registers(0, 100).unwrap()[..], [7; 100]);
        assert_eq!(client.get_ref().conn.negotiated_cipher_suite(), Some(suite), "{suite:?}");
        assert_eq!(roles.lock().unwrap().as_slice(), ["GridServiceSunSpec"]);
    }
}
