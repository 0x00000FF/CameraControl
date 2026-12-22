//! RFC 6238 with what every authenticator app supports: SHA-1, six digits,
//! 30 seconds.
use crate::util::same;
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

const STEP: i64 = 30;

fn code(secret: &[u8], step: i64) -> String {
    let mut mac = Hmac::<Sha1>::new_from_slice(secret).expect("any key length");
    mac.update(&step.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let at = (h[19] & 15) as usize;
    let n = u32::from_be_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]) & 0x7fff_ffff;
    format!("{:06}", n % 1_000_000)
}

/// The time step a code belongs to, one step early or late allowed.
pub fn verify(secret: &[u8], given: &str, unix: i64) -> Option<i64> {
    let given: String = given.chars().filter(|c| !c.is_whitespace()).collect();
    let now = unix / STEP;
    // All three are computed always, so timing tells nothing.
    [now - 1, now, now + 1].into_iter().fold(None, |hit, s| {
        if same(code(secret, s).as_bytes(), given.as_bytes()) {
            Some(s)
        } else {
            hit
        }
    })
}

pub fn uri(secret: &str, issuer: &str, account: &str) -> String {
    let enc = |s: &str| {
        url::form_urlencoded::byte_serialize(s.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    };
    format!(
        "otpauth://totp/{0}:{1}?secret={secret}&issuer={0}&algorithm=SHA1&digits=6&period=30",
        enc(issuer),
        enc(account)
    )
}

#[doc(hidden)]
pub fn code_at(secret: &[u8], unix: i64) -> String {
    code(secret, unix / STEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_6238_vectors() {
        let k = b"12345678901234567890";
        for (t, want) in [
            (59, "287082"),
            (1111111109, "081804"),
            (1234567890, "005924"),
            (20000000000, "353130"),
        ] {
            assert_eq!(code_at(k, t), want);
            assert_eq!(verify(k, want, t), Some(t / 30));
            assert_eq!(verify(k, want, t + 30), Some(t / 30));
            assert_eq!(verify(k, want, t + 60), None);
        }
        assert_eq!(verify(k, "", 59), None);
    }
}
