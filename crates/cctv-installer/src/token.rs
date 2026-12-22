//! The installation token, the sessions it opens, and a brake on guessing.
use anyhow::{Result, anyhow};
use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| anyhow!("no random numbers: {e}"))?;
    Ok(b)
}

pub fn hash(s: &str) -> String {
    HEXLOWER.encode(&Sha256::digest(s))
}

/// 128 bits in groups of four.
pub fn new_token() -> Result<String> {
    let hex = HEXLOWER.encode(&random::<16>()?);
    Ok(hex
        .as_bytes()
        .chunks(4)
        .map(|c| str::from_utf8(c).expect("hex"))
        .collect::<Vec<_>>()
        .join("-"))
}

/// What a person typed or pasted, without groups, blanks and capitals.
pub fn normal(typed: &str) -> String {
    typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_lowercase)
        .take(100)
        .collect()
}

pub fn new_session() -> Result<String> {
    Ok(HEXLOWER.encode(&random::<32>()?))
}

/// Free attempts, then a wait that doubles up to a minute.
#[derive(Default)]
pub struct Throttle(HashMap<String, (u32, Instant)>);

impl Throttle {
    const FREE: u32 = 5;

    fn wait(failures: u32) -> Duration {
        match failures.checked_sub(Self::FREE) {
            None => Duration::ZERO,
            Some(n) => Duration::from_secs(1 << (n + 1).min(6)).min(Duration::from_secs(60)),
        }
    }

    /// Counts an attempt before it is judged, so that parallel ones count too.
    pub fn attempt(&mut self, who: &str) -> Result<(), Duration> {
        self.attempt_at(who, Instant::now())
    }

    fn attempt_at(&mut self, who: &str, now: Instant) -> Result<(), Duration> {
        self.0
            .retain(|_, (_, last)| now.duration_since(*last) < Duration::from_secs(900));
        if self.0.len() > 1000 {
            return Err(Duration::from_secs(60));
        }
        let (failures, last) = self.0.entry(who.to_owned()).or_insert((0, now));
        let left = (*last + Self::wait(*failures)).saturating_duration_since(now);
        if !left.is_zero() {
            return Err(left);
        }
        (*failures, *last) = (*failures + 1, now);
        Ok(())
    }

    pub fn success(&mut self, who: &str) {
        self.0.remove(who);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        let t = new_token().unwrap();
        assert_eq!((t.len(), t.split('-').count()), (39, 8));
        assert_eq!(normal(&format!("  {}\n", t.to_uppercase())), normal(&t));
        assert_ne!(new_token().unwrap(), t);
    }

    #[test]
    fn throttles() {
        let (mut t, now) = (Throttle::default(), Instant::now());
        for _ in 0..5 {
            assert!(t.attempt_at("a", now).is_ok());
        }
        assert_eq!(t.attempt_at("a", now), Err(Duration::from_secs(2)));
        assert!(t.attempt_at("b", now).is_ok(), "others are not held up");
        assert!(t.attempt_at("a", now + Duration::from_secs(2)).is_ok());
        assert_eq!(
            t.attempt_at("a", now + Duration::from_secs(2)),
            Err(Duration::from_secs(4))
        );
        t.success("a");
        assert!(t.attempt_at("a", now).is_ok());
        assert_eq!(Throttle::wait(500), Duration::from_secs(60));
    }
}
