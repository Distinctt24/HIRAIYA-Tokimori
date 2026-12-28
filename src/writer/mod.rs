//! Rust writer migration foundation. No live command consumption or Sheets writes.
//! The Node writer remains authoritative until all operation and persistence parity is proven.
pub mod authorization;
pub mod http;
pub mod journal;
pub mod planner;
pub mod protocol;
pub mod queue;
pub mod redis;
pub mod schema;
pub mod sheets;
pub mod shift;
pub mod worker;
pub const LIVE_WRITES_IMPLEMENTED: bool = false;
pub const UPSTREAM_COMMIT: &str = "09d88c96a5b06cceedc7fb487b472fa3cd3d2702";
