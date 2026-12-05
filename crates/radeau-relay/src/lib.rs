//! RadEAU relay (docs/SRS_restbus.md RB-030..RB-038): a small sidecar that runs
//! a rest-bus schedule on another host and puts its frames on that host's
//! network, so RadEAU can drive a device on a lab network the PC is not on.
//!
//! - [`wire`]: the TCP record format both sides speak.
//! - [`net`]: the relay's transmit paths (UDP sockets or raw libpcap) and destination policy.
//! - [`server`]: the relay's session handling and timing loop.
//! - [`client`]: RadEAU's end of the session.
//! - [`capture`]: remote capture, both ends (CP-030..CP-032).
//! - [`reduce`]: the rules that drop or cut streams before they are sent (CP-031).

pub mod capture;
pub mod client;
pub mod net;
pub mod reduce;
pub mod server;
pub mod wire;
