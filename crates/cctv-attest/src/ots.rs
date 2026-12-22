//! The OpenTimestamps file format: a tree of operations that starts at the
//! file's digest and ends in attestations. Limits are those of the reference
//! implementation; the total size bounds the work and the memory.

use sha1::Digest;

use crate::hash::sha256;
use crate::reason::{Reason, Result, clean};

pub(crate) const MAX_FILE: usize = 64 * 1024;
/// The reference client reads no more than this from a calendar.
pub(crate) const MAX_CALENDAR_ANSWER: usize = 10_000;

const MAGIC: &[u8] = b"\x00OpenTimestamps\x00\x00Proof\x00\xbf\x89\xe2\xe8\x84\xe8\x92\x94";
const VERSION: u64 = 1;
const OP_SHA256: u8 = 0x08;
const MAX_MSG: usize = 4096;
const MAX_PAYLOAD: usize = 8192;
const MAX_URI: usize = 1000;
const MAX_DEPTH: usize = 256;
const MAX_ATTESTATIONS: usize = 256;

const BITCOIN: [u8; 8] = [0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01];
const PENDING: [u8; 8] = [0x83, 0xdf, 0xe3, 0x0d, 0x2e, 0xf9, 0x0c, 0x8e];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    Append(Vec<u8>),
    Prepend(Vec<u8>),
    /// By tag: hashes, reverse, hexlify.
    Unary(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Attestation {
    Pending(String),
    Bitcoin(u32),
    /// Kept as it is: other chains, or something newer.
    Unknown([u8; 8], Vec<u8>),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Node {
    pub attestations: Vec<Attestation>,
    pub ops: Vec<(Op, Node)>,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| Reason::malformed("truncated"))?;
        self.0 = tail;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn varuint(&mut self) -> Result<u64> {
        let mut value = 0;
        for i in 0..9 {
            let b = self.byte()?;
            value |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Reason::malformed("number too long"))
    }

    fn varbytes(&mut self, max: usize) -> Result<&'a [u8]> {
        let len = self.varuint()?;
        match usize::try_from(len) {
            Ok(len) if len <= max => self.take(len),
            _ => Err(Reason::malformed("field too long")),
        }
    }

    fn end(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Reason::malformed("trailing data"))
        }
    }
}

fn put_varuint(out: &mut Vec<u8>, mut v: u64) {
    while v > 0x7f {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_varbytes(out: &mut Vec<u8>, b: &[u8]) {
    put_varuint(out, b.len() as u64);
    out.extend_from_slice(b);
}

impl Op {
    fn read(tag: u8, r: &mut Reader<'_>) -> Result<Self> {
        Ok(match tag {
            0xf0 | 0xf1 => {
                let arg = r.varbytes(MAX_MSG)?.to_vec();
                if arg.is_empty() {
                    return Err(Reason::malformed("empty operand"));
                }
                if tag == 0xf0 {
                    Self::Append(arg)
                } else {
                    Self::Prepend(arg)
                }
            }
            // sha1, ripemd160, sha256, keccak256, reverse, hexlify
            0x02 | 0x03 | OP_SHA256 | 0x67 | 0xf2 | 0xf3 => Self::Unary(tag),
            _ => return Err(Reason::malformed(format!("unknown operation 0x{tag:02x}"))),
        })
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Append(arg) => {
                out.push(0xf0);
                put_varbytes(out, arg);
            }
            Self::Prepend(arg) => {
                out.push(0xf1);
                put_varbytes(out, arg);
            }
            Self::Unary(tag) => out.push(*tag),
        }
    }

    fn apply(&self, msg: &[u8]) -> Result<Vec<u8>> {
        let result = match self {
            Self::Append(arg) => [msg, arg].concat(),
            Self::Prepend(arg) => [arg, msg].concat(),
            Self::Unary(0x02) => sha1::Sha1::digest(msg).to_vec(),
            Self::Unary(OP_SHA256) => sha256(msg).to_vec(),
            Self::Unary(0xf2) => msg.iter().rev().copied().collect(),
            Self::Unary(0xf3) => data_encoding::HEXLOWER.encode(msg).into_bytes(),
            Self::Unary(0x03) => ripemd::Ripemd160::digest(msg).to_vec(),
            // Only ever used with other block chains.
            Self::Unary(_) => {
                return Err(Reason::UnsupportedOperation {
                    op: "keccak256".into(),
                });
            }
        };
        if result.len() > MAX_MSG {
            Err(Reason::malformed("message too long"))
        } else {
            Ok(result)
        }
    }
}

impl Attestation {
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let tag: [u8; 8] = r.take(8)?.try_into().expect("eight bytes");
        let payload = r.varbytes(MAX_PAYLOAD)?;
        let mut p = Reader(payload);
        let attestation = match tag {
            PENDING => {
                let uri = p.varbytes(MAX_URI)?;
                let ok = |b: &u8| b.is_ascii_alphanumeric() || b"-._/:".contains(b);
                if !uri.iter().all(ok) {
                    return Err(Reason::malformed(
                        "calendar address with invalid characters",
                    ));
                }
                Self::Pending(String::from_utf8_lossy(uri).into_owned())
            }
            BITCOIN => Self::Bitcoin(
                u32::try_from(p.varuint()?)
                    .map_err(|_| Reason::malformed("block height too large"))?,
            ),
            _ => return Ok(Self::Unknown(tag, payload.to_vec())),
        };
        p.end()?;
        Ok(attestation)
    }

    fn write(&self, out: &mut Vec<u8>) {
        let mut payload = Vec::new();
        let tag = match self {
            Self::Pending(uri) => {
                put_varbytes(&mut payload, uri.as_bytes());
                &PENDING
            }
            Self::Bitcoin(height) => {
                put_varuint(&mut payload, u64::from(*height));
                &BITCOIN
            }
            Self::Unknown(tag, p) => {
                payload.extend_from_slice(p);
                tag
            }
        };
        out.extend_from_slice(tag);
        put_varbytes(out, &payload);
    }
}

impl Node {
    fn read(r: &mut Reader<'_>, depth: usize, attestations: &mut usize) -> Result<Self> {
        if depth == 0 {
            return Err(Reason::malformed("nested too deeply"));
        }
        let mut node = Self::default();
        loop {
            let mut tag = r.byte()?;
            let last = tag != 0xff;
            if !last {
                tag = r.byte()?;
            }
            if tag == 0 {
                *attestations += 1;
                if *attestations > MAX_ATTESTATIONS {
                    return Err(Reason::malformed("too many attestations"));
                }
                node.attestations.push(Attestation::read(r)?);
            } else {
                let op = Op::read(tag, r)?;
                node.ops.push((op, Self::read(r, depth - 1, attestations)?));
            }
            if last {
                return Ok(node);
            }
        }
    }

    /// A calendar's answer: a tree without file header.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader(data);
        let node = Self::read(&mut r, MAX_DEPTH, &mut 0)?;
        r.end()?;
        Ok(node)
    }

    fn write(&self, out: &mut Vec<u8>) {
        let mut left = self.attestations.len() + self.ops.len();
        let mut mark = |out: &mut Vec<u8>| {
            left -= 1;
            if left > 0 {
                out.push(0xff);
            }
        };
        for a in &self.attestations {
            mark(out);
            out.push(0);
            a.write(out);
        }
        for (op, node) in &self.ops {
            mark(out);
            op.write(out);
            node.write(out);
        }
    }

    /// Every attestation with the message it attests to.
    pub fn collect(&self, msg: &[u8], out: &mut Vec<(Vec<u8>, Attestation)>) -> Result<()> {
        out.extend(self.attestations.iter().map(|a| (msg.to_vec(), a.clone())));
        for (op, node) in &self.ops {
            node.collect(&op.apply(msg)?, out)?;
        }
        Ok(())
    }

    fn merge(&mut self, other: Self) {
        for a in other.attestations {
            if !self.attestations.contains(&a) {
                self.attestations.push(a);
            }
        }
        for (op, node) in other.ops {
            match self.ops.iter_mut().find(|(o, _)| *o == op) {
                Some((_, mine)) => mine.merge(node),
                None => self.ops.push((op, node)),
            }
        }
    }

    fn merge_at(&mut self, msg: &[u8], commitment: &[u8], other: &Self) -> Result<()> {
        for (op, node) in &mut self.ops {
            node.merge_at(&op.apply(msg)?, commitment, other)?;
        }
        if msg == commitment {
            self.merge(other.clone());
        }
        Ok(())
    }
}

/// A detached timestamp for the SHA-256 of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Detached {
    pub digest: [u8; 32],
    pub root: Node,
}

impl Detached {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() > MAX_FILE {
            return Err(Reason::malformed("too large"));
        }
        let mut r = Reader(data);
        if r.take(MAGIC.len()).ok() != Some(MAGIC) {
            return Err(Reason::malformed("not an OpenTimestamps file"));
        }
        if r.varuint()? != VERSION {
            return Err(Reason::malformed("unknown version"));
        }
        if r.byte()? != OP_SHA256 {
            return Err(Reason::malformed("not for a SHA-256 digest"));
        }
        let digest = r.take(32)?.try_into().expect("32 bytes");
        Ok(Self {
            digest,
            root: Node::parse(r.0)?,
        })
    }

    pub fn serialize(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        put_varuint(&mut out, VERSION);
        out.push(OP_SHA256);
        out.extend_from_slice(&self.digest);
        self.root.write(&mut out);
        out
    }

    pub fn attestations(&self) -> Result<Vec<(Vec<u8>, Attestation)>> {
        let mut out = Vec::new();
        self.root.collect(&self.digest, &mut out)?;
        Ok(out)
    }

    /// Adds what a calendar knows about `commitment`.
    pub fn complete(&mut self, commitment: &[u8], more: &Node) -> Result<()> {
        self.root.merge_at(&self.digest, commitment, more)
    }
}

/// The digest is hidden behind a nonce, so that the calendar cannot recognise
/// the file. Returns the path so far and the value to submit.
pub(crate) fn blind(
    digest: &[u8; 32],
    nonce: [u8; 16],
) -> (impl FnOnce(Node) -> Detached, [u8; 32]) {
    let submitted = sha256(&[digest.as_slice(), &nonce].concat());
    let digest = *digest;
    let build = move |answer: Node| {
        let hashed = Node {
            ops: vec![(Op::Unary(OP_SHA256), answer)],
            ..Node::default()
        };
        Detached {
            digest,
            root: Node {
                ops: vec![(Op::Append(nonce.to_vec()), hashed)],
                ..Node::default()
            },
        }
    };
    (build, submitted)
}

/// Calendars that a proof may name, as in the reference client: the pools hand
/// out addresses below these domains.
pub(crate) fn known_calendar(uri: &str, service_url: &str) -> Result<url::Url> {
    let unknown = || Reason::UnknownCalendar {
        calendar: clean(uri),
    };
    let url = crate::http::parse_url(uri).map_err(|_| unknown())?;
    let host = url.host_str().unwrap_or_default();
    let public = [
        ".calendar.opentimestamps.org",
        ".calendar.eternitywall.com",
        ".calendar.catallaxy.com",
    ];
    let own = url::Url::parse(service_url).is_ok_and(|s| s.origin() == url.origin());
    if own
        || (url.scheme() == "https"
            && url.port().is_none()
            && public.iter().any(|p| host.ends_with(p)))
    {
        Ok(url)
    } else {
        Err(unknown())
    }
}

#[cfg(test)]
#[path = "ots_tests.rs"]
mod tests;
