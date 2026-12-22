use super::*;
use data_encoding::HEXLOWER as HEX;

const PENDING_FILE: &[u8] = include_bytes!("../tests/fixtures/pending.ots");

fn file(body: &[u8]) -> Vec<u8> {
    [MAGIC, b"\x01\x08", &[7; 32], body].concat()
}

fn code(body: &[u8]) -> String {
    match Detached::parse(&file(body)).and_then(|d| d.attestations()) {
        Ok(a) => format!("{a:?}"),
        Err(e) => e.code(),
    }
}

/// Made by the reference client with four calendars.
#[test]
fn reference_file_survives_a_round_trip() {
    let f = Detached::parse(PENDING_FILE).unwrap();
    assert_eq!(
        f.digest,
        sha256(include_bytes!("../tests/fixtures/pending.bin"))
    );
    assert_eq!(f.serialize(), PENDING_FILE);
    let mut calendars: Vec<_> = f
        .attestations()
        .unwrap()
        .into_iter()
        .map(|(_, a)| match a {
            Attestation::Pending(uri) => uri,
            a => panic!("{a:?}"),
        })
        .collect();
    calendars.sort();
    assert_eq!(
        calendars,
        [
            "https://alice.btc.calendar.opentimestamps.org",
            "https://bob.btc.calendar.opentimestamps.org",
            "https://btc.calendar.catallaxy.com",
            "https://finney.calendar.eternitywall.com",
        ]
    );
}

#[test]
fn operations() {
    let apply = |op: Op| HEX.encode(&op.apply(b"abc").unwrap());
    assert_eq!(apply(Op::Append(b"d".into())), "61626364");
    assert_eq!(apply(Op::Prepend(b"d".into())), "64616263");
    assert_eq!(apply(Op::Unary(0xf2)), "636261");
    assert_eq!(apply(Op::Unary(0xf3)), HEX.encode(b"616263"));
    assert_eq!(
        apply(Op::Unary(0x02)),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        apply(Op::Unary(0x03)),
        "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"
    );
    assert_eq!(apply(Op::Unary(OP_SHA256)), HEX.encode(&sha256(b"abc")));
    assert_eq!(
        Op::Unary(0x67).apply(b"abc").unwrap_err().code(),
        "unsupported_operation"
    );
}

#[test]
fn malformed_files() {
    let bitcoin = [b"\x00".as_slice(), &BITCOIN, b"\x01\x05"].concat();
    assert_eq!(
        Detached::parse(&file(&bitcoin))
            .unwrap()
            .attestations()
            .unwrap(),
        [(vec![7; 32], Attestation::Bitcoin(5))]
    );
    let unknown = b"\x00ABCDEFGH\x02hi";
    let f = file(unknown);
    assert_eq!(Detached::parse(&f).unwrap().serialize(), f);

    let pending = |uri: &[u8]| {
        let mut p = Vec::new();
        put_varbytes(&mut p, uri);
        let mut out = [b"\x00".as_slice(), &PENDING].concat();
        put_varbytes(&mut out, &p);
        out
    };
    assert!(code(&pending(b"https://a.example")).contains("Pending"));
    let too_deep = [vec![0xf2; 300], bitcoin.clone()].concat();
    // Doubling a message needs one byte each time.
    let growing = [vec![0xf3; 200], bitcoin.clone()].concat();
    let many: Vec<u8> = std::iter::repeat_n([b"\xff".as_slice(), &bitcoin].concat(), 300)
        .flatten()
        .chain(bitcoin.clone())
        .collect();
    for bad in [
        &b""[..],
        b"\x00",
        b"\xff",
        b"\xff\xff",
        b"\x99",
        b"\xf0\x00",
        b"\xf0\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01",
        b"\xf0\xff\xff\xff\x7f",
        b"\x00ABCDEFGH\xff\xff\x7f",
        &[bitcoin.as_slice(), b"x"].concat(),
        &[b"\x00".as_slice(), &BITCOIN, b"\x02\x05\x05"].concat(),
        &[
            b"\x00".as_slice(),
            &BITCOIN,
            b"\x06\xff\xff\xff\xff\xff\x01",
        ]
        .concat(),
        &pending(b"https://a.example/?q"),
        &pending(b"http://a\n"),
        &pending(&[b'a'; 1001]),
        &too_deep,
        &growing,
        &many,
    ] {
        assert_eq!(code(bad), "malformed", "{:?}", &bad[..bad.len().min(20)]);
    }
    for bad in [
        &b""[..],
        b"\x00OpenTime",
        &[MAGIC, b"\x02\x08"].concat(),
        &[MAGIC, b"\x01\x02"].concat(),
        &[MAGIC, b"\x01\x08abc"].concat(),
        &vec![0; MAX_FILE + 1],
    ] {
        assert_eq!(Detached::parse(bad).unwrap_err().code(), "malformed");
    }
}

#[test]
fn damaged_files_never_panic() {
    let complete = {
        let mut f = Detached::parse(PENDING_FILE).unwrap();
        let more = Node::parse(include_bytes!("../tests/fixtures/complete.answer")).unwrap();
        for (commitment, _) in f.attestations().unwrap() {
            f.complete(&commitment, &more).unwrap();
        }
        f.serialize()
    };
    for original in [PENDING_FILE, &complete] {
        for n in 0..original.len() {
            assert!(Detached::parse(&original[..n]).is_err(), "cut at {n}");
        }
        for i in 0..original.len() {
            for flip in [0x01, 0x08, 0x80, 0xff] {
                let mut bad = original.to_vec();
                bad[i] ^= flip;
                if let Ok(f) = Detached::parse(&bad) {
                    let _ = f.attestations();
                    assert_eq!(Detached::parse(&f.serialize()).unwrap(), f);
                }
            }
        }
    }
}

#[test]
fn calendars_named_in_proofs() {
    let own = "https://ots.example:8443/cal";
    for ok in [
        "https://alice.btc.calendar.opentimestamps.org",
        "https://ots.example:8443/x",
    ] {
        known_calendar(ok, own).unwrap();
    }
    for bad in [
        "http://alice.btc.calendar.opentimestamps.org",
        "https://alice.btc.calendar.opentimestamps.org:22",
        "https://calendar.opentimestamps.org.evil.example",
        "https://ots.example",
        "http://127.0.0.1",
        "nonsense",
        "https://user@alice.btc.calendar.opentimestamps.org",
    ] {
        assert_eq!(
            known_calendar(bad, own).unwrap_err().code(),
            "unknown_calendar",
            "{bad}"
        );
    }
}
