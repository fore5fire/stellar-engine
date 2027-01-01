# Releases

Releases are cut as GitHub tags `v0.x.y` (pre-1.0; minor bumps for new
features, patch bumps for fixes). The `Release` workflow
(`.github/workflows/release.yml`) builds and attaches:

- `stellar-demo-linux-x86_64.tar.gz`
- `stellar-demo-windows-x86_64.tar.gz`
- `stellar-demo-macos-arm64.tar.gz`
- `stellar-demo-web.tar.gz` (WASM + `index.html`, serve over HTTP)

## Procedure

1. Verify locally: `cargo test -p stellar-engine` and a clean
   `cargo build -p stellar-demo` (see `PLAN.md` build discipline).
2. Tick off completed items in `requirements.md`; update `PLAN.md` status.
3. Commit, then tag: `git tag -a v0.1.0 -m "v0.1.0: first flyable build"`.
4. `git push origin main --tags`. The workflow builds all platforms and
   publishes the release with generated notes.
5. Smoke-test the web artifact locally (`python3 -m http.server` in the
   extracted `stellar-demo-web/` directory) before announcing.

## Policy

- Never force-push a release tag. Fixes go in a new patch release.
- A release is only cut when the demo builds on all four targets and the
  physics test suite passes. CI (`ci.yml`) runs the engine tests and a WASM
  check on every push.
