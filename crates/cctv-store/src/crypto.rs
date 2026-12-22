//! Encryption of face embeddings and TOTP secrets at rest.
use anyhow::{Context, Result, bail, ensure};
use cctv_core::{EMBEDDING_DIM, Embedding};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use zeroize::Zeroizing;

pub(crate) const NONCE_LEN: usize = 24;
const KEY_LEN: usize = 32;

pub(crate) struct Cipher(XChaCha20Poly1305);

/// The key in a form to write down: the 256 bits and a checksum in
/// Crockford's Base32, which has no letters that look like digits.
#[derive(Clone, PartialEq, Eq)]
pub struct RecoveryKey(Zeroizing<[u8; KEY_LEN]>);

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SUM_LEN: usize = 3;

fn checksum(key: &[u8; KEY_LEN]) -> [u8; SUM_LEN] {
    let mut h = Sha256::new();
    h.update(b"cctv recovery key 1");
    h.update(key);
    let d: [u8; 32] = h.finalize().into();
    [d[0], d[1], d[2]]
}

impl RecoveryKey {
    /// 14 groups of 4.
    pub fn text(&self) -> Zeroizing<String> {
        let all = Zeroizing::new([&self.0[..], &checksum(&self.0)].concat());
        let mut out = Zeroizing::new(String::with_capacity(70));
        for i in 0..all.len() * 8 / 5 {
            let bit = |b: usize| all[b / 8] >> (7 - b % 8) & 1;
            let v = (0..5).fold(0, |v, k| v << 1 | bit(i * 5 + k));
            if i > 0 && i % 4 == 0 {
                out.push('-');
            }
            out.push(ALPHABET[v as usize] as char);
        }
        out
    }

    /// Forgives case, separators and the usual misreadings. None if it is
    /// not a complete key without typing errors.
    pub fn parse(text: &str) -> Option<Self> {
        let mut all = Zeroizing::new([0u8; KEY_LEN + SUM_LEN]);
        let mut n = 0;
        for c in text
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '–' | '_'))
        {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            let v = ALPHABET.iter().position(|a| *a as char == c)?;
            for k in 0..5 {
                *all.get_mut(n / 8)? |= ((v >> (4 - k) & 1) as u8) << (7 - n % 8);
                n += 1;
            }
        }
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(&all[..KEY_LEN]);
        (n == all.len() * 8 && checksum(&key) == all[KEY_LEN..]).then_some(Self(key))
    }

    pub(crate) fn cipher(&self) -> Cipher {
        Cipher::from_key(&self.0)
    }
}

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("RecoveryKey(..)")
    }
}

/// Table and row id are authenticated: a ciphertext moved elsewhere fails.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Slot {
    Face(i64),
    Passage(i64),
    Totp(i64),
    Check,
}
impl Slot {
    fn aad(self) -> [u8; 12] {
        let (tag, id) = match self {
            Slot::Face(id) => (b"face", id),
            Slot::Passage(id) => (b"pass", id),
            Slot::Totp(id) => (b"totp", id),
            Slot::Check => (b"chck", 0),
        };
        let mut a = [0; 12];
        a[..4].copy_from_slice(tag);
        a[4..].copy_from_slice(&id.to_le_bytes());
        a
    }
}

pub(crate) type Sealed = ([u8; NONCE_LEN], Vec<u8>);

impl Cipher {
    /// Reads the key. `None` when the file does not exist.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        Ok(read_key(path)?.map(|k| k.cipher()))
    }

    /// Creates the key file.
    pub fn create(path: &Path) -> Result<Self> {
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        getrandom::fill(&mut key[..]).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
        let key = RecoveryKey(key);
        write_key(path, &key)?;
        tracing::info!(path = %path.display(), "created a new face encryption key; keep the recovery key safe");
        Ok(key.cipher())
    }

    fn from_key(key: &[u8; KEY_LEN]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }

    pub fn seal(&self, slot: Slot, plain: &[u8]) -> Result<Sealed> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
        let sealed = self
            .0
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plain,
                    aad: &slot.aad(),
                },
            )
            .map_err(|_| anyhow::anyhow!("encryption failed"))?;
        Ok((nonce, sealed))
    }

    pub fn open(&self, slot: Slot, nonce: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let nonce: [u8; NONCE_LEN] = nonce.try_into().context("bad nonce length")?;
        self.0
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: sealed,
                    aad: &slot.aad(),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| anyhow::anyhow!("{slot:?} does not decrypt"))
    }

    pub fn seal_embedding(&self, slot: Slot, e: &Embedding) -> Result<Sealed> {
        let plain = Zeroizing::new(e.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        self.seal(slot, &plain)
    }

    pub fn open_embedding(&self, slot: Slot, nonce: &[u8], sealed: &[u8]) -> Result<Embedding> {
        let plain = self.open(slot, nonce, sealed)?;
        if plain.len() != EMBEDDING_DIM * 4 {
            bail!("{slot:?} has the wrong size");
        }
        let mut out = [0f32; EMBEDDING_DIM];
        for (v, b) in out.iter_mut().zip(plain.as_chunks::<4>().0) {
            *v = f32::from_le_bytes(*b);
        }
        Ok(out)
    }
}

pub(crate) fn read_key(path: &Path) -> Result<Option<RecoveryKey>> {
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("opening key file {}", path.display())),
    };
    let meta = f.metadata()?;
    ensure!(
        meta.is_file() && meta.len() == KEY_LEN as u64,
        "key file {} must be a file of exactly {KEY_LEN} bytes",
        path.display()
    );
    if meta.mode() & 0o077 != 0 {
        tracing::warn!(path = %path.display(), "key file is accessible to other users; chmod 600 it");
    }
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    f.read_exact(&mut key[..])?;
    Ok(Some(RecoveryKey(key)))
}

/// The file appears complete or not at all, and never replaces another.
fn write_key(path: &Path, key: &RecoveryKey) -> Result<()> {
    let dir = path.parent().context("key file has no parent directory")?;
    ensure!(
        dir.is_dir(),
        "directory {} for the key file does not exist",
        dir.display()
    );
    let tmp = dir.join(format!(".key-{}", crate::files::random_name()?));
    let written = (|| -> Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&key.0[..])?;
        f.sync_all()?;
        fs::hard_link(&tmp, path)?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp);
    written.with_context(|| format!("creating key file {}", path.display()))?;
    Ok(fs::File::open(dir)?.sync_all()?)
}

/// Puts a key given by the administrator in place. A different one that is
/// there stays beside it under another name.
pub(crate) fn install_key(path: &Path, key: &RecoveryKey) -> Result<()> {
    if path.exists() {
        let mut aside = path.as_os_str().to_owned();
        aside.push(format!(
            ".replaced-{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S%3fZ")
        ));
        fs::rename(path, &aside)?;
        tracing::warn!(path = %Path::new(&aside).display(), "set another key aside");
    }
    write_key(path, key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_keys() {
        let k = RecoveryKey(Zeroizing::new(std::array::from_fn(|i| (i * 37) as u8)));
        let t = k.text();
        assert_eq!((t.len(), t.split('-').count()), (69, 14));
        assert_eq!(RecoveryKey::parse(&t), Some(k.clone()));
        let sloppy = t
            .to_lowercase()
            .replace('-', " ")
            .replace('0', "o")
            .replace('1', "l");
        assert_eq!(RecoveryKey::parse(&sloppy), Some(k));
        for i in 0..t.len() {
            let mut b = t.as_bytes().to_vec();
            if b[i] == b'-' {
                continue;
            }
            b[i] = if b[i] == b'7' { b'8' } else { b'7' };
            assert!(
                RecoveryKey::parse(std::str::from_utf8(&b).unwrap()).is_none(),
                "{i}"
            );
        }
        for bad in ["", "ABCD", &t[..68], &format!("{}0", *t), "u"] {
            assert!(RecoveryKey::parse(bad).is_none());
        }
    }

    #[test]
    fn slot_and_key_are_authenticated() {
        let c = Cipher::from_key(&[7; 32]);
        let e = [0.5; EMBEDDING_DIM];
        let (n, s) = c.seal_embedding(Slot::Face(1), &e).unwrap();
        assert_eq!(c.open_embedding(Slot::Face(1), &n, &s).unwrap(), e);
        assert!(c.open(Slot::Face(2), &n, &s).is_err());
        assert!(c.open(Slot::Passage(1), &n, &s).is_err());
        assert!(
            Cipher::from_key(&[8; 32])
                .open(Slot::Face(1), &n, &s)
                .is_err()
        );
    }
}
