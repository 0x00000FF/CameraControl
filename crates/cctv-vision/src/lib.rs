//! Finds people and faces in camera frames and reports who passed the door.
//! See docs/ARCHITECTURE.md.
#[doc(hidden)]
pub mod engine;
mod passage;
#[doc(hidden)]
pub mod tracker;
mod worker;

// Public for examples/eval.rs, crates/cctv-bench and the integration tests only.
#[doc(hidden)]
pub mod face;
#[doc(hidden)]
pub mod geom;
#[doc(hidden)]
pub mod identity;
#[doc(hidden)]
pub mod image;
#[doc(hidden)]
pub mod models;
#[doc(hidden)]
pub mod offline;
#[doc(hidden)]
pub mod pipeline;

pub use engine::Engine;
pub use worker::start;
