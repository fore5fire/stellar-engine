# Advisor Review #1 — First Release Architecture

- **Date:** 2027-01-01
- **Reviewer:** senior advisor subagent
- **Scope:** `PLAN.md`, `requirements.md`, `MASTER_PROMPT.md`, existing workspace
  scaffold (`crates/stellar-engine`, `crates/stellar-demo`), Bevy 0.20.1 vendored
  examples, `docs/research/` and `docs/adr/` state.
- **Verdict:** The overall direction is sound, but **do not start the parallel
  build-out in M1/M2 against the current baseline.** There is a real bug in the
  existing integrator, M0 is not actually complete (the demo crate is not
  buildable and renders nothing), and several first-release-driving numbers
  (scaling, travel time, orbital periods, ship thrust) are missing or mutually
  inconsistent. Fix those and lock a headless acceptance suite first.

> Tooling note: two read-only grep calls were blocked by a pi-automode classifier
> rate limit (HTTP 429). I did not bypass the block; the review is based on the
> files I could read, the vendored Bevy 0.20.1 sources, and static inspection. No
> build was run; the compile findings below should be confirmed by a worker as
> part of the M0 gate.

---

## 1. Baseline reality check — M0 is marked done, but is not done

`PLAN.md` checks `[x] M0 Bootstrap: repo, workspace skeleton, build discipline,
CI, docs.` Static inspection shows:

- **`crates/stellar-demo/src/main.rs` does not compile as written:**
  - imports `stellar_engine::StepConfig` and uses `stellar_engine::G`, but
    `crates/stellar-engine/src/lib.rs` re-exports only
    `Body, BodyId, PhysicsWorld, Vec3d`. `StepConfig` is only re-exported inside
    `physics/mod.rs`, not from the crate root, and `G` is not re-exported at all.
  - `#[derive(Resource)] struct Sim` has no `Default`/`FromWorld`, yet `main`
    calls `.init_resource::<Sim>()`.
  - `sync_transforms(world: Res<PhysicsWorld>, ...)` requests `PhysicsWorld` as
    an ECS resource, but `main` never inserts that resource (it is owned by
    `Sim`). Bevy will panic on missing resource at schedule build/run time.
  - `setup` spawns a camera and a `DirectionalLight`, but **no mesh entities**;
    `sync_transforms` is explicitly a placeholder. M0's claim of "a window, a
    camera, a star, a planet" rendered on screen is not true yet.
  - The camera is at ~2.5e8 m and the default `PerspectiveProjection` has
    `far = 1000.0` (`bevy_camera-0.20.1/src/projection.rs`). Even if meshes
    existed, the planet at 2e8 m would be outside the frustum and culled.
- **`.github/workflows/` is empty**, despite M0 claiming CI.
- **`docs/research/` and `docs/adr/` are empty**, despite the plan and master
  prompt requiring saved research notes, ADRs, and diagrams. (`docs/research/
  integrator.md` and `collision.md` are referenced in comments and PLAN but do
  not exist yet.)
- `crates/stellar-demo/Cargo.toml` declares `[profile.dev.package.bevy]` in a
  non-workspace-root crate; Cargo ignores/warns on this. Move it to the
  workspace root `Cargo.toml`.
- The integrator unit test `momentum_is_conserved` advances a star+planet system
  with `dt = 1.0e4 s` for 500 steps while the circular period at `r = 1e9 m` is
  ~1.7e4 s — the test step is more than half an orbit, so it proves very little
  about long-term integration quality, and its absolute tolerance of `1e-3`
  kg·m/s is meaningless without normalising by system momentum. See §4.2.

**Severity: Blocker.** Workers inheriting this scaffold will either waste time
on compile errors unrelated to their task or build tests against a broken base.

**Fix:** Define M0 acceptance as: `cargo check -p stellar-demo` passes; the demo
spawns one real mesh per body using the frame-origin transform path; a body is
visible in a screenshot; `cargo test -p stellar-engine` passes; CI matrix exists
and builds at least native + wasm; docs/research and ADRs contain the initial
documents. Re-open M0 until these hold, or explicitly have one worker land the
fix before fan-out.

---

## 2. What is sound

- **Physics kernel is Bevy-free in intent and pure f64 SI.** Keeping the kernel
  out of Bevy's `f32` transform world is the right call for an engine intended to
  support huge scenes and deterministic tests.
- **Fixed-step symplectic integration with time-warp decoupled from rendering**
  is the right family for orbital mechanics. Choosing a 4th-order composition is
  defensible for high-precision/exaggerated pocket scales.
- **Continuous (swept) collision testing is the right requirement** given
  "no speed limits" and relativistic relative-speed tests. Relative-motion CCD
  is the correct speed-invariant formulation.
- **Crate separation of engine and game content is correct**, as is the rule
  that the engine never depends on the demo.
- **Bevy 0.20.1 choice is fine for the first release** — it is already vendored,
  and the APIs I verified are usable (see §4.6). The key risk is feature/CI/web
  configuration, not the version number itself.
- **Procedural-mesh fallback for unknown-license assets is the correct default**
  and should be treated as the primary path until licensing is resolved.

---

## 3. Risk register (severity + one-line fix)

| ID | Concern | Severity | Concrete fix / alternative |
|---|---|---|---|
| R1 | M0 baseline does not compile/render; CI/ADR/research empty | **Blocker** | Make M0 acceptance executable; one worker fixes the baseline before M1/M2 fan-out. |
| R2 | Existing Yoshida4 mishandles external acceleration and recomputes forces 6x per step; tests are weak | **Blocker** | Fix `external_accel` lifetime/weights, adopt 3-force-eval DKD/FSAL composition or document 6 evals, add convergence-order + thrust-impulse + long-run energy tests (§4.2). |
| R3 | Pocket scaling, travel time, orbital periods, masses, threshold, and "2 hours stable" are inconsistent/unspecified | **High** | Publish a numeric system-spec table and an automated headless validation test; pick torch thrust (~10^3 m/s²) or shrink system, cap/warp time explicitly (§4.7). |
| R4 | Double-single frame origin is overengineering on CPU and ambiguous; origin/velocity interpolation and lighting/depth consequences undefined | **High** | Use f64 barycentric state + f64 `RenderOrigin` subtraction per frame, cast local offsets to f32; reserve double-single for shader/GPU if ever needed; test origin jump and close-up precision (§4.3, ADR-0002). |
| R5 | Collision has no response model; spatial hash is a poor swept broad phase; visual debris vs physical bodies mismatch | **High** | Detect/resolve in barycentric f64 per substep; brute-force O(N²) swept broad phase at N≈250; define CollisionEvent + response; generic shape API with sphere-only v0.1 (§4.4, ADR-0004). |
| R6 | Lighting stack is a list of features, not an acceptance-tested design; multi-star shadows, scaled luminosity/exposure, raytracing, web limits unaddressed | **High** | Scope v0.1 lighting with explicit acceptance criteria and fallbacks; design as composable plugin; defer raytracing/Solari behind capability checks; test 2-star lighting on AMD Vulkan and wasm (§4.5). |
| R7 | f64→f32 conversion boundary, camera near/far/culling, depth precision, and local-frame contract unproven | **High** | Single conversion system/module, origin-at-camera/focus, set `far` from max local distance/infinite, add precision/culling tests; note Bevy 0.20 uses infinite reverse-Z projection (§4.3). |
| R8 | Two-crate split does not enforce "physics is Bevy-free"; plugin/composable/data-driven engine requirements not designed | **Medium** | Add pure `stellar-physics` crate (or CI dependency gate), define `Plugin`/schedule-set API and data-driven content schema in demo; engine must not own demo assets/types (§4.1, ADR-0001). |
| R9 | GPU force kernel assumed viable, but WGSL/WebGL2 lacks f64 and CPU is trivially fast at N≈250 | **Medium** | Keep CPU f64 authoritative for v0.1; GPU behind feature flag + accuracy tests later; use GPU initially for rendering/instancing; require parity tests if added (§4.2). |
| R10 | Bevy 0.20.1 feature set and API details can break Windows/macOS/wasm builds; some plan claims are stale | **Medium** | Target-specific features, wasm/CI job early, verify examples paths; note verified 0.20 APIs (`post_process::bloom`, `camera::Exposure`, `camera::Hdr`, `core_pipeline::tonemapping`, `ui` includes `bevy_ui_render`/widgets) (§4.6). |
| R11 | Milestone order builds rendering before an end-to-end slice; release/CI at the end; missing collision response/lighting/perf gates | **Medium** | Insert M0.5 vertical slice (one body visible via frame origin), pull CI/release early, split M3, add explicit acceptance/perf criteria per milestone (§4.8). |
| R12 | Requirements implicitly relied on but missing from plan (relativistic kinematics, 6-DoF rotational model, pluggable systems, data-driven content, asset licensing, web, releases, future frames/destruction) | **Medium** | Add a scope/deferral table mapping every `requirements.md` item to v0.1 include/defer + architecture constraint; write ADRs for ship dynamics, frames hierarchy, content schema, lighting composability (§4.9). |
| R13 | Physics kernel API/test polish (O(N) lookups, no removal/merge, serde coupling, softening default, error metrics) | **Low** | Add `BodyId→index` map or compact array, removal/merge API, relative-tolerance assertions, explicit softening policy and sensitivity test (§4.10). |

---

## 4. Detailed findings

### 4.1 Crate split (engine vs demo) — Medium

The stated rule ("engine must never depend on demo; physics core must not depend
on Bevy") is good, but the current two-crate layout only enforces the first
half. `stellar-engine` depends on `bevy` at crate level, so the "Bevy-free
physics kernel" is a convention inside one crate. Anyone can `use bevy::...` in
`physics/`; headless tests still compile the Bevy dependency graph (even if
sccache hides most of it); and porting the kernel to wasm/GPU/no_std later means
untangling a crate-level dependency.

Concrete alternative:

```
crates/stellar-physics   # pure Rust, no bevy dep (glam/serde only, optional serde)
crates/stellar-engine    # Bevy plugins/systems/rendering/input adapter; depends on stellar-physics
crates/stellar-demo      # game content, assets, binary; depends on engine only
```

If three crates is considered too much for v0.1, at minimum add a CI check
`cargo tree -p stellar-engine -e normal --prefix none | grep bevy` cannot catch
module imports, so a separate crate is the only real enforcement. Also
under-specified:

- **Composability/pluggability** (requirements: "game agnostic engine supports
  pluggable, composable, optional systems"): no `Plugin`/feature/schedule-set
  design. Specify how a game selects physics, rendering, lighting, camera, and
  input modules; avoid a monolithic `stellar-engine` plugin that hardcodes demo
  assumptions.
- **Data-driven content** ("ability to add game content without needing
  engineering"): system definitions should be data files (e.g., RON/JSON) owned
  by the demo, not hardcoded Rust in the engine or even in a giant `main.rs`.
  Define a schema and a loader/spawner boundary now; retrofitting is costly.
- **Assets/licensing:** PLAN does not mention the asset host or licensing at all.
  First release should ship procedural geometry/materials by default; if any
  external GLB/texture is vendored, record source + license. The master prompt
  already warns licensing is unknown.

### 4.2 Integrator: Yoshida 4th order — Blocker (implementation), High (design details)

**Bug in current implementation.** In
`crates/stellar-engine/src/physics/integrator.rs`, `step_yoshida4` calls
`leapfrog` three times with durations `W1*dt`, `W0*dt`, `W1*dt`. Inside
`leapfrog`, each kick adds `body.external_accel`, and at the end of the first
`leapfrog` call it sets `external_accel = ZERO` for all bodies. Consequences:

- Thrust is applied only during the first substep's two half-kicks:
  total impulse = `0.5*W1*dt*a + 0.5*W1*dt*a = W1*dt*a`, where
  `W1 = 1/(2 - 2^(1/3)) ≈ 1.3512`. That is **~35% too much impulse**, not
  `dt*a`, and the later `W0`/`W1` substeps receive zero thrust.
- The remaining two substeps integrate gravity-only. Even if the impulse were
  scaled to `1/W1`, time-varying/continuous thrust is not integrated
  consistently with the 4th-order composition. For a constant piecewise
  acceleration over the step, the clean approach is to carry external acceleration
  through every substep and multiply each kick by that substep's duration (and
  zero only after the full step), or split thrust as its own symmetric
  kick-drift operator. Whatever is chosen, add an impulse-accuracy test:
  `Δv = a*dt` to tight relative tolerance.

**Cost.** The current generic KDK composition evaluates forces twice per
`leapfrog` × 3 = **6 force evaluations per step**. A drift-kick-drift / FSAL
formulation of the same Yoshida weights needs **3 force evaluations per step**
(combine adjacent kicks around drifts). At N≈250, 6× is still affordable on CPU,
but it matters once time-warp multiplies substeps, and it will matter on GPU
upload/sync latency. Prefer the 3-eval form or explicitly accept and benchmark
the 6-eval form.

**Test gaps.**

- `circular_orbit_keeps_radius_and_period` checks radius/energy at one
  timestep only. It does not prove **4th-order convergence**. Add a test that
  runs the same two-body orbit (and a binary+planet system) at `dt`, `dt/2`,
  `dt/4` for a fixed simulated time and asserts energy-error ratios consistent
  with order 4 (and better than leapfrog by orders of magnitude at the same dt).
- `momentum_is_conserved` uses a timestep (`1e4 s`) larger than half the orbital
  period and an absolute tolerance `1e-3`. Use a physically resolved step and
  relative tolerance (e.g., `|ΔP| / |P| < 1e-12`), and add angular-momentum
  conservation for an isolated system.
- Add a test for **time warp**: running 10 steps of `dt` vs 1 step of `10*dt`
  is *not* equivalent by design, so test that substep policy bounds per-substep
  `dt` by the shortest dynamical time, and that a given sim-time horizon stays
  within energy bounds.
- Add a **softening sensitivity** test: with `eps = 0.1 * r_min`, orbits at
  separations > 100·eps should change by less than a documented tolerance;
  document that softening is a numerical regularisation, not physics.
- The `softening` default of `1.0 m` in `StepConfig` is arbitrary; if a worker
  forgets to set it, gravity at close range is wrong relative to body sizes.
  Make softening required or derive it from world contents with a clear rule.

**Softening vs collisions.** If the true intent is collision handling when
bodies touch, Plummer softening during the gravity step and swept collision at
the surface must be consistent (do not let softening hide close encounters that
the collision system should detect). Define softening ≤ 0.1× smallest
gravitating radius, and test the transition.

**Step-size / adaptive policy.** PLAN says "fixed-step substeps with time-warp",
but no rule for choosing `dt_sub`. Add: `dt_sub` chosen from shortest orbital
period / shortest expected close-approach timescale and capped by a max substeps
per frame; if the cap is exceeded, reduce warp or clamp and surface a HUD
warning rather than silently losing accuracy. At 250 bodies, fixed-step CPU is
fine, but close encounters can still violate the fixed step locally.

**GPU force kernel.** WGSL has no f64 in baseline WebGPU/WebGL2 (WebGL2 has no
compute shaders at all). A GPU force kernel would be f32 or double-single,
losing the f64 precision that justifies the design. At N≈250, O(N²) is 31k
pairs per force evaluation; with 3–6 evals per step and e.g. 60–600 steps/s,
that is a few million pair evaluations per second — trivial on a 16-core CPU. Do
not make GPU physics a v0.1 dependency. Keep CPU f64 authoritative; if a GPU
backend is added, put it behind a feature/runtime capability flag with parity
tests against CPU f64 and tolerance bounds, and use the GPU first for rendering
(instancing, starfield, bloom) which directly serves "utilize GPU resources".

### 4.3 Double-single frame origin and f64/f32 split — High

PLAN ground rule 3 says: "Presentations scales to Bevy's f32 `Transform` via a
float-free (double-single) frame origin" and the architecture section says
"double-single (two f32) `DVec3`-equivalent frame origin ('local frame')" while
also keeping barycentric state in f64. This is conceptually confused:

- If barycentric state is f64 (correct), the local-frame offset for rendering
  should be computed **in f64** as `(body_position - origin_position)` and only
  then cast to f32 for `Transform`. At a 1e9 m system offset, f64 subtraction
  has sub-micrometre error; casting the ~1e8–1e9 m local offset to f32 gives
  ~8–64 m quantisation, which is sub-pixel at those distances and collapses to
  millimetres when the origin is near the body. Double-single arithmetic adds
  complexity, custom math types, and bug surface without improving this.
- Double-single is useful when you *must* represent large coordinates in f32 on
  a GPU shader (e.g., shader-side world coordinates, starfield/sky anchoring,
  or if a future backend stores positions in two f32). It is not needed on the
  CPU where `DVec3` is available. If the intent was a custom `Transform`
  replacement with two f32 components, Bevy's renderer still consumes f32
  `Transform`/matrices, so it would not propagate precision through PBR without
  custom shaders.

**Recommended decision:** `RenderOrigin` resource holding an f64 position
(focus body center, camera, or lerp target); a single `sync_render_transforms`
system computes `local = (pos_f64 - origin_f64).as_vec3()` and writes
`Transform.translation`; all collision/gravity/camera math stays in f64.
Document explicitly that render-frame coordinates are *presentation*, never fed
back into physics.

Missing details to settle in an ADR (see ADR-0002):

1. **Origin selection policy.** "Origin follows player's focus body" is
   reasonable for v0.1, but when the focus changes, all local transforms and the
   camera transform must shift in the same frame in a deterministic order.
   Specify origin at camera vs focus body. Camera-relative origin gives the best
   near-camera precision and makes lighting/shadow focus natural; focus-body
   origin keeps the ship at local zero. Pick one, write the update order, and
   test invariance: same physical state, different origin ⇒ same on-screen
   geometry/camera relative distances.
2. **Velocity/rendering interpolation.** With a fixed physics step and render
   interpolation, interpolate in f64 (or in origin-relative coordinates using
   the same origin for both endpoints) *before* casting to f32. If the origin
   moves, do not lerp transforms computed against different origins. If the
   camera inherits the origin body's velocity, rendering is in a non-inertial
   frame; that is fine for presentation, but the ship's physics velocity must
   remain barycentric/inertial and HUD velocity must state the reference frame.
3. **Camera near/far and culling.** Verified in Bevy 0.20.1:
   `PerspectiveProjection` defaults to `near = 0.1`, `far = 1000.0`, and its
   clip matrix uses `perspective_infinite_reverse` (reverse-Z infinite far)
   while `far` still controls frustum culling/frustum corners. With a local
   origin, a distant planet can still be 1e9 m away, so `far = 1000` will cull
   it (this is exactly what the current demo setup would do). Set `far` from
   the largest local-frame distance each frame (or a generous constant), or use
   an infinite projection where supported. Depth resolution with reverse-Z is
   roughly `2^-23 * z` (e.g., ~12 m at 1e8 m, ~119 m at 1e9 m), which is fine
   for planets but means far-away small ships are not depth-precise; rely on
   origin recentring when the camera approaches them. Two-pass near/far or
   logarithmic depth is a later concern for cockpit-scale near planes
   (0.01 m) and planetary-scale far distances; do not adopt double-single as a
   substitute for depth policy.
4. **Future nested frames.** "Seamless transition between space and planetary
   bodies" is a later requirement. A flat single origin can be extended to a
   frame stack (system barycentric → body-centered → surface-local), but only
   if the engine exposes a `FrameId`/origin transform abstraction now rather
   than hardcoding "one origin follows ship". At minimum, make the origin
   resource pluggable and document the hierarchy plan so v0.1 doesn't bake in
   assumptions.

**Severity: High** for clarity and wasted worker effort; the underlying f64
physics + local f32 render approach is sound.

### 4.4 Collision approach — High

The direction (swept sphere-vs-sphere with relative motion) is right; the
specifics in PLAN are incomplete or mismatched to the stated scale:

- **Spatial hash for swept bodies.** Hashing current positions misses fast
  movers; hashing every cell crossed by a swept segment at relativistic speed
  explodes (e.g., a 0.99c ship crossing 1e9 m in a 1 s frame touches ~10^4–10^6
  cells depending on cell size). PLAN itself notes collisions are rare and a
  rough prune can be simple and fast. With ~250 gravitating bodies, **brute
  force over all pairs with a swept-bounding-sphere/AABB reject is O(N²)=31k
  pairs per check** — cheap, exact, no tuning, no high-speed blowup. Keep a
  spatial acceleration structure only if the physical body count grows into the
  thousands (e.g., if instanced rocks become physical); even then, a BVH or
  broad-phase on *swept AABBs* is safer than a fixed hash at high speeds.
- **Missing collision response.** PLAN covers broad phase and narrow phase but
  not what happens on contact. First release needs at least: `CollisionEvent`
  (bodies, time-of-impact, contact normal, relative speed), ship-vs-body
  resolution (stop/kill normal velocity, slide, or destroy/respawn), and a
  policy for body-body collisions (merge with momentum conservation is simple
  and mass-conserving; fragmentation/destruction is a later requirement). If
  body-body collisions are simply ignored, state that and ensure initial
  conditions avoid overlaps. Collisions must preserve total momentum for
  merged bodies and must be computed in **barycentric f64**, never in f32
  render-local coordinates (origin rebasing would otherwise change collision
  results).
- **Curved trajectories under gravity.** The quadratic assumes constant relative
  velocity over the interval. Gravity curves paths, especially for slow
  approaches; run narrow-phase over each integrator substep interval (or bound
  substep so the sagitta error is much smaller than radii) and document the
  approximation. For relativistic ship speeds gravity deflection is negligible,
  but the ship hitting a planet at speed needs CCD across the substep/frame.
- **Numerical robustness at extreme speeds.** In f64, `b² - 4ac` can lose
  precision near tangency and when speed is huge relative to radii; use the
  closest-approach/capsule formulation or the stable quadratic root, and test
  grazing hits with impact parameter `R ± 1e-9 R` at relative speeds up to
  `0.99c` (ground rule 5). Also test ships crossing multiple bodies in one
  step and zero-relative-velocity overlap (initial overlap handling).
- **Shape API.** v0.1 can use spheres for all bodies and the ship, but
  requirements later need modules/destructible ships/cargo bays/planetary
  surfaces. Define a `Collider`/shape abstraction (sphere now, capsule/convex/
  triangle-mesh later) and a broad-phase interface now; avoid hardcoding sphere
  fields into the physics body if a small trait/enum is cheap.
- **Visual debris vs physical bodies.** PLAN promises ~200 gravitating small
  bodies plus "a few thousand instanced visual rocks". Those visual rocks have
  no physics/collision; if they are placed where the player flies, they are
  directly contradicting "easy to find things to interact with" and later
  mining/scanning requirements. Decide: either (a) make all visible instanced
  rocks non-colliding decoration deliberately kept as distant belts/background,
  or (b) make a subset (nearest/important) physical with simple sphere collision.
  Document the choice in the demo content spec.
- **Broad-phase data ownership.** Physics world should probably own a collider
  radius (it already has `radius`) and expose a collision query; rendering
  entities map by `BodyId`. Avoid putting collision logic in Bevy systems that
  depend on `Transform` (f32/local) because of the precision and origin
  coupling.

See ADR-0004.

### 4.5 Lighting stack — High

PLAN lists "multi-star directional + point lighting, emissive star discs, bloom
+ ACES/HDR tone mapping, physically-placed starfield" with Bevy 0.20
`bevy_light` / `bevy_post_process` / `bevy_pbr`. That is a reasonable raster
feature set, but it is not yet a plan with acceptance criteria, and
`requirements.md` asks for "high fidelity, composable lighting techniques for
ultra realistic scenes. include ray tracing and many others". Specific gaps:

- **Multi-star lighting physics.** Two stars with very different temperatures
  means two light colors/intensities and two shadow directions. Bevy PBR
  supports multiple directional/point lights, but:
  - `DirectionalLight` is an infinitely distant uniform light: using one per
    star with constant illuminance is wrong across a system with wide orbit
    radii (flux should scale as 1/r²). `PointLight` at each star gives correct
    spatial falloff across bodies, but shadows require a cube map per light
    (6 faces) and are expensive, especially on the integrated AMD 740M; Bevy's
    shadow atlas/tiling has limits. Plan must choose and validate a concrete
    strategy, e.g.: two `DirectionalLight`s with per-frame illuminance derived
    from the focus/camera distance to each star (cheap, good shadows, uniform
    lighting within a body), plus optional `PointLight`s for close-range
    lighting, or a custom shader/material for physically scaled star flux. Test
    two directional shadow casters + two point lights on AMD Vulkan and in the
    web build; verify shadow map budget/overlap behavior in Bevy 0.20.
- **Scaled luminosity and exposure.** Because radii are ×1/100 and distances
  ×1/1000 while PLAN sets stars to 1/100 solar mass, the luminosity/intensity
  at planets is not solar-scaled; if you use Bevy physical light units
  (`PointLight` lumens/lux, `DirectionalLight` illuminance) you must derive
  star luminosity from a chosen model and set `Exposure`/`AutoExposure`
  accordingly. Otherwise stars will either blow out or fail to illuminate
  planets, and two unequal stars may not read as unequal. Pin down units,
  reference values, and tonemapping in a lighting ADR/spec; include a
  screenshot-based acceptance test (stars, planets lit on day/night sides,
  shadows, bloom, no NaNs/black screen).
- **Ray tracing / Solari.** Bevy 0.20 has `bevy_solari` feature/examples, but
  ray tracing depends on GPU/driver support (the local Radeon 740M is an
  integrated part and CI/web runners definitely lack RT), and web/WebGL2 has no
  ray tracing. Do not make RT a v0.1 requirement. Design the lighting stack as
  composable plugins/feature-gated passes with a raster fallback; record RT as
  deferred with capability detection. "Composable lighting techniques" should
  mean a pipeline of optional plugins/passes, not a single hardcoded setup.
- **Atmosphere, starfield, textures.** "Physically-placed starfield" needs a
  decision (custom skysphere shader vs cubemap skybox; Bevy 0.20 `Skybox` is a
  component on a camera from a cube texture, as seen in `examples/3d/skybox.rs`,
  which requires a cubemap asset; a procedural starfield shader avoids asset
  licensing and supports correct in-universe orientation/parallax later). Planet
  surface shaders/normal maps/atmosphere scattering are not scoped; asset license
  is unknown, so procedural materials/textures are the safe path for v0.1.
- **Web/native parity.** WebGL2 (feature enabled in workspace) has no compute
  shaders and fewer texture/render features; bloom/HDR/tonemapping are supported
  in Bevy's renderer to varying degrees, but multi-light shadows and high-res
  shadow maps may be slow or unavailable. Decide whether web v0.1 quality tier
  drops point-light shadows/volumetrics, and test it in CI.
- **Performance budget.** Requirement asks for 60 FPS on an RTX 4070, but local
  dev/test GPU is a Radeon 740M. Set an explicit budget/target tier (e.g.,
  ≥60 FPS at 1080p on 740M for v0.1 default settings, with quality presets) and
  measure early; otherwise high-fidelity lighting can starve the physics/render
  loop.

**Fix:** write a short lighting spec/ADR with: v0.1 techniques (multi-star light
rig, shadows, emissive stars, bloom, tonemapping/exposure, procedural
starfield), deferred techniques (RT/Solari, GI probes, volumetric scattering,
atmosphere), unit/intensity table, quality presets, and acceptance screenshots
+ frame-time budgets. Have a worker validate the Bevy 0.20 API paths and
multi-light behavior before M2 expands.

### 4.6 Bevy 0.20.1 choice and feature/API notes — Medium

Bevy 0.20.1 is fine; verified specifics that workers must not get wrong:

- **Feature set:** workspace `bevy` has `default-features = false` with features
  `["3d", "ui", "default_font", "png", "keyboard", "mouse", "x11", "wayland",
  "webgl2"]`. In 0.20.1:
  - `3d` pulls `default_app`, `default_platform`, `3d_bevy_render`, which
    includes `bevy_light`, `bevy_pbr`, `bevy_post_process`,
    `bevy_core_pipeline`, `bevy_gltf`, `tonemapping_luts`, `hdr`, etc. Good.
  - `ui` includes `ui_api`, `ui_bevy_render`, `bevy_ui_render`,
    `bevy_ui_widgets`, `bevy_input_focus`. This **contradicts the environment
    note in MASTER_PROMPT** that UI widgets are not in the meta-crate default;
    workers should verify with a tiny HUD compile/run rather than trusting
    either claim. (Maybe the note refers to `DefaultPlugins` without the `ui`
    feature or `bevy_feathers`; do not assume widget names.)
  - `keyboard`/`mouse` exist as separate features; `default_platform` includes
    `x11`, `wayland`, `webgl2`, `bevy_winit`, `multi_threaded`, etc. Enabling
    `x11`/`wayland`/`webgl2` unconditionally in workspace features is not
    ideal for Windows/macOS/wasm builds; verify with a CI matrix or move
    platform-specific features to target-specific dependency tables.
  - `ui` includes `bevy_ui_render`, so `Text`/`Node` HUD should render if `ui`
    is enabled; but the MASTER note warns about 0.17 APIs (`Text2d`,
    `bevy_ui_widgets` defaults, old `Bloom` fields), so verify against
    examples.
- **Verified 0.20 API paths:**
  - Bloom: `bevy::post_process::bloom::{Bloom, BloomCompositeMode}`. The example
    attaches `Bloom::NATURAL` to the camera (`examples/3d/bloom_3d.rs`); old
    `Bloom` fields like `intensity`/`prefilter` still exist on `Bloom` in 0.20,
    but `Bloom::NATURAL` is the recommended starting point.
  - Tonemapping: `bevy::core_pipeline::tonemapping::Tonemapping` (example uses
    `Tonemapping::TonyMcMapface`); the tonemapping example also adds the `Hdr`
    marker component (`bevy::camera::Hdr`) to the camera. Do not assume HDR is
    on by default just because a Camera3d exists.
  - Exposure/physical camera: `bevy::camera::{Exposure, PhysicalCameraParameters}`
    (`examples/3d/lighting.rs`); auto exposure is `AutoExposure` +
    `AutoExposurePlugin` in `examples/3d/auto_exposure.rs`. Verify whether the
    bloom example relies on default exposure/HDR or needs explicit `Hdr`.
  - Shadows: `bevy::light::CascadeShadowConfigBuilder` for directional lights;
    `DirectionalLightShadowMap`/`PointLightShadowMap` resources in `bevy_light`
    control shadow atlas size. Multi-light shadow behavior needs empirical
    testing.
  - Skybox: `bevy::light::Skybox` component on camera with a cube texture
    (`examples/3d/skybox.rs`); for a procedural starfield, a custom shader or
    environment map is safer than depending on an unlicensed cubemap.
  - Camera projection: `PerspectiveProjection` default `near=0.1`, `far=1000`;
    clip matrix uses infinite reverse-Z. `far` still culls, so set it
    appropriately for local-frame distances (or use `Far`/infinite support).
- **CI/release risk.** CI workflows are empty. Windows/macOS builds from Linux
  require GitHub Actions runners (or cross toolchains) and web builds need wasm
  target + asset serving + WebGL2/WebGPU validation. Starting this at M4 is too
  late; make a minimal CI matrix part of M0/M0.5. GitHub repo is public/empty,
  no releases yet; version pinning `0.20.1` with lockfile (does the repo commit
  `Cargo.lock`? ensure it does for an application) and vendored cache note.
- **sccache/target discipline:** plan is good; also avoid multiple workers
  compiling Bevy simultaneously. Since home disk is ~99% full, verify
  `CARGO_TARGET_DIR=/tmp/...` is enforced in CI/local scripts and clean up old
  `/tmp` targets. `sccache` may cache under home; check cache dir location
  doesn't fill home (or set `SCCACHE_DIR=/tmp/...`).

### 4.7 Pocket-system scaling — High

PLAN's scaling rules contain hidden arithmetic contradictions. Let's write the
numbers down (these should become an automated test/spec, not prose):

Assume `AU' = AU_real / 1000 = 1.496e8 m`.

| Quantity | Real | Scaled / PLAN rule | Result |
|---|---:|---|---|
| Earth radius | 6.371e6 m | radius /100 | 6.37e4 m |
| Earth mass (density preserved) | 5.972e24 kg | mass ×(1/100)^3 = ×1e-6 | 5.97e18 kg |
| Earth surface gravity | 9.81 m/s² | GM/r² = ×1e-2 | 0.098 m/s² |
| Sun mass (density preserved) | 1.989e30 kg | ×1e-6 | 1.99e24 kg |
| PLAN star mass | — | 1/100 solar mass each | 1.99e28 kg |
| Star radius | 6.957e8 m | radius /100 | 6.96e6 m |
| Star density under PLAN | ~1408 kg/m³ | 1.99e28 kg / sphere(6.96e6 m) | ~1.4e7 kg/m³ (10^4× solar) |
| Star surface gravity | 274 m/s² | GM/r² | ~2.74e4 m/s² (100× solar) |

So PLAN's "density preserved" applies to planets/moons under the radius rule,
but its stars are **not** density-preserved: 0.01 solar masses at 1/100 solar
radius is 10,000× solar density. That may be acceptable artistic license (a
compact "pocket" star), but it must be stated and used consistently; otherwise
orbital periods and lighting assumptions are off by orders of magnitude.

**Binary and orbit times with PLAN's 2 h binary and 0.01 Msun stars:**

- Two 0.01 Msun stars with `P_bin = 7200 s`: total separation
  `a = [G(M1+M2)(P/2π)^2]^(1/3) ≈ 1.52e8 m` (~1 AU'), each star ~21.8 radii
  from the other, orbital speed ~6.6e4 m/s. Reasonable as a visual binary.
- Holman–Wiegert circumbinary stability requires roughly `a_planet ≳ 2.0–2.5
  a_bin` (for equal masses); so inner circumbinary planet is at least
  ~3.8e8 m. Its period around total mass 3.98e28 kg is ~7.9 h; a planet at
  10 AU' (1.5e9 m) has P ~62 h; at 30 AU' (4.5e9 m), P ~324 h (13.5 days).
  In 2 h of sim time the inner planet completes ~25% of an orbit; a 10 AU'
  planet ~3%; outer planets are essentially static. **PLAN promises "a couple
  hours" stability and "interesting orbit/visual motion" but has no time-warp
  or system-layout numbers to achieve visible motion.**
- If instead stars were density-preserved (2e24 kg), periods would be ~11.5
  days for a 1 AU' orbit; PLAN's 0.01 Msun choice is what makes planet periods
  hours. Pick one scaling model and verify the desired 2 h stability + visible
  motion.

**Travel time / thrust is the biggest hidden inconsistency.** "Cross the
pocket system in ~10 min at consistent thrust" is incompatible with realistic
1g accelerations at 1/1000 AU distances:

- Accelerate half, decelerate half: `t = 2 sqrt(d/a)`, so `a = 4d/t²`. For a
  ~5e8 m crossing in 600 s, `a ≈ 5556 m/s²` (~566 g); for 2e8 m,
  `a ≈ 2222 m/s²` (~227 g). At `a = 10 m/s²` (~1 g), crossing 2e8 m takes
  ~2*sqrt(2e8/10) ≈ 8,944 s ≈ 2.5 h (and 5e8 m takes ~4 h).
- If "consistent thrust" means continuous acceleration without flip, a = 2d/t²
  is still ~1,100–2,800 m/s² for 2–5e8 m. Either way, a 10-minute crossing at
  pocket-AU distances requires a **torch drive with ~10^3 m/s² (hundreds of g)**
  or a substantially smaller system (but body radii ×1/100 and binary star
  separation ~1.5e8 m prevent shrinking much). Decide and document the ship
  drive: e.g., "maneuver drive 3,000 m/s², delta-v unlimited for demo, crossing
  core in ~7 min"; then think about collisions/docking/landing and relativistic
  checks (sustained 3,000 m/s² reaches 0.1c in ~10^4 s, so relativistic
  kinematic requirement matters within a session if the player holds thrust).
  Add an automated "travel-time budget" test/calculation to the demo spec.

**Threshold and body classification.** PLAN says threshold ≥1e9 kg (≈1M tons)
for planets, moons, dwarfs, large asteroids, **and ship**; but "mass ≥ 1e9 kg"
in scaled units means a 43 m radius asteroid at 3,000 kg/m³; comets and small
debris fall below it, and a realistic ship is far below 1M tons (and a 1M-ton
ship at 10 m radius is ~2.4e6 kg/m³). Clarify two separate concepts:

1. **Gravitational source set:** bodies whose mass contributes to the N-body
   force sum. For consistency, at N≈250 you can include all bodies above the
   threshold; sub-threshold objects should still be integrated as test
   particles under the source set (and can optionally contribute if cheap).
2. **Physical/collidable object set:** includes ship, comets, debris, visual
   rocks as decided. The ship should experience gravity regardless of its mass;
   if its mass is below threshold, do not include its self-gravity/back-reaction
   (treat as test particle) unless it is heavy enough to matter. Never
   double-count gravity if the ship is both a source and integrated in N-body:
   the N-body acceleration already includes it (self-term excluded), so don't
   add an extra central-source acceleration.

**Stability / initial conditions.** No plan for building the initial state:
hierarchical (Jacobi/Keplerian) initial conditions, barycentric recentering,
and moons bound to planets require careful velocity construction; naive
placement produces immediate ejections/collisions. The first release depends on
this heavily ("interesting orbit ... last at least a couple hours"). Add a
`SystemSpec` with explicit numbers (masses, radii, semi-major axes, eccentricity,
inclination, phase, moons, belts) and a headless test that integrates the whole
system for the required horizon checking: no body leaves the system, no
unintended collision, energy drift bound, closest-approach margin, and body
count/threshold rules. If time-warp >1 is offered, define the stability horizon
in sim time and cap warp or provide a deterministic reset.

**Softening at pocket scale.** "softening ε tuned to smallest body" can be
large if small gravitating asteroids are ~40 m; ensure it does not distort
planet/moon orbits at separations of ~1e5–1e8 m (test sensitivity). Prefer
`ε = min(0.1 * r_min, ...)` and document.

### 4.8 Milestone order — Medium

Current: M0 bootstrap (marked done), M1 physics kernel, M2 rendering, M3 demo,
M4 polish/release.

Problems:

1. **No end-to-end vertical slice until M3.** Rendering (M2) cannot be verified
   without a scene/system, but the system definition belongs to the demo;
   workers may build lighting/rendering against throwaway content or block on
   demo work. Insert **M0.5 / M1a vertical slice**: one body + one mesh + camera
   via the real `RenderOrigin` path + HUD FPS, visible in a screenshot, with a
   fixed-step physics loop. This proves the f64→f32/origin/camera/Bevy 0.20
   pipeline before large parallel investment.
2. **M0 is not actually done.** Reopen or gate M1/M2 on the fixes in §1 and
   initial research docs/ADRs (which are currently empty). Research briefs were
   "dispatched" but no files exist; require them in M1.
3. **Release engineering is deferred to M4.** CI workflows are empty. Bring a
   minimal CI matrix (Linux native check/test, wasm check/build, plus release
   jobs for Windows/macOS/web) into M0.5/M1; waiting until M4 risks platform
   breakage from features/assets/threading being discovered too late.
4. **M1 lacks collision response and a precise "tested" criterion.** M1 says
   "integrator + tests + collision broad/narrow phase"; add collision response
   events/policy, speed-invariant tests at 0.99c, substep/curvature policy, and
   long-horizon energy/momentum tests for the actual demo-like N-body system.
5. **M2 lighting scope is unbounded.** Split into M2a minimal PBR/star/planet +
   one light + bloom/tonemap/HDR (screenshot), M2b multi-star rig, shadows,
   starfield, exposure/quality presets + perf measurements. Add frame-time and
   visual acceptance gates.
6. **M3 bundles system definition, spawning, flight, HUD, screenshots.** Split
   data-driven system spec + spawner; ship Newtonian flight + camera; HUD
   (time-warp, velocity, orbit/focus); screenshot/soak tests. Define ship
   dynamics (linear thrust + rotational model) before M3; currently no ADR or
   details on 6-DoF rotation/thrust/assist/time-warp input.
7. **No explicit verification/screenshot loop.** The user expects the advisor to
   verify with screenshots (glimmer lacks vision). Plan should name the
   verification artifact per milestone (headless test log, screenshot path,
   perf trace) and require checks before ticking `requirements.md`.

### 4.9 Requirements not addressed or implicitly deferred — Medium

`requirements.md` is a long-term list; first release only needs a subset, but
the plan must say which items are **deferred** and which impose **architectural
constraints now**. Gaps:

- **"Full, unrestricted relativistic kinematics. no speed limits"** and master
  prompt "proper newtonian or even relativistic physics": PLAN is Newtonian
  only. That may be acceptable for v0.1, but define the scope: no artificial
  speed cap, no terminal velocity/drag; Newtonian gravity/kinematics; relativistic
  kinematics (velocity addition, time dilation, relativistic momentum) is
  deferred, with a note on where it plugs in (ship/integrator/force model) and
  a collision test at 0.99c. If torch-drive thrust reaches relativistic speeds
  within minutes, revisit whether v0.1 needs relativistic correction sooner.
- **6-DoF ship control based on Newtonian acceleration:** PLAN says "ship
  flight" but no model for translation thrust, rotation inertia/torque vs direct
  angular control, RCS, stability assist, or reference frame display. Add an
  ADR/spec; at minimum ship is a test particle with user-controlled external
  acceleration, no drag; define whether rotational motion is kinematic or
  rigid-body.
- **Camera/third-person view:** requirements mention third person view and
  controls; PLAN M2 mentions camera but not chase/orbit/focus mechanics,
  collision with terrain/ship, or sensitivity across scales.
- **"seamless transition between space and planetary bodies, orbital stations,
  EVA, landing"**: not v0.1, but it requires nested local frames, non-inertial
  physics, and multi-scale collision/rendering. The frame abstraction in v0.1
  should not prevent this (see ADR-0002).
- **"Support for different types of artificial gravity", "save game system",
  "online support", "split screen", "Xbox controller", "launcher with auto
  update", "scripted cut scenes", animation, combat, docking, economy, AI,
  quests, mining, scanning, quests/dialogue, world nature/city, hand-to-hand,
  ship modules/destruction, planetary destruction/Roche limit**: all long-term;
  first release does not need them, but state explicitly they are out of scope
  for v0.1. Some constrain architecture now cheaply:
  - **Save game:** physics world is `Serialize/Deserialize` already (good);
    keep IDs stable and document serialization of render/camera/demo state.
  - **Pluggable/composable systems:** design `Plugin` composition now.
  - **Data-driven content without engineering:** define content schema now.
  - **Destruction/Roche limit:** collision API should be extensible beyond
    spheres; keep body mass/radius state separate from presentation meshes.
  - **Online co-op:** determinism/precision/reproducibility; keep physics pure
    and deterministic (avoid platform-dependent transcendentals in hot loop;
    fixed constants for Yoshida weights rather than runtime `powf` if you ever
    want bitwise determinism; note f64 reductions/parallelism can change
    floating-point order).
  - **Ray tracing/high fidelity composable lighting:** lighting plugin API and
    capability tiers now.
- **Assets:** no asset/licensing plan; first release should use procedural
  meshes/materials/starfield until licensing is confirmed, and vendor only
  clearly-attributed subsets.
- **Web builds & releases:** mentioned in master prompt/requirements only in
  passing; CI workflow absent. Add target matrix, wasm/WebGL2 capability
  restrictions, release checklist and versioning (v0.x.y) now.
- **"Appropriate precision for massive scenes"**: f64 + local origin covers
  pocket system; but future body-local/surface frames and huge interstellar
  scales need the hierarchical frame story; document that double-single is not
  the answer at CPU and that very large scales will need frame hierarchy
  and/or shader double-single.
- **GPU utilization:** requirement "utilize GPU resources when they're
  available"; plan's GPU force kernel is questionable at N≈250 with f64. State
  v0.1 GPU usage as rendering/instancing/post-processing, with physics GPU as a
  later optional backend; this satisfies the requirement without compromising
  correctness.

### 4.10 Physics kernel API / tests — Low (but cheap to fix now)

- `PhysicsWorld::get`/`get_mut`/`index_of` are O(N) linear scans; fine at 250
  bodies, but add a `BodyId → usize` index or document limits. Removal/merge
  API is absent, which collision response/destruction will need; add
  `remove`/`merge` with stable IDs now.
- `serde` dependency on body/world is fine and useful for save games, but keep
  it optional if the pure physics crate is reused without serde.
- `compute_accelerations` is single-threaded; at 250 bodies fine, but plan for
  optional rayon/parallel or GPU later. Do not parallelize before deterministic
  tests exist.
- `G`/`C` are `pub` but lib.rs doesn't re-export them (`stellar_engine::G`
  used in demo fails); re-export public API consistently or make demo use
  `stellar_engine::physics::G`.
- Add `#[must_use]`/docs and check `cargo clippy`/fmt in CI.
- Test suite should live where it runs fast without Bevy/GPU; with a pure
  physics crate `cargo test -p stellar-physics` is seconds, not a Bevy build.

---

## 5. Recommended pre-fan-out gate (minimal, ordered)

1. **Fix/verify M0 baseline** (one worker, before others build):
   - re-export public physics API (`StepConfig`, `G`, `Integrator`, etc.) from
     `stellar-engine`;
   - make demo compile (`Sim: Default` or `insert_resource`, insert/read
     `PhysicsWorld` correctly, spawn meshes, set camera `far` appropriately,
     add a visible light and sky/clear color);
   - capture a screenshot with a planet visible via the local-frame transform
     path (even a simple sphere);
   - create `.github/workflows/ci.yml` (Linux check/test; wasm check) and empty
     docs get their initial files; move `[profile.dev.package.bevy]` to
     workspace root.
2. **Fix the integrator thrust bug and prove order/tests** (one worker):
   - correct `external_accel` handling across all Yoshida substeps (or
     symmetric splitting), add impulse test;
   - switch to 3-force-eval DKD/FSAL composition or document/benchmark 6 evals;
   - add convergence-order, relative momentum/angular-momentum, long-horizon
     energy, softening-sensitivity, and thrust tests; use resolved timesteps.
3. **Publish the numeric `SystemSpec` + travel-time/thrust budget** (demo +
   physics coordination):
   - choose scaling model (state explicitly that stars are 0.01 Msun / radius
     /100, not density-preserved, or switch to density-preserved stars and
     adjust periods);
   - choose ship drive acceleration to satisfy "~10 min crossing" and document
     time-warp; include rough calculations in plan;
   - define radius/mass/position/semi-major-axis/phase for 2 stars, 6 planets,
     moons, 25 dwarfs, ~200 small bodies; define which are gravitating sources
     vs test particles vs decorative visuals;
   - add a headless test integrating the real system for the 2-hour horizon
     (sim time) with energy/close-approach/ejection assertions.
4. **Write ADRs/specs before M2/M3 code:**
   - ADR-0001 crate split (prefer 3 crates or CI gate);
   - ADR-0002 units/frames/render origin + camera/depth policy;
   - ADR-0003 integrator (Proposed until tests pass);
   - ADR-0004 collision + response + speed-invariance tests (Proposed);
   - lighting spec/ADR with v0.1 techniques, deferred raytracing, multi-star
     shadow strategy, units/exposure, acceptance screenshots, perf budget;
   - ship dynamics/camera/HUD/time-warp spec.
5. **Milestone reorder:** M0.5 vertical slice → M1 physics (completed tests +
   collision response) → M2 rendering/lighting slices with screenshots → M3
   data-driven demo + ship flight + HUD/time-warp → M4 polish + CI/releases.
   Pull CI/release matrix early; keep the 20-glama-worker fan-out only on
   independent, well-scoped tasks with non-overlapping files and build slots.

---

## 6. Acceptance tests to require (minimum)

- **Integrator:** 4th-order convergence ratio; energy/angular momentum
  conservation over long horizon for binary+planets; momentum relative error
  `<1e-10`; thrust impulse `Δv = a·dt` to `<1e-6` relative; softening
  sensitivity; time-warp/substep bounds.
- **Collision:** swept sphere-sphere at `v_rel = 0.99c` and `1e-6c` gives same
  contact/non-contact outcome for equivalent geometry/time; grazing hit
  tolerance; multiple-body encounter in one step; no tunneling; response
  conserves momentum; collision result invariant under render-origin changes;
  curved-gravity encounter bound.
- **Frames/rendering:** close-up precision (camera 1 m from a 10 m ship at a
  1e9 m barycentric offset: local transform error ≤ 1e-3 m); origin jump leaves
  screen/camera consistent; camera `far` does not cull distant bodies at local
  distances; depth/z-fighting smoke screenshot; two-star lighting screenshot
  with shadows and bloom; HUD time-warp/velocity displays correct reference
  frame.
- **Demo system:** spawn count matches spec; all required body classes present;
  threshold/source rules verified; 2-hour sim-time stability (no unintended
  ejections/collisions); travel-time/thrust budget check; frame-rate budget on
  local AMD 740M at chosen quality tier; at least one end-to-end screenshot and
  soak run.
- **Build/release:** `cargo fmt --check`, `cargo clippy` (appropriate level),
  `cargo test -p stellar-physics` headless, `cargo check -p stellar-demo` on
  Linux + wasm; CI release artifacts for Windows/Linux/macOS/web; `Cargo.lock`
  committed.

---

## 7. Open questions for the orchestrator

1. **Scaling/stars:** Are stars supposed to be density-preserved (small mass,
   long periods) or 0.01 Msun at /100 radius (compact/high-gravity, hours-long
   periods)? This changes periods, lighting, stability, and collision energy.
2. **Crossing time:** Is "10 minutes across at consistent thrust" a hard
   requirement? If yes, what drive acceleration is authorised (torch ~10^3
   m/s²), or is the pocket system core smaller than 1 AU'? If no, state the
   target crossing time/thrust.
3. **Time warp:** Is warp in v0.1? What rates and controls? Does the 2-hour
   stability requirement mean 2 h wall time at 1× or 2 h sim time, and how does
   warp interact?
4. **Ship dynamics:** Newtonian translation + kinematic rotation, or full
   rigid-body rotational dynamics? Is the ship a gravity source or test
   particle (mass)?
5. **Visual debris:** Are the few thousand instanced rocks physical/collidable
   or purely decorative background? Which bodies must be interactable in v0.1?
6. **Relativity:** Confirm v0.1 is Newtonian kinematics/gravity with
   speed-invariant collision and no speed clamp, and relativity is deferred.
   Confirm GPU physics is not a v0.1 requirement.
7. **Lighting/web quality:** Is web a first-class v0.1 target with reduced
   lighting features (no RT, limited shadows) or a best-effort build? What is
   the local frame-rate target on the Radeon 740M?
8. **M0 status:** Should M0 be re-opened until the demo compiles and a body is
   visible on screen, with CI and research/ADR docs in place?

---

## 8. Summary judgment

The plan's core instincts (pure f64 physics kernel, bevy-free math, local
render origin, symplectic high-order gravity, swept collision, engine/demo
separation) are right. The failure mode is **unverified assumptions presented
as settled decisions**: M0 is marked done while unbuildable, the existing
integrator misapplies thrust by 35% and lacks order tests, and the pocket-scale
numbers do not yet produce the claimed orbit/travel-time experience. Fix the
baseline, publish the numbers as executable specs, and make the frame/origin and
lighting contracts concrete before the 20-worker fan-out; then the remaining
architecture is a reasonable basis for a strong first release.
