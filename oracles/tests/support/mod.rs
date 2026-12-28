//! A throwaway PKI for the TLS tests. Each test binary uses a part of it.
#![allow(dead_code)]

use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, CustomExtension, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

/// The Modbus.org role extension ([SEC] R-21, R-22).
const ROLE_OID: [u64; 9] = [1, 3, 6, 1, 4, 1, 50316, 802, 1];

/// A CA, the device's certificate and the controller's, with its role if it has one.
pub struct Pki {
    pub ca: CertificateDer<'static>,
    pub ca_pem: String,
    pub server: (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
    pub client: (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
}

pub fn pki(role: Option<&str>) -> Pki {
    pki_for("localhost", role)
}

/// The device's certificate names `host`.
pub fn pki_for(host: &str, role: Option<&str>) -> Pki {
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
        ca_pem: ca.pem(),
        server: leaf(vec![host.into()], ExtendedKeyUsagePurpose::ServerAuth, None),
        client: leaf(vec![], ExtendedKeyUsagePurpose::ClientAuth, role),
    }
}
