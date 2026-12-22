//! Slows down guessing without giving a stranger a way to lock the owner out.
//!
//! Failures are counted per client address and per account. The account's
//! limit is soft: its delay stays short, and it does not apply on the host
//! itself or to browsers that have signed in to the account before.
use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv6Addr},
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_KEYS: usize = 20_000;
/// Failures are forgotten after this long without another.
const FORGET: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Ip(IpAddr),
    Account(String),
    /// A browser known to have signed in to this account.
    Device(String),
}

struct Entry {
    failures: u32,
    last: Instant,
    blocked_until: Instant,
}

#[derive(Default)]
pub struct Throttle(Mutex<HashMap<Key, Entry>>);

/// Counts as a failure until told otherwise, so that parallel attempts cannot
/// slip through while the first is being checked.
#[must_use]
pub struct Attempt(Vec<Key>);

struct Rule {
    free: u32,
    longest: u64,
}

fn rule(k: &Key) -> Rule {
    match k {
        Key::Ip(_) => Rule {
            free: 5,
            longest: 900,
        },
        Key::Account(_) => Rule {
            free: 20,
            longest: 30,
        },
        Key::Device(_) => Rule {
            free: 10,
            longest: 300,
        },
    }
}

/// One subscriber usually holds a whole /64.
fn network(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v) => {
            let s = v.segments();
            Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0).into()
        }
        v4 => v4,
    }
}

impl Throttle {
    /// `device` identifies a browser that signed in to `account` before.
    /// Err holds the seconds to wait.
    pub fn begin(&self, ip: IpAddr, account: &str, device: Option<String>) -> Result<Attempt, u64> {
        let account = account.to_lowercase();
        let keys = match device {
            Some(d) => vec![Key::Device(d)],
            None if ip.is_loopback() => vec![Key::Ip(ip)],
            None => vec![Key::Ip(network(ip)), Key::Account(account)],
        };
        self.reserve(keys)
    }

    /// For steps that name no account.
    pub fn begin_ip(&self, ip: IpAddr) -> Result<Attempt, u64> {
        self.reserve(vec![Key::Ip(network(ip))])
    }

    fn reserve(&self, keys: Vec<Key>) -> Result<Attempt, u64> {
        let now = Instant::now();
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() > MAX_KEYS {
            map.retain(|_, e| now.duration_since(e.last) < FORGET && e.failures > 1);
        }
        let wait = keys
            .iter()
            .filter_map(|k| map.get(k))
            .map(|e| e.blocked_until.saturating_duration_since(now))
            .max();
        if let Some(w) = wait.filter(|w| !w.is_zero()) {
            return Err(w.as_secs() + 1);
        }
        for k in &keys {
            let e = map.entry(k.clone()).or_insert(Entry {
                failures: 0,
                last: now,
                blocked_until: now,
            });
            if now.duration_since(e.last) > FORGET {
                e.failures = 0;
            }
            e.failures += 1;
            e.last = now;
            let r = rule(k);
            if e.failures >= r.free {
                let delay = 1u64
                    .checked_shl(e.failures - r.free + 1)
                    .unwrap_or(u64::MAX)
                    .min(r.longest);
                e.blocked_until = now + Duration::from_secs(delay);
            }
        }
        Ok(Attempt(keys))
    }

    /// The right credentials: forget earlier failures.
    pub fn success(&self, a: Attempt) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for k in a.0 {
            map.remove(&k);
        }
    }

    /// Not a wrong guess, but not a full sign-in either: take back this
    /// attempt only.
    pub fn cancel(&self, a: Attempt) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for k in a.0 {
            if let Some(e) = map.get_mut(&k) {
                e.failures = e.failures.saturating_sub(1);
                e.blocked_until = Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u32) -> IpAddr {
        std::net::Ipv4Addr::from(0x0a00_0000 + n).into()
    }

    #[test]
    fn one_address_is_stopped() {
        let t = Throttle::default();
        for _ in 0..5 {
            assert!(t.begin(ip(1), "admin", None).is_ok());
        }
        assert!(t.begin(ip(1), "admin", None).is_err());
        assert!(t.begin(ip(1), "other", None).is_err());
        assert!(t.begin(ip(2), "admin", None).is_ok());
    }

    #[test]
    fn many_addresses_cannot_lock_the_owner_out() {
        let t = Throttle::default();
        for n in 0..1000 {
            let _ = t.begin(ip(n), "admin", None);
        }
        let wait = t.begin(ip(5000), "Admin", None).map(|_| ()).unwrap_err();
        assert!(wait <= 31, "{wait}");
        assert!(
            t.begin(ip(5000), "admin", Some("browser".into())).is_ok(),
            "a known browser"
        );
        assert!(
            t.begin(std::net::Ipv4Addr::LOCALHOST.into(), "admin", None)
                .is_ok(),
            "the host itself"
        );
    }

    #[test]
    fn success_resets() {
        let t = Throttle::default();
        for _ in 0..20 {
            let a = t.begin(ip(1), "admin", None).unwrap();
            t.success(a);
        }
    }
}
