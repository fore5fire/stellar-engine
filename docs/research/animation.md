# Rigged Models & Keyframe Animation in Bevy 0.20.1

**Status:** Research brief / specification. No engine code.
**Scope:** Skinned (rigged) humanoid models with keyframe animation — the
`requirements.md` items *rigged models with keyframe animations*, *animation
blending*, and *animation adjustments for terrain and interactions* — as they
would land on top of the v0.2 architecture (PLAN-v0.2 §5 frozen contracts:
f64 barycentric physics, `FrameOrigin` presentation-only, engine never
depends on the demo).
**Inputs read:** `requirements.md`, `docs/PLAN-v0.2.md` (§1 deferrals,
§5 stable contracts), `docs/assets.md`, `docs/architecture.md`,
`docs/research/eva.md` (frame/surface design this builds on),
`~/.cargo/registry/src/*/bevy-0.20.1/examples/animation/*` (14 examples),
`bevy_animation-0.20.1`, `bevy_gltf-0.20.1`, `bevy_pbr-0.20.1`
(`render/skin.rs`, `render/skinning.wesl`) sources.
**Decision needed from implementer:** adopt the graph-per-rig + custom
state-machine design (§4–§5), the post-`AnimationSystems` terrain/IK hook
point (§6), and the v0.4+ sequencing (§9). Nothing here changes a frozen
v0.2 contract; every addition is presentation-side (f32, `Transform`
space) except where §7 explicitly says otherwise.

---

## 0. TL;DR

1. **Bevy 0.20.1 already does the hard part natively.** `GltfPlugin`
   loads skins (joints, inverse bindposes), `AnimationClip`s and spawns
   `AnimationPlayer`/`AnimationTarget` components automatically;
   `AnimationGraph` gives clip / blend / additive-blend nodes with
   per-node masks, weights and crossfades via `AnimationTransitions`;
   skinning itself is **GPU vertex-shader** skinning fed by CPU-composed
   joint matrices. No skinning, sampling, or blending code is needed for
   the happy path. The workspace already enables it: `3d` →
   `3d_bevy_render` → `bevy_gltf` + `gltf_animation` (bevy 0.20.1
   `Cargo.toml`), and `bevy_internal::default_plugins.rs` registers both
   `GltfPlugin` and `AnimationPlugin` under `DefaultPlugins` (the demo
   already relies on this — `crates/stellar-demo/src/main.rs`).
2. **Blending approach: one `AnimationGraph` per rig, built in code,
   driven by a small custom state machine.** Locomotion clips in a
   `Blend` node (Idle/Walk/Run weights from speed), `Add` nodes layered
   on top for upper-body actions (Talk, Aim, Console, EVA_Reach) with
   masks restricting them to the arm/head chain, `AnimationTransitions`
   for clip-to-clip crossfades. This is exactly the
   `animation_graph.rs` + `animation_masks.rs` pattern; the state machine
   (which clip is "active", hysteresis, one-shots) is **not** in Bevy and
   is the main new code.
3. **The trap: animation writes `Transform`s, and Bevy's animation pass
   runs in `PostUpdate` before `TransformSystems::Propagate`.** Any
   terrain correction (foot IK, slope alignment, root-motion
   extraction) must run *after* `AnimationSystems` and *before*
   propagation, in the same f32 local frame — and must never write back
   to `PhysicsWorld`. A second trap is asset-side: the BachNewton
   people are rigged but **none of the 8 vendored GLBs is** (§8), the
   license is still UNKNOWN, and the clips have no scene-root channel,
   so locomotion displacement is not guaranteed — movement must be
   driven externally and the hips channel verified in a spike.
4. **CPU vs GPU skinning: there is no CPU-skinning mode to choose.**
   Joint matrices are composed on the CPU from animated bone
   `Transform`s (that part is unavoidable and cheap at ≤ 256 joints),
   uploaded to a double-buffered uniform/storage buffer, and the
   vertex deformation is a pure WGSL `skin_model()` in the vertex
   shader (`bevy_pbr` `skinning.wesl`). CPU cost scales with *joint
   count × characters*, GPU cost with *vertex count × characters* —
   both fine for a handful of crew; the budget risk is elsewhere
   (§3.3, §9).
5. **Sequencing: v0.4+, after EVA/walking exists.** Animation without a
   surface to walk on, a gravity normal to align to, or a body to move
   is a static mannequin. v0.3 ships the surface/grounding layer
   (`docs/research/eva.md` §5); v0.4 adds the animation plugin + one
   rigged character; IK/terrain comes with the first real terrain,
   not before.

---

## 1. Native support verdict (Bevy 0.20.1)

| Capability | Native? | Where (source / example) |
|---|---|---|
| glTF skins: joints, inverse bindposes, `JOINTS_0`/`WEIGHTS_0` | **Yes** | `bevy_gltf` loader: `GltfSkin`, `SkinnedMeshInverseBindposes`, `SkinnedMesh { inverse_bindposes, joints }` (`loader/mod.rs`); `examples/animation/custom_skinned_mesh.rs`, `examples/gltf/gltf_skinned_mesh.rs` |
| Keyframe `AnimationClip` load from glTF (TRS + morph `weights`) | **Yes** | `GltfLoaderSettings::load_animations` (default on); `AnimationClip`, `GltfAssetLabel::Animation(n)` / `named_animations` (`animated_mesh_control.rs`) |
| `AnimationPlayer` auto-spawned on animated scene root | **Yes** | glTF loader inserts `AnimationPlayer` when `load_animations` (`loader/mod.rs:1105`); all examples wait on `WorldInstanceReady` / `Added<AnimationPlayer>` |
| Play / pause / resume / seek / speed / repeat-count | **Yes** | `AnimationPlayer::{play, stop, pause, resume, set_speed, seek_to, set_repeat}` (`bevy_animation` `lib.rs`); `animated_mesh_control.rs` |
| Crossfade between clips | **Yes** | `AnimationTransitions::play(player, index, Duration)` (`transition.rs`); used in `animated_mesh_control.rs`, `animated_mesh_events.rs` |
| Blend tree: weighted simultaneous clips, normalised | **Yes** | `AnimationGraph::add_blend`, `AnimationNodeType::Blend`, `ActiveAnimation::set_weight` (`graph.rs`); `animation_graph.rs` (Fox Idle/Walk/Run) |
| Additive layering (action over locomotion) | **Yes** | `add_additive_blend` / `AnimationNodeType::Add` (weights *not* normalised); `animation_masks.rs` |
| Per-clip bone masks (upper/lower body split) | **Yes** | `add_clip_with_mask`, `add_target_to_mask_group`, `AnimationMask` (u32 groups); `animation_masks.rs` — masks are *groups of `AnimationTargetId`s*, not prefix strings in the API (the example builds chains from node-name paths) |
| Morph targets (face: Blink, Mouth_Talk) | **Yes** | `morph` / `morph_animation` via `3d_api`; `examples/animation/morph_targets.rs` |
| Animation events at times, targeted at bones | **Yes** | `AnimationClip::add_event` / `add_event_to_target` + `#[derive(AnimationEvent)]` observer; `animated_mesh_events.rs` (footfalls), `animation_events.rs` |
| Code-authored curves / easing (non-glTF animation) | **Yes** | `AnimationCurve`, `EasingCurve`; `eased_motion.rs`, `easing_functions.rs`, `animated_transform.rs`, `color_animation.rs` |
| Authored animation graphs inside glTF | **Yes, via extension handler** | `examples/gltf/gltf_extension_animation_graph.rs` — not needed; build graphs in code (§4) |
| Serialisable graphs | **Yes** | `AnimationGraphAssetLoader` (`.animgraph.ron`); `animation_graph.rs` `--save`/`--no-load` path. Prefer code-built graphs for now: clips are referenced by asset handle and the graph must be rebuilt per rig variant anyway |
| State machine / transitions-by-condition | **No** | Nothing in `bevy_animation`; `AnimationTransitions` only crossfades what you `play()`. Custom code (§4.3). |
| Foot IK / FABRIK / two-bone IK / slope alignment | **No** | No IK anywhere in `bevy_animation`/`bevy_transform` (grep-verified). Custom post-animation system (§6). |
| Root motion extraction / velocity matching | **No** | Clips animate bone `Transform`s only; displacement of the hips is whatever the author baked in. Custom (§6.3). |
| Procedural overlay (breathing, recoil, procedural aim) | **No** | Custom: either a second additive clip, or a post-`AnimationSystems` `Transform` nudge on selected joints (§6.4). |
| CPU skinning / pose evaluation outside ECS | **No** | Skinning is GPU-only (§3). Pose evaluation *is* the ECS `AnimationPlayer` pass; do not reimplement it. |
| Lip-sync | **No** | Out of scope here (`requirements.md` separate item); `Mouth_Talk` is a fixed clip. Viseme-driven morph weights would be a later custom system on top of morph targets. |

**Feature-gate check (do once, in the spike):** workspace `Cargo.toml`
sets `default-features = false` with `features = ["3d", ...]`. In bevy
0.20.1 `3d` → `3d_bevy_render` → `bevy_gltf` + `gltf_animation`, and
`3d_api` → `morph` + `morph_animation`. `bevy_animation` is pulled in by
`gltf_animation`. No feature addition is expected; the spike's first
assert is that `AnimationClip`/`AnimationGraph` types resolve and a
`MinimalPlugins` + `AssetPlugin` + `GltfPlugin` headless load produces
an `AnimationPlayer` (the `asset_tests.rs` pattern already proves the
headless harness works for the *unrigged* files).

---

## 2. glTF skinning: what the loader gives you

The glTF loader (`bevy_gltf-0.20.1/src/loader/mod.rs`) converts a
skinned scene into:

- One `SkinnedMesh` component per skinned mesh node:
  `inverse_bindposes: Handle<SkinnedMeshInverseBindposes>` +
  `joints: Vec<Entity>` (joint entities in skin order).
- Joint entities are ordinary scene nodes with `Transform` + `Name`;
  the animation pass animates their `Transform`s from clips.
- `GltfSkin` asset (joints + inverse bindposes) and per-skin
  `GltfAssetLabel::InverseBindMatrices(n)` sub-asset handles.
- `AnimationPlayer` on the animation root (first node with animated
  targets) plus `AnimationTarget`/`AnimationTargetId` on every animated
  node, keyed by the node's **name path from the scene root**
  (`AnimationTargetId::from_names`) — this is how masks and targeted
  events address bones. Names are the contract: renaming a bone in the
  source asset silently breaks masks.
- `DynamicSkinnedMeshBounds` (dynamic AABB regeneration) for frustum
  culling of skinned meshes, unless `GltfLoaderSettings::skinned_mesh_bounds_policy`
  says otherwise; `custom_skinned_mesh.rs` shows the manual
  `with_generated_skinned_mesh_bounds()` equivalent.

Limits to design against (source-verified):

- **`MAX_JOINTS = 256` per skin** (`bevy_pbr/src/render/skin.rs`).
  The loader warns and proceeds if exceeded — the excess joints do not
  render correctly. All BachNewton people are far below this (22 joints
  in the verified Spacesuit, §8); a future multi-part kit model is the
  only plausible overflow risk.
- **4 influences per vertex** (`JOINTS_0`/`WEIGHTS_0` are `vec4`,
  `skin_model()` in `skinning.wesl`). Standard glTF; fine.
- A mesh used on **both** skinned and non-skinned nodes logs an error
  and drops skinning — keep each mesh's usage consistent.

Coordinate conversion: `GltfPlugin::convert_coordinates` (default:
glTF Y-up → Bevy, with the usual Z-up→Y-up handling) applies to node
transforms; animated TRS channels are converted by the same path. Do
not hand-convert clip data.

---

## 3. CPU vs GPU skinning

### 3.1 The split is fixed in 0.20.1

| Stage | Where | Cost driver |
|---|---|---|
| Clip sampling → bone local `Transform`s | CPU, `AnimationPlugin` (`PostUpdate`, `AnimationSystems` set: `thread_animation_graphs`, `advance_transitions`, `advance_animations`, `animate_targets`, …) | Active clips × channels per character; threaded over graphs via `ThreadedAnimationGraphs` |
| Joint world matrices from bone `Transform`s + inverse bindposes | CPU, render extraction (`extract_skins` in `bevy_pbr/src/render/skin.rs`), double-buffered `SkinUniforms` | Joints × characters |
| Vertex deformation `skin_model(indexes, weights)` | **GPU vertex shader** (`bevy_pbr/src/render/skinning.wesl`), uniform buffer if it fits, storage buffer otherwise | Vertices × characters × (draw passes: opaque + shadow + prepass) |

There is **no CPU-skinning toggle** in 0.20.1, and none is wanted:
CPU skinning would re-do per-vertex work the GPU already does and
would duplicate `skin_model()` in Rust. What *is* CPU work — and the
only skinning cost that can hurt at scale — is sampling + matrix
composition. At ≤ 256 joints and a handful of visible characters
(crew on a bridge, EVA suit), that is microseconds. If the game later
wants dozens of simultaneous animated NPCs, the levers are: fewer
active clips per character (mask-blend one locomotion + one additive,
never three full-body clips), `AnimationPlayer` `pause()` for
off-screen actors, and LOD (static pose / unskinned impostor beyond
distance — presentation only, cf. PLAN-v0.2 §2.3 LOD rules).

### 3.2 Why the CPU half still matters to us

Because joint `Transform`s are ordinary ECS components, everything in
§6 (IK, slope alignment, procedural nudges, event-driven prop attach)
is a normal system writing `Transform` on joint entities **after**
`AnimationSystems` and **before** `TransformSystems::Propagate`. The
GPU never sees an uncorrected pose. This is the one seam that makes
terrain adjustment possible without forking the animation system.

### 3.3 Shadow/prepass consequence

Skinned meshes render in shadow and prepass passes too, each
re-skinning on the GPU. On the 740M budget (PLAN-v0.2 §3) a character
is negligible; a *crowd* is not. Keep animated characters out of
shadow-caster sets on Low/Medium when the preset ladder allows it
(PLAN-v0.2 §2.3 caster-filtering rule), and count skinned draws in
`PerfStats` when the first character lands.

---

## 4. Animation graphs & blending

### 4.1 Recommended graph shape (one per rig)

```
root (Blend)
├── Locomotion (Blend)              ← weights from ground speed / mode
│   ├── Idle (clip, weight w_idle)
│   ├── Walk (clip, weight w_walk)
│   └── Run  (clip, weight w_run)
├── UpperBody (Add)                 ← additive, masked to arms/head/torso
│   ├── Talk / Console / Aim / EVA_Reach (clip, mask = upper chain)
│   └── (at most one active; weight 0..1 ramp)
└── Face (Add, weights path only)   ← Blink / Mouth_Talk morph clips
```

- Build with `AnimationGraph::new()`, `add_blend` /
  `add_additive_blend`, `add_clip` / `add_clip_with_mask`; store in
  `Assets<AnimationGraph>`; insert `AnimationGraphHandle` on the
  `AnimationPlayer` found under the spawned `WorldAssetRoot` (the
  `animated_mesh.rs` `WorldInstanceReady` observer pattern, or
  `Added<AnimationPlayer>` as in `animation_masks.rs`).
- Locomotion blend weights are **continuous and speed-driven**, not
  state-switches: `w_run` ramps 0→1 over the Walk→Run speed range,
  `w_idle` = 1 − (w_walk + w_run) clamped. `Blend` normalises child
  weights to 1.0, so partial sums are safe. `set_weight` per frame
  from the movement system — the `animation_graph.rs` `sync_weights`
  pattern.
- Upper-body actions are `Add` nodes (weights *not* normalised — an
  `Add` of 1.0 on top of full locomotion is the intended behaviour,
  per `graph.rs` docs: "superimpose … on top of a running animation").
  Mask with `add_clip_with_mask(handle, mask, weight, parent)` and
  `add_target_to_mask_group(AnimationTargetId, group)` for the
  shoulder→hand chains + neck/head. Legs stay purely locomotion —
  this is the single most important quality rule: **never let an
  interaction clip fight the locomotion clip over the same bone.**
- Face clips (`Blink`, `Mouth_Talk`) animate only morph `weights`
  (§8); they can run concurrently with anything at weight 1.0.
- One-shots (Sit, Stand_Up, Greeting, Hit, Fall, Visor_Close,
  EVA_Reach) play on their own `AnimationNodeIndex` via
  `AnimationTransitions::play(..., crossfade)` with
  `RepeatAnimation::Count(1)` and return to locomotion on completion
  (observe `AnimationEvent`/`AnimationPlayer` completion or a local
  timer — see §5.2).

### 4.2 What not to do

- **Do not `player.play()` directly when using `AnimationTransitions`.**
  Both examples that use transitions warn the component "wants to
  manage all the animations and will get confused" otherwise
  (`animated_mesh_control.rs`, `animated_mesh_events.rs`). Pick one
  driver per player: transitions for state changes, direct `play()`
  only for the always-on locomotion/face nodes whose weights you
  manage manually.
- **Do not blend two clips over the same bone at full weight with a
  `Blend` node if you want superposition** — that is what `Add` is
  for. Conversely do not `Add` two locomotion clips; `Blend`
  normalisation is what makes Idle↔Walk↔Run interpolation sane.
- **Do not build the graph from `GltfAssetLabel::Animation(n)` indices
  scattered through gameplay code.** Resolve once from
  `fox.named_animations` / `Gltf.named_animations` (as
  `animated_mesh_control.rs` does with `fox.named_animations["Run"]`)
  into a typed `RigClips` resource keyed by clip *name*. Renumbering
  animations in a re-export must not silently retarget Run→Idle.

### 4.3 The state machine (custom, presentation-side)

Bevy has no animation state machine. The needed one is small:

- **States:** `Idle, Locomote, OneShot(clip), Seated, Interact,
  EVAFloat, Ragdoll-ish Fall` (first cut: first five).
- **Inputs:** movement intent + speed (from the walking/EVA controller,
  §6), ground-contact state, interaction request (§5), mode flag
  (surface vs EVA — the `EVA_Walk`/`EVA_Float` pair exists precisely
  for this split).
- **Outputs:** graph weights (locomotion), transition calls
  (one-shots), upper-body `Add` weight.
- **Hysteresis:** enter Run at speed > v_hi, exit at < v_lo (v_lo <
  v_hi); same for Walk/Idle. Without this the Blend weights chatter
  at a threshold — with continuous weights the chatter is visible as
  foot sliding, so debounce the *state*, not the weight.
- **Placement:** demo/game crate, not `stellar-engine` — the engine
  exposes the graph builder + state-machine component plumbing if it
  earns a plugin (§9); the first version lives with the character
  controller that owns movement. This mirrors the `ShipIntent`
  pattern (input → intent → physics) one layer up: **animation intent**
  (what the character should look like doing) is computed from
  movement/ground state, never by writing bone transforms directly.

---

## 5. Interaction animation hooks

Hooks, in order of increasing coupling. All are presentation-side
unless noted.

### 5.1 Clip events → game effects (native)

`AnimationClip::add_event_to_target(target_id, time, Event)` after
loading, observed with `On<Event>` (`animated_mesh_events.rs`):
footfalls (dust/sound), `Console` hand-arrival (light the panel),
`Visor_Close` completion (toggle visor visibility). Events fire from
`trigger_untargeted_animation_events` in `AnimationSystems`, so the
observer runs before propagation — read the *target joint's*
`GlobalTransform` only in `PostUpdate` after `TransformSystems::Propagate`
or cache the bone entity and read next frame. Footfall timing in the
example is hand-computed from frame/fps; prefer adding events at
authored times and verifying by screenshot, not by trusting the
author's frame grid.

### 5.2 One-shot completion

`AnimationTransitions` has no completion event of its own in the
examples; the robust pattern is `RepeatAnimation::Count(1)` +
poll `player.playing_animations()` / `ActiveAnimation::is_finished()`
in `Update`, or add a clip event at the clip's duration (duration is
readable from the clip's sampler accessor max — do not hardcode 1.7 s
for Sit). The state machine returns to `Locomote` on completion; a
cancel (new input) crossfades out via `transitions.play(..., 100–200 ms)`.

### 5.3 Props in hands (parenting, not IK)

`fieldglass.glb` (`Scan`) and `longreach.glb` (`Reload`) are
hand-scale props with their own single clips (assets.md). Attach the
prop entity as a child of the `hand_L`/`hand_R` joint entity at spawn
(`Commands::entity(hand).add_child(prop)`) with a per-prop local
offset calibrated once. The prop inherits the animated bone transform
for free; its own clip plays on its own `AnimationPlayer`. Detach on
Interact-end. This is the v0.4 answer to "weapon in hand"; true
two-bone arm IK to a target point is §6.2 phase 2, not required for
held props.

### 5.4 Interaction state → pose

`Interact` is an upper-body `Add` clip (Console, EVA_Reach, Aim) plus
a locomotion weight forced to Idle (character stops walking while
interacting — the *movement* controller enforces the stop; animation
just follows speed, which is why speed-driven weights beat state
switches here). If the interaction is a seated console, transition to
`Seated` and play `Console`/`Seated` over it. Facing: rotate the
character root (not the hips bone) toward the interactable in
`Update` before `AnimationSystems`, so the clip's facing stays
authored-forward.

### 5.5 What animation must NOT do

- Drive physics: animation never writes `Body`, `external_accel`, or
  any `stellar-physics` state. Root motion (§6.3) is converted to a
  *velocity suggestion* for the movement controller, which still
  integrates through the physics/grounding path (EVA §3, §5).
- Gate gameplay on pose: an interaction completes when its *event*
  fires or its duration elapses, not when the hand "looks" arrived.
  Pose is feedback, not authority — same rule as LOD (§2.3).

---

## 6. Terrain & vehicle adjustments (custom code)

Bevy 0.20.1 has no IK, no slope alignment, no root-motion system.
All of this is one new system, `adjust_character_pose`, ordered:

```
AnimationSystems (PostUpdate)  →  adjust_character_pose  →  TransformSystems::Propagate
```

in the f32 local frame of the character root. It reads the *animated*
bone `Transform`s (post-sampling, pre-propagation) and nudges them.
It must run every frame, be deterministic given (pose, ground
sample), and never touch physics state. Ground sampling is a
presentation query: height/normal from the terrain representation
the render layer already has (sphere approx for planets in v0.3,
`docs/research/eva.md` §5: normal = `(x − x_body)/|x − x_body|` in
f64, converted once via `FrameOrigin::to_local` — never sample the
terrain from an f32 `GlobalTransform` at system scale).

### 6.1 Slope alignment (cheap, do first)

Rotate the character root so its up matches the smoothed ground
normal, blended by a stiffness factor (do not snap: `up.lerp(normal,
k*dt).normalize()` in a `Local`/resource or on the root `Transform`).
Feet stay planted by the clip; on slopes steeper than the clip's
plausible range (~30°), reduce `w_walk`/`w_run` and increase idle
weight — a character "running" up a cliff face looks worse than
walking. This is the whole of "terrain adjustment" for flat-ish
interiors/station decks, which is where v0.4 characters live.

### 6.2 Foot IK (two-bone, per foot, phase 2)

Standard analytic two-bone IK on the chain `thigh → shin → foot`
(the verified rig has exactly this: `thigh_L/shin_L/foot_L`,
`thigh_R/shin_R/foot_R` — §8). Algorithm (custom, ~80 lines):

1. After `animate_targets`, read the animated `foot_*` world-ish
   local transform relative to the hips.
2. Sample ground height at the foot's horizontal position; set the
   target point to ground + foot offset (toe/heel split only if the
   asset's foot geometry justifies it — first cut: single plant
   point).
3. Solve thigh/shin angles with the law of cosines against the
   hip→target vector, clamping the target into reach
   (`|target| ≤ L1 + L2 − ε`, and above the knee-pole plane).
4. Write corrected rotations back onto `thigh_*` and `shin_*`
   `Transform`s (local, relative to parents). Leave the foot's
   orientation from the clip (or ground-align it in phase 2).

Run IK only when the foot is in stance phase — detect from the
animated foot's vertical velocity / height above ground, or from the
clip's phase via `ActiveAnimation::seek_time()` vs the authored
plant window (calibrate per clip in the spike; this is the fiddliest
part and the reason IK is phase 2, not v0.4 day one). In air
(Eva_Float, Fall, jump), skip IK entirely. In EVA with no ground
sample, skip IK and use `EVA_Float`/`EVA_Walk` as authored.

Vehicle note: the same system, with the "ground" being a moving
deck, aligns the character to the deck's frame — the deck point's
velocity is `v + ω × r` exactly as in the docking port math
(ADR-0006), computed in f64 and converted once. A character standing
on a rotating station floor without this reads as skating; with it,
only the normal changes. No vehicle-specific code beyond the ground
sampler.

### 6.3 Root motion (verify first, then decide)

The verified Spacesuit clips animate 22–66 channels but **no channel
targets the scene root (`OfficerRig`)** (§8). Whether locomotion
displacement lives in the `hips` translation channel is *unverified*
and is spike question #1. Two cases:

- **Hips carries displacement:** extract it — record hips translation
  before/after `animate_targets`, delta = root motion this frame;
  feed delta/dt as a velocity *cap/suggestion* to the movement
  controller (it still integrates through grounding/physics), then
  zero the hips translation so the character doesn't double-move.
  This is the standard approach and makes speed-matching exact.
- **Hips is in-place:** skip extraction; move the character purely
  from input, and match clip speed by `set_speed(speed / clip_stride_speed)`
  (clip stride speed measured once in the spike from the authored
  cycle). Foot sliding on accel/decel is acceptable until IK lands;
  blend weights (§4.1) hide most of it.

Do not "fix" in-place clips by scaling the hips translation — it
breaks turn clips (`Turn_L`/`Turn_R` are rotation-dominant).

### 6.4 Procedural overlays (last resort)

Small post-animation nudges: breathing (chest scale/rotation sine),
recoil kick on `Aim`, head look-at (rotate `neck`/`head` toward the
camera target, clamped ±45° yaw / ±30° pitch, only when no upper-body
action owns the head). These run in the same `adjust_character_pose`
pass, after IK, and only on joints no active clip owns (mask check
via the graph, or a simple "upper-body action active" flag from the
state machine). Procedural look-at is the cheapest "alive" win and
the first overlay to build; it is also the one most likely to fight
`Talk` — gate it on state, not on weight.

---

## 7. Integration with Stellar's f64 / FrameOrigin model

- **Character root position** comes from the same presentation path
  as everything else: f64 state (physics `Body` for EVA, or a
  surface-relative f64 anchor for walkers — `docs/research/eva.md`
  §2/§5) → `FrameOrigin::to_local` → root `Transform`. Animation
  operates *below* the root on bone-local `Transform`s; it never
  reads or writes barycentric coordinates. Origin rebasing is
  invisible to the rig because bones are relative.
- **Animation time vs fixed-step physics:** `AnimationPlayer` advances
  on render `Time` in `PostUpdate`. At warp > 1, characters should
  **not** play at warp speed: drive animation from a separate
  "character time" accumulator advanced at 1× (pause animation above
  a warp threshold, or scale `set_speed` by `1/warp` capped). A
  crew member running at 1000× warp is a bug, not a feature.
  Determinism note: animation is presentation; it is exempt from the
  bitwise-replay contract (snapshot §2.4), but the state machine's
  *inputs* (speed, ground contact) must come from deterministic
  physics state, not from accumulated render time.
- **Snapshot:** save animation *state* (current locomotion mode,
  one-shot clip + elapsed time, upper-body action id), not bone
  poses. On load, re-enter the state machine and `seek_to(elapsed)`.
  Bone transforms are recomputed by the next `animate_targets` pass.
  (First cut may omit animation from snapshots entirely — characters
  respawn in Idle — as long as that is documented in the snapshot
  schema's section list.)
- **Crate placement:** animation plugin + graph builder in
  `stellar-engine` (it is render-side, like `BodyRenderPlugin`);
  character state machine + terrain adjustment in the demo/game
  crate, next to the walking/EVA controller that owns movement.
  `stellar-physics` stays untouched (Bevy-free, PLAN-v0.2 §5.1).
  No new workspace Bevy feature is expected (§1).

---

## 8. Asset pipeline: the BachNewton people

### 8.1 What is actually known (verified, not assumed)

`docs/assets.md` inventories `common-resolve` (43 entries) but only
**8 files are vendored** and **all 8 are skinless** (no skins/bones;
they carry node animations like `Drive_Ignite`, `Airlock_*_Open`).
The 8 People entries (Elder, Officer Moss/Plum/Slate, people-kit,
Resident, Spacesuit, Townsperson) are **not downloaded**, and the
license status is **UNKNOWN** — do not redistribute, bundle in
release artifacts, or cite the people as shipped assets until terms
exist in writing (assets.md "License status").

To answer "do the people have rigs?", the smallest person file was
downloaded to /tmp (not into the repo) and its glTF JSON chunk parsed:

**`common-resolve/human_eva.glb` (Spacesuit, 4,149,348 B) — verified:**

- 1 skin, **`OfficerRig`, 22 joints**: `hips, spine, chest, neck,
  head, visor`, per side `shoulder/upper_arm/forearm/hand/fingers`
  and `thigh/shin/foot`. Clean two-bone leg chains, single arm chain
  (no elbow split beyond forearm). Well under `MAX_JOINTS = 256`.
- 4 skinned mesh nodes (`ClearVisor`, `EvaSuit`, `human_Head`,
  `SunVisor`); `JOINTS_0`/`WEIGHTS_0` present on primitives.
- **20 animations**: `Idle, Walk, Run, Turn_L, Turn_R, Sit,
  Stand_Up, Seated, Console, Talk, Aim, Hit, Fall, Greeting,
  EVA_Reach, EVA_Walk, EVA_Float, Visor_Close`, plus morph-only
  `Blink` and `Mouth_Talk` (`weights` path, on `human_Head`).
  Durations 0.8–5.0 s. Locomotion clips animate TRS (22 channels);
  the full-body one-shots animate 63–66 channels (TRS + scale).
- No channel targets the scene root (node 46, `OfficerRig`) — see
  §6.3. One `Collision_Suit` helper mesh (hide on spawn, assets.md
  rule). No `KHR_materials_emissive_strength` beyond the set-wide
  extension; no morph targets other than the head's.

This one file is sufficient to build the entire §4 graph and to
spike §6.2 (leg IK needs exactly the verified chain). The other
people are *presumed* to share the `OfficerRig` naming (same kit
family, `people-kit/human_kit.glb` + `looks.json` suggests
look-swapping on one rig) — **presumption, not fact**: verify joint
names and clip names per file before generating a graph for it, and
treat a re-rigged variant as a new rig, not a skin swap. The
`people-kit` files are 19–32 MB with `pieces` chunking (assets.md) —
download/concatenate/verify-size exactly as the existing batch did.

### 8.2 Pipeline rules (first implementation)

1. **License gate first.** Animation work against the real people
   files is local-testing only until terms are confirmed — same rule
   as assets.md. The procedural fallback for the character is a
   capsule + joint gizmos (the `custom_skinned_mesh.rs` pattern),
   good enough to test the graph/IK plumbing without any BachNewton
   file. The Fox example asset ships with Bevy itself and is the
   zero-license-risk test rig for CI/headless tests.
2. **Hide helpers on spawn** (`Collision_*`, `Trigger_*`,
   `*_Light_Unsafe` — assets.md §"Hide helper nodes on spawn").
3. **One graph per rig, built from `named_animations`** (§4.2).
   Cache the built `AnimationGraph` handle in a resource keyed by
   asset path; rebuild only on asset change.
4. **Scale/orient check per file** (assets.md loading-plan #3):
   the Spacesuit's units are unmeasured — the spike must record its
   height in glTF units and the forward axis before choosing a root
   scale, and assert it in a test (like `ship_model_child_scale`).
5. **Headless load test** for the first rigged file, extending
   `asset_tests.rs`: assert `Gltf` loads, `named_animations` contains
   the §8.1 set, and a `MinimalPlugins` app spawns an
   `AnimationPlayer` + ≥ 22 `SkinnedMesh`/joint entities. (Note the
   existing gotcha: `GltfPlugin::finish()` must be called explicitly
   and `AnimationClip`/`Mesh`/`StandardMaterial`/`WorldAsset` inited
   headless.)

---

## 9. v0.4+ sequencing

Animation is **not** in PLAN-v0.2 (no animation wave; §1 defers
station/people asset integration to "stations are procedural in
v0.2") and should not be pulled forward. Order:

| Milestone | Deliverable | Depends on |
|---|---|---|
| **v0.3** | Surface/grounding layer + first-person walking (EVA §5), `FrameId` anchor for a surface point, ground-normal query in f64. No rigged character yet — capsule actor. | v0.2 contacts/attachments |
| **v0.4.1 Spike** (1 task, headless + screenshot) | Load `human_eva.glb` locally (or Fox in CI); build the §4.1 graph from `named_animations`; prove `WorldInstanceReady` → `AnimationPlayer` + `AnimationGraphHandle`; measure: joint count, hips-channel root motion (§6.3), clip stride speeds, character height/scale. Record in a `docs/verification-v0.4-animation-spike.md`. **Gate:** if hips carries no displacement, decide in-place + `set_speed` matching (§6.3) before building more. | v0.3 grounding query |
| **v0.4.2 Character plugin** | `stellar-engine` animation module: graph builder + `RigClips` resolution + state machine component (demo-side controller). Idle/Walk/Run Blend + one upper-body `Add` (Talk) + Blink/Mouth_Talk. Slope alignment (§6.1). Screenshot: character walking on a flat deck, blending at speed transitions. | Spike gate |
| **v0.4.3 Interactions** | §5: events (footfall/console), one-shot completion, prop parenting (fieldglass/longreach), seated Console. | v0.4.2 |
| **v0.5** | Foot IK (§6.2) + head look-at (§6.4); EVA mode (`EVA_Walk`/`EVA_Float` graph swap); rotating-deck ground sampler. Only with real terrain (not a flat plane) — IK against a plane proves nothing. | Terrain work, EVA flight |
| **Later** | Lip-sync (viseme morph weights), crowd LOD, authored `.animgraph.ron` editor workflow, additional rigs (kit look-swaps). | Lip-sync requirement |

Acceptance (each step): headless `cargo test` green (graph builds,
clip names resolve, state machine transitions with hysteresis);
one screenshot per step vision-verified; `PerfStats` records
animation-pass + skin extraction time before any optimisation claim.
Do not tick `requirements.md` *rigged models / animation blending /
animation adjustments* until v0.4.3 (rigged + blending) and v0.5
(terrain adjustment) respectively have screenshots on file.

---

## 10. Open questions for the implementer

1. **Hips root motion** (§6.3) — spike must answer from the actual
   `human_eva.glb` hips channel before the movement controller is
   designed. Everything downstream (speed matching, IK stance
   detection) depends on it.
2. **Rig naming stability** across the other People files — are
   Officer Moss/Plum/Slate and the kit on the same `OfficerRig`
   joint names? Verify per file; if not, the graph builder takes a
   rig descriptor, not a global constant.
3. **Animation time under warp** (§7) — pause above warp 2? Scale
   speed by `1/warp`? Pick one and test; do not leave it to
   `Time` default.
4. **Where the state machine lives** — demo crate (recommended,
   §4.3) vs `stellar-engine` plugin. The engine should own only
   graph construction; the moment a game-specific state (Seated at
   *this* console) enters the engine, the boundary from ADR-0001
   is breached.
5. **Face morph targets on other rigs** — `Blink`/`Mouth_Talk`
   exist on the Spacesuit head; do the civilian rigs share morph
   names? If not, face animation is per-rig and the Face `Add`
   node must be optional in the graph builder.

---

## Sources

- Bevy 0.20.1 examples (`~/.cargo/registry/src/*/bevy-0.20.1/examples/animation/`):
  `animated_mesh.rs`, `animated_mesh_control.rs`,
  `animated_mesh_events.rs`, `animation_graph.rs`,
  `animation_masks.rs`, `custom_skinned_mesh.rs`,
  `eased_motion.rs`, `morph_targets.rs`, `animation_events.rs`;
  plus `examples/gltf/gltf_extension_animation_graph.rs`.
- `bevy_animation-0.20.1/src/{graph.rs, transition.rs, lib.rs}` —
  `AnimationNodeType` (Clip/Blend/Add), `add_*_blend`, masks,
  `AnimationTransitions`, `AnimationSystems` in `PostUpdate`.
- `bevy_gltf-0.20.1/src/loader/mod.rs` — skin/`SkinnedMesh`/
  `AnimationPlayer` spawning, `MAX_JOINTS` warning, `load_animations`.
- `bevy_pbr-0.20.1/src/render/{skin.rs, skinning.wesl}` — GPU
  `skin_model()`, `MAX_JOINTS = 256`, `SkinUniforms` double buffer.
- bevy 0.20.1 `Cargo.toml` feature graph (`3d` → `gltf_animation`,
  `3d_api` → `morph_animation`); `bevy_internal-0.20.1/src/default_plugins.rs`
  (`GltfPlugin`, `AnimationPlugin`).
- `docs/assets.md` (manifest inventory, license UNKNOWN, 8 vendored
  skinless GLBs) + direct glTF-JSON inspection of
  `human_eva.glb` (22-joint `OfficerRig`, 20 clips) fetched to /tmp
  and deleted after inspection — no BachNewton file was added to
  the repo for this research.
- `docs/PLAN-v0.2.md` §1/§5, `docs/architecture.md`,
  `docs/research/eva.md` §2/§5, `requirements.md`.
