use super::*;
use crate::types::StampStatus;
use cctv_core::config::TimestampKind;
use std::io::Read;

fn service(id: &str, kind: TimestampKind, ca: Option<&str>) -> TimestampService {
    TimestampService {
        id: id.into(),
        name: id.to_uppercase(),
        kind,
        url: "https://x.example".into(),
        enabled: true,
        ca_pem: ca.map(str::to_owned),
        auth: None,
    }
}

fn proof(kind: TimestampKind, data: &[u8]) -> Proof {
    Proof {
        service_id: "x".into(),
        kind,
        status: StampStatus::Pending,
        time: None,
        bitcoin_block: None,
        data: data.into(),
        bitcoin_header: None,
    }
}

#[test]
fn contents() {
    let digest: [u8; 32] = *include_bytes!("../tests/fixtures/freetsa.dig");
    let free = service(
        "freetsa",
        TimestampKind::Rfc3161,
        Some(crate::roots::FREETSA_ROOT),
    );
    let token = proof(
        TimestampKind::Rfc3161,
        include_bytes!("../tests/fixtures/freetsa.tsr"),
    );
    let unknown = service("../evil id", TimestampKind::Rfc3161, None);
    let zip = bundle(
        "dir/녹화 1;rm.mp4",
        &digest,
        &[(&free, &token), (&unknown, &token)],
    )
    .unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    assert_eq!(
        names,
        [
            "녹화_1_rm.mp4.sha256",
            "1-freetsa.tsr",
            "1-freetsa.chain.pem",
            "1-freetsa.root.pem",
            "2-evilid.tsr",
            "README.ko.txt",
            "README.en.txt",
            "README.ja.txt",
        ]
    );
    let mut read = |name: &str| {
        let mut s = String::new();
        zip.by_name(name).unwrap().read_to_string(&mut s).unwrap();
        s
    };
    assert_eq!(
        read("녹화_1_rm.mp4.sha256"),
        format!("{}  녹화_1_rm.mp4\n", HEXLOWER.encode(&digest))
    );
    // The same bytes in the same wrapping as the published file.
    assert!(crate::roots::FREETSA_ROOT.contains(read("1-freetsa.root.pem").trim()));
    for lang in ["ko", "en", "ja"] {
        let text = read(&format!("README.{lang}.txt"));
        assert!(text.contains(
            "openssl ts -verify -data 녹화_1_rm.mp4 -in 1-freetsa.tsr -CAfile 1-freetsa.root.pem \
            -untrusted 1-freetsa.chain.pem -attime 1797943070\n"
        ));
        assert!(text.contains("A6:37:9E:7C:EC:C0:5F:AA"));
        assert!(text.contains("untrusted_chain"));
        assert!(!text.contains('{'));
    }
}

#[test]
fn names() {
    for (from, to) in [
        ("a.mp4", "a.mp4"),
        ("/x/..", "recording.mp4"),
        ("", "recording.mp4"),
        ("-rf", "rf"),
        ("a\nb$(c)", "a_b__c_"),
    ] {
        assert_eq!(plain_name(from), to);
    }
}
