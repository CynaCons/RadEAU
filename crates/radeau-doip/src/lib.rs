//! DoIP tester (docs/SRS_diagnostics.md).
//!
//! - [`codec`]: DoIP message encoding and stream reassembly.
//! - [`core`]: the tester as a sans-I/O state machine (fake-clock tested).
//! - [`runner`]: one thread per connection owning a non-blocking socket.

pub mod codec;
pub mod config;
pub mod core;
pub mod discover;
pub mod names;
pub mod runner;

pub use config::{TargetConfig, TesterConfig, Timings};
pub use core::{
    Event, Outcome, RecoveryReport, RequestRecord, Stamp, Tester, TesterPresentSpec, UdsSubmit,
};
