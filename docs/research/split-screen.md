# Split-Screen: Bevy 0.20.1 Multi-Camera Design for `stellar-demo`

**Status:** Research brief / design recommendation. No engine or demo code changed.
**Scope:** Local 2-player split-screen (vertical, side-by-side) on one window,
one shared `PhysicsState`, two chase cameras, per-player HUD and input.
3–4 players follow from the same layout code but are not the acceptance target.
**Baseline read:** `crates/stellar-demo/src/main.rs` (`setup`, `recenter_on_ship`,
`update_camera`, `update_hud`, `step_physics`), `crates/stellar-demo/src/intent.rs`
(`ShipIntent` seam), `crates/stellar-engine/src/render/{frame_origin,body_render}.rs`
(`FrameOrigin`, `sync_body_transforms`), `docs/PLAN-v0.2.md` §2.3/§3
(740M budget), `docs/research/gamepad.md` (gamepad API + `ShipIntent` rules),
`docs/perf-v0.2.md` (baseline caveats).
**Bevy sources cited:** `~/.cargo/registry/src/*/bevy-0.20.1/` —
`examples/3d/split_screen.rs`, `examples/3d/camera_sub_view.rs`,
`bevy_camera-0.20.1/src/{camera.rs,visibility/render_layers.rs}`,
`bevy_ui-0.20.1/src/ui_node.rs` (`UiTargetCamera`),
`bevy_render-0.20.1/src/camera.rs` (camera `RenderLayers`).

> **Headline answer.** One `App`, one window, one `PhysicsState`, N
> `Camera3d` entities with disjoint `Camera::viewport` rects — exactly the
> shipped `examples/3d/split_screen.rs`. Physics, extraction and
> `sync_body_transforms` stay single. The hard part is **not** the cameras:
> it is that `FrameOrigin` is a single global `Resource` feeding every
> `Transform` (f32). One origin works only while the players are close
> (≲1e6 m). At 1e8 m separation the far player is quantised in 8 m steps
> and swims. Far-apart split-screen therefore needs **two origins + two
> layered visual sets**, not just a second camera. Phased plan in §6.

---

## 0. Current state (what split-screen touches)

| Site | Today | Split-screen consequence |
|---|---|---|
| `setup` (`main.rs`) | One `Camera3d` spawn: `Exposure` 15, `Tonemapping::AcesFitted`, `Hdr`, `Msaa::Off`, `far = 1.0e11`, `clear_color` custom. No `Camera::order`/`viewport` (defaults: `order 0`, `is_active true`, `viewport None`). | Spawn N copies of the bundle, distinguished by `PlayerCamera { slot }`, `Camera { order: slot, viewport: Some(...) }`. Keep the per-camera post settings *per camera* — Bevy post-processing is per-view. |
| `update_camera` | `Single<&mut Transform, With<Camera3d>>`, first `Kind::Ship`, `origin.to_local(ship.position)`, chase offset 90 m behind / 25 m up / 10 m right. | Must become a query over `PlayerCamera` joined to that slot's ship + that slot's origin. `Single<...>` is the first thing that breaks. |
| `recenter_on_ship` | `maybe_recenter_around(first Ship)`, threshold `DEFAULT_RECENTER_DISTANCE_M = 1.0e6` (`frame_origin.rs:67`). | With two ships there is no single "the ship". See §4 — this system is the trap. |
| `sync_body_transforms` (`body_render.rs`) | Every `BodyVisual` written once from the one `FrameOrigin` resource, every frame. | One write per visual set. With per-player origins this is N writes into N duplicated sets (§4.3). Physics is untouched either way. |
| `ShipControl` / `ShipIntent` / `intent.rs` | Singletons. `apply_thrust` finds the *first* `Kind::Ship` and assigns its `external_accel`. `keyboard_intent`/`mouse_intent` write the one resource; global edges (warp/pause) are first-writer-wins. | Per-slot `PlayerControl` + per-slot intents; `apply_thrust` keyed by `BodyId`, not by "first ship". See §5. |
| `update_hud` | `Single<&mut Text>`, one root `Node` in `setup`. | One `UiTargetCamera`-rooted HUD tree per player (§3). |
| Physics | `Kind::Ship` is generic (`body.rs:21`); `contact_filter` comment in `main.rs` says ships do not collide with each other. A second ship is a second ordinary `Body` in the same f64 world. | Add a second `Kind::Ship` body in `system.rs`. No physics change. Verify the ship–ship filter stays "no collision" when the second ship exists. |

No `gamepad` feature is enabled in the workspace `Cargo.toml` yet
(features are `3d, ui, default_font, png, keyboard, mouse, x11, wayland,
webgl2`); `docs/research/gamepad.md` §2.1 already established that adding
`"gamepad"` is the whole platform step. Split-screen *requires* it (§5):
there is only one keyboard and one mouse, so player 2 cannot be keyboard/mouse.

---

## 1. Architecture: one App, N cameras — not N sub-apps

**Decision: one `App`, one window, one `DefaultPlugins`, one
`PhysicsState`/`FrameOrigin`(s), N `Camera3d` entities.**

Why N sub-apps is wrong here:

- `App::run()` owns the main loop; a second `App` cannot run concurrently
  in the same process as a second render loop on the same window. Two
  windows with two renderers would duplicate `DefaultPlugins`, asset
  loading (the ship GLB, starfield), the gilrs/gamepad layer, and the
  render world — while still sharing one authoritative physics world
  that would have to be synchronised by hand.
- Bevy's render world is extracted **once per frame from the main world**
  and then rendered **once per active camera** (`Camera::is_active`,
  `bevy_camera-0.20.1/src/camera.rs:389-392`). The shipped
  `examples/3d/split_screen.rs` does exactly this: one `App`, four
  `Camera3d` entities, a `set_camera_viewports` system, done. There is
  no per-camera simulation, asset or window cost to duplicate.
- Determinism (PLAN-v0.2 §2.4, ADR-0007) and the `--bench` harness
  assume a single step loop. Sub-apps would fork that.

What N cameras do and do not duplicate (Bevy 0.20.1):

| Cost | Shared (once) | Per camera (per view) |
|---|---|---|
| Physics stepping, contacts | ✓ single `step_physics` | — |
| Main→render extraction, asset loading | ✓ | — |
| `sync_body_transforms` (f32 write) | ✓ single set (Phase 1) / N sets (Phase 2) | — |
| Frustum culling, draw-list build, command buffers | — | ✓ per view |
| Shadow-map renders (dominant star, `LightingPlugin`) | — | ✓ per view |
| Opaque/transparent draw submission | — | ✓ per view |
| HDR target, bloom, tonemap (`Exposure`/`Tonemapping`/`Bloom` on the camera bundle) | — | ✓ per view |
| UI pass | — | ✓ per `UiTargetCamera` root |

Cameras are therefore cheap in CPU simulation terms and expensive in
GPU submission/post terms — §6 budgets accordingly.

### 1.1 Viewport layout

Use `Camera::viewport: Option<Viewport>` where `Viewport` is
`{ physical_position: UVec2, physical_size: UVec2, depth: 0.0..1.0 }`
(`bevy_camera-0.20.1/src/camera.rs:63-82`), origin top-left, in
*physical* pixels. Set it from a `WindowResized` message (Bevy sends
one on window creation, so the same system does initial layout), as in
`split_screen.rs`'s `set_camera_viewports`:

- **2 players (acceptance target): vertical split** — left half
  `physical_position (0, 0)`, right half `(w/2, 0)`, both
  `physical_size (w/2, h)`. At 1920×1080 that is 960×1080 (aspect
  ≈ 0.89:1, portrait). The horizontal FOV narrows relative to
  full-screen; acceptable for a chase cam, but consider +5–10° of
  horizontal coverage via the projection's FOV when testing. A
  horizontal split (1920×540, aspect 3.55:1) wastes vertical FOV and
  is worse for flight — reject it.
- **3–4 players (stretch):** 2×2 grid, `pos = ((index % 2) * w/2,
  (index / 2) * h/2)`, exactly the example's `CameraPosition`.
- `order = slot` (higher renders later, on top; disjoint rects make
  overlap a non-issue, but distinct orders remove ambiguity).
- `is_active` = player joined. Player 2 starts inactive until a second
  pad is bound (§5); toggling `is_active` is the join/leave switch —
  no despawn needed.
- Recompute on every `WindowResized`; `Viewport::clamp_to_size` exists
  if odd window sizes (w not divisible by 2) need guarding. Do not
  cache pixel rects in a resource — derive from the `Window` query.

`Camera::sub_camera_view` (`camera_sub_view.rs`) is **not** needed:
it crops one larger render into a sub-rect of the *same* image.
Split-screen wants independent frustums from independent positions —
that is `viewport`, not `sub_camera_view`.

---

## 2. Shared render world, per-camera views

Nothing in the scene graph changes: all `BodyVisual` entities, the
starfield, lights, orbit markers and the ship GLB stay single entities
in the main world, extracted once. Each active camera independently
frustum-culls and draws the same world from its own `Transform`
(chase position behind its own ship). This is precisely the
`split_screen.rs` model (four cameras, one plane + one glTF fox).

Consequences to preserve:

- `far = 1.0e11` stays: each camera must see the whole pocket system
  from its own origin (§4 explains why this interacts badly with the
  far player, but the far plane itself is not the problem).
- Lights are world entities, not per-camera: `LightingPlugin`'s
  dominant-star shadow caster renders once *per view*, so two players
  looking in opposite directions pay for two shadow passes (§6).
- `Visibility`/`InheritedVisibility` are global, not per-camera. This
  matters only for the Phase-2 duplicated visual sets, which is what
  `RenderLayers` is for (§4.3).
- The predicted-orbit marker pool (`update_predicted_orbit`, 64 spheres)
  is per-ship today via the single `ShipControl::show_orbit`. With two
  ships it must be keyed by `BodyId`/slot, or markers from the far
  player's orbit will be written in the wrong local frame. Phase 2
  should give each slot its own marker set, layer-gated like the bodies.

---

## 3. Per-player HUD

Bevy 0.20.1 UI is routed per camera with `UiTargetCamera(pub Entity)`
(`bevy_ui-0.20.1/src/ui_node.rs:3408`): a root `Node` carrying it (and
its children, via propagation) renders into that camera's viewport
instead of the default UI camera. `split_screen.rs` does exactly this
— one `UiTargetCamera(camera)` root per camera, each with its own
title/buttons.

Design:

- One HUD root per player slot, spawned alongside its camera, with
  `UiTargetCamera(camera_entity)`, `width/height: percent(100)`.
  Percent sizing is relative to that camera's viewport, so a
  960×1080 half gets a correctly scaled HUD for free.
- Split HUD content:
  - **Per-player:** speed relative to nearest body, ship-specific
    message (contact/respawn), orbit toggle state, pad name.
  - **Global (render once, e.g. in player 1's root, or duplicated
    read-only):** warp, pause, sim time, FPS/frame/physics stats.
    Duplicating the global block in both halves is simpler and costs
    nothing measurable; do not let player 2's producer write it.
- Replace `update_hud`'s `Single<&mut Text>` with a query over
  `(Entity, &mut Text, &PlayerHud { slot })` and update each slot's
  text from its own ship state. The current text formatting is already
  mostly per-ship (nearest-body speed); only the resource plumbing
  changes.
- The divider between halves: a 2 px `Node` is awkward across two UI
  roots (each root is clipped to its own viewport). Draw it as a
  thin 3D-independent overlay, or skip it — the two `clear_color`s
  and a slight tint difference (e.g. player 2's clear colour 5%
  brighter blue) are enough to read the split. Do not invent a third
  "overlay camera" for a divider.
- Screenshot handling is unchanged: `Screenshot::primary_window()`
  captures the whole window, both halves in one PNG — good for
  verification.

---

## 4. The frame-origin trap (the decisive issue)

### 4.1 What the local frame is

`FrameOrigin` is a single `Resource` (`frame_origin.rs:73-77`):
`origin: DVec3` (f64, barycentric). `to_local(pos) = Vec3(pos - origin)`
rounds **once** to f32 (`frame_origin.rs:89-94`). Every rendered
`Transform` in the game — all `BodyVisual`s, both chase cameras, orbit
markers, dock markers — is an offset from that one origin. The physics
state stays f64 barycentric and is never affected; recentring is
presentation-only. The design invariant is: *keep the origin within
`DEFAULT_RECENTER_DISTANCE_M = 1.0e6` m of the focus, so every local
coordinate stays ≲1e6 m, where the f32 ulp is 0.0625 m and the
worst-case rounding is ~0.06 m* (`frame_origin.rs:25-50`).

### 4.2 What happens at 1e8 m separation — quantitatively

Suppose the origin follows player 1 and player 2 is 1e8 m away.
Player 2's ship, chase camera and every body near player 2 are stored
as local coordinates of magnitude ~1e8 m. The f32 ulp at 1e8 m is
**8 m** (half-ulp error 4 m):

| Local distance | f32 ulp | Worst-case rounding | Verdict for chase cam (90 m back, 30 m ship) |
|---|---|---|---|
| 1e6 m (recenter threshold) | 0.0625 m | 0.03 m | Fine (current single-player design point). |
| 1e7 m | 1 m | 0.5 m | Borderline: visible stepping on small bodies. |
| **1e8 m** | **8 m** | **4 m** | **Broken: ship snaps in 8 m jumps; camera `look_at` jitters; surface flyby swims.** |
| 1e9 m (system scale) | 64 m | 32 m | The exact failure `frame_origin.rs` was written to prevent. |

Recentring on player 2 instead just moves the breakage to player 1.
Recentring on the midpoint puts both at 5e7 m (ulp 4 m) — both broken.
Following "whichever player moved most" makes the *other* player's
whole neighbourhood jump by the origin delta on every recenter (a
whole-system teleport in f32 terms, though the physics is fine).
**One origin cannot serve two foci 1e8 m apart. This is not a tuning
problem: a single f32 `Transform` per entity can only be expressed
relative to one origin.**

Physics, contacts, docking and saves are unaffected — they never read
`Transform`. Only what the player *sees* is wrong, which for a game
is the whole bug.

### 4.3 The fix: two origins, two visual sets, `RenderLayers`

Bevy 0.20.1 has a per-camera visibility mechanism:
`RenderLayers` — "A camera renders an entity only when their render
layers intersect" (`bevy_camera-0.20.1/src/visibility/render_layers.rs:14-17`);
cameras carry layers too (`bevy_render-0.20.1/src/camera.rs:540,679`).
That makes the full solution expressible:

1. **Per-player origins:** `FrameOrigin` becomes a per-slot resource
   (e.g. `FrameOrigins: Vec<FrameOrigin>` or a `PlayerFrame` resource
   keyed by slot), each recentred on its own ship by its own
   `maybe_recenter_around`. The single `FrameOrigin` `Resource`
   contract in PLAN-v0.2 §5.4 ("resource semantics and methods
   unchanged") is a v0.2 freeze; this is a v0.3+ architectural change
   and needs its own ADR. Keep the existing `FrameOrigin` type and
   methods — just instantiate one per player.
2. **Duplicated visual sets:** one `BodyVisual` entity per body **per
   player**, sharing `Mesh`/`Material` handles, each tagged
   `RenderLayers::layer(1 + slot)`. `sync_body_transforms` is
   parameterised by `(origin, slot)` and writes only that slot's set.
   CPU cost: 254 bodies × N writes — negligible (§6).
3. **Layered cameras:** player `i`'s `Camera3d` gets
   `RenderLayers::layer(1 + i)` (plus any shared layers: starfield,
   if it is drawn per-origin — see below). Camera 1 never sees
   player 2's set and vice versa, so the 1e8 m displacement between
   sets is invisible instead of a ghost system.
4. **Shared content that is origin-independent:** the procedural
   starfield shader (`StarfieldPlugin`) should be checked: if it is
   camera-relative / direction-only, it needs one entity on a shared
   layer. If it is position-based, it needs the same duplication
   treatment. Same question for ship GLB children: they are children
   of a `BodyVisual`, so they inherit the parent's layer set
   automatically — verify `InheritedVisibility`/`RenderLayers`
   propagation covers children in 0.20.1 (the example relies on
   hierarchy propagation for `UiTargetCamera`; render layers are
   likewise hierarchy-propagated in Bevy 0.20 — confirm in the
   implementing task's test).

Simpler intermediate options, evaluated and **rejected as the final
answer** (keep as Phase 1, §6):

- *Separation cap:* refuse/guard split-screen beyond ~1e6–1e7 m.
  Honest and cheap, but it makes "two players on opposite sides of a
  binary system" impossible — the interesting use case.
- *Far player gets an overview camera only:* degrades player 2 to a
  spectator when separated. Acceptable as a Phase-1 fallback, not a
  co-op game.
- *Store barycentric positions in f32 `Transform` directly:* the
  original 64 m-at-1e9 m failure, worse than the current design.

---

## 5. Input separation: two gamepads + keyboard/mouse

### 5.1 Device allocation (the non-obvious part)

There is one keyboard and one mouse; `ButtonInput<KeyCode>` and
`AccumulatedMouseMotion` are global, not per-player. Splitting them
between two players is not possible without inventing a second
keyboard mapping that fights itself (both players on WASD is one
player). So:

- **Player 1:** keyboard + mouse (unchanged legacy path), *or* a
  gamepad (preferred when a pad is claimed by P1).
- **Player 2:** **gamepad only**. No pad bound → P2 camera inactive,
  P2 ship parked/AI or simply not spawned. This matches
  `docs/research/gamepad.md` §4's "never iterate all pads and sum".

Binding is explicit, not query-order: track `GamepadConnectionEvent`s
(`gamepad.md` §2.4) and claim the first connected pad for the first
unbound slot (P1 only if P1 has no keyboard/mouse preference, else P2).
Store `PlayerInputBinding { slot, device: KeyboardMouse | Gamepad(Entity) }`.
On disconnect, unbind that slot and fall back as above; `reset_intent`
then yields zero thrust next frame automatically (no stale input —
`gamepad.md` trap 6). Per-pad `GamepadSettings` deadzones are set per
entity on connection (gamepad.md §5.1), independently per player.

### 5.2 Intent: one resource per slot, one consumer per slot

Generalise `ShipIntent` from a single `Resource` to per-slot state
(e.g. `PlayerIntents: Vec<ShipIntent>` or a `PlayerControl` component
holding intent + orientation, keyed by `BodyId`):

```text
Update, chained:
  reset_intents            // zero every slot, first every frame
  ( keyboard_intent,       // writes slot 0 only, only if slot 0 is KeyboardMouse
    mouse_intent,          // writes slot 0 only; mouse is a singleton device
    gamepad_intent(slot) ) // one call per bound pad Entity -> its slot only
  apply_intent(slot)       // integrates that slot's orientation once/frame
  step_physics             // per substep: apply_thrust(state, intent[slot],
                           //   control[slot]) for EACH ship BodyId
```

Rules inherited from `intent.rs`/`gamepad.md` §7, unchanged:

- Sample input once per rendered frame, freeze for the frame; never
  read `ButtonInput`/`Gamepad` inside the substep loop (up to 8000
  substeps/frame at warp 1000 — `just_pressed` is frame-scoped).
- Attitude integrates once per frame with real `Time::delta_secs()`,
  never sim dt; warp must not multiply look speed.
- `apply_thrust` always *assigns* `external_accel` (zero when idle),
  keyed by ship `BodyId` — today it finds the first `Kind::Ship`.
- Gamepad mapping per pad: reuse `gamepad.md` §4 verbatim
  (left stick = thrust x/y, triggers = forward/reverse,
  right stick = look, DPad = warp step, `Start` = pause), with
  independent `GamepadSettings` per pad entity. Map by `GamepadButton`
  *position* names (South/East/North/West), not Xbox letters.
- **Global vs per-player edges:** warp and pause are global sim state
  (`SimConfig`). Only slot 0 may write them (keyboard 1–4 / P, or P1's
  DPad/`Start`); P2's pad warp/pause edges are dropped (or, as a
  deliberate alternative, P2 `Start` also pauses — but then decide
  explicitly; default: slot 0 only, so two players cannot fight the
  warp ladder). HUD/orbit toggles are per-slot. `--bench` still owns
  warp/pause and suppresses all producers' global edges.
- `IntentSource` gains no new variants; per-slot `source` just records
  which device drove that slot this frame, for the per-player HUD.

### 5.3 Two ships in one physics world

Spawn a second `Kind::Ship` body in `system.rs` (parked near a
different planet, or mirrored about the barycentre). It is an ordinary
gravitating body: N-body, contacts and docking treat it as such.
`contact_filter` currently documents "ships do not collide with each
other" — keep that invariant (ship–ship contact response is out of
scope) and add a test that two `Kind::Ship` bodies pass through each
other unchanged. `respawn_if_inside`, `update_camera`,
`update_predicted_orbit` and HUD speed computation all currently
`find(|b| b.kind == Kind::Ship)` — every one becomes slot/`BodyId`
keyed. Save/load (ADR-0007 demo section) gains a second
`ShipControl`-equivalent entry; physics snapshot is unchanged.

---

## 6. Cost on the 740M, and the phased plan

### 6.1 What doubles, what does not

PLAN-v0.2 §3 budgets (release, 1920×1080, vsync off, Medium):
physics ≤2.0 ms, render CPU ≤1.5 ms, render GPU ≤11.0 ms, post ≤2.0 ms,
UI ≤0.6 ms, **total ≤16.6 ms (60 FPS)**. Note `docs/perf-v0.2.md`:
these were *not* proven on a 740M (measured machine is a 780M, debug
build, vsync-limited) — all split-screen numbers below are estimates
to be measured, not budget passes.

| Phase | Cost effect at same 1920×1080 window |
|---|---|
| Physics | **Unchanged.** One `step_physics`, N=255 bodies instead of 254. |
| Extract / `sync_body_transforms` | Phase 1: unchanged. Phase 2: ×2 writes of 254 f32 positions — <0.1 ms. |
| Frustum culling + draw submission | ×2 views, but each view's frustum is a half-screen chase cam. Total visible triangles ≈ 2× the per-camera set (far plane 1e11 still sees the whole system from both, so this is closer to ×2 than to "same pixels"). |
| Shadow maps | ×2: dominant-star 1024, 2 cascades rendered per view. |
| Post (HDR + bloom + ACES) | Total fragment work ≈ same pixel count, but the chain runs twice (two HDR targets, two bloom passes at 512 mip). Expect ~1.3–1.6× post cost, not 2×, plus fixed per-view overhead. |
| UI | ×2 roots, trivial. |
| Frame rate expectation | Medium preset, 1920×1080: **~40–50 FPS optimistic on a 780M, likely 30–40 FPS on a real 740M** (weaker iGPU, no measured baseline). 60 FPS split-screen at Medium/1080p is *not* promised. |

**Split-screen preset (recommended):** Low-tier rendering for both
cameras when split-screen is active — `Msaa::Off` (already), shadow
map 512 / 1 cascade (or shadows off for the second camera), bloom
max-mip 256, far plane unchanged. Target **30 FPS** at 1920×1080 on
the 740M, and measure with `--bench` extended to a split-screen
scene before claiming any number. Single-player stays on the Medium
default. If a player joins/leaves, re-resolve the preset rather than
leaving the single-player camera degraded.

### 6.2 Phased implementation

- **Phase 1 — proximity split-screen (shippable, honest limits):**
  two cameras + viewports + per-player HUD + P2 gamepad, single
  `FrameOrigin`. Gate: if player separation exceeds
  `2.0e6` m (well inside the 1e6–1e7 m quality cliff), show a
  "players too far apart — far view degraded" HUD warning and switch
  the far player's camera to a wide overview of its ship (still
  f32-clean enough at 1e7 m ulp 1 m for an overview, if not a
  chase cam). This delivers the feature for rendezvous/docking
  co-op, which is where two players actually are.
- **Phase 2 — per-player origins:** `FrameOrigin` → per-slot origins,
  duplicated `RenderLayers`-gated visual sets (§4.3), per-slot
  orbit markers. Acceptance: two ships 1e8 m apart, both chase cams
  jitter-free over a 60 s soak (local-coordinate magnitudes logged
  per slot, asserting max ≲1e6 m per set). Needs an ADR superseding
  PLAN-v0.2 §5.4's single-origin freeze.
- **Phase 3 (stretch):** 3–4 player 2×2 grid, AI/parked ship for an
  unbound slot, ship–ship contact policy.

### 6.3 Acceptance criteria (headless + screenshot)

- Headless: viewport layout math (2 and 4 players, odd window sizes);
  per-slot intent routing (P2 pad writes only slot 1; P1 mouse writes
  only slot 0); global-edge suppression from slot 1; two `Kind::Ship`
  bodies integrate independently; `sync` with two origins keeps each
  set's max local magnitude < 1e6 m at 1e8 m separation.
- Screenshot: `--scenario split` with two parked ships — both halves
  show their own ship, distinct HUDs, no ghost set visible in either
  half (Phase 2), divider/tint reads. `--bench` split-screen phase
  recorded in `docs/perf-v0.2.md` before any FPS claim.

---

## 7. What must NOT happen

1. **A second `App` / second window / second `PhysicsState`.**
   One world, one step loop, N views (§1).
2. **Two cameras sharing one `Transform` chase system** — `Single<...>`
   queries silently drive only one camera. Query by `PlayerCamera`.
3. **Recentring on "the ship"** — there is no such thing with two
   ships. One origin following either player breaks the other (§4.2).
4. **Duplicating visual sets without `RenderLayers`** — both sets
   render in both views; the far set appears as a ghost system
   displaced by the origin difference.
5. **Summing all gamepads / last-query-order wins** — explicit
   slot binding only (`gamepad.md` trap 11).
6. **Mouse for player 2, or keyboard for both players.** Mouse is a
   singleton; player 2 is gamepad-only.
7. **Polling input per substep, or integrating stick/mouse look with
   sim dt.** Frame-scoped intent only (`gamepad.md` traps 2–3).
8. **P2 writing warp/pause.** Global edges are slot 0 only.
9. **Serialising `Transform`s / origins into the snapshot.** Physics
   snapshot stays f64 barycentric; origins are presentation, recomputed
   from state on load (ADR-0007).
10. **Claiming 60 FPS split-screen on the 740M** before it is measured
    there. Default split-screen target is 30 FPS (§6.1).

## Sources

- `bevy-0.20.1/examples/3d/split_screen.rs` — one `App`, N `Camera3d`
  with `Camera { order }`, `UiTargetCamera` per camera,
  `set_camera_viewports` on `WindowResized` writing
  `Camera::viewport = Some(Viewport { physical_position, physical_size })`.
- `bevy-0.20.1/examples/3d/camera_sub_view.rs` — `SubCameraView`
  (rejected for split-screen; cropping, not independent frustums).
- `bevy_camera-0.20.1/src/camera.rs` — `Camera { viewport, order,
  is_active, ... }`, `Viewport` fields, `physical_viewport_rect`.
- `bevy_camera-0.20.1/src/visibility/render_layers.rs` — `RenderLayers`:
  camera renders entity only when layers intersect.
- `bevy_render-0.20.1/src/camera.rs` — camera-side `RenderLayers` handling.
- `bevy_ui-0.20.1/src/ui_node.rs` — `UiTargetCamera(pub Entity)`.
- `docs/research/gamepad.md` — gamepad feature/API, `ShipIntent` seam,
  per-pad `GamepadSettings`, trap list (reused in §5).
- `crates/stellar-engine/src/render/frame_origin.rs` — single-origin
  invariant, `DEFAULT_RECENTER_DISTANCE_M = 1.0e6`, f32 ulp analysis.
- `docs/PLAN-v0.2.md` §2.3, §3, §5.4 — 740M budget and the
  single-`FrameOrigin` freeze this design must supersede in Phase 2.
