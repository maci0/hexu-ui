//! Rust client codec for the TurboPaseo Binary Wire Protocol v3 (TP3) and v1 (TP1).
//!
//! Bit-exact counterpart to `paseo/packages/protocol/src/turbopaseo.ts`.
//! Decodes typed S2C binary super-frames directly into protocol structs or compact
//! slot-addressed in-place deltas without intermediate `serde_json::Value` DOM trees,
//! and encodes C2S requests into compact interned/batched/compressed binary frames.

#![allow(dead_code)]

// The Android app loads this file with #[path], so both crates need explicit child paths.
#[path = "turbopaseo/bytes.rs"]
mod bytes;
#[path = "turbopaseo/delta.rs"]
mod delta;
#[path = "turbopaseo/fields.rs"]
mod fields;
#[path = "turbopaseo/intern.rs"]
mod intern;
#[path = "turbopaseo/lz4.rs"]
mod lz4;
#[path = "turbopaseo/messages.rs"]
mod messages;
#[path = "turbopaseo/request_id.rs"]
mod request_id;
#[path = "turbopaseo/session.rs"]
mod session;
#[path = "turbopaseo/telemetry.rs"]
mod telemetry;
#[cfg(test)]
#[path = "turbopaseo/tests.rs"]
mod tests;
#[path = "turbopaseo/timestamp.rs"]
mod timestamp;
#[path = "turbopaseo/tpv.rs"]
mod tpv;
#[path = "turbopaseo/wire.rs"]
mod wire;

pub use delta::*;
pub use messages::*;
pub use session::*;
pub use telemetry::*;
pub use timestamp::*;
pub use wire::*;
