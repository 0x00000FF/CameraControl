use cctv_core::config::{TimestampAuth, TimestampKind, TimestampService};
use url::Url;

use crate::http::{Answer, Http, Request, check_url};
use crate::ots::{self, Attestation, Detached, Node};
use crate::reason::{Reason, Result};
use crate::roots::Custom;
use crate::types::{Proof, StampStatus, Verdict};
use crate::{bitcoin, rfc3161};

const OTS_ACCEPT: &str = "application/vnd.opentimestamps.v1";

/// Checks the URL, `ca_pem` and `auth` of a service without contacting it. A host name
/// is checked again, after resolution, on every connection.
pub fn check_service(service: &TimestampService) -> Result<()> {
    check_url(&service.url)?;
    Custom::parse(service.ca_pem.as_deref())?;
    check_auth(service)
}

/// The part of [`check_service`] about `auth`.
pub fn check_auth(service: &TimestampService) -> Result<()> {
    if service.auth.is_some() && service.kind != TimestampKind::Rfc3161 {
        return Err(Reason::WrongServiceKind);
    }
    if let Some(TimestampAuth::ClientCert { cert_pem, key_pem }) = &service.auth {
        Http::new(true)?.with_certificate(cert_pem, key_pem)?;
        if !service
            .url
            .trim()
            .to_ascii_lowercase()
            .starts_with("https:")
        {
            return Err(Reason::HttpsRequired);
        }
    }
    Ok(())
}

/// Checks a stored proof without using the network.
///
/// RFC 3161: everything, with the certificate chain as of the attested time.
/// Revocation is not checked. OpenTimestamps: `valid` once the proof leads to
/// the merkle root of the block header that [`Client::upgrade`] obtained from
/// the block explorers; [`Client::verify`] asks them again.
pub fn verify(proof: &Proof, sha256: &[u8; 32], service: &TimestampService) -> Verdict {
    let result = match (proof.kind, service.kind) {
        (TimestampKind::Rfc3161, TimestampKind::Rfc3161) => {
            rfc3161::verify(&proof.data, sha256, None, service.ca_pem.as_deref()).map(|v| Verdict {
                valid: true,
                status: StampStatus::Confirmed,
                time: Some(v.time),
                bitcoin_block: None,
                reason: None,
                signer: Some(v.signer),
                root: Some(v.root),
            })
        }
        (TimestampKind::OpenTimestamps, TimestampKind::OpenTimestamps) => verify_ots(proof, sha256),
        _ => Err(Reason::WrongServiceKind),
    };
    result.unwrap_or_else(|reason| Verdict::not_valid(StampStatus::Failed, reason))
}

fn verify_ots(proof: &Proof, sha256: &[u8; 32]) -> Result<Verdict> {
    let file = Detached::parse(&proof.data)?;
    if file.digest != *sha256 {
        return Err(Reason::DigestMismatch);
    }
    let attestations = file.attestations()?;
    let mut blocks = bitcoin_attestations(&attestations);
    if let (Some(height), Some(header)) = (proof.bitcoin_block, &proof.bitcoin_header) {
        // Two branches may lead to the same block; one that fits is enough.
        let root = bitcoin::merkle_root(header);
        let (commitment, _) = blocks
            .iter()
            .filter(|(_, h)| *h == height)
            .max_by_key(|(msg, _)| *msg == root)
            .ok_or(Reason::MerkleRootMismatch { height })?;
        let time = bitcoin::check(header, height, commitment)?;
        return Ok(Verdict {
            valid: true,
            status: StampStatus::Confirmed,
            time: Some(time),
            bitcoin_block: Some(height),
            reason: None,
            signer: None,
            root: None,
        });
    }
    if !blocks.is_empty() {
        let (_, height) = blocks.swap_remove(0);
        let mut v = Verdict::not_valid(StampStatus::Pending, Reason::BitcoinUnchecked { height });
        v.bitcoin_block = Some(height);
        return Ok(v);
    }
    let calendar = attestations.into_iter().find_map(|(_, a)| match a {
        Attestation::Pending(uri) => Some(uri),
        _ => None,
    });
    match calendar {
        Some(calendar) => Ok(Verdict::not_valid(
            StampStatus::Pending,
            Reason::PendingAttestation { calendar },
        )),
        None => Err(Reason::NoBitcoinAttestation),
    }
}

/// Lowest block, thus earliest time, first.
fn bitcoin_attestations(all: &[(Vec<u8>, Attestation)]) -> Vec<(&[u8], u32)> {
    let mut v: Vec<_> = all
        .iter()
        .filter_map(|(msg, a)| match a {
            Attestation::Bitcoin(h) => Some((msg.as_slice(), *h)),
            _ => None,
        })
        .collect();
    v.sort_by_key(|(_, h)| *h);
    v
}

/// Talks to timestamp services. Cheap to share, no state besides pooled
/// connections. It does not space requests: see [`crate::min_interval`].
pub struct Client {
    http: Http,
    explorers: [String; 2],
}

impl Client {
    pub fn new() -> Result<Self> {
        Ok(Self {
            http: Http::new(true)?,
            explorers: bitcoin::EXPLORERS.map(str::to_owned),
        })
    }

    /// Obtains a proof for a digest. An RFC 3161 token is returned only after
    /// every check including nonce and trusted chain; an OpenTimestamps proof
    /// starts as `Pending`.
    pub async fn stamp(&self, service: &TimestampService, sha256: &[u8; 32]) -> Result<Proof> {
        let url = crate::http::parse_url(&service.url)?;
        match service.kind {
            TimestampKind::Rfc3161 => {
                // Before a request is spent on it.
                Custom::parse(service.ca_pem.as_deref())?;
                let own;
                let (http, basic) = match &service.auth {
                    None => (&self.http, None),
                    Some(TimestampAuth::Basic { username, password }) => {
                        (&self.http, Some((username.as_str(), password.as_str())))
                    }
                    Some(TimestampAuth::ClientCert { cert_pem, key_pem }) => {
                        if url.scheme() != "https" {
                            return Err(Reason::HttpsRequired);
                        }
                        own = self.http.with_certificate(cert_pem, key_pem)?;
                        (&own, None)
                    }
                };
                let nonce = rfc3161::new_nonce()?;
                let body = rfc3161::request(sha256, &nonce)?;
                let data = post(
                    http,
                    Request {
                        url,
                        body: Some(("application/timestamp-query", body)),
                        accept: "application/timestamp-reply",
                        basic,
                        limit: rfc3161::MAX_RESPONSE,
                    },
                )
                .await?;
                let v = rfc3161::verify(&data, sha256, Some(&nonce), service.ca_pem.as_deref())?;
                Ok(Proof {
                    service_id: service.id.clone(),
                    kind: service.kind,
                    status: StampStatus::Confirmed,
                    time: Some(v.time),
                    bitcoin_block: None,
                    data,
                    bitcoin_header: None,
                })
            }
            TimestampKind::OpenTimestamps => {
                let mut nonce = [0; 16];
                getrandom::fill(&mut nonce).map_err(|e| Reason::Internal {
                    detail: format!("random numbers: {e}"),
                })?;
                let (build, submitted) = ots::blind(sha256, nonce);
                let answer = post(
                    &self.http,
                    Request {
                        url: join(&url, "digest"),
                        body: Some(("application/octet-stream", submitted.to_vec())),
                        accept: OTS_ACCEPT,
                        basic: None,
                        limit: ots::MAX_CALENDAR_ANSWER,
                    },
                )
                .await?;
                let file = build(Node::parse(&answer)?);
                let useful = file
                    .attestations()?
                    .iter()
                    .any(|(_, a)| matches!(a, Attestation::Pending(_) | Attestation::Bitcoin(_)));
                if !useful {
                    return Err(Reason::NoBitcoinAttestation);
                }
                Ok(Proof {
                    service_id: service.id.clone(),
                    kind: service.kind,
                    status: StampStatus::Pending,
                    time: None,
                    bitcoin_block: None,
                    data: file.serialize(),
                    bitcoin_header: None,
                })
            }
        }
    }

    /// Asks the calendar whether a pending proof has reached a Bitcoin block, and
    /// if so checks it against the block's header. `None`: nothing new.
    ///
    /// The returned proof can still be `Pending`, when the calendar's part is
    /// complete but the block could not be checked yet; store it all the same.
    pub async fn upgrade(
        &self,
        service: &TimestampService,
        proof: &Proof,
    ) -> Result<Option<Proof>> {
        if proof.kind != TimestampKind::OpenTimestamps || service.kind != proof.kind {
            return Err(Reason::WrongServiceKind);
        }
        if proof.status == StampStatus::Confirmed {
            return Ok(None);
        }
        let mut file = Detached::parse(&proof.data)?;
        let mut changed = false;
        if bitcoin_attestations(&file.attestations()?).is_empty() {
            let mut refused = None;
            for (commitment, attestation) in file.attestations()? {
                let Attestation::Pending(uri) = attestation else {
                    continue;
                };
                match self.ask_calendar(service, &uri, &commitment).await {
                    Ok(Some(more)) => {
                        file.complete(&commitment, &more)?;
                        changed = true;
                    }
                    Ok(None) => {}
                    Err(e) => refused = Some(e),
                }
            }
            if !changed {
                return refused.map_or(Ok(None), Err);
            }
        }

        let attestations = file.attestations()?;
        let blocks = bitcoin_attestations(&attestations);
        let mut out = Proof {
            data: file.serialize(),
            ..proof.clone()
        };
        let mut unverified = None;
        for (commitment, height) in blocks {
            let checked = match bitcoin::header(&self.http, &self.explorers, height).await {
                Ok(header) => {
                    bitcoin::check(&header, height, commitment).map(|time| (header, time))
                }
                Err(e) => Err(e),
            };
            match checked {
                Ok((header, time)) => {
                    out.status = StampStatus::Confirmed;
                    out.time = Some(time);
                    out.bitcoin_block = Some(height);
                    out.bitcoin_header = Some(header);
                    return Ok(Some(out));
                }
                Err(e) => unverified = Some(e),
            }
        }
        match unverified {
            // The calendar's claim is false; keep the pending proof.
            Some(e @ Reason::MerkleRootMismatch { .. }) => Err(e),
            Some(e) if !changed => Err(e),
            _ if !changed || out.data == proof.data => Ok(None),
            _ => Ok(Some(out)),
        }
    }

    /// Like [`verify`], but asks the block explorers for the header again
    /// instead of relying on the stored one.
    pub async fn verify(
        &self,
        proof: &Proof,
        sha256: &[u8; 32],
        service: &TimestampService,
    ) -> Verdict {
        let stored = verify(proof, sha256, service);
        let (true, Some(height)) = (stored.valid, stored.bitcoin_block) else {
            return stored;
        };
        match bitcoin::header(&self.http, &self.explorers, height).await {
            Ok(header) if Some(header) == proof.bitcoin_header => stored,
            Ok(_) => Verdict::not_valid(StampStatus::Failed, Reason::BlockHeaderInvalid { height }),
            Err(reason) => Verdict {
                valid: false,
                status: StampStatus::Pending,
                reason: Some(reason),
                ..stored
            },
        }
    }

    async fn ask_calendar(
        &self,
        service: &TimestampService,
        uri: &str,
        commitment: &[u8],
    ) -> Result<Option<Node>> {
        let url = ots::known_calendar(uri, &service.url)?;
        let path = format!("timestamp/{}", data_encoding::HEXLOWER.encode(commitment));
        let request = Request {
            url: join(&url, &path),
            body: None,
            accept: OTS_ACCEPT,
            basic: None,
            limit: ots::MAX_CALENDAR_ANSWER,
        };
        let Answer::Ok(answer) = self.http.send(request).await? else {
            return Ok(None);
        };
        let more = Node::parse(&answer)?;
        // Calendars also answer with where the commitment has got to so far.
        let mut found = Vec::new();
        more.collect(commitment, &mut found)?;
        Ok((!bitcoin_attestations(&found).is_empty()).then_some(more))
    }
}

async fn post(http: &Http, request: Request<'_>) -> Result<Vec<u8>> {
    let host = request.url.host_str().unwrap_or_default().to_owned();
    match http.send(request).await? {
        Answer::Ok(b) => Ok(b),
        Answer::NotFound => Err(Reason::HttpStatus { host, status: 404 }),
    }
}

fn join(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("{}/{path}", base.path().trim_end_matches('/')));
    url
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
