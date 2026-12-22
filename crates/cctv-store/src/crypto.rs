//! Encryption of face embeddings and TOTP secrets at rest.
use anyhow::{Context, Result, bail, ensure};
use cctv_core::{EMBEDDING_DIM, Embedding};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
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
        Ok(Some(Self::from_key(&key)))
    }

    /// Creates the key file. It appears complete or not at all, and never
    /// replaces an existing one.
    pub fn create(path: &Path) -> Result<Self> {
        let dir = path.parent().context("key file has no parent directory")?;
        ensure!(dir.is_dir(), "directory {} for the key file does not exist", dir.display());
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        getrandom::fill(&mut key[..]).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
        let tmp = dir.join(format!(".key-{}", crate::files::random_name()?));
        let written = (|| -> Result<()> {
            let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            f.write_all(&key[..])?;
            f.sync_all()?;
            fs::hard_link(&tmp, path)?;
            Ok(())
        })();
        let _ = fs::remove_file(&tmp);
        written.with_context(|| format!("creating key file {}", path.display()))?;
        fs::File::open(dir)?.sync_all()?;
        tracing::info!(path = %path.display(), "created a new face encryption key; back it up separately");
        Ok(Self::from_key(&key))
    }

    fn from_key(key: &[u8; KEY_LEN]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }

    pub fn seal(&self, slot: Slot, plain: &[u8]) -> Result<Sealed> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
        let sealed = self
            .0
            .encrypt(&XNonce::from(nonce), Payload { msg: plain, aad: &slot.aad() })
            .map_err(|_| anyhow::anyhow!("encryption failed"))?;
        Ok((nonce, sealed))
    }

    pub fn open(&self, slot: Slot, nonce: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let nonce: [u8; NONCE_LEN] = nonce.try_into().context("bad nonce length")?;
        self.0
            .decrypt(&XNonce::from(nonce), Payload { msg: sealed, aad: &slot.aad() })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_and_key_are_authenticated() {
        let c = Cipher::from_key(&[7; 32]);
        let e = [0.5; EMBEDDING_DIM];
        let (n, s) = c.seal_embedding(Slot::Face(1), &e).unwrap();
        assert_eq!(c.open_embedding(Slot::Face(1), &n, &s).unwrap(), e);
        assert!(c.open(Slot::Face(2), &n, &s).is_err());
        assert!(c.open(Slot::Passage(1), &n, &s).is_err());
        assert!(Cipher::from_key(&[8; 32]).open(Slot::Face(1), &n, &s).is_err());
    }
}
