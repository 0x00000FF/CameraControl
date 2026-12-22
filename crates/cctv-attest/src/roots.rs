//! Roots a timestamp authority may chain to.
//!
//! The TLS bundles (webpki-roots, Mozilla) are the wrong list: they are vetted
//! for web servers and lack several time stamping roots, for example those of
//! GlobalSign, Sectigo and DigiCert Assured ID. `roots/timestamping.pem` holds
//! roots of known public authorities that the Microsoft root programme accepts
//! for time stamping. Any other authority needs `ca_pem`.

use std::sync::LazyLock;

use der::Decode;
use rustls_pki_types::{CertificateDer, TrustAnchor, pem::PemObject};
use x509_cert::Certificate;

use crate::{Reason, Result};

/// Known to no public programme, so its preset carries it as `ca_pem`.
/// From https://freetsa.org/files/cacert.pem.
pub(crate) const FREETSA_ROOT: &str = include_str!("../roots/freetsa.pem");

pub(crate) struct Root {
    pub der: CertificateDer<'static>,
    pub cert: Certificate,
    pub anchor: TrustAnchor<'static>,
}

impl Root {
    fn new(der: CertificateDer<'static>) -> Result<Self> {
        let bad = |e: &dyn std::fmt::Display| Reason::InvalidCaPem {
            detail: e.to_string(),
        };
        let cert = Certificate::from_der(&der).map_err(|e| bad(&e))?;
        let anchor = webpki::anchor_from_trusted_cert(&der)
            .map_err(|e| bad(&e))?
            .to_owned();
        Ok(Self { der, cert, anchor })
    }
}

pub(crate) static PUBLIC: LazyLock<Vec<Root>> = LazyLock::new(|| {
    CertificateDer::pem_slice_iter(include_bytes!("../roots/timestamping.pem"))
        .map(|c| Root::new(c.expect("embedded PEM")).expect("embedded root"))
        .collect()
});

/// The service's own certificates: self-issued ones are roots, others only help
/// to build the chain, the same rule as `openssl ts -verify -CAfile`.
#[derive(Default)]
pub(crate) struct Custom {
    pub roots: Vec<Root>,
    pub intermediates: Vec<CertificateDer<'static>>,
}

impl Custom {
    pub fn parse(pem: Option<&str>) -> Result<Self> {
        let mut out = Self::default();
        let Some(pem) = pem.filter(|p| !p.trim().is_empty()) else {
            return Ok(out);
        };
        let bad = |detail: &str| Reason::InvalidCaPem {
            detail: detail.into(),
        };
        if pem.len() > 256 * 1024 {
            return Err(bad("larger than 256 KiB"));
        }
        for der in CertificateDer::pem_slice_iter(pem.as_bytes()) {
            let der = der.map_err(|_| bad("not a PEM certificate"))?;
            let root = Root::new(der)?;
            let tbs = root.cert.tbs_certificate();
            if tbs.subject() == tbs.issuer() {
                out.roots.push(root);
            } else {
                out.intermediates.push(root.der);
            }
        }
        if out.roots.is_empty() {
            return Err(bad("no self-signed root certificate in it"));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::HEXUPPER;

    #[test]
    fn embedded_roots_have_the_published_fingerprints() {
        let published: Vec<&str> = include_str!("../roots/timestamping.pem")
            .lines()
            .filter(|l| l.len() == 64 && l.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')))
            .collect();
        let actual: Vec<String> = PUBLIC
            .iter()
            .map(|r| HEXUPPER.encode(&crate::hash::sha256(&r.der)))
            .collect();
        assert_eq!(actual, published);
        assert_eq!(actual.len(), 13);
    }

    #[test]
    fn custom_pem_is_checked() {
        assert!(Custom::parse(None).unwrap().roots.is_empty());
        assert!(Custom::parse(Some(" \n")).unwrap().roots.is_empty());
        assert_eq!(Custom::parse(Some(FREETSA_ROOT)).unwrap().roots.len(), 1);
        for bad in [
            "hello",
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
            "-----BEGIN CERTIFICATE-----\nMII",
        ] {
            assert!(
                matches!(Custom::parse(Some(bad)), Err(Reason::InvalidCaPem { .. })),
                "{bad}"
            );
        }
    }
}
