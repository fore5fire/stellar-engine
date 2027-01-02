# Status — 2027-01-01 (evening, second stop)

## Committed and pushed to `release/v0.1.0`

- `1050b30` Demo: Wave 2 screenshot; hello.rhai starter script (hot
  reload verified live: editing the script mid-run reloaded it with no
  rebuild or restart).
- `8df2a33` Scripting: Rhai binding API + deterministic script state.
- `9d152cf` Demo: station docking, save slots + thumbnails, input
  bindings/remap, audio, textures, terrain, biomes, formations,
  guidance, star profiles.
- `a857379` Engine: dock plugin, atmosphere LUT shells, comet tails,
  frames, LOD, cutscene/orbit, starfield realism.
- `33c3664` Physics: 1PN kicks, Roche/Hill checks, attitude; net
  protocol + quantization; server skeleton.

## Verified state at commit time

- Full workspace gate green: **504 tests passing**;
  `cargo fmt` clean; `clippy -p stellar-physics -p stellar-engine
  --all-targets -- -D warnings` clean.
- Build/test command that works reliably:
  `CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target RUSTC_WRAPPER= cargo test --workspace`
  (home-cache target avoids the /tmp quota; `RUSTC_WRAPPER=` bypasses
  the corrupted global sccache wrapper).
- v0.1.0 published on GitHub Releases (Windows/Linux/macOS-arm64/WASM);
  web build live at https://stellar.walrus.sturdyhippo.com/

## Open items

- `docs/verification-wave2.md` exists but is marked **unverified**:
  nemochonk-nano (the model that could be spawned) has no vision, and
  deepseek spawns failed with harness error -122. The screenshot
  `docs/screenshot-wave2.png` still needs a vision-enabled review.
- Demo builds with ~255 clippy warnings (warning-only in CI; physics and
  engine are -D warnings clean). Warning cleanup pending.
- User request: subagents should use **nemochonk-nano** instead of
  glimmer (`model: "litellm/nemochonk-nano"`); glimmer's vllm backend
  was down. nemochonk spawns work; deepseek spawns currently fail -122.
- `main` push to GitHub requires explicit user authorization.
- Uncommitted at stop: `STOPPING_POINT.md` update and
  `docs/verification-wave2.md` (write `git add -A && git commit` when
  the shell recovers).

## If the shell dies again

Do not delete `/tmp/stellar-target` blindly — the auto-mode classifier
blocks recursive deletes without bounded authorization. Use the
home-cache target and `RUSTC_WRAPPER=` instead (both worked reliably).
