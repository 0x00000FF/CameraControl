use super::*;
use crate::http::tests::{http, serve};

fn service(kind: TimestampKind, url: &str) -> TimestampService {
    TimestampService {
        id: "x".into(),
        name: "X".into(),
        kind,
        url: url.into(),
        enabled: true,
        ca_pem: None,
        auth: None,
    }
}

/// A client that may talk to the test server on loopback.
fn client(explorers: [&str; 2]) -> Client {
    Client {
        http: Http::new(false).unwrap(),
        explorers: explorers.map(str::to_owned),
    }
}

const NOWHERE: [&str; 2] = ["http://127.0.0.1:1", "http://127.0.0.1:1"];

fn body(request: &[u8]) -> &[u8] {
    let at = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    &request[at + 4..]
}

#[tokio::test]
async fn a_replayed_token_is_refused() {
    let tsr = include_bytes!("../tests/fixtures/digicert.tsr");
    let digest = include_bytes!("../tests/fixtures/digicert.dig");
    let (url, task) = serve(vec![http("200 OK", tsr)]).await;
    let e = client(NOWHERE)
        .stamp(&service(TimestampKind::Rfc3161, &url), digest)
        .await
        .unwrap_err();
    assert_eq!(e, Reason::NonceMismatch);
    let requests = task.await.unwrap();
    let head = String::from_utf8_lossy(&requests[0]).to_lowercase();
    assert!(
        head.starts_with("post / http/1.1")
            && head.contains("content-type: application/timestamp-query")
    );
    assert!(body(&requests[0]).windows(32).any(|w| w == digest));
}

#[tokio::test]
async fn public_client_does_not_reach_loopback() {
    let c = Client::new().unwrap();
    for (kind, url) in [
        (TimestampKind::Rfc3161, "http://127.0.0.1:1/"),
        (TimestampKind::OpenTimestamps, "http://localhost:1/"),
        (TimestampKind::Rfc3161, "http://[::1]/"),
    ] {
        assert_eq!(
            c.stamp(&service(kind, url), &[0; 32])
                .await
                .unwrap_err()
                .code(),
            "address_refused"
        );
    }
}

#[tokio::test]
async fn pending_proof() {
    let answer = [
        b"\x00\x83\xdf\xe3\x0d\x2e\xf9\x0c\x8e\x12\x11".as_slice(),
        b"https://a.example",
    ]
    .concat();
    let (url, task) = serve(vec![http("200 OK", &answer), http("200 OK", b"\x00junk")]).await;
    let c = client(NOWHERE);
    let s = service(TimestampKind::OpenTimestamps, &format!("{url}/base/"));
    let digest = [9; 32];
    let p = c.stamp(&s, &digest).await.unwrap();
    assert_eq!(
        (p.status, p.time, p.bitcoin_block),
        (StampStatus::Pending, None, None)
    );
    assert_eq!(c.stamp(&s, &digest).await.unwrap_err().code(), "malformed");

    let v = verify(&p, &digest, &s);
    assert!(!v.valid);
    assert_eq!(v.status, StampStatus::Pending);
    assert_eq!(
        v.reason,
        Some(Reason::PendingAttestation {
            calendar: "https://a.example".into()
        })
    );
    let v = verify(&p, &[8; 32], &s);
    assert_eq!(
        (v.status, v.reason),
        (StampStatus::Failed, Some(Reason::DigestMismatch))
    );
    // The calendar named in the answer is not one of ours.
    assert_eq!(
        c.upgrade(&s, &p).await.unwrap_err().code(),
        "unknown_calendar"
    );

    // What was submitted is not the digest, but follows from it.
    let requests = task.await.unwrap();
    assert!(requests[0].starts_with(b"POST /base/digest HTTP/1.1"));
    let submitted = body(&requests[0]);
    assert_eq!(
        Detached::parse(&p.data).unwrap().attestations().unwrap()[0].0,
        submitted
    );
    assert_ne!(submitted, digest);
    assert_ne!(submitted, body(&requests[1]));

    let json = serde_json::to_string(&p).unwrap();
    assert_eq!(serde_json::from_str::<Proof>(&json).unwrap(), p);
}

const CALENDAR: &str = "https://alice.btc.calendar.opentimestamps.org";
const ANSWER: &[u8] = include_bytes!("../tests/fixtures/complete.answer");
const HEADER: &str = include_str!("../tests/fixtures/complete.header");

/// A real stamp of `pending.bin` with the calendar's real answer a few hours
/// later, and the header of the block it leads to. Only the calendar's address
/// is replaced by the test server's.
fn recorded(calendar: &str) -> (Proof, [u8; 32], u32) {
    let mut file = Detached::parse(include_bytes!("../tests/fixtures/pending.ots")).unwrap();
    fn redirect(node: &mut Node, to: &str) {
        node.attestations.retain_mut(|a| match a {
            Attestation::Pending(uri) if uri == CALENDAR => {
                *uri = to.into();
                true
            }
            _ => false,
        });
        node.ops.iter_mut().for_each(|(_, n)| redirect(n, to));
        node.ops
            .retain(|(_, n)| !n.ops.is_empty() || !n.attestations.is_empty());
    }
    redirect(&mut file.root, calendar);
    let (commitment, _) = file.attestations().unwrap().remove(0);
    let mut end = Vec::new();
    Node::parse(ANSWER)
        .unwrap()
        .collect(&commitment, &mut end)
        .unwrap();
    let height = bitcoin_attestations(&end)[0].1;
    let proof = Proof {
        service_id: "x".into(),
        kind: TimestampKind::OpenTimestamps,
        status: StampStatus::Pending,
        time: None,
        bitcoin_block: None,
        data: file.serialize(),
        bitcoin_header: None,
    };
    (proof, file.digest, height)
}

fn block_hash() -> String {
    let h: [u8; 80] = data_encoding::HEXLOWER
        .decode(HEADER.trim().as_bytes())
        .unwrap()
        .try_into()
        .unwrap();
    data_encoding::HEXLOWER.encode(&bitcoin::block_hash(&h))
}

fn explorer() -> Vec<Vec<u8>> {
    vec![
        http("200 OK", block_hash().as_bytes()),
        http("200 OK", HEADER.as_bytes()),
    ]
}

#[tokio::test]
async fn upgrade_to_a_checked_block() {
    let (calendar, calendar_task) = serve(vec![
        http("404 Not Found", b"Pending"),
        http("200 OK", ANSWER),
    ])
    .await;
    let (a, a_task) = serve(explorer()).await;
    let (b, _) = serve(explorer()).await;
    let c = client([&a, &b]);
    let s = service(TimestampKind::OpenTimestamps, &calendar);
    let (p, digest, height) = recorded(&calendar);

    assert_eq!(c.upgrade(&s, &p).await, Ok(None));
    let done = c.upgrade(&s, &p).await.unwrap().unwrap();
    assert_eq!(
        (done.status, done.bitcoin_block),
        (StampStatus::Confirmed, Some(height))
    );
    assert_eq!(done.time.unwrap().format("%Y-%m").to_string(), "2026-12");
    let v = verify(&done, &digest, &s);
    assert!(v.valid);
    assert_eq!(
        (v.status, v.time, v.bitcoin_block, v.reason),
        (done.status, done.time, Some(height), None)
    );
    assert_eq!(
        serde_json::from_str::<Proof>(&serde_json::to_string(&done).unwrap()).unwrap(),
        done
    );
    assert_eq!(
        verify(&done, &[0; 32], &s).reason,
        Some(Reason::DigestMismatch)
    );
    assert_eq!(c.upgrade(&s, &done).await, Ok(None));

    // Explorers learn a height and a hash, nothing else.
    for (request, path) in a_task.await.unwrap().iter().zip([
        format!("/block-height/{height}"),
        format!("/block/{}/header", block_hash()),
    ]) {
        assert!(request.starts_with(format!("GET {path} HTTP/1.1").as_bytes()));
        assert!(body(request).is_empty());
    }
    drop(calendar_task);

    // Both explorers down now: a new check is not possible, the stored one still is.
    let v = client(NOWHERE).verify(&done, &digest, &s).await;
    assert_eq!(
        (v.valid, v.status, v.time),
        (false, StampStatus::Pending, done.time)
    );

    // A header that was tampered with, or none.
    let mut bad = done.clone();
    bad.bitcoin_header.as_mut().unwrap()[70] ^= 1;
    assert_eq!(
        verify(&bad, &digest, &s).reason,
        Some(Reason::BlockHeaderInvalid { height })
    );
    bad.bitcoin_header = None;
    let v = verify(&bad, &digest, &s);
    assert_eq!(
        (v.valid, v.status, v.reason),
        (
            false,
            StampStatus::Pending,
            Some(Reason::BitcoinUnchecked { height })
        )
    );

    // In the bundle, for `ots verify`.
    let zip = crate::bundle("a.mp4", &digest, &[(&s, &done)]).unwrap();
    let text = String::from_utf8_lossy(&zip);
    assert!(
        text.contains("ots --no-bitcoin verify -f a.mp4 1-x.ots") && text.contains(&block_hash())
    );
}

#[tokio::test]
async fn explorers_down_or_wrong() {
    let (calendar, _) = serve(vec![
        http("200 OK", ANSWER),
        http("200 OK", ANSWER),
        http("200 OK", ANSWER),
    ])
    .await;
    let s = service(TimestampKind::OpenTimestamps, &calendar);
    let (p, digest, height) = recorded(&calendar);

    // The calendar's part is kept while no explorer answers.
    let half = client(NOWHERE).upgrade(&s, &p).await.unwrap().unwrap();
    assert_eq!(
        (half.status, half.bitcoin_block),
        (StampStatus::Pending, None)
    );
    assert_eq!(
        verify(&half, &digest, &s).reason,
        Some(Reason::BitcoinUnchecked { height })
    );
    assert_eq!(
        client(NOWHERE).upgrade(&s, &half).await.unwrap_err().code(),
        "connection_failed"
    );

    // One explorer is enough while the other is down.
    let (a, _) = serve(explorer()).await;
    let done = client([&a, NOWHERE[1]])
        .upgrade(&s, &half)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.status, StampStatus::Confirmed);

    // One that contradicts itself is not.
    let (a, _) = serve(explorer()).await;
    let (b, _) = serve(vec![
        http("200 OK", &[b'0'; 64]),
        http("200 OK", HEADER.as_bytes()),
    ])
    .await;
    assert_eq!(
        client([&a, &b]).upgrade(&s, &half).await,
        Err(Reason::BlockHeaderInvalid { height })
    );
}

#[test]
fn services_and_proofs_must_match() {
    let s = service(TimestampKind::Rfc3161, "https://tsa.example");
    let p = Proof {
        service_id: "x".into(),
        kind: TimestampKind::OpenTimestamps,
        status: StampStatus::Pending,
        time: None,
        bitcoin_block: None,
        data: Vec::new(),
        bitcoin_header: None,
    };
    assert_eq!(
        verify(&p, &[0; 32], &s).reason,
        Some(Reason::WrongServiceKind)
    );
    let v = verify(
        &Proof {
            kind: TimestampKind::Rfc3161,
            ..p
        },
        &[0; 32],
        &s,
    );
    assert_eq!((v.valid, v.status), (false, StampStatus::Failed));
}

// Live tests: `cargo test -p cctv-attest -- --ignored --nocapture live`.
// They send random digests to the public services, spaced out.

fn random() -> [u8; 32] {
    let mut d = [0; 32];
    getrandom::fill(&mut d).unwrap();
    d
}

#[tokio::test]
#[ignore = "contacts public services"]
async fn live_presets() {
    let c = Client::new().unwrap();
    let mut failed = Vec::new();
    for s in crate::presets() {
        for round in 0..3 {
            if round > 0 {
                tokio::time::sleep(crate::min_interval(&s)).await;
            }
            let digest = random();
            let started = std::time::Instant::now();
            match c.stamp(&s, &digest).await {
                Ok(p) => {
                    let v = verify(&p, &digest, &s);
                    println!(
                        "{:<17} {:>5} ms {:?} {:?} {:?}",
                        s.id,
                        started.elapsed().as_millis(),
                        v.status,
                        v.time,
                        v.root
                    );
                    assert_eq!(v.status, p.status);
                    assert_eq!(v.valid, s.kind == TimestampKind::Rfc3161);
                    if s.kind == TimestampKind::OpenTimestamps {
                        // Known to the calendar, but not in a block yet.
                        assert_eq!(c.upgrade(&s, &p).await, Ok(None));
                    }
                }
                Err(e) => {
                    println!("{:<17} {e}", s.id);
                    failed.push(s.id.clone());
                }
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

/// Stamps `$ATTEST_DIR/recording.mp4` with every preset and writes the bundle next
/// to it. Run again hours later, it upgrades the proofs it finds there.
#[tokio::test]
#[ignore = "contacts public services"]
async fn live_bundle() {
    let dir = std::path::PathBuf::from(std::env::var_os("ATTEST_DIR").expect("ATTEST_DIR"));
    let digest = crate::hash_file(&dir.join("recording.mp4")).unwrap();
    let store = dir.join("proofs.json");
    let c = Client::new().unwrap();
    let presets = crate::presets();
    let mut proofs: Vec<Proof> = match std::fs::read(&store) {
        Ok(json) => serde_json::from_slice(&json).unwrap(),
        Err(_) => {
            let mut v = Vec::new();
            for s in &presets {
                v.push(c.stamp(s, &digest).await.unwrap());
            }
            v
        }
    };
    for p in &mut proofs {
        let s = presets.iter().find(|s| s.id == p.service_id).unwrap();
        if p.status == StampStatus::Pending
            && let Some(better) = c.upgrade(s, p).await.unwrap()
        {
            *p = better;
        }
        let v = c.verify(p, &digest, s).await;
        println!(
            "{:<17} {:?} {:?} {:?} {:?}",
            s.id, v.status, v.time, v.bitcoin_block, v.reason
        );
        assert_eq!(v.valid, p.status == StampStatus::Confirmed);
    }
    std::fs::write(&store, serde_json::to_vec_pretty(&proofs).unwrap()).unwrap();
    let pairs: Vec<_> = proofs
        .iter()
        .map(|p| (presets.iter().find(|s| s.id == p.service_id).unwrap(), p))
        .collect();
    std::fs::write(
        dir.join("proof.zip"),
        crate::bundle("recording.mp4", &digest, &pairs).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn basic_login_is_sent_to_the_authority_only() {
    let (url, task) = serve(vec![http("401 Unauthorized", b""), http("500 Oops", b"")]).await;
    let mut s = service(TimestampKind::Rfc3161, &url);
    s.auth = Some(TimestampAuth::Basic {
        username: "Aladdin".into(),
        password: "open sesame".into(),
    });
    let c = client(NOWHERE);
    let e = c.stamp(&s, &[0; 32]).await.unwrap_err();
    assert!(matches!(e, Reason::HttpStatus { status: 401, .. }), "{e}");
    s.auth = None;
    c.stamp(&s, &[0; 32]).await.unwrap_err();
    let requests = task.await.unwrap();
    let heads: Vec<_> = requests
        .iter()
        .map(|r| String::from_utf8_lossy(r).into_owned())
        .collect();
    // From RFC 7617.
    assert!(heads[0].contains(": Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==\r\n"));
    assert!(!heads[1].to_lowercase().contains("authorization"));
}

#[tokio::test]
async fn unusable_client_certificates_are_refused() {
    let cert = include_str!("../tests/fixtures/local-root.pem");
    let (own_cert, own_key) = crate::http::tests::certificate("own");
    let cases = [
        ("hello", own_key.as_str(), "invalid_client_cert"),
        (
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
            &own_key,
            "invalid_client_cert",
        ),
        // It would be shown in the settings.
        (
            &format!("{own_cert}{own_key}"),
            &own_key,
            "invalid_client_cert",
        ),
        (&own_cert, "", "invalid_client_key"),
        (&own_cert, "sesame", "invalid_client_key"),
        (
            &own_cert,
            "-----BEGIN PRIVATE KEY-----\nc2VzYW1l\n-----END PRIVATE KEY-----\n",
            "invalid_client_key",
        ),
        (
            &own_cert,
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nc2VzYW1l\n-----END ENCRYPTED PRIVATE KEY-----\n",
            "invalid_client_key",
        ),
        // Of another certificate.
        (cert, &own_key, "invalid_client_key"),
    ];
    let mut s = service(TimestampKind::Rfc3161, "https://tsa.example/");
    for (cert_pem, key_pem, code) in cases {
        s.auth = Some(TimestampAuth::ClientCert {
            cert_pem: cert_pem.into(),
            key_pem: key_pem.into(),
        });
        let e = check_service(&s).unwrap_err();
        assert_eq!(e.code(), code, "{e}");
        assert!(!e.to_string().contains("sesame") && !e.to_string().contains("c2Vz"));
        // Nothing is sent; the client could not reach this address anyway.
        assert_eq!(
            client(NOWHERE)
                .stamp(&s, &[0; 32])
                .await
                .unwrap_err()
                .code(),
            code
        );
    }
    s.auth = Some(TimestampAuth::ClientCert {
        cert_pem: own_cert,
        key_pem: own_key,
    });
    check_service(&s).unwrap();
    // The guard holds for this client too.
    s.url = "https://localhost:1/".into();
    let e = Client::new()
        .unwrap()
        .stamp(&s, &[0; 32])
        .await
        .unwrap_err();
    assert_eq!(e.code(), "address_refused");
    s.url = "http://tsa.example/".into();
    assert_eq!(check_service(&s).unwrap_err(), Reason::HttpsRequired);
    s.kind = TimestampKind::OpenTimestamps;
    assert_eq!(check_service(&s).unwrap_err(), Reason::WrongServiceKind);
}
