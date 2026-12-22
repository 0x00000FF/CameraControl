//! What runs beside the API: capture, vision and what becomes of their output.
pub mod backup;
pub mod codec;
pub mod devices;
pub mod evidence;
#[cfg(feature = "fake-devices")]
pub mod fake;
pub mod hub;
pub mod journal;
pub mod live;
pub mod passages;
pub mod picture;
pub mod segments;
pub mod supervisor;
pub mod systemd;
pub mod tracks;
