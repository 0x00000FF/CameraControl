//! HTTP to addresses an administrator typed in, so this must not become a way
//! to reach services on the host itself or cloud metadata.

use std::error::Error as StdError;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER};
use url::{Host, Url};

use crate::reason::{Reason, Result, clean};

const USER_AGENT: &str = "timestamp-client/1.0";
const TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Loopback, link-local (which includes most metadata services), other metadata
/// addresses, and everything that is not a unicast host. Private LAN ranges and
/// 100.64/10 (Tailscale) stay reachable for in-house authorities.
fn refused(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            const METADATA: [Ipv4Addr; 3] = [
                Ipv4Addr::new(100, 100, 100, 200), // Alibaba
                Ipv4Addr::new(168, 63, 129, 16),   // Azure
                Ipv4Addr::new(192, 0, 0, 192),     // Oracle
            ];
            ip.is_loopback()
                || ip.is_link_local()
                || ip.is_multicast()
                || ip.octets()[0] == 0
                || ip.octets()[0] >= 240
                || METADATA.contains(&ip)
        }
        IpAddr::V6(ip) => {
            const AWS: Ipv6Addr = Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254);
            const GOOGLE: Ipv6Addr = Ipv6Addr::new(0xfd20, 0xce, 0, 0, 0, 0, 0, 0x254);
            let s = ip.segments();
            // An IPv4 address in disguise is judged as that address.
            let low = || Ipv4Addr::from((u32::from(s[6]) << 16) | u32::from(s[7]));
            let embedded = match s {
                [0, 0, 0, 0, 0, 0xffff, ..] | [0, 0, 0, 0, 0, 0, ..] => Some(low()),
                [0x64, 0xff9b, ..] => Some(low()),
                [0x2002, a, b, ..] => Some(Ipv4Addr::from((u32::from(a) << 16) | u32::from(b))),
                _ => None,
            };
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unicast_link_local()
                || ip == AWS
                || ip == GOOGLE
                || embedded.is_some_and(|v4| refused(IpAddr::V4(v4)))
        }
    }
}

/// Parses a service URL and refuses what can be refused without resolving it.
pub(crate) fn parse_url(s: &str) -> Result<Url> {
    let url = Url::parse(s.trim()).map_err(|e| Reason::InvalidUrl {
        detail: e.to_string(),
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Reason::UnsupportedScheme {
            scheme: clean(url.scheme()),
        });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Reason::CredentialsInUrl);
    }
    if url.fragment().is_some() {
        return Err(Reason::InvalidUrl {
            detail: "it has a fragment".into(),
        });
    }
    Ok(url)
}

fn check_literal(url: &Url, guard: bool) -> Result<()> {
    let ip = match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        Some(Host::Domain(_)) => return Ok(()),
        None => {
            return Err(Reason::InvalidUrl {
                detail: "it has no host".into(),
            });
        }
    };
    if guard && refused(ip) {
        return Err(Reason::AddressRefused {
            host: ip.to_string(),
        });
    }
    Ok(())
}

pub(crate) fn check_url(s: &str) -> Result<Url> {
    let url = parse_url(s)?;
    check_literal(&url, true)?;
    Ok(url)
}

/// The connection goes to exactly the addresses checked here, so a second DNS
/// answer cannot lead elsewhere.
struct GuardedResolver {
    guard: bool,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let guard = self.guard;
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let failed = || Reason::DnsFailed { host: host.clone() };
            let addrs: Vec<_> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|_| failed())?
                .collect();
            if addrs.is_empty() {
                return Err(failed().into());
            }
            if guard && addrs.iter().any(|a| refused(a.ip())) {
                return Err(Reason::AddressRefused { host }.into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

pub(crate) struct Http {
    client: reqwest::Client,
    guard: bool,
}

pub(crate) struct Request<'a> {
    pub url: Url,
    /// POSTed with this content type; GET without.
    pub body: Option<(&'a str, Vec<u8>)>,
    pub accept: &'a str,
    pub limit: usize,
}

pub(crate) enum Answer {
    Ok(Vec<u8>),
    NotFound,
}

impl Http {
    pub fn new(guard: bool) -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            // A proxy would do its own name resolution.
            .no_proxy()
            .pool_idle_timeout(Duration::from_secs(20))
            .dns_resolver(Arc::new(GuardedResolver { guard }))
            .build()
            .map_err(|e| Reason::Internal {
                detail: clean(&format!("HTTP client: {e}")),
            })?;
        Ok(Self { client, guard })
    }

    pub async fn send(&self, req: Request<'_>) -> Result<Answer> {
        check_literal(&req.url, self.guard)?;
        let host = req.url.host_str().unwrap_or_default().to_owned();
        let builder = match req.body {
            Some((content_type, body)) => self
                .client
                .post(req.url)
                .header(CONTENT_TYPE, content_type)
                .body(body),
            None => self.client.get(req.url),
        };
        let mut resp = builder
            .header(ACCEPT, req.accept)
            .send()
            .await
            .map_err(|e| network_error(&host, &e))?;
        let status = resp.status();
        match status.as_u16() {
            200 => {}
            404 => return Ok(Answer::NotFound),
            300..=399 => {
                return Err(Reason::RedirectRefused {
                    host,
                    status: status.as_u16(),
                });
            }
            429 => {
                let retry_after_s = resp
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.trim().parse().ok());
                return Err(Reason::RateLimited {
                    host,
                    retry_after_s,
                });
            }
            _ => {
                return Err(Reason::HttpStatus {
                    host,
                    status: status.as_u16(),
                });
            }
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| network_error(&host, &e))? {
            if body.len() + chunk.len() > req.limit {
                return Err(Reason::ResponseTooLarge {
                    host,
                    limit_bytes: req.limit as u64,
                });
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Answer::Ok(body))
    }
}

fn network_error(host: &str, e: &reqwest::Error) -> Reason {
    let mut source: Option<&(dyn StdError + 'static)> = Some(e);
    let mut last = String::new();
    while let Some(s) = source {
        if let Some(r) = s.downcast_ref::<Reason>() {
            return r.clone();
        }
        last = s.to_string();
        source = s.source();
    }
    if e.is_timeout() {
        Reason::Timeout { host: host.into() }
    } else {
        Reason::ConnectionFailed {
            host: host.into(),
            detail: clean(&last),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Serves canned answers, one connection each, and returns the requests.
    pub async fn serve(answers: Vec<Vec<u8>>) -> (String, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for answer in answers {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut req = Vec::new();
                loop {
                    let mut buf = [0; 4096];
                    let n = s.read(&mut buf).await.unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&req[..end]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse::<usize>().unwrap());
                    if req.len() >= end + 4 + len {
                        break;
                    }
                }
                requests.push(req);
                // The client may hang up early when it has seen too much.
                let _ = s.write_all(&answer).await;
            }
            requests
        });
        (url, task)
    }

    pub fn http(status: &str, body: &[u8]) -> Vec<u8> {
        let mut v = format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        v.extend_from_slice(body);
        v
    }

    fn get(url: &str) -> Request<'static> {
        Request {
            url: parse_url(url).unwrap(),
            body: None,
            accept: "*/*",
            limit: 100,
        }
    }

    #[test]
    fn addresses() {
        for ip in [
            "127.0.0.1",
            "127.9.9.9",
            "0.0.0.0",
            "0.1.2.3",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "100.100.100.200",
            "168.63.129.16",
            "192.0.0.192",
            "::",
            "::1",
            "fe80::1",
            "ff02::1",
            "fd00:ec2::254",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::7f00:1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
        ] {
            assert!(refused(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "10.0.0.5",
            "192.168.1.9",
            "172.16.0.1",
            "100.101.1.1",
            "8.8.8.8",
            "fd12:3456::1",
            "2606:4700::1",
        ] {
            assert!(!refused(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn urls() {
        for (url, code) in [
            ("ftp://tsa.example/", "unsupported_scheme"),
            ("file:///etc/passwd", "unsupported_scheme"),
            ("http://user@tsa.example/", "credentials_in_url"),
            ("http://:pw@tsa.example/", "credentials_in_url"),
            ("tsa.example", "invalid_url"),
            ("http://", "invalid_url"),
            ("http://tsa.example/#x", "invalid_url"),
            ("http://127.0.0.1:8080/", "address_refused"),
            ("http://2130706433/", "address_refused"),
            ("http://0x7f.1/", "address_refused"),
            ("http://[::1]/", "address_refused"),
            ("http://[::ffff:7f00:1]/", "address_refused"),
            ("http://169.254.169.254/latest", "address_refused"),
        ] {
            assert_eq!(check_url(url).unwrap_err().code(), code, "{url}");
        }
        check_url("http://192.168.0.10:3161/tsa").unwrap();
        check_url("https://tsa.example/tsr?td=sha256").unwrap();
    }

    #[tokio::test]
    async fn names_are_checked_after_resolution() {
        let (url, task) = serve(vec![http("200 OK", b"secret")]).await;
        let url = url.replace("127.0.0.1", "localhost");
        let Err(e) = Http::new(true).unwrap().send(get(&url)).await else {
            panic!("reached loopback")
        };
        assert_eq!(
            e,
            Reason::AddressRefused {
                host: "localhost".into()
            }
        );
        assert!(!task.is_finished());
        task.abort();
    }

    #[tokio::test]
    async fn answers_are_limited() {
        let endless = {
            let mut v = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_vec();
            v.resize(5000, b'x');
            v
        };
        let mut moved = http("302 Found", b"");
        let at = moved.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        moved.splice(at..at, *b"\r\nlocation: http://192.0.2.1/");
        let mut busy = http("429 Too Many Requests", b"");
        let at = busy.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        busy.splice(at..at, *b"\r\nretry-after: 120");
        let (url, task) = serve(vec![
            http("200 OK", b"fine"),
            http("200 OK", &[0; 101]),
            endless,
            moved,
            busy,
            http("500 Oops", b"x"),
        ])
        .await;
        let c = Http::new(false).unwrap();
        assert!(matches!(c.send(get(&url)).await, Ok(Answer::Ok(b)) if b == b"fine"));
        for code in [
            "response_too_large",
            "response_too_large",
            "redirect_refused",
        ] {
            let Err(e) = c.send(get(&url)).await else {
                panic!()
            };
            assert_eq!(e.code(), code);
        }
        let Err(e) = c.send(get(&url)).await else {
            panic!()
        };
        assert_eq!(
            e,
            Reason::RateLimited {
                host: "127.0.0.1".into(),
                retry_after_s: Some(120)
            }
        );
        let Err(e) = c.send(get(&url)).await else {
            panic!()
        };
        assert!(e.is_retryable());
        for req in task.await.unwrap() {
            let req = String::from_utf8(req).unwrap().to_lowercase();
            assert!(req.contains("user-agent: timestamp-client/1.0\r\n"));
        }
        let Err(e) = c.send(get(&url)).await else {
            panic!()
        };
        assert_eq!(e.code(), "connection_failed");
    }
}
