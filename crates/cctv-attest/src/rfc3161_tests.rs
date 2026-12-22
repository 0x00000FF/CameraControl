use super::*;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../tests/fixtures/", $name)).as_slice()
    };
}

const LOCAL_ROOT: &str = include_str!("../tests/fixtures/local-root.pem");
/// Name, answer, digest, request, private root.
type Recorded = (
    &'static str,
    &'static [u8],
    &'static [u8],
    &'static [u8],
    Option<&'static str>,
);
const PUBLIC: [Recorded; 4] = [
    (
        "digicert",
        fixture!("digicert.tsr"),
        fixture!("digicert.dig"),
        fixture!("digicert.tsq"),
        None,
    ),
    (
        "sectigo",
        fixture!("sectigo.tsr"),
        fixture!("sectigo.dig"),
        fixture!("sectigo.tsq"),
        None,
    ),
    (
        "sslcom",
        fixture!("sslcom.tsr"),
        fixture!("sslcom.dig"),
        fixture!("sslcom.tsq"),
        None,
    ),
    (
        "freetsa",
        fixture!("freetsa.tsr"),
        fixture!("freetsa.dig"),
        fixture!("freetsa.tsq"),
        Some(crate::roots::FREETSA_ROOT),
    ),
];

fn local_digest() -> [u8; 32] {
    fixture!("local.dig").try_into().unwrap()
}

fn nonce(tsq: &[u8]) -> Vec<u8> {
    TimeStampReq::from_der(tsq)
        .unwrap()
        .nonce
        .unwrap()
        .as_bytes()
        .to_vec()
}

fn local(tsr: &[u8]) -> Result<Verified> {
    verify(
        tsr,
        &local_digest(),
        Some(&nonce(fixture!("local.tsq"))),
        Some(LOCAL_ROOT),
    )
}

#[test]
fn recorded_answers_of_public_authorities() {
    for (name, tsr, digest, tsq, ca) in PUBLIC {
        let digest = digest.try_into().unwrap();
        let v =
            verify(tsr, digest, Some(&nonce(tsq)), ca).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            v.time.format("%Y-%m-%d").to_string(),
            "2026-12-22",
            "{name}"
        );
        assert!(!v.chain.is_empty() && !v.signer.is_empty() && !v.root.is_empty());
        verify(tsr, digest, None, ca).unwrap();
    }
    // Sectigo's signature names the chain up to USERTrust, not only its own root.
    let (_, tsr, digest, _, _) = PUBLIC[1];
    let v = verify(tsr, digest.try_into().unwrap(), None, None).unwrap();
    assert!(
        v.root.starts_with("CN=USERTrust RSA") && v.chain.len() == 3,
        "{}",
        v.root
    );
    // Fractions of a second survive.
    let (_, tsr, digest, _, ca) = PUBLIC[3];
    assert_eq!(
        verify(tsr, digest.try_into().unwrap(), None, ca)
            .unwrap()
            .time
            .timestamp_subsec_millis(),
        416
    );
}

#[test]
fn request_is_what_openssl_sends() {
    let tsq = fixture!("local.tsq");
    let nonce: [u8; 8] = nonce(tsq).try_into().unwrap();
    assert_eq!(request(&local_digest(), &nonce).unwrap(), tsq);
    let n = new_nonce().unwrap();
    assert_eq!(super::tests::nonce(&request(&[7; 32], &n).unwrap()), n);
    assert_ne!(n, new_nonce().unwrap());
}

#[test]
fn private_authority_needs_its_root() {
    let tsr = fixture!("local-good.tsr");
    let v = local(tsr).unwrap();
    assert_eq!(
        (v.signer.as_str(), v.root.as_str()),
        ("CN=good,O=Test", "CN=Test Root,O=Test")
    );
    let e = verify(tsr, &local_digest(), None, None).unwrap_err();
    assert_eq!(
        e,
        Reason::UntrustedChain {
            issuer: "CN=Test Root,O=Test".into()
        }
    );
    assert_eq!(
        verify(tsr, &local_digest(), None, Some(crate::roots::FREETSA_ROOT))
            .unwrap_err()
            .code(),
        "untrusted_chain"
    );
    assert_eq!(
        verify(tsr, &local_digest(), None, Some("junk"))
            .unwrap_err()
            .code(),
        "invalid_ca_pem"
    );
}

#[test]
fn wrong_digest_and_nonce() {
    for (_, tsr, digest, _, ca) in PUBLIC {
        assert_eq!(
            verify(tsr, &[1; 32], None, ca).unwrap_err(),
            Reason::DigestMismatch
        );
        assert_eq!(
            verify(tsr, digest.try_into().unwrap(), Some(&[1; 8]), ca).unwrap_err(),
            Reason::NonceMismatch
        );
    }
}

#[test]
fn unsuitable_signers() {
    for (tsr, code) in [
        (fixture!("local-noeku.tsr"), "not_timestamping_certificate"),
        (
            fixture!("local-noncritical.tsr"),
            "not_timestamping_certificate",
        ),
        (fixture!("local-mixed.tsr"), "not_timestamping_certificate"),
        (
            fixture!("local-expired.tsr"),
            "certificate_not_valid_at_time",
        ),
        (fixture!("local-underbad.tsr"), "chain_invalid"),
        (fixture!("local-noess.tsr"), "malformed"),
        (fixture!("local-nocert.tsr"), "signer_certificate_missing"),
    ] {
        assert_eq!(local(tsr).unwrap_err().code(), code);
    }
    let Reason::Rejected {
        status,
        failure,
        text,
    } = local(fixture!("local-rejected.tsr")).unwrap_err()
    else {
        panic!()
    };
    assert_eq!(
        (status.as_str(), failure, text.as_str()),
        (
            "rejection",
            vec!["bad_alg".to_owned()],
            "Message digest algorithm is not supported."
        )
    );
}

fn replace(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let at = data.windows(from.len()).position(|w| w == from).unwrap();
    [&data[..at], to, &data[at + from.len()..]].concat()
}

#[test]
fn tampering_is_found() {
    let tsr = fixture!("local-good.tsr");
    // The signature is the last field.
    let mut bad = tsr.to_vec();
    *bad.last_mut().unwrap() ^= 1;
    assert_eq!(local(&bad).unwrap_err(), Reason::SignatureInvalid);

    // Another time in the token: the signed digest no longer fits.
    let year = |y: &str| [b"\x18\x0f".as_slice(), y.as_bytes()].concat();
    let bad = replace(tsr, &year("2026"), &year("2025"));
    assert_eq!(local(&bad).unwrap_err(), Reason::ContentDigestMismatch);

    // Adjusting the signed digest as well breaks the signature.
    let old = local_parts(tsr);
    let new = local_parts(&bad);
    let bad = replace(&bad, &sha2::Sha256::digest(old), &sha2::Sha256::digest(new));
    assert_eq!(local(&bad).unwrap_err(), Reason::SignatureInvalid);

    // The certificate identifier is part of the signed attributes too.
    let cert = local(tsr).unwrap().chain[0].clone();
    let bad = replace(tsr, &sha2::Sha256::digest(&cert), &[0; 32]);
    assert_eq!(local(&bad).unwrap_err(), Reason::SignatureInvalid);
}

/// The TSTInfo inside a response.
fn local_parts(tsr: &[u8]) -> Vec<u8> {
    let token = TimeStampResp::from_der(tsr)
        .unwrap()
        .time_stamp_token
        .unwrap();
    let signed: SignedData = token.content.decode_as().unwrap();
    signed
        .encap_content_info
        .econtent
        .unwrap()
        .decode_as::<OctetString>()
        .unwrap()
        .as_bytes()
        .to_vec()
}

#[test]
fn damaged_answers_never_panic_or_change_the_time() {
    for (tsr, digest, ca) in [
        (fixture!("local-good.tsr"), local_digest(), Some(LOCAL_ROOT)),
        (
            fixture!("freetsa.tsr"),
            fixture!("freetsa.dig").try_into().unwrap(),
            Some(crate::roots::FREETSA_ROOT),
        ),
    ] {
        let time = verify(tsr, &digest, None, ca).unwrap().time;
        for n in 0..tsr.len() {
            assert!(verify(&tsr[..n], &digest, None, ca).is_err(), "cut at {n}");
        }
        for i in 0..tsr.len() {
            for flip in [0x01, 0x80, 0xff] {
                let mut bad = tsr.to_vec();
                bad[i] ^= flip;
                // Unsigned parts such as the status may change without harm.
                if let Ok(v) = verify(&bad, &digest, None, ca) {
                    assert_eq!(v.time, time, "byte {i}");
                }
            }
        }
        let mut long = tsr.to_vec();
        long.push(0);
        assert_eq!(
            verify(&long, &digest, None, ca).unwrap_err().code(),
            "malformed"
        );
    }
    for bad in [
        &b""[..],
        b"\x30",
        b"\x30\x84\xff\xff\xff\xff",
        b"\x30\x80\x00\x00",
        b"<html>not found</html>",
        &[0x30; 5000],
        &[0xa0; 60000],
        &vec![0; MAX_RESPONSE + 1],
    ] {
        assert_eq!(
            verify(bad, &[0; 32], None, None).unwrap_err().code(),
            "malformed"
        );
    }
}
