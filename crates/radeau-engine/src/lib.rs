//! RadEAU engine (HL-001): capture, decoding, recording, replay, the
//! rest-bus, DoIP, the network description and the JSON-RPC automation port.
//! The desktop app (src-tauri) and `radeau-headless` both run it; updates for
//! a window leave through one interface, [`host::EventSink`].
//
// The dev frame generator is a runtime-gated development data source
// (PRD §3.8) — compiled in debug and test builds only.

pub mod analysis;
pub mod automation;
#[cfg(test)]
mod bus_tests;
pub mod can_source;
pub mod can_state;
#[cfg(test)]
mod can_tests;
pub mod capfile;
pub mod capture;
pub mod catalog;
pub mod channel;
pub mod classify;
pub mod codes;
pub mod deps;
#[cfg(any(debug_assertions, test))]
pub mod devgen;
pub mod diag;
pub mod diagdb;
pub mod dissect;
pub mod dissect_auto;
pub mod doip;
pub mod doip_console;
pub mod endpoints;
pub mod export;
pub mod filter_expr;
pub mod frame;
#[cfg(test)]
mod fuzz_tests;
pub mod host;
pub mod log;
pub mod msgstats;
pub mod nodeplane;
pub mod plot;
pub mod ptp_state;
pub mod recording;
pub mod replay;
pub mod restbus;
pub mod rows;
pub mod scripts;
pub mod sd_client;
pub mod sd_state;
pub mod settings;
pub mod signals;
pub mod simctl;
pub mod simlink;
pub mod someip_stream;
pub mod tcp_stream;
pub mod topology;
pub mod tracefile;
pub mod uds_decode;
pub mod ui;

pub use host::{Engine, EventSink, Paths, State};
