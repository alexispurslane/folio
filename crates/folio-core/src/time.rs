//! Portable monotonic (`Instant`) and wall-clock (`SystemTime`) timestamps backed by
//! `std::time` on native targets and `performance.now()` / `Date.now()` via `web-time` on `wasm32`.

pub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};
