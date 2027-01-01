# Stellar Engine — Master Prompt (original brief)

> Saved verbatim (trimmed) from the founding session so unattended work can
> refer back to the intent. This is the source of truth for the first release.

Use 20 glimmer subagents to build an engine for realistic space sims using bevy.
We should use high precision 3rd or 4th order integrated n-body gravity for all
bodies over some reasonable threshold like 1M tons. I want to see a small demo of
these systems along with enough supporting systems like camera and controls to
test out the simulation. The test should be a pocket solar system with 6 planets
and varying numbers of moons, two unevenly sized stars, 25 dwarf planets, and
enough debris and comets and asteroids and such to make it easy to find things to
interact with but not so many that it's impossible to navigate without crashing.
Set up the system in an interesting orbit, it doesn't have to be stable but should
last for at least a couple hours.

In the demo you should be able to fly a ship around the solar system and experience
the interesting gravitational interactions first hand. It's a pocket solar system
so should only take say 10 minutes to cross at consistent thrust, maybe 1/100th
scale bodies and 1/1000th scale distances. proper newtonian or even relativistic
physics, this isn't a 2.5d submarine sim or 3d airplane sim with a speed limit.
Collision algorithms will need to use proper speed-invariant techniques, read some
white papers on the topic for how to do it efficiently but even in our pocket
solar system most things are spread out enough that collisions are rare so a rough
pass to prune candidates can be very simple and fast.

I also want very high fidelity lighting. It should use a combination of techniques
to make it feel realistic. our temp assets are available here:
https://bachnewton.github.io/space-game-assets/#common-resolve

We have no token limits only time, so keep the 20 slots running, when one
terminates or runs a long build replace it with a new one. keep builds quick and
focused and use typical recommended practices for reducing build time to keep
development moving.

See `requirements.md` for the full list of initial requirements. Let's tackle a few
at a time. Use a deepseek subagent for planning and verification and helping
glimmer with screenshots (it doesn't have vision enabled). Check them off in the
md as they are built and tested. Do periodic github releases as v0.x.y as features
are completed with builds for windows linux mac and web. Planning and verification
includes ensuring cohesion as the engine grows, features and fixes added later
shouldn't feel tacked on — it should seem like they were originally built that way
even if it requires frequent refactoring.

The engine should be extensible and realism oriented. The physics will be pushed
hard by some of the requirements like planetary scale effects, collision at
relativistic speeds, and n-body computations. Give the physics the attention and
testing it needs to be accurate at the extremes, not to the level of actual
research-grade physics sims but far beyond a typical game engine. We should utilize
GPU resources when they're available.

Follow rust and bevy best practices except where they directly interfere with our
ability to deliver requirements. Save key architecture decisions and diagrams in
markdown in the repo. I don't need every tiny detail just the key decisions that
can't be easily changed later. I'm expecting the first release to have some
end-to-end controllable ships and n body physics meaningfully rendered on screen.
Keep demo/game code separate from engine code as this engine will be used for
multiple games. This will be a mostly unattended session so save this prompt
somewhere you can refer to it and keep working in other areas even when you're
blocked in one.

## Environment notes (recorded during bootstrap, 2027-01-01)

- Rust 1.98.1, Bevy 0.20.1 cached in `~/.cargo/registry`. 16 cores, 60 GiB RAM,
  home partition ~99% full (20 GiB free) — keep `CARGO_TARGET_DIR` under `/tmp`
  (31 GiB tmpfs) and prefer `debug = 1` + `incremental = false` in dev profiles.
- `sccache` is the global `rustc-wrapper`. Build deps once; do not run many
  concurrent full Bevy compiles — cache hits make later builds fast.
- Bevy 0.20.1: UI widgets are NOT in the meta-crate default; `bevy_ui_render`
  exists as its own crate; text uses `Text`/`Node` + `Font`. Do not assume 0.17
  APIs (`Text2d`, `bevy_ui_widgets` default, old `Bloom` fields). Verify against
  the vendored examples in `~/.cargo/registry/src/*/bevy-0.20.1/examples/`.
- GPU: AMD Radeon 740M/760M/780M (Phoenix) — Vulkan available. No NVIDIA here;
  CI (GitHub Actions) must produce Windows/macOS/web builds.
- Assets: `https://space-game-assets.shipwright-studios.workers.dev/models.json`
  lists GLBs; fetch with the worker host, not the GitHub Pages host. Models are
  chunked (`.0`, `.1`, …). License is unknown — vendor a small, clearly-attributed
  subset; do not assume redistribution rights. Fall back to procedural meshes.
- `gh` is authenticated as `fore5fire`; repo `fore5fire/stellar-engine` is public
  and empty. No release yet.
