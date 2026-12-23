//! Bitcoin block headers, checked against public block explorers. Only a block
//! height or hash is ever sent to them.

use chrono::{DateTime, Utc};
use data_encoding::HEXLOWER_PERMISSIVE as HEX;

use crate::hash::sha256;
use crate::http::{Answer, Http, Request, parse_url};
use crate::reason::{Reason, Result};

/// Two operators with the same (Esplora) interface.
pub(crate) const EXPLORERS: [&str; 2] =
    ["https://blockstream.info/api", "https://mempool.space/api"];

/// The network has been far above this since 2020. A made-up header would need
/// about 2^75 hashes to pass.
const MIN_DIFFICULTY: f64 = 1e13;

pub(crate) type Header = [u8; 80];

pub(crate) fn block_hash(h: &Header) -> [u8; 32] {
    let mut hash = sha256(&sha256(h));
    hash.reverse();
    hash
}

pub(crate) fn merkle_root(h: &Header) -> &[u8] {
    &h[36..68]
}

pub(crate) fn time(h: &Header) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(
        i64::from(u32::from_le_bytes([h[68], h[69], h[70], h[71]])),
        0,
    )
}

/// The header carries the proof of work it claims, and that is a serious amount.
pub(crate) fn has_work(h: &Header, min_difficulty: f64) -> bool {
    let bits = u32::from_le_bytes([h[72], h[73], h[74], h[75]]);
    let (exponent, mantissa) = ((bits >> 24) as usize, bits & 0x00ff_ffff);
    if !(4..=32).contains(&exponent) || mantissa == 0 || mantissa > 0x7f_ffff {
        return false;
    }
    let mut target = [0; 32];
    target[32 - exponent..][..3].copy_from_slice(&mantissa.to_be_bytes()[1..]);
    let difficulty = 65535.0 / f64::from(mantissa) * 256f64.powi(29 - exponent as i32);
    block_hash(h) <= target && difficulty >= min_difficulty
}

/// Checks a stored or fetched header against the value a proof commits to.
pub(crate) fn check(h: &Header, height: u32, commitment: &[u8]) -> Result<DateTime<Utc>> {
    if !has_work(h, MIN_DIFFICULTY) {
        return Err(Reason::BlockHeaderInvalid { height });
    }
    if merkle_root(h) != commitment {
        return Err(Reason::MerkleRootMismatch { height });
    }
    time(h).ok_or(Reason::BlockHeaderInvalid { height })
}

async fn text(http: &Http, url: String) -> Result<String> {
    let url = parse_url(&url)?;
    let host = url.host_str().unwrap_or_default().to_owned();
    match http
        .send(Request {
            url,
            body: None,
            accept: "text/plain",
            basic: None,
            limit: 1024,
        })
        .await?
    {
        Answer::Ok(b) => String::from_utf8(b)
            .map(|s| s.trim().to_owned())
            .map_err(Reason::malformed),
        Answer::NotFound => Err(Reason::HttpStatus { host, status: 404 }),
    }
}

async fn fetch(http: &Http, base: &str, height: u32) -> Result<Header> {
    let invalid = || Reason::BlockHeaderInvalid { height };
    let hash = text(http, format!("{base}/block-height/{height}")).await?;
    let hash: [u8; 32] = HEX
        .decode(hash.as_bytes())
        .ok()
        .and_then(|h| h.try_into().ok())
        .ok_or_else(invalid)?;
    let header = text(http, format!("{base}/block/{}/header", HEX.encode(&hash))).await?;
    let header: Header = HEX
        .decode(header.as_bytes())
        .ok()
        .and_then(|h| h.try_into().ok())
        .ok_or_else(invalid)?;
    if block_hash(&header) == hash {
        Ok(header)
    } else {
        Err(invalid())
    }
}

/// The header of a block. Both explorers are asked; if both answer they must
/// agree, and one is enough while the other is down.
pub(crate) async fn header(http: &Http, explorers: &[String; 2], height: u32) -> Result<Header> {
    let (a, b) = tokio::join!(
        fetch(http, &explorers[0], height),
        fetch(http, &explorers[1], height)
    );
    match (a, b) {
        (Ok(a), Ok(b)) if a != b => Err(Reason::ExplorersDisagree { height }),
        // One that gives a wrong header is not merely down.
        (Err(e @ Reason::BlockHeaderInvalid { .. }), _)
        | (_, Err(e @ Reason::BlockHeaderInvalid { .. })) => Err(e),
        (Ok(h), _) | (_, Ok(h)) => Ok(h),
        (Err(e), Err(_)) => Err(e),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn genesis_block() {
        let h: Header = HEX
            .decode(
                b"0100000000000000000000000000000000000000000000000000000000000000000000003ba3edfd7a7b12b27ac72c3e\
                  67768f617fc81bc3888a51323a9fb8aa4b1e5e4a29ab5f49ffff001d1dac2b7c"
                    .iter()
                    .filter(|b| !b.is_ascii_whitespace())
                    .copied()
                    .collect::<Vec<_>>()
                    .as_slice(),
            )
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(
            HEX.encode(&block_hash(&h)),
            "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f"
        );
        assert_eq!(time(&h).unwrap().to_rfc3339(), "2009-01-03T18:15:05+00:00");
        assert!(has_work(&h, 1.0));
        // Genuine work, but anyone can redo that much today.
        assert!(!has_work(&h, MIN_DIFFICULTY));
        let mut bad = h;
        bad[70] ^= 1;
        assert!(!has_work(&bad, 1.0));
        for bits in [[0; 4], [0xff; 4], [0, 0, 0, 33], [1, 0, 0, 3]] {
            let mut bad = h;
            bad[72..76].copy_from_slice(&bits);
            assert!(!has_work(&bad, 0.0));
        }
    }
}
