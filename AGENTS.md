# RadEAU

A desktop and headless tool for automotive Ethernet and CAN: trace, decode,
plot, simulate and diagnose. `PRD.md` is the scope, `PLAN.md` the plan,
`docs/SRS_*.md` the requirements.

Work the PowerFlow way: load the `powerflow` skill
(`.claude/skills/powerflow`) when you start a piece of work. What the project
has learned is in [knowledge/INDEX.md](knowledge/INDEX.md).

## Commands

```bash
npm ci
npm run build:debug                                   # the desktop app
npm run ci                                            # UI: types, tests, lints
npm run lint:trace                                    # requirement traceability
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

## Good to know

- The repository is public. Test data is synthetic or publicly licensed, and
  nothing confidential or personal goes into a file, a commit or a screenshot.
- A change that adds behaviour adds or updates its requirement row in
  `docs/SRS_*.md` and a test that covers it.
- A merge to `main` with a new version in `package.json` publishes a release.
  `CHANGELOG.md` needs a section for that version.
- Run the checks and try the change in the running app before merging. CI is a
  quick second look, not the test of record.
