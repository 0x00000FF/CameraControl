//! What deploy/cert.sh says about the certificate of HAProxy, and the
//! addresses that go with it.
use crate::host::Host;
use std::{fs, path::Path};

#[derive(Debug, Default, PartialEq)]
pub struct Cert {
    /// `tailscale`, `own` or `self-signed`.
    pub source: String,
    pub name: String,
    /// SHA-256 fingerprint.
    pub sha256: String,
}

impl Cert {
    pub fn read(dir: &Path) -> Self {
        let text = fs::read_to_string(dir.join("info")).unwrap_or_default();
        let value = |key: &str| {
            let mut found = text.lines().filter_map(|l| l.split_once('='));
            let found = found.find(|(k, _)| *k == key);
            found.map(|(_, v)| v.to_owned()).unwrap_or_default()
        };
        Self {
            source: value("source"),
            name: value("name"),
            sha256: value("sha256"),
        }
    }

    /// A name that is good everywhere, and not only on this host.
    fn public_name(&self) -> Option<&str> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
        let good =
            self.source != "self-signed" && self.name.contains('.') && self.name.chars().all(plain);
        good.then_some(self.name.as_str())
    }
}

fn url(name: &str, port: u16) -> String {
    match port {
        443 => format!("https://{name}"),
        p => format!("https://{name}:{p}"),
    }
}

/// The address to open when nobody has chosen one yet.
pub fn default_url(host: &Host) -> String {
    let cert = Cert::read(&host.certs);
    url(cert.public_name().unwrap_or("localhost"), host.front.port())
}

/// Every address this host is reached at without further setup.
pub fn own_urls(host: &Host) -> Vec<String> {
    let cert = Cert::read(&host.certs);
    let name = host.name.to_ascii_lowercase();
    let names = [cert.public_name(), Some(name.as_str())];
    let names = names.into_iter().flatten().filter(|n| !n.is_empty());
    let mut out: Vec<String> = vec![];
    for n in names.chain(["localhost", "127.0.0.1"]) {
        let u = url(n, host.front.port());
        if !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let t = tempfile::tempdir().unwrap();
        let mut h = crate::host::tests::host(t.path());
        h.certs = t.path().into();
        h.name = "Recorder".into();
        assert_eq!(default_url(&h), "https://localhost", "no certificate yet");
        let info = |s: &str, n: &str| {
            let text = format!("source={s}\nname={n}\nsha256=AB:CD\nexpires=x\n");
            fs::write(t.path().join("info"), text).unwrap();
        };
        info("self-signed", "recorder.lan");
        assert_eq!(default_url(&h), "https://localhost");
        assert_eq!(Cert::read(t.path()).sha256, "AB:CD");
        info("tailscale", "recorder.tail1.ts.net");
        assert_eq!(default_url(&h), "https://recorder.tail1.ts.net");
        h.front.set_port(8443);
        assert_eq!(
            own_urls(&h),
            [
                "https://recorder.tail1.ts.net:8443",
                "https://recorder:8443",
                "https://localhost:8443",
                "https://127.0.0.1:8443"
            ]
        );
    }
}
