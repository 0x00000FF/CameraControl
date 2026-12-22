//! RFC 3161 requests and the complete check of the answer. Signatures and the
//! certification path are verified by webpki; this module decides what has to
//! be signed by whom.

use std::time::Duration;

use chrono::{DateTime, Utc};
use cms::cert::IssuerAndSerialNumber;
use cms::content_info::{CmsVersion, ContentInfo};
use cms::signed_data::{EncapsulatedContentInfo, SignerIdentifier, SignerInfo};
use der::asn1::{Int, ObjectIdentifier, OctetString, SetOfVec};
use der::{Any, Decode, Encode, Sequence};
use rustls_pki_types::{CertificateDer, SignatureVerificationAlgorithm, TrustAnchor, UnixTime};
use sha2::Digest;
use webpki::{EndEntityCert, KeyUsage, VerifiedPath};
use x509_cert::Certificate;
use x509_cert::ext::pkix::name::{GeneralName, GeneralNames};
use x509_cert::ext::pkix::{ExtendedKeyUsage, KeyUsage as KeyUsageExt, SubjectKeyIdentifier};
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::AlgorithmIdentifierOwned;
use x509_tsp::cmpv2::status::{PkiFailureInfoValues as Fail, PkiStatus, PkiStatusInfo};
use x509_tsp::{MessageImprint, TimeStampReq, TimeStampResp, TspVersion, TstInfo};

use crate::reason::{Reason, Result, clean};
use crate::roots::{self, Custom};

/// Real answers are 1 to 8 KiB.
pub(crate) const MAX_RESPONSE: usize = 64 * 1024;
const MAX_CERTIFICATES: usize = 32;

const fn oid(s: &str) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(s)
}
const SIGNED_DATA: ObjectIdentifier = oid("1.2.840.113549.1.7.2");
const TST_INFO: ObjectIdentifier = oid("1.2.840.113549.1.9.16.1.4");
const CONTENT_TYPE: ObjectIdentifier = oid("1.2.840.113549.1.9.3");
const MESSAGE_DIGEST: ObjectIdentifier = oid("1.2.840.113549.1.9.4");
const SIGNING_CERTIFICATE: ObjectIdentifier = oid("1.2.840.113549.1.9.16.2.12");
const SIGNING_CERTIFICATE_V2: ObjectIdentifier = oid("1.2.840.113549.1.9.16.2.47");
const SHA1: ObjectIdentifier = oid("1.3.14.3.2.26");
const SHA256: ObjectIdentifier = oid("2.16.840.1.101.3.4.2.1");
const SHA384: ObjectIdentifier = oid("2.16.840.1.101.3.4.2.2");
const SHA512: ObjectIdentifier = oid("2.16.840.1.101.3.4.2.3");
const KP_TIME_STAMPING: ObjectIdentifier = oid("1.3.6.1.5.5.7.3.8");
/// `KP_TIME_STAMPING` as webpki wants it: DER without tag and length.
const KP_TIME_STAMPING_DER: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 8];

/// `SignedData` that keeps each certificate byte for byte: hashes are taken over
/// them, and re-encoding could change a certificate that is not strict DER.
#[derive(Sequence)]
struct SignedData {
    #[allow(dead_code)]
    version: CmsVersion,
    #[allow(dead_code)]
    digest_algorithms: Any,
    encap_content_info: EncapsulatedContentInfo,
    #[asn1(context_specific = "0", tag_mode = "IMPLICIT", optional = "true")]
    certificates: Option<SetOfVec<Any>>,
    #[allow(dead_code)]
    #[asn1(context_specific = "1", tag_mode = "IMPLICIT", optional = "true")]
    crls: Option<SetOfVec<Any>>,
    signer_infos: SetOfVec<SignerInfo>,
}

#[derive(Sequence)]
struct IssuerSerial {
    issuer: GeneralNames,
    serial_number: SerialNumber,
}

/// RFC 2634, SHA-1.
#[derive(Sequence)]
struct EssCertId {
    cert_hash: OctetString,
    #[asn1(optional = "true")]
    issuer_serial: Option<IssuerSerial>,
}

/// RFC 5035.
#[derive(Sequence)]
struct EssCertIdV2 {
    /// SHA-256 if absent.
    #[asn1(optional = "true")]
    hash_algorithm: Option<AlgorithmIdentifierOwned>,
    cert_hash: OctetString,
    #[asn1(optional = "true")]
    issuer_serial: Option<IssuerSerial>,
}

#[derive(Sequence)]
struct SigningCertificate {
    certs: Vec<EssCertId>,
    #[allow(dead_code)]
    #[asn1(optional = "true")]
    policies: Option<Any>,
}

#[derive(Sequence)]
struct SigningCertificateV2 {
    certs: Vec<EssCertIdV2>,
    #[allow(dead_code)]
    #[asn1(optional = "true")]
    policies: Option<Any>,
}

/// Hash algorithm and value.
type CertHash = (ObjectIdentifier, Vec<u8>);

/// A token that passed every check.
#[derive(Debug)]
pub(crate) struct Verified {
    pub time: DateTime<Utc>,
    pub signer: String,
    pub root: String,
    /// Signer first, then the intermediates that led to `root_der`.
    pub chain: Vec<Vec<u8>>,
    pub root_der: Vec<u8>,
}

/// A positive 64-bit number: the size every authority accepts.
pub(crate) fn new_nonce() -> Result<[u8; 8]> {
    let mut n = [0; 8];
    getrandom::fill(&mut n).map_err(|e| Reason::Internal {
        detail: format!("random numbers: {e}"),
    })?;
    // No sign bit and no leading zero, so the DER form is these eight bytes.
    n[0] = (n[0] & 0x7f) | 0x40;
    Ok(n)
}

pub(crate) fn request(sha256: &[u8; 32], nonce: &[u8; 8]) -> Result<Vec<u8>> {
    let build = || -> der::Result<Vec<u8>> {
        TimeStampReq {
            version: TspVersion::V1,
            message_imprint: MessageImprint {
                hash_algorithm: AlgorithmIdentifierOwned {
                    oid: SHA256,
                    parameters: Some(Any::null()),
                },
                hashed_message: OctetString::new(sha256.as_slice())?,
            },
            req_policy: None,
            nonce: Some(Int::new(nonce)?),
            cert_req: true,
            extensions: None,
        }
        .to_der()
    };
    build().map_err(|e| Reason::Internal {
        detail: format!("timestamp request: {e}"),
    })
}

/// Checks a `TimeStampResp`. `nonce` is known only right after the request; later
/// checks of a stored proof pass `None`.
pub(crate) fn verify(
    tsr: &[u8],
    sha256: &[u8; 32],
    nonce: Option<&[u8]>,
    ca_pem: Option<&str>,
) -> Result<Verified> {
    if tsr.len() > MAX_RESPONSE {
        return Err(Reason::malformed("too large"));
    }
    let resp = TimeStampResp::from_der(tsr).map_err(Reason::malformed)?;
    if !matches!(
        resp.status.status,
        PkiStatus::Accepted | PkiStatus::GrantedWithMods
    ) {
        return Err(rejected(&resp.status));
    }
    let token = resp
        .time_stamp_token
        .ok_or_else(|| Reason::malformed("granted, but without a token"))?;
    if token.content_type != SIGNED_DATA {
        return Err(Reason::malformed("the token is not CMS SignedData"));
    }
    let ContentInfo { content, .. } = token;
    let signed: SignedData = content.decode_as().map_err(Reason::malformed)?;
    if signed.encap_content_info.econtent_type != TST_INFO {
        return Err(Reason::malformed("the token does not contain a TSTInfo"));
    }
    let tst_der: OctetString = signed
        .encap_content_info
        .econtent
        .as_ref()
        .ok_or_else(|| Reason::malformed("the token has no content"))?
        .decode_as()
        .map_err(Reason::malformed)?;
    let tst = TstInfo::from_der(tst_der.as_bytes()).map_err(Reason::malformed)?;

    if tst.message_imprint.hash_algorithm.oid != SHA256
        || tst.message_imprint.hashed_message.as_bytes() != sha256
    {
        return Err(Reason::DigestMismatch);
    }
    if let Some(nonce) = nonce
        && tst.nonce.as_ref().map(Int::as_bytes) != Some(nonce)
    {
        return Err(Reason::NonceMismatch);
    }
    if tst
        .extensions
        .iter()
        .flat_map(|e| e.iter())
        .any(|e| e.critical)
    {
        return Err(Reason::malformed("unknown critical extension in TSTInfo"));
    }

    let [signer] = signed.signer_infos.as_slice() else {
        return Err(Reason::malformed("a token must have exactly one signer"));
    };
    let certs: Vec<Vec<u8>> = signed
        .certificates
        .iter()
        .flat_map(|c| c.iter())
        .filter(|c| c.header().tag() == der::Tag::Sequence)
        .map(|c| c.to_der().map_err(Reason::malformed))
        .collect::<Result<_>>()?;
    if certs.len() > MAX_CERTIFICATES {
        return Err(Reason::malformed("too many certificates"));
    }
    let (signer_der, signer_cert) = certs
        .iter()
        .filter_map(|der| Some((der, Certificate::from_der(der).ok()?)))
        .find(|(_, cert)| identifies(&signer.sid, cert))
        .ok_or(Reason::SignerCertificateMissing)?;

    let named = check_signature(signer, tst_der.as_bytes(), signer_der, &signer_cert)?;
    check_purpose(&signer_cert)?;

    let since_epoch = tst.gen_time.to_unix_duration();
    let time = i64::try_from(since_epoch.as_secs())
        .ok()
        .and_then(|s| DateTime::from_timestamp(s, since_epoch.subsec_nanos()))
        .ok_or_else(|| Reason::malformed("time out of range"))?;
    check_chain(
        signer_der,
        &signer_cert,
        &certs,
        &named,
        since_epoch,
        time,
        ca_pem,
    )
}

fn rejected(s: &PkiStatusInfo<'_>) -> Reason {
    let status = match s.status {
        PkiStatus::Accepted => "granted",
        PkiStatus::GrantedWithMods => "granted_with_mods",
        PkiStatus::Rejection => "rejection",
        PkiStatus::Waiting => "waiting",
        PkiStatus::RevocationWarning => "revocation_warning",
        PkiStatus::RevocationNotification => "revocation_notification",
        PkiStatus::KeyUpdateWarning => "key_update_warning",
    };
    let failure = s
        .fail_info
        .iter()
        .flat_map(|f| f.into_iter())
        .map(|f| match f {
            Fail::BadAlg => "bad_alg",
            Fail::BadRequest => "bad_request",
            Fail::BadDataFormat => "bad_data_format",
            Fail::TimeNotAvailable => "time_not_available",
            Fail::UnacceptedPolicy => "unaccepted_policy",
            Fail::UnacceptedExtension => "unaccepted_extension",
            Fail::AddInfoNotAvailable => "add_info_not_available",
            Fail::SystemUnavail => "system_unavail",
            Fail::SystemFailure => "system_failure",
            _ => "other",
        })
        .map(str::to_owned)
        .collect();
    let text = s
        .status_string
        .iter()
        .flatten()
        .map(|t| t.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    Reason::Rejected {
        status: status.into(),
        failure,
        text: clean(&text),
    }
}

fn identifies(sid: &SignerIdentifier, cert: &Certificate) -> bool {
    let tbs = cert.tbs_certificate();
    match sid {
        SignerIdentifier::IssuerAndSerialNumber(IssuerAndSerialNumber {
            issuer,
            serial_number,
        }) => issuer == tbs.issuer() && serial_number == tbs.serial_number(),
        SignerIdentifier::SubjectKeyIdentifier(id) => {
            matches!(tbs.get_extension::<SubjectKeyIdentifier>(), Ok(Some((_, ski))) if ski == *id)
        }
    }
}

fn digest(alg: &ObjectIdentifier, data: &[u8]) -> Result<Vec<u8>> {
    Ok(match *alg {
        SHA256 => sha2::Sha256::digest(data).to_vec(),
        SHA384 => sha2::Sha384::digest(data).to_vec(),
        SHA512 => sha2::Sha512::digest(data).to_vec(),
        _ => {
            return Err(Reason::UnsupportedAlgorithm {
                oid: alg.to_string(),
            });
        }
    })
}

/// The signed attributes must name the content type, the digest of the content
/// and the signer's certificate, and the signature must cover them.
///
/// Returns the hashes of the further certificates that the signer names.
fn check_signature(
    signer: &SignerInfo,
    content: &[u8],
    cert_der: &[u8],
    cert: &Certificate,
) -> Result<Vec<CertHash>> {
    let attrs = signer
        .signed_attrs
        .as_ref()
        .ok_or_else(|| Reason::malformed("the token has no signed attributes"))?;
    let attr = |oid: ObjectIdentifier| -> Result<Option<&Any>> {
        let mut found = attrs.iter().filter(|a| a.oid == oid);
        match (found.next(), found.next()) {
            (None, _) => Ok(None),
            (Some(a), None) => match a.values.as_slice() {
                [v] => Ok(Some(v)),
                _ => Err(Reason::malformed(format!(
                    "signed attribute {oid} must have one value"
                ))),
            },
            _ => Err(Reason::malformed(format!(
                "signed attribute {oid} is repeated"
            ))),
        }
    };
    let required = |oid| {
        attr(oid)?.ok_or_else(|| Reason::malformed(format!("signed attribute {oid} is missing")))
    };

    let content_type: ObjectIdentifier = required(CONTENT_TYPE)?
        .decode_as()
        .map_err(Reason::malformed)?;
    if content_type != TST_INFO {
        return Err(Reason::malformed("the signed content type is not TSTInfo"));
    }
    let message_digest: OctetString = required(MESSAGE_DIGEST)?
        .decode_as()
        .map_err(Reason::malformed)?;
    if message_digest.as_bytes() != digest(&signer.digest_alg.oid, content)? {
        return Err(Reason::ContentDigestMismatch);
    }

    let signed = attrs.to_der().map_err(Reason::malformed)?;
    let end_entity_der = CertificateDer::from(cert_der);
    let end_entity = EndEntityCert::try_from(&end_entity_der).map_err(chain_invalid)?;
    let mut matched_key = false;
    let ok = algorithms(signer)?.iter().any(|alg| {
        match end_entity.verify_signature(*alg, &signed, signer.signature.as_bytes()) {
            Ok(()) => true,
            Err(e) => {
                matched_key |= matches!(e, webpki::Error::InvalidSignatureForPublicKey);
                false
            }
        }
    });
    if !ok {
        return Err(if matched_key {
            Reason::SignatureInvalid
        } else {
            let key = cert
                .tbs_certificate()
                .subject_public_key_info()
                .algorithm
                .oid;
            Reason::UnsupportedAlgorithm {
                oid: format!("{} with key {key}", signer.signature_algorithm.oid),
            }
        });
    }

    let v1 = attr(SIGNING_CERTIFICATE)?;
    let v2 = attr(SIGNING_CERTIFICATE_V2)?;
    if v1.is_none() && v2.is_none() {
        return Err(Reason::malformed(
            "the signed attributes do not identify the signer's certificate",
        ));
    }
    let mut others = Vec::new();
    if let Some(v) = v1 {
        let v: SigningCertificate = v.decode_as().map_err(Reason::malformed)?;
        let (id, rest) = v.certs.split_first().ok_or(Reason::CertificateIdMismatch)?;
        if !has_hash(cert_der, &(SHA1, id.cert_hash.as_bytes().to_vec()))?
            || !names(&id.issuer_serial, cert)
        {
            return Err(Reason::CertificateIdMismatch);
        }
        others.extend(
            rest.iter()
                .map(|id| (SHA1, id.cert_hash.as_bytes().to_vec())),
        );
    }
    if let Some(v) = v2 {
        let v: SigningCertificateV2 = v.decode_as().map_err(Reason::malformed)?;
        let (id, rest) = v.certs.split_first().ok_or(Reason::CertificateIdMismatch)?;
        let hash = |id: &EssCertIdV2| {
            (
                id.hash_algorithm.as_ref().map_or(SHA256, |a| a.oid),
                id.cert_hash.as_bytes().to_vec(),
            )
        };
        if !has_hash(cert_der, &hash(id))? || !names(&id.issuer_serial, cert) {
            return Err(Reason::CertificateIdMismatch);
        }
        others.extend(rest.iter().map(hash));
    }
    if others.len() > MAX_CERTIFICATES {
        return Err(Reason::malformed("too many certificate identifiers"));
    }
    Ok(others)
}

/// SHA-1 appears only here, in the older attribute. It binds a certificate to
/// a signature that is itself made with a stronger digest.
fn has_hash(cert_der: &[u8], (alg, hash): &CertHash) -> Result<bool> {
    Ok(*hash
        == match *alg {
            SHA1 => sha1::Sha1::digest(cert_der).to_vec(),
            _ => digest(alg, cert_der)?,
        })
}

fn names(id: &Option<IssuerSerial>, cert: &Certificate) -> bool {
    let Some(id) = id else { return true };
    let tbs = cert.tbs_certificate();
    id.serial_number == *tbs.serial_number()
        && id
            .issuer
            .iter()
            .any(|n| matches!(n, GeneralName::DirectoryName(n) if n == tbs.issuer()))
}

/// Candidates for the signature algorithm; which one applies depends on the key.
fn algorithms(signer: &SignerInfo) -> Result<Vec<&'static dyn SignatureVerificationAlgorithm>> {
    use webpki::aws_lc_rs as a;
    let sig = signer.signature_algorithm.oid.to_string();
    // rsaEncryption, RSASSA-PSS and ecPublicKey do not name the digest.
    let hash = match sig.as_str() {
        "1.2.840.113549.1.1.11" | "1.2.840.10045.4.3.2" => SHA256,
        "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3" => SHA384,
        "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4" => SHA512,
        _ => signer.digest_alg.oid,
    };
    Ok(match (sig.as_str(), hash) {
        ("1.2.840.113549.1.1.1" | "1.2.840.113549.1.1.11", SHA256) => {
            vec![a::RSA_PKCS1_2048_8192_SHA256]
        }
        ("1.2.840.113549.1.1.1" | "1.2.840.113549.1.1.12", SHA384) => {
            vec![a::RSA_PKCS1_2048_8192_SHA384]
        }
        ("1.2.840.113549.1.1.1" | "1.2.840.113549.1.1.13", SHA512) => {
            vec![a::RSA_PKCS1_2048_8192_SHA512]
        }
        ("1.2.840.113549.1.1.10", SHA256) => vec![a::RSA_PSS_2048_8192_SHA256_LEGACY_KEY],
        ("1.2.840.113549.1.1.10", SHA384) => vec![a::RSA_PSS_2048_8192_SHA384_LEGACY_KEY],
        ("1.2.840.113549.1.1.10", SHA512) => vec![a::RSA_PSS_2048_8192_SHA512_LEGACY_KEY],
        ("1.2.840.10045.2.1" | "1.2.840.10045.4.3.2", SHA256) => {
            vec![
                a::ECDSA_P256_SHA256,
                a::ECDSA_P384_SHA256,
                a::ECDSA_P521_SHA256,
            ]
        }
        ("1.2.840.10045.2.1" | "1.2.840.10045.4.3.3", SHA384) => {
            vec![
                a::ECDSA_P256_SHA384,
                a::ECDSA_P384_SHA384,
                a::ECDSA_P521_SHA384,
            ]
        }
        ("1.2.840.10045.2.1" | "1.2.840.10045.4.3.4", SHA512) => {
            vec![
                a::ECDSA_P256_SHA512,
                a::ECDSA_P384_SHA512,
                a::ECDSA_P521_SHA512,
            ]
        }
        ("1.3.101.112", _) => vec![a::ED25519],
        _ => return Err(Reason::UnsupportedAlgorithm { oid: sig }),
    })
}

/// RFC 3161, 2.3: extended key usage critical and nothing but timeStamping.
fn check_purpose(cert: &Certificate) -> Result<()> {
    let tbs = cert.tbs_certificate();
    let only_time_stamping = matches!(tbs.get_extension::<ExtendedKeyUsage>(),
        Ok(Some((true, eku))) if eku.0.as_slice() == [KP_TIME_STAMPING]);
    let may_sign = match tbs.get_extension::<KeyUsageExt>() {
        Ok(None) => true,
        Ok(Some((_, ku))) => ku.digital_signature() || ku.non_repudiation(),
        Err(_) => false,
    };
    if only_time_stamping && may_sign {
        Ok(())
    } else {
        Err(Reason::NotTimestampingCertificate)
    }
}

fn check_chain(
    signer_der: &[u8],
    signer: &Certificate,
    certs: &[Vec<u8>],
    named: &[CertHash],
    since_epoch: Duration,
    time: DateTime<Utc>,
    ca_pem: Option<&str>,
) -> Result<Verified> {
    let custom = Custom::parse(ca_pem)?;
    // webpki does not look at the validity of roots, so leave out the ones that
    // were not valid at that moment.
    let (current, other): (Vec<_>, Vec<_>) =
        roots::PUBLIC.iter().chain(&custom.roots).partition(|r| {
            let v = r.cert.tbs_certificate().validity();
            (v.not_before.to_unix_duration()..=v.not_after.to_unix_duration())
                .contains(&since_epoch)
        });
    let anchors: Vec<TrustAnchor<'_>> = current.iter().map(|r| r.anchor.clone()).collect();
    let intermediates: Vec<CertificateDer<'_>> = certs
        .iter()
        .filter(|c| *c != signer_der)
        .map(|c| CertificateDer::from(c.as_slice()))
        .chain(custom.intermediates.iter().cloned())
        .collect();
    let end_entity_der = CertificateDer::from(signer_der);
    let end_entity = EndEntityCert::try_from(&end_entity_der).map_err(chain_invalid)?;
    let root_of = |anchor: &TrustAnchor<'_>| current.iter().find(|r| r.anchor == *anchor);
    // Some authorities (Sectigo) name their whole chain in the signature. Then it
    // has to be that chain, even if a cross-signed root allows a shorter one.
    // OpenSSL insists on this too.
    let other_path = std::cell::Cell::new(false);
    let is_named_path = |path: &VerifiedPath<'_>| {
        let mut on_path: Vec<Vec<u8>> = path
            .intermediate_certificates()
            .map(|c| c.der().to_vec())
            .collect();
        on_path.push(signer_der.to_vec());
        on_path.extend(root_of(path.anchor()).map(|r| r.der.to_vec()));
        if named
            .iter()
            .all(|n| on_path.iter().any(|c| has_hash(c, n) == Ok(true)))
        {
            Ok(())
        } else {
            other_path.set(true);
            Err(webpki::Error::UnknownIssuer)
        }
    };
    let path = end_entity
        .verify_for_usage(
            webpki::ALL_VERIFICATION_ALGS,
            &anchors,
            &intermediates,
            UnixTime::since_unix_epoch(since_epoch),
            // The signer's own usage is checked more strictly in check_purpose;
            // here it restricts the intermediates.
            KeyUsage::required_if_present(KP_TIME_STAMPING_DER),
            None,
            Some(&is_named_path),
        )
        .map_err(|e| match e {
            _ if other_path.get() => Reason::CertificateIdMismatch,
            webpki::Error::UnknownIssuer => {
                // Name the certificate where the path breaks off.
                let issuer = top_issuer(signer, certs);
                if other
                    .iter()
                    .any(|r| r.cert.tbs_certificate().subject() == &issuer)
                {
                    Reason::CertificateNotValidAtTime { time }
                } else {
                    Reason::UntrustedChain {
                        issuer: clean(&issuer.to_string()),
                    }
                }
            }
            webpki::Error::CertExpired { .. } | webpki::Error::CertNotValidYet { .. } => {
                Reason::CertificateNotValidAtTime { time }
            }
            e => chain_invalid(e),
        })?;

    let mut chain = vec![signer_der.to_vec()];
    for cert in path.intermediate_certificates() {
        let der = cert.der();
        // webpki checks basicConstraints but not keyUsage.
        let parsed = Certificate::from_der(&der).map_err(Reason::malformed)?;
        match parsed.tbs_certificate().get_extension::<KeyUsageExt>() {
            Ok(None) => {}
            Ok(Some((_, ku))) if ku.key_cert_sign() => {}
            _ => {
                return Err(Reason::ChainInvalid {
                    detail: "an issuer may not sign certificates".into(),
                });
            }
        }
        chain.push(der.to_vec());
    }
    let root = root_of(path.anchor()).ok_or_else(|| Reason::Internal {
        detail: "trust anchor not found".into(),
    })?;
    Ok(Verified {
        time,
        signer: clean(&signer.tbs_certificate().subject().to_string()),
        root: clean(&root.cert.tbs_certificate().subject().to_string()),
        chain,
        root_der: root.der.to_vec(),
    })
}

fn top_issuer(signer: &Certificate, certs: &[Vec<u8>]) -> x509_cert::name::Name {
    let certs: Vec<Certificate> = certs
        .iter()
        .filter_map(|c| Certificate::from_der(c).ok())
        .collect();
    let mut issuer = signer.tbs_certificate().issuer();
    for _ in 0..certs.len() {
        let next = certs
            .iter()
            .map(Certificate::tbs_certificate)
            .find(|t| t.subject() == issuer && t.issuer() != issuer);
        let Some(next) = next else { break };
        issuer = next.issuer();
    }
    issuer.clone()
}

fn chain_invalid(e: webpki::Error) -> Reason {
    Reason::ChainInvalid {
        detail: clean(&format!("{e:?}")),
    }
}

#[cfg(test)]
#[path = "rfc3161_tests.rs"]
mod tests;
