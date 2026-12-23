//! Hashes of recordings and external proofs of when they existed: RFC 3161
//! timestamp authorities and OpenTimestamps. See docs/ARCHITECTURE.md.
//!
//! No database and no global state. Only the digest, or for OpenTimestamps a
//! blinded form of it, leaves the host; block explorers see a block height.
mod bitcoin;
mod bundle;
mod client;
mod hash;
mod http;
mod ots;
mod presets;
mod readme;
mod reason;
mod rfc3161;
mod roots;
mod types;
pub use bundle::bundle;
pub use client::{Client, check_auth, check_service, verify};
pub use hash::hash_file;
pub use presets::{min_interval, presets};
pub use reason::{Reason, Result};
pub use types::{Proof, StampStatus, Verdict};
