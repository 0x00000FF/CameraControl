//! Why something failed or is not (yet) proven, in a form that can be translated.

use serde::ser::{Error as _, SerializeMap};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Serialises as `{"code": "...", "params": {...}, "message": "..."}`. `code` and
/// the parameter names are stable; `message` is English and for logs or as a
/// fallback. Text that came from a remote service is cut short and stripped of
/// control characters.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "code",
    content = "params",
    rename_all = "snake_case"
)]
#[non_exhaustive]
pub enum Reason {
    // Configuration
    #[error("the service URL is not valid: {detail}")]
    InvalidUrl { detail: String },
    #[error("only http and https URLs are supported, not {scheme}")]
    UnsupportedScheme { scheme: String },
    #[error("the service URL must not contain a user name or password")]
    CredentialsInUrl,
    #[error("the CA certificate is not usable: {detail}")]
    InvalidCaPem { detail: String },
    #[error("the client certificate is not usable: {detail}")]
    InvalidClientCert { detail: String },
    #[error("the key of the client certificate is not usable: {detail}")]
    InvalidClientKey { detail: String },
    #[error("a client certificate needs an https URL")]
    HttpsRequired,
    #[error("the operation does not apply to this kind of service")]
    WrongServiceKind,

    // Network
    #[error("{host} is a loopback, link-local, metadata or otherwise refused address")]
    AddressRefused { host: String },
    #[error("could not resolve {host}")]
    DnsFailed { host: String },
    #[error("no answer from {host} in time")]
    Timeout { host: String },
    #[error("could not connect to {host}: {detail}")]
    ConnectionFailed { host: String, detail: String },
    #[error("{host} answered with HTTP status {status}")]
    HttpStatus { host: String, status: u16 },
    #[error("{host} redirects elsewhere (HTTP {status}); redirects are not followed")]
    RedirectRefused { host: String, status: u16 },
    #[error("{host} asks for fewer requests")]
    RateLimited {
        host: String,
        retry_after_s: Option<u64>,
    },
    #[error("the answer from {host} is larger than {limit_bytes} bytes")]
    ResponseTooLarge { host: String, limit_bytes: u64 },
    #[error("internal error: {detail}")]
    Internal { detail: String },

    // Both kinds of proof
    #[error("the proof is malformed: {detail}")]
    Malformed { detail: String },
    #[error("the proof is for a different digest")]
    DigestMismatch,

    // RFC 3161
    #[error("the timestamp authority refused the request: {status} {failure:?} {text}")]
    Rejected {
        status: String,
        failure: Vec<String>,
        text: String,
    },
    #[error("the token does not contain the nonce of the request")]
    NonceMismatch,
    #[error("algorithm {oid} is not supported")]
    UnsupportedAlgorithm { oid: String },
    #[error("the token does not contain the certificate of its signer")]
    SignerCertificateMissing,
    #[error("the signature of the timestamp token is wrong")]
    SignatureInvalid,
    #[error("the signed message digest does not match the token content")]
    ContentDigestMismatch,
    #[error("the certificates named in the signature are not the ones of the signer")]
    CertificateIdMismatch,
    #[error("the signer's certificate is not reserved for time stamping")]
    NotTimestampingCertificate,
    #[error("no trusted root for the certificate issued by \"{issuer}\"")]
    UntrustedChain { issuer: String },
    #[error("a certificate was not valid at the time of the stamp ({time})")]
    CertificateNotValidAtTime { time: chrono::DateTime<chrono::Utc> },
    #[error("the certificate chain is not acceptable: {detail}")]
    ChainInvalid { detail: String },

    // OpenTimestamps
    #[error("waiting for {calendar} to commit to the Bitcoin block chain")]
    PendingAttestation { calendar: String },
    #[error("the proof contains no Bitcoin attestation")]
    NoBitcoinAttestation,
    #[error("the proof uses operation {op}, which is not supported")]
    UnsupportedOperation { op: String },
    #[error("the proof names an unknown calendar: {calendar}")]
    UnknownCalendar { calendar: String },
    #[error("the proof points to Bitcoin block {height}, which has not been checked yet")]
    BitcoinUnchecked { height: u32 },
    #[error("block explorers disagree about Bitcoin block {height}")]
    ExplorersDisagree { height: u32 },
    #[error("the header given for Bitcoin block {height} is not genuine")]
    BlockHeaderInvalid { height: u32 },
    #[error("the proof does not lead to the merkle root of Bitcoin block {height}")]
    MerkleRootMismatch { height: u32 },
}

pub type Result<T, E = Reason> = std::result::Result<T, E>;

impl Reason {
    /// The same request may succeed later without anyone changing anything.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::DnsFailed { .. }
            | Self::Timeout { .. }
            | Self::ConnectionFailed { .. }
            | Self::RateLimited { .. }
            | Self::PendingAttestation { .. }
            | Self::BitcoinUnchecked { .. }
            | Self::ExplorersDisagree { .. }
            | Self::BlockHeaderInvalid { .. }
            // A garbled or stale answer; the next one is a new token.
            | Self::Malformed { .. }
            | Self::NonceMismatch => true,
            Self::HttpStatus { status, .. } => *status == 408 || *status >= 500,
            Self::Rejected { failure, .. } => {
                failure.iter().any(|f| matches!(f.as_str(), "time_not_available" | "system_failure" | "system_unavail"))
            }
            _ => false,
        }
    }

    /// The stable snake_case identifier.
    pub fn code(&self) -> String {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(m)) => m
                .get("code")
                .and_then(|c| c.as_str())
                .unwrap_or_default()
                .to_owned(),
            _ => String::new(),
        }
    }

    pub(crate) fn malformed(detail: impl std::fmt::Display) -> Self {
        Self::Malformed {
            detail: clean(&detail.to_string()),
        }
    }
}

impl Serialize for Reason {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let v = Reason::serialize(self, serde_json::value::Serializer).map_err(S::Error::custom)?;
        let mut m = s.serialize_map(Some(3))?;
        m.serialize_entry("code", &v["code"])?;
        m.serialize_entry("params", v.get("params").unwrap_or(&serde_json::json!({})))?;
        m.serialize_entry("message", &self.to_string())?;
        m.end()
    }
}

impl<'de> Deserialize<'de> for Reason {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let mut m = serde_json::Map::deserialize(d)?;
        m.remove("message");
        if m.get("params")
            .and_then(|p| p.as_object())
            .is_some_and(|p| p.is_empty())
        {
            m.remove("params");
        }
        Reason::deserialize(serde_json::Value::Object(m)).map_err(serde::de::Error::custom)
    }
}

/// Makes text from outside fit for logs and messages.
pub(crate) fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_form_is_stable() {
        let r = Reason::HttpStatus {
            host: "tsa.example".into(),
            status: 503,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"code": "http_status", "params": {"host": "tsa.example", "status": 503},
                "message": "tsa.example answered with HTTP status 503"})
        );
        assert_eq!(serde_json::from_value::<Reason>(v).unwrap(), r);
        let v = serde_json::to_value(Reason::NonceMismatch).unwrap();
        assert_eq!(
            (&v["code"], &v["params"]),
            (&"nonce_mismatch".into(), &serde_json::json!({}))
        );
        assert_eq!(
            serde_json::from_value::<Reason>(v).unwrap(),
            Reason::NonceMismatch
        );
        assert_eq!(Reason::NonceMismatch.code(), "nonce_mismatch");
    }
}
