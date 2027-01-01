# Status — 2027-01-01 (resumed and committed)

The earlier stopping note is obsolete: the shell recovered, the full
workspace gate is green, and all outstanding work is committed.

## Verified state

- Full workspace test: **504 tests passing** across stellar-physics,
  stellar-engine, stellar-demo, stellar-scripting, stellar-net,
  stellar-server (run with
  `CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target RUSTC_WRAPPER= cargo test --workspace`).
- `cargo clippy -p stellar-physics -p stellar-engine --all-targets -- -D warnings`
  clean; `cargo fmt --all` clean.
- Note: the global sccache wrapper was corrupted during the outage
  (`dep-info written by rustc is empty`); builds in this session used
  `RUSTC_WRAPPER=` to bypass it. Clear/rebuild sccache when convenient.

## Latest commits

- `8df2a33` Scripting: Rhai binding API + deterministic script state.
- `9d152cf` Demo: station docking, save slots + thumbnails, input
  bindings/remap, audio, textures, terrain, biomes, formations,
  guidance, star profiles.
- `a857379` Engine: dock plugin, atmosphere LUT shells, comet tails,
  frames, LOD, cutscene/orbit, starfield realism.
- `33c3664` Physics: 1PN kicks, Roche/Hill checks, attitude; net
  protocol + quantization; server skeleton.

## Still open

- `main` push to GitHub requires explicit user authorization
  (auto-mode blocks it); code is on `release/v0.1.0`.
- Screenshot verification of the post-Wave-2 demo is still pending —
  run `scripts/verify.sh` and send the PNG to a vision-enabled advisor.
- glimmer model backend (vllm-vast) was down during the outage; use
  `litellm/deepseek-v4.1-flash` for subagents meanwhile.
