# Captured bytes and large imports

- A length taken from a frame can exceed what arrived. Clamp with
  `declared.max(at).min(len)`, never `clamp(at, len)`, which panics when
  `at > len`. `crates/radeau-engine/src/fuzz_tests.rs` cuts and mutates frames.
- A panic while a lock is held poisons it for the whole session. Take the frame
  ring with `capture::lock_ring`.
- One datagram can carry several SOME/IP messages; filters, statistics and
  names have to look at all of them (`GenFrame::siblings`).
- An ARXML import takes about 17 times the file's size at its peak (measured on
  a 150 MiB file). glibc keeps that memory until `malloc_trim`.
