# ADR-0002: Units, coordinate precision, and render frames

- **Status:** Proposed (requires a worker to implement the `RenderOrigin` path
  and pass the precision/camera tests below; this refines the `PLAN.md` wording
  about "double-single frame origin")
- **Date:** 2027-01-01

## Context

The first release needs a pocket binary-star system whose barycentric positions
span roughly `1e8–5e9 m` (scaled AU ≈ 1.496e8 m) while ships/landing cameras may
be centimetres to metres from geometry. Bevy's `Transform`, shader inputs,
lighting, and depth buffer use `f32`. `f32` spacing at `1e9 m` is ~64 m and at
`1e8 m` ~8 m, which is unacceptable if raw system-scale coordinates are placed
in `Transform`. Meanwhile, physics must remain high precision in SI (`m`, `kg`,
`s`, `f64`) so n-body integration, Kepler orbits, and collision detection stay
accurate.

`PLAN.md` currently says both:

- barycentric state is double-precision (`f64`), and
- presentation uses a "double-single (two f32) `DVec3`-equivalent frame origin"
  with all `Transform`s as local-frame offsets following the player's focus body.

That mixes two different solutions:

- **CPU f64 + origin subtraction:** subtract two `f64` positions, then cast the
  (small) difference to `f32`. At a 1e9 m offset the subtraction has ~1e-7 m
  error, and the local offset's f32 precision is good near the origin.
- **Double-single (two-f32) arithmetic:** needed when *only f32 is available*
  and one must represent large coordinates without f64 (typically a GPU shader).
  Bevy's CPU-side `Transform` and PBR pipeline still consume `f32`; a custom
  double-single type does not propagate precision through them without custom
  shaders and is unnecessary complexity on CPU.

Additionally, Bevy 0.20.1 `PerspectiveProjection` defaults to `near = 0.1`,
`far = 1000.0` and uses an infinite reverse-Z clip matrix
(`perspective_infinite_reverse`), while `far` still drives frustum culling.
A raw local-frame planet at `2e8–1e9 m` will be culled by default `far`, and
depth precision scales approximately as `2^-23 * z` (~12 m at `1e8 m`,
~119 m at `1e9 m`) — fine for planets when the origin is nearby, but requiring
discipline for camera near/far and future cockpit-scale views.

Future requirements (seamless space↔planet↔station transitions, EVA, landing on
moving bodies) need nested/local frames and non-inertial presentation; the
first-release design must not bake in a single flat system origin.

## Decision

1. **Physics units and state:** SI (`m`, `kg`, `s`) in `f64`. The authoritative
   state (`stellar-physics`) is barycentric `f64` positions/velocities (`glam::
   DVec3` or equivalent). Gravity, integration, collision detection/response,
   and camera-relative physics queries are computed in this f64 state. No
   arbitrary speed clamp, drag, or terminal velocity.
2. **Render frame origin (`RenderOrigin`):** presentation is relative to a
   per-frame `f64` origin (`origin_position: DVec3`). Default policy for v0.1:
   camera-relative or focus-body-relative origin (choose one and document;
   recommended initial policy: the focused body/camera anchor, selected by an
   explicit resource, with the camera transform also expressed in that frame).
   Each frame, in one engine system:
   - compute `local = (body.position_f64 - origin.position_f64)` in f64;
   - cast only the result to `f32` and write `Transform.translation`;
   - apply orientation/scale in local coordinates.
   Never store raw barycentric system-scale positions in `Transform`. Never feed
   render-frame `Transform` values back into physics.
3. **No CPU-side double-single.** Replace the PLAN's double-single CPU origin
   with `f64` subtraction + `f32` local transforms. Reserve double-single (or
   other two-f32 split) for shader/GPU code only if a future backend must pass
   large coordinates to WGSL without f64 (e.g., very large starfield/world
   coordinates), and document it as an optional extension. For v0.1, plain f64
   origin subtraction is the contract; double-single types are not introduced.
4. **Origin change and interpolation:** origin selection/rebase happens once per
   render frame before transform sync and camera update. When physics uses fixed
   steps with render interpolation, interpolate in `f64`/origin-relative space
   using one origin for both endpoints; do not lerp transforms computed against
   different origins. The presentation frame may move with the focus body
   (non-inertial for rendering), but physics velocities remain barycentric;
   HUD velocity displays must state the reference frame explicitly.
5. **Camera clipping/depth:** configure `PerspectiveProjection` (or the chosen
   camera) from the largest local-frame distance each frame, or a generous
   constant, so the far plane/frustum does not cull visible bodies. Do not rely
   on the default `far = 1000`. Use Bevy 0.20's infinite reverse-Z behavior;
   document depth-accuracy expectations (`~2^-23 * z`). Cockpit/first-person
   near planes (0.01–0.1 m) and planet-scale far distances may later use
   two-pass near/far or logarithmic depth; that is deferred, not solved by
   double-single.
6. **Layering / future frames:** structure the engine around a frame concept
   (`FrameId`/`RenderOrigin` resource plus a `FrameTransform` abstraction) so
   planet-local/surface/local-station frames can be nested later. For v0.1 only
   the system barycentric frame and one active render origin are implemented,
   but no API should assume globally unique flat coordinates forever.
7. **Lighting coordinates:** compute light directions/positions from f64
   barycentric state relative to the render origin (star position − camera/
   surface position) in f64 before passing `f32` to Bevy; do not derive a
   distant star's direction from an `f32` transform that has been quantised at
   system scale. Precision of light direction at 1e8 m with ~8 m offset error is
   ~1e-7 rad, acceptable, but compute it explicitly and test.

## Alternatives considered

1. **Double-single everywhere (as PLAN currently phrases it):** Extra math type,
   custom transforms, and shader work; unnecessary on CPU where hardware f64 is
   available, and it risks worker bugs and divergence from Bevy APIs. Rejected
   for CPU; optional shader-side technique later.
2. **Keep raw f64 in Bevy using custom components and patch render extraction:**
   Would require custom render pipeline/materials for all PBR objects and
   lossy conversion somewhere before GPU anyway. Too much scope for v0.1.
3. **Barycentric origin fixed at system center of mass, no rebasing:** Fails
   near-ship/planet precision (metres at best at 1e8–1e9 m; centimetres for a
   landed ship impossible) and breaks depth/vertex precision. Rejected.
4. **Camera-relative origin only, never focus body:** Similar precision and
   actually simpler for rendering; keep as an allowed policy, but focus-body
   origin may help orbit/controls and stable relative transforms. The ADR
   requires an explicit resource/policy rather than hardcoding one in systems.
5. **Hierarchical nested frames immediately (planet-local frames, floating
   origin stack):** Needed eventually for surface/station/EVA requirements, but
   overkill for v0.1. Design for it with a frame abstraction, implement only
   active origin now.

## Consequences

**Positive**

- Keeps physics in exact-ish f64 SI and rendering in Bevy-native f32 without
  inventing a parallel math stack.
- Works at pocket-system scale: near-camera precision is millimetre-scale when
  the origin is adjacent; distant bodies have sub-pixel angular error.
- Avoids the misleading claim that Bevy `Transform` can be double-single; makes
  the lossy boundary explicit and testable.
- Camera far-plane/culling bug and future cockpit near-plane constraints are
  acknowledged early.

**Negative / costs**

- Every render entity must be updated from physics each frame through one
  origin-aware sync path; there is no "just set Transform to position once" for
  moving bodies. Particle/instanced visual debris also needs origin-relative
  positions computed in f64.
- Changing origin requires coordinated transform + camera updates; bugs can
  cause a one-frame jump if a new origin is applied to some systems only. Need
  a strict frame update order and tests.
- Interpolation and HUD reference-frame semantics add complexity.
- Frame hierarchy for future seamless transitions remains future work; if the
  active-origin API is too narrow it will need refactoring.

**Verification required to accept**

- Unit/integration test: place a 10 m ship and a planet at barycentric ~`1e9 m`;
  set origin near ship; assert local transform error ≤ `1e-3 m` for ship-scale
  geometry and that camera-relative positions are consistent.
- Origin-jump test: switch focus/origin between bodies and verify that camera
  and rendered body positions are continuous (no drift/jump beyond expected
  camera re-anchoring) and that physics state is unchanged.
- Camera test: set `Projection` far plane via policy and verify a body at local
  `1e9 m` is not frustum-culled; capture screenshot/smoke test.
- Light-direction test: with a star at `1e9 m` local offset, verify computed
  direction is stable and agrees with f64 reference within expected tolerance.
- Document the chosen origin policy and update order in `docs/` (and replace
  PLAN's "double-single" wording with this decision).
