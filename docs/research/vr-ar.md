# VR / AR Feasibility: Bevy 0.20 OpenXR, Cockpit View, Head Tracking

**Status:** Research brief / specification. No engine or demo code changed.
**Scope:** Whether VR (and AR) can be added to Stellar on Bevy 0.20.1,
what a VR cockpit view would require, how head tracking would integrate
with the f64 frame-origin system, and a deferral recommendation against
the v0.4 roadmap.
**Baseline read:** `Cargo.toml` / `Cargo.lock`, `docs/PLAN-v0.4.md`,
`docs/research/eva.md`, `docs/research/gamepad.md`,
`crates/stellar-engine/src/render/{frame_origin,frames,mod}.rs`,
`crates/stellar-demo/src/main.rs` (`update_camera`, `recenter_on_ship`),
`requirements.md`.
**Decision needed from implementer:** none yet — this brief recommends
deferral (§6). If revisited, the trigger list in §6 is the gate.

> **Headline verdict.** VR is *technically reachable* through a
> community OpenXR crate, but there is **no first-party XR support in
> Bevy 0.20**, no XR crate in the local registry cache, no cockpit or
> interior geometry to render, and no headset/runtime on the dev loop.
> AR is not a plausible use case for this engine at all. Defer VR to
> post-v0.4 (v0.6+ at the earliest), trigger-gated on a stable upstream
> OpenXR release and shipped interiors.

---

## 0. TL;DR

1. **Bevy 0.20 has no XR.** The 0.20 release notes, `bevy-0.20.1` /
   `bevy_internal-0.20.1` / `bevy_render-0.20.1` sources contain no
   OpenXR, WebXR, multiview or stereo support and no XR feature flag.
   XR is entirely third-party.
2. **The community stack is `bevy_oxr`, not `bevy_xr`.** Upstream
   `awtterpip/bevy_oxr` publishes `bevy_mod_xr` (shared API) and
   `bevy_mod_openxr` (OpenXR backend; `bevy_xr` is an internal crate
   name inside that repo, not a crates.io package). Upstream 0.6.0
   still targets Bevy `^0.19` / `0.20.0-dev`; only an unofficial fork
   (`leftger/bevy_oxr` 0.7.0) claims a Bevy 0.20.1 / wgpu 30 port, and
   even that claims only "examples compile, unit tests pass on
   Linux/Vulkan — Windows runtime behaviour not tested".
3. **Nothing in the registry cache.** A grep of
   `~/.cargo/registry/cache/*/` for `xr|openxr|bevy_mod|bevy_oxr`
   found no XR crate at all (only `bevy_winit`/`wgpu`/`winit` matched
   the broader pattern). `Cargo.lock` contains no `xr`/`openxr` package.
   Adding XR means new native dependencies (`openxr` loader bindings,
   system OpenXR loader/runtime) that are not vendored or tested here.
4. **No cockpit exists to put the headset in.** The only camera today
   is a flat chase `Camera3d` 90 m behind the ship
   (`stellar-demo/src/main.rs::update_camera`). PLAN-v0.4 defers
   ship/station interiors, doors and multi-room frames to v0.5+, and
   the `FrameId` stack (`System`/`Body`/`Surface`) has no interior
   variant. A "VR cockpit" is therefore a v0.5+ interior feature *plus*
   an XR layer, not an XR feature alone.
5. **Head tracking fits the frame-origin design cleanly — if it stays
   presentation-only.** XR poses are local, metre-scale, f32 poses in
   an OpenXR reference space. They compose *after* the single f64→f32
   conversion of `FrameOrigin`/`FramePose`, as a child transform of a
   cockpit/suit seat anchor. They must never enter `stellar-physics`,
   `ShipControl::orientation`, snapshots, or per-substep integration.
   Full rules in §4.
6. **AR: say no, on the record.** OpenXR `environment_blend_mode`
   (opaque/additive) and the `fb_passthrough` extension exist in
   `bevy_oxr`, but the game has no physical-world anchoring, no SLAM,
   no real-world scale reference, and no gameplay that benefits from
   seeing a desk through a sim. See §5.
7. **Defer.** VR spends the scarcest resource (Bevy build slot +
   hardware verification) on an optional input/presentation mode,
   before the interiors and attitude table it needs exist, on a
   third-party crate that is one Bevy release behind upstream. The
   v0.4 six features (combat, EVA, terrain, quests, economy,
   launcher) all have no XR dependency. Revisit only when every
   trigger in §6 is met.

---

## 1. Bevy 0.20 XR support status

### 1.1 First-party: none

Bevy 0.20 (announced 2026-10-08, 0.20.1 on 2026-10-28) shipped no XR
feature. Local verification: `~/.cargo/registry/src/*/bevy-0.20.1/`
and `bevy_internal-0.20.1` define no `xr`/`openxr` feature, and the
`bevy_render-0.20.1` source has no multiview/stereo render path.
The workspace build uses `wgpu 30.0.2` + `winit 0.30.13`
(`Cargo.lock`), i.e. the standard `DefaultPlugins` render stack — an
XR plugin must take over surface creation, swapchains and frame
timing, not just add a camera component.

### 1.2 Community: `bevy_oxr` (`bevy_mod_xr` + `bevy_mod_openxr`)

The only maintained OpenXR stack for Bevy is
[`awtterpip/bevy_oxr`](https://github.com/awtterpip/bevy_oxr):

| Crate (repo) | Published name | Role |
|---|---|---|
| `crates/bevy_xr` | — (internal) | Shared XR API: cameras, hands, spaces, session types |
| `crates/bevy_openxr` | `bevy_mod_openxr` | OpenXR backend: session, reference spaces, actions, Vulkan/D3D12 graphics binding, `fb_passthrough`, hand tracking, environment blend modes |
| `crates/bevy_xr_utils` | (in same workspace) | Actions / tracking helpers |
| `crates/bevy_webxr` | — | WebXR stub ("in the future" per README) |

Crates.io status at research time: `bevy_mod_xr` 0.6.0 and
`bevy_mod_openxr` 0.6.0 (last updated 2026-06-20), depending on
`bevy_app ^0.19`. The workspace `Cargo.toml` in the repo still pins
`bevy = "0.20.0-dev"` — i.e. upstream has tracked the 0.20 *dev*
branch but no stable-0.20 release of the published crates was
available. The only Bevy 0.20.1 port found is the unofficial fork
[`leftger/bevy_oxr`](https://github.com/leftger/bevy_oxr), self-described
as "local fork of `awtterpip/bevy_oxr` 0.6.0, ported to Bevy 0.20.1 /
wgpu 30 and versioned as 0.7.0 … compile … unit tests pass on
Linux/Vulkan. Windows runtime behaviour (SteamVR/OpenXR) has not been
tested yet." A fork-of-a-fork with compile-only evidence is not a
dependency this project should take on a shipped build.

### 1.3 The render-path problem (why this is not "add a plugin")

OpenXR owns the swapchain: the runtime creates the Vulkan instance and
device through `xrCreateVulkanInstanceKHR`/`xrCreateVulkanDeviceKHR`,
injects extensions, picks the physical device, and hands the app
swapchain images to render into. A wgpu app therefore has to extract
raw `VkInstance`/`VkDevice`/`VkImage` handles from wgpu's Vulkan
backend (wgpu's escape hatch) and reconcile them with the runtime's
choices — exactly what `bevy_mod_openxr`'s `openxr/graphics/vulkan.rs`
does, and exactly the layer that churns with every wgpu/Bevy release.
The underlying Rust bindings are the well-maintained
[`openxr` crate (`Ralith/openxrs`](https://github.com/Ralith/openxrs));
the risk is not OpenXR itself, it is the Bevy/wgpu bridge on top of
it. Budget for a full re-port per Bevy major until upstream stabilises
on a release line.

### 1.4 Local registry audit (done 2027-01-07)

- `ls ~/.cargo/registry/cache/*/` (2231 `.crate` files): **no**
  `bevy_mod_xr`, `bevy_mod_openxr`, `bevy_xr`, `bevy_oxr`, `openxr`,
  `openxrs`, or any other `*xr*` crate. Present: `bevy-0.19.0`,
  `bevy-0.20.1` and the full `bevy_*` 0.19/0.20.1 set, `wgpu
  29.0.3/30.0.2`, `winit 0.30.13`, `bevy_winit 0.20.1`.
- `grep -i xr Cargo.lock`: no matches — no XR package is in the
  dependency graph.
- `~/.cargo/registry/src/*/`: no extracted XR crate.

Consequence: offline/CI builds cannot add XR without fetching new
crates and a system OpenXR loader (`openxr` package on Linux, per the
`bevy_oxr` README troubleshooting). The current build discipline
(sccache, no incremental, 99%-full home partition — `Cargo.toml`
header) makes a second, headset-only dependency tree an unfunded cost.

---

## 2. What a VR cockpit view would actually need

A "VR cockpit view" is the composition of three independent features,
only one of which is XR:

### 2.1 Interiors (the blocker — v0.5+ in PLAN-v0.4)

- A ship interior: cockpit geometry, seat, console surfaces, door
  colliders. PLAN-v0.4 explicitly defers "Station/ship interiors,
  doors, multi-room frames, interior lighting" to v0.5+ because it
  needs mesh/room colliders, a `FrameId` extension and portal/occupancy
  logic. None of that exists.
- A cockpit needs a **seat anchor**: a fixed `FrameId::Body(ship_id)`
  pose plus a cockpit-local offset, resolved through the attitude
  side table (`PhysicsWorld.attitudes`, also not yet landed — every
  `resolve_frame` pose today has identity rotation). Without attitude,
  the cockpit cannot stay glued to the ship while the ship rotates.
- Interior rendering cost: near-field geometry at 0.5–3 m fills the
  whole stereo frame, so MSAA, post-processing and the Medium preset
  budgets in PLAN-v0.2 §3 (16.6 ms p95 on a Radeon 740M) do not carry
  over; stereo doubles fragment work on top.

### 2.2 XR presentation layer (the XR part)

- Add `bevy_mod_xr` + `bevy_mod_openxr` (or the fork) behind a
  **demo-only, feature-gated** plugin, native-only. The wasm/`webgl2`
  build must never see it (`bevy_webxr` is a stub anyway).
- Session lifecycle: instance/session creation, `wait_frame` timing,
  reference-space selection (`Local` vs `LocalFloor` vs `Stage`),
  actions (controller poses/buttons → §2.3), swapchain sizing per eye,
  desktop-mirror window handling, graceful fallback to the flat
  `Camera3d` when no runtime/session is available. The engine crates
  must not learn about any of this.
- Two `Camera3d` entities (left/right eye) driven by predicted head
  poses, replacing — not duplicating — `update_camera`'s single chase
  camera while XR is active. HUD must move from flat Bevy UI to
  world-anchored 3D panels in front of the seat; the current HUD is a
  single non-interactive `Text`.
- Frame-rate contract changes: headset refresh is typically 72/90 Hz
  (13.9/11.1 ms per frame, not 16.6 ms), and OpenXR poses are
  *predicted* for display time. A late frame is judder in the headset,
  not a slow frame on a monitor. The `--bench` harness and the
  740M perf gate say nothing about this; VR needs its own bench on
  headset hardware.

### 2.3 Input: controllers as another intent producer

Controllers map onto the existing seams, exactly like the gamepad:

- **Head look ≠ ship attitude.** Looking around the cockpit must not
  steer the ship (that is the sickness trap, §4.4). Ship steering
  stays on sticks/triggers/mouse via `ShipIntent`; controller axes
  feed the same `ShipIntent` producer chain as `gamepad_intent`.
- **EVA in VR:** suit translation from controller sticks is natural,
  but the suit's authoritative state stays barycentric f64; head pose
  only positions the first-person camera (§4.3).
- XR input must be sampled once per rendered frame and frozen for
  physics, per the gamepad §7 trap list — never polled per substep.

### 2.4 Comfort and physics-time rules

- **Warp locks to 1 in VR**, as EVA already does (PLAN-v0.4 §2.2).
  Time dilation while head-tracked is a vestibular mismatch; no
  exception.
- Seated, fixed-seat start; room-scale locomotion (physical walking
  around a ship) conflicts with a seated cockpit and with the
  1e6 m `FrameOrigin` re-centring policy — defer to a separate
  "standing EVA" design, if ever.
- Snap-turn / vignette options and a non-VR flat fallback for every
  VR-only scene, because CI and most contributors have no headset.

---

## 3. AR: no

AR use cases were considered and rejected:

- **Passthrough as a "see your desk" gimmick** (`fb_passthrough` +
  `environment_blend_mode: Additive` in `bevy_oxr`) renders the sim
  over the real room, but the sim has no relationship to the room:
  no spatial anchors, no plane detection, no SLAM integration in
  Bevy or in this engine, and the world state is a barycentric f64
  system, not a room-scale scene. The result is a floating space
  sim — which is just VR with a see-through background.
- **"AR cockpit" (real desk + virtual ship)** adds alignment and
  registration error on top of the interior problem in §2.1, for
  zero gameplay gain: docking, combat and EVA all need full
  occlusion and controlled lighting.
- **WebXR** (`bevy_webxr`) is explicitly future/stub in `bevy_oxr`,
  and the workspace's `webgl2` build has no OpenXR runtime.
- The only honest AR-shaped future use would be an out-of-game
  companion (e.g. scanning a physical model) — that is a different
  product, not an engine feature.

Recommendation: **do not schedule AR work.** Revisit only if an
explicit mixed-reality requirement appears in `requirements.md`
(currently no VR/AR requirement exists there at all).

---

## 4. Head-tracking integration with the frame-origin system

The good news: the frame-origin design is exactly the shape XR needs.
The head pose is a *presentation* value; the design already forbids
presentation values from touching physics. The rules below keep it
that way.

### 4.1 Composition order (the one correct shape)

```text
barycentric f64 pose of seat   FrameId::Body(ship) + cockpit offset
                               resolved by resolve_frame() / attitudes
  → FrameOrigin / FramePose    ONE f64 subtraction, ONE f32 cast
                               (frame_origin.rs::to_local /
                                frames.rs::to_local_frame)
  → seat Transform (f32, local)  parent of the XR cameras
  → head pose (f32, OpenXR)    applied as a CHILD transform of the seat
```

Concretely: the XR camera entities are parented under a seat entity
whose `Transform` is the f32 local-frame seat pose. OpenXR's predicted
head pose (metre-scale, relative to the reference space, already f32)
multiplies into the child transform. No barycentric quantity is ever
converted more than once, and the head pose never passes through f64.

### 4.2 Re-centring: two different mechanisms, do not conflate them

- **FrameOrigin re-centring** (`maybe_recenter_around`, threshold
  1e6 m) moves the f64 origin so local coordinates stay small. It is
  a pure translation of the *world* presentation frame. Because the
  seat is re-derived from `resolve_frame` every frame and the head
  pose is relative to the seat, a re-centre does not move the head
  pose at all — as long as the seat `Transform` is recomputed in the
  same frame before transform sync (the existing EVA transition trap,
  `eva.md` §5: rebase before sync, or the world jumps).
- **OpenXR user re-centre** (user resets their tracked origin) moves
  the reference-space origin, not the world. It must be absorbed by
  re-anchoring the seat's local offset, never by touching
  `FrameOrigin.origin` or any physics state. Treat it as an input
  event, like a mouse-capture change.

### 4.3 What head tracking must never do

1. **Never write `ShipControl::orientation` or `PhysicsState`.** Head
   look is a camera offset, not attitude. (If "steer by looking" is
   ever wanted, it is an explicit `ShipIntent` producer with its own
   comfort gating — not a side effect of rendering.)
2. **Never be integrated per substep.** OpenXR poses are predicted for
   display time, sampled once per frame. Integrating head motion into
   physics at up to 8000 substeps/frame would make look speed
   warp-dependent — the same trap as gamepad look (§7 of
   `gamepad.md`).
3. **Never be stored in snapshots.** `ShipControl` orientation is
   saved (demo snapshot section); head pose is ephemeral input, like
   `AccumulatedMouseMotion`. On load, XR starts from the flat camera
   until the session re-anchors.
4. **Never bypass the f64 boundary.** Do not cast a barycentric
   position to f32 and then add a head offset; the 64 m ulp at 1e9 m
   would put the cockpit through the ship's hull. Head offsets are
   added only after `to_local`.
5. **EVA/suit variant:** when the active frame is the suit
   (`FrameId::Surface`/suit-local, `eva.md` §2), the head pose is a
   child of the suit anchor instead of the cockpit seat. The
   transition trap applies identically: push the new frame, rebase
   the camera, then sync — never in the other order.

### 4.4 Sickness-specific constraints

- Head pose is sampled at predicted display time, not at `Update`
  time; rendering the *previous* frame's pose is the primary judder
  source. The XR plugin owns its own `wait_frame` → render cadence;
  the demo's `Update` chain must not block it.
- Artificial gravity / rotating stations: head-up is the suit's
  tangent normal (EVA §5), not the headset's "up". VR must not
  re-define "down" from the tracker.
- Warp 1 lock (§2.4) and seated-only start are requirements, not
  options, for a first implementation.

---

## 5. Cost / benefit vs the roadmap

| | Cost | Benefit |
|---|---|---|
| **XR dependency** | New native crates (`bevy_mod_xr`, `bevy_mod_openxr`, `openxr` bindings), system OpenXR loader + runtime (Monado/WiVRn/SteamVR), a second render path (raw Vulkan handles), re-port per Bevy major (upstream 0.6.0 still on `^0.19`; only a compile-only fork on 0.20.1). | Immersion only. No gameplay system requires it. |
| **Cockpit view** | Interiors + mesh colliders + `FrameId` interior variant + attitude side table + world-anchored HUD + stereo perf work on a 740M-class budget. All of this is v0.5+ scope in PLAN-v0.4. | First-person flight feels like EVA already does, without XR. |
| **Head tracking** | New camera parenting, session lifecycle, re-centre handling, comfort features, headset-only verification (no CI, no screenshot gate). | Marginal over a flat first-person camera once interiors exist. |
| **AR** | Passthrough + anchoring infrastructure that does not exist anywhere in the stack. | None identified. |

Against the roadmap: v0.4's six ranked features (combat, EVA,
terrain, quests, economy, launcher) are all blocked by *content and
determinism* work, not presentation. VR competes for the one Bevy
build slot and the only hardware-bound verification path, while
delivering a mode most players (and all CI) cannot run. The flat
first-person camera that EVA ships with captures most of the
immersion benefit at a fraction of the cost, and interiors — once
they exist for EVA/boarding — make the later VR layer a camera-parent
change (§4.1), not a rewrite.

---

## 6. Deferral recommendation

**Defer VR (and AR) to v0.6+ at the earliest, as a trigger-gated,
demo-only, feature-flagged spike — never in `stellar-physics` or
`stellar-engine`'s core render path.** Do not add `bevy_mod_*` or
`openxr` to `Cargo.toml`/`Cargo.lock` in v0.4 or v0.5.

Revisit only when **all** of these hold:

1. `bevy_mod_xr`/`bevy_mod_openxr` (upstream, not a fork) publishes a
   release on the Bevy version this workspace pins, with runtime —
   not just compile — testing on at least one headset.
2. Interiors ship (PLAN-v0.4 v0.5+ deferral): cockpit geometry, seat
   anchor, attitude side table, world-anchored HUD.
3. EVA first-person camera is vision-verified (PLAN-v0.4 §2.2), so
   the flat path exists to fall back to.
4. A named owner has a headset + runtime on their dev machine and
   can run the verification checklist (session start/fallback,
   re-centre, warp-lock, EVA transition, `--bench` unaffected).
5. Stereo perf is measured against a headset-rate budget (72/90 Hz),
   not the 16.6 ms flat budget.

When triggered, the first slice is: feature-gated `stellar-demo`
XR plugin, seat-parented XR cameras (§4.1), flat-camera fallback,
warp lock, controller→`ShipIntent` producer. No physics, snapshot,
or gameplay-core changes. AR remains excluded unless a new explicit
requirement appears.

---

## Sources

- Bevy 0.20 release announcement (no XR feature; 227 contributors,
  817 PRs): https://bevy.org/news/bevy-0-20/
- `awtterpip/bevy_oxr` — Bevy Mod XR (OpenXR + future WebXR;
  `bevy_mod_openxr` backend, `fb_passthrough`, hand tracking,
  environment blend modes; Linux `openxr` package troubleshooting):
  https://github.com/awtterpip/bevy_oxr
- `leftger/bevy_oxr` — unofficial fork, self-described Bevy 0.20.1 /
  wgpu 30 port (0.7.0), compile + unit tests on Linux/Vulkan only,
  Windows runtime untested:
  https://github.com/leftger/bevy_oxr
- crates.io: `bevy_mod_xr` 0.6.0 and `bevy_mod_openxr` 0.6.0
  (depend on `bevy_app ^0.19`; updated 2026-06-20):
  https://crates.io/crates/bevy_mod_xr ,
  https://crates.io/crates/bevy_mod_openxr
- `Ralith/openxrs` — Rust OpenXR bindings (the underlying layer
  `bevy_mod_openxr` builds on): https://github.com/Ralith/openxrs
- Helio VR: OpenXR integration through wgpu's Vulkan escape hatch
  (runtime-created `VkInstance`/`VkDevice`, raw-handle extraction
  from wgpu): https://pulsarnative.com/blog/2026-08-03-helio-vr-openxr
- Bevy on Quest 3S performance notes (72 Hz → 13.9 ms/frame;
  `bevy_oxr` 0.20 fork usage): https://blog.kumay.net/blog/bevy-quest3-mr-performance/
- Local: `Cargo.toml` (Bevy 0.20.1, `default-features = false`,
  `webgl2` feature set), `Cargo.lock` (`wgpu 30.0.2`, `winit
  0.30.13`, no XR packages), `~/.cargo/registry/cache/*/` audit
  (2027-01-07, no XR crate present),
  `crates/stellar-engine/src/render/frame_origin.rs`,
  `crates/stellar-engine/src/render/frames.rs`,
  `crates/stellar-demo/src/main.rs` (`update_camera`,
  `recenter_on_ship`), `docs/PLAN-v0.4.md` (interior deferral,
  EVA warp lock), `docs/research/eva.md`, `docs/research/gamepad.md`.
