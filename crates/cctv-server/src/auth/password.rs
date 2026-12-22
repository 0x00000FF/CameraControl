use argon2::{
    Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version,
    password_hash::phc::PasswordHash,
};
use std::sync::LazyLock;
use tokio::sync::Semaphore;

/// Above the OWASP minimum (19 MiB, 2 passes). Hashes made with other
/// parameters are replaced at the next sign-in.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 2;
const LANES: u32 = 1;
/// Each hash takes 64 MiB, so strangers must not start many at once.
static SLOTS: Semaphore = Semaphore::const_new(2);
/// Checked for unknown users, so that they take as long as known ones.
static DUMMY: LazyLock<String> = LazyLock::new(|| hash_now(&crate::util::token()));

fn argon2() -> Argon2<'static> {
    let p = Params::new(MEMORY_KIB, PASSES, LANES, None).expect("constant parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, p)
}

pub fn hash_now(password: &str) -> String {
    let h: PasswordHash = argon2()
        .hash_password_with_salt(password.as_bytes(), &crate::util::random::<16>())
        .expect("constant parameters and salt length");
    h.to_string()
}

pub async fn hash(password: String) -> String {
    let _slot = SLOTS.acquire().await;
    tokio::task::spawn_blocking(move || hash_now(&password))
        .await
        .expect("hashing does not panic")
}

/// `None` stands for an unknown user: takes the same time and fails.
pub async fn verify(password: String, hash: Option<String>) -> bool {
    let _slot = SLOTS.acquire().await;
    tokio::task::spawn_blocking(move || {
        let known = hash.is_some();
        let hash = hash.unwrap_or_else(|| DUMMY.clone());
        let ok = PasswordHash::new(&hash).is_ok_and(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        });
        ok && known
    })
    .await
    .unwrap_or(false)
}

/// Prepares the dummy hash, so that the first unknown user is not slower.
pub async fn warm_up() {
    verify(String::new(), None).await;
}

pub fn is_outdated(hash: &str) -> bool {
    !hash.starts_with(&format!(
        "$argon2id$v=19$m={MEMORY_KIB},t={PASSES},p={LANES}$"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip_and_parameters() {
        let h = hash("correct horse".into()).await;
        assert!(!is_outdated(&h), "{h}");
        assert!(verify("correct horse".into(), Some(h.clone())).await);
        assert!(!verify("wrong horse".into(), Some(h)).await);
        assert!(!verify("".into(), None).await);
        let old = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$x";
        assert!(is_outdated(old));
    }
}
