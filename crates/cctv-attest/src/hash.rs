use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// SHA-256 of a finished file. Blocking: call it from `spawn_blocking`.
/// Uses the CPU's SHA instructions when it has them.
pub fn hash_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut buf = vec![0; 1 << 20];
    let mut hash = Sha256::new();
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(hash.finalize().into()),
            Ok(n) => hash.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::HEXLOWER;

    #[test]
    fn known_digests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            HEXLOWER.encode(&hash_file(&path).unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let big: Vec<u8> = (0..3_000_001u32).map(|i| i as u8).collect();
        std::fs::write(&path, &big).unwrap();
        assert_eq!(hash_file(&path).unwrap(), sha256(&big));
        assert!(hash_file(&dir.path().join("missing")).is_err());
    }

    /// `ATTEST_HASH_FILE=<file> cargo test --release -- --ignored --nocapture hashing_speed`
    #[test]
    #[ignore = "measurement"]
    fn hashing_speed() {
        let path = std::env::var_os("ATTEST_HASH_FILE").expect("ATTEST_HASH_FILE");
        let path = Path::new(&path);
        let len = path.metadata().unwrap().len();
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let h = hash_file(path).unwrap();
            println!(
                "{} {:.0} MB/s",
                HEXLOWER.encode(&h),
                len as f64 / 1e6 / t.elapsed().as_secs_f64()
            );
        }
    }
}
