use cctv_core::config::TimestampKind;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::Reason;

/// `Stamp.status` in docs/API.md. This crate never returns `Queued`; it is
/// there so that the queue can use the same type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StampStatus {
    Queued,
    /// OpenTimestamps proof that is not anchored in a checked Bitcoin block yet.
    Pending,
    Confirmed,
    Failed,
}

/// A proof obtained from one service. Everything needed to check it again,
/// apart from the service's `ca_pem`, is in here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proof {
    pub service_id: String,
    pub kind: TimestampKind,
    /// `Pending` or `Confirmed`.
    pub status: StampStatus,
    /// The attested time: `genTime` of the token, or the time of the Bitcoin block.
    pub time: Option<DateTime<Utc>>,
    pub bitcoin_block: Option<u32>,
    /// The complete `.tsr` or `.ots` file; base64 in JSON.
    #[serde(with = "b64")]
    pub data: Vec<u8>,
    /// Header of `bitcoin_block` as confirmed by the block explorers; hex in JSON.
    #[serde(default, with = "hex_header")]
    pub bitcoin_header: Option<[u8; 80]>,
}

impl Proof {
    pub fn extension(&self) -> &'static str {
        match self.kind {
            TimestampKind::Rfc3161 => "tsr",
            TimestampKind::OpenTimestamps => "ots",
        }
    }
}

/// Result of checking a proof against a digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// True only if every check passed. False with status `Pending` means
    /// "not proven yet", with `Failed` "this proves nothing".
    pub valid: bool,
    pub status: StampStatus,
    pub time: Option<DateTime<Utc>>,
    pub bitcoin_block: Option<u32>,
    /// Set whenever `valid` is false.
    pub reason: Option<Reason>,
    /// Subject of the certificate that signed the token (RFC 3161).
    pub signer: Option<String>,
    /// Subject of the trusted root it chains to (RFC 3161).
    pub root: Option<String>,
}

impl Verdict {
    pub(crate) fn not_valid(status: StampStatus, reason: Reason) -> Self {
        Self {
            valid: false,
            status,
            time: None,
            bitcoin_block: None,
            reason: Some(reason),
            signer: None,
            root: None,
        }
    }
}

mod b64 {
    use data_encoding::BASE64;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64.encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        BASE64
            .decode(String::deserialize(d)?.as_bytes())
            .map_err(D::Error::custom)
    }
}

mod hex_header {
    use data_encoding::HEXLOWER_PERMISSIVE as HEX;
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
    pub fn serialize<S: Serializer>(v: &Option<[u8; 80]>, s: S) -> Result<S::Ok, S::Error> {
        v.map(|h| HEX.encode(&h)).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[u8; 80]>, D::Error> {
        let Some(s) = Option::<String>::deserialize(d)? else {
            return Ok(None);
        };
        let v = HEX.decode(s.as_bytes()).map_err(D::Error::custom)?;
        v.try_into()
            .map(Some)
            .map_err(|_| D::Error::custom("a block header has 80 bytes"))
    }
}
