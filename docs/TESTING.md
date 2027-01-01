# Testing

CI runs quick checks and the release builds, nothing else. The heavier tests
are run by hand, on the commit to be merged, and their result goes in the pull
request.

## What CI runs

| Workflow | When | What |
|---|---|---|
| `ci.yml` | pull requests, pushes to main | typecheck, web unit tests, lints, trace matrix; `cargo fmt`; clippy without the desktop app; cargo-deny and cargo-machete |
| `release.yml` | version bump on main, tag, by hand | builds Windows, Linux and macOS and publishes |
| `pages.yml` | site changes on main | publishes the landing page |
| `release-checks.yml` | by hand only | virtual CAN and macOS (below) |

CI does **not** run the Rust tests or compile the desktop app. Releases do not
wait for CI, so the release gate below is what protects a release.

## Run by hand

Install Rust (stable, `rustup update stable` first), Node 22 and, on Linux,
`libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`. Run
`npm ci` once.

| Check | Command | Where it runs |
|---|---|---|
| Everything that is portable | `npm run verify` | Linux (a cloud container will do), Windows, macOS |
| Windows: app and portable build driven end to end | `npm run verify -- --e2e` | a Windows PC only |
| CAN test data is current, tshark reads it | `pip install -r scripts/can/requirements.txt`, then `python scripts/can/gen_can_fixtures.py --check --tshark` | anywhere with Python and tshark |
| Live CAN capture (CN-043..CN-045) | `cargo build --release --locked -p radeau-headless -p radeau-mcp`, then `scripts/e2e-can.sh` | Linux with the `vcan` module and `sudo`; else `release-checks.yml` |
| Kvaser's virtual channels (CN-051) | `cargo build --release --locked -p radeau-headless`, then `python scripts/can/kvaser_virtual_check.py target\release\radeau-headless.exe` | a Windows PC with the Kvaser driver; sends on virtual channels only |
| macOS tests, bundle, capture, app (MO-001..MO-005) | `release-checks.yml`; on a Mac, the steps of its `macos` job | a Mac, or GitHub |

Start the GitHub ones with `gh workflow run release-checks.yml --ref <branch>`,
or "Run workflow" on the Actions tab.

Virtual CAN is not in every kernel: cloud containers have no CAN sockets.
Microsoft's WSL2 kernel has `vcan` from the 6.18 branch on and not in 6.6
(`uname -r`); `scripts/e2e-can.sh` has not been tried under WSL2.

## When

**Before merging:** `npm run verify`. A change to CAN also runs the two CAN
rows; a change to platform code for macOS also runs the macOS row.

**Before merging a version bump** (that merge is the release):

- [ ] CI green on the pull request.
- [ ] `npm run verify` passes on Linux.
- [ ] `npm run verify -- --e2e` passes on Windows.
- [ ] `release-checks.yml` passes when CAN or macOS code changed since the
      last release.
- [ ] The overnight soak of the [release checklist](../README.md#download).
