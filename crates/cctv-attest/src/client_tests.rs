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
