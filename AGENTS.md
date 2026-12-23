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
npm run verify                                        # every portable check, before a merge
npm run build:debug                                   # the desktop app
npm run ci                                            # UI only: types, tests, lints
cargo test --workspace --locked                       # Rust only
```

`npm run verify` is the check of record; [docs/TESTING.md](docs/TESTING.md)
says what else to run by hand (Windows end to end, CAN data, virtual CAN,
macOS) and what gates a release.

## Good to know

- The repository is public. Test data is synthetic or publicly licensed, and
  nothing confidential or personal goes into a file, a commit or a screenshot.
- A change that adds behaviour adds or updates its requirement row in
  `docs/SRS_*.md` and a test that covers it.
- A merge to `main` with a new version in `package.json` publishes a release.
  `CHANGELOG.md` needs a section for that version.
- Before merging, run `npm run verify` on the commit, try the change in the
  running app, and put both results in the pull request. CI runs quick checks
  only and is not the test of record.
