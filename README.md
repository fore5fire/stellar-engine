# Stellar Engine

A game-agnostic engine for realistic space simulation, built on
[Bevy](https://bevyengine.org/) 0.20. High-precision n-body gravity, 6-DoF
Newtonian flight, speed-invariant collision detection, and physically
plausible multi-star lighting.

> Status: **pre-release**. First milestone is a flyable pocket binary-star
> solar system. See `PLAN.md` for the roadmap and `requirements.md` for the
> full feature checklist.

## Workspace layout

| Crate | What it is |
|---|---|
| `crates/stellar-engine` | The engine. Game-agnostic: physics kernel (pure Rust, Bevy-free), rendering, input, lighting. |
| `crates/stellar-demo` | The pocket-solar-system demo game. Depends on the engine only. |

The engine never depends on a game. New games depend on `stellar-engine`.

## Quick start

```sh
# Engine tests (headless, no GPU needed)
CARGO_TARGET_DIR=/tmp/stellar-target cargo test -p stellar-engine

# Run the demo
CARGO_TARGET_DIR=/tmp/stellar-target cargo run -p stellar-demo
```

Build discipline (see `PLAN.md`): use `CARGO_TARGET_DIR=/tmp/stellar-target`
on this machine (home partition is ~99% full), build one crate at a time, and
prefer `cargo check` before `cargo build`. sccache is configured globally.

## Physics in one paragraph

State is f64 SI (meters, kg, seconds). Bodies above 1e9 kg are integrated
with a 4th-order Yoshida composition of leapfrog (symplectic, energy-bounded
over hours). Collision detection is continuous — swept spheres with exact
time-of-impact, so a ship at 0.9c cannot tunnel through a planet. See
`docs/research/` for the design briefs and `docs/adr/` for decisions.

## Releases

Tagged releases (`v0.x.y`) build Windows, Linux, macOS, and Web (WASM)
artifacts via `.github/workflows/release.yml`. See `docs/releases.md`.
