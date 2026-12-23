# Contributing to RadEAU

Thanks for trying RadEAU. It is maintained by one person, so the most useful
contributions are clear reports from real benches.

## Reporting a problem

Open a [bug report](https://github.com/CynaCons/RadEAU/issues/new/choose) with:

- the version and operating system,
- the **Settings › Diagnostics** report (Copy button),
- `radeau.log` (Windows: `%LOCALAPPDATA%\com.cynacons.radeau\logs\radeau.log`),
- a pcap export of the buffered frames when the problem is in decoding.

**Never attach confidential material**: no ARXML extracts, captures or ODX
files from your employer or customer. A small synthetic example that shows the
same problem is enough, and safer for you.

## Asking for a feature

Describe the task at the bench and what you use for it today. Requests that
come with a public specification reference (AUTOSAR, ISO) or a synthetic test
file move fastest.

## Not planned for now

- CAN, CAN FD, LIN and FlexRay
- Vector VN hardware
- Replaying a recording back onto the network

## Code

Development setup, the canonical build and the checks are in the
[README](README.md#canonical-build). Requirements live in `docs/SRS_*.md`
with stable IDs; a change that adds behaviour adds or updates its
requirement row and a test that covers it. Run `npm run verify` before
opening a pull request; CI only does quick checks
([docs/TESTING.md](docs/TESTING.md)).

By contributing you agree that your contribution is licensed under the
[MIT license](LICENSE).
