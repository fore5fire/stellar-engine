# Animation Blending — Bevy 0.20.1

**Status:** Research brief / specification. No engine code.
**Scope:** Rigged characters, weighted animation graphs, crossfades, body
masks, morph-target lip sync, and presentation-side terrain/vehicle pose
adjustments. This refines `docs/research/animation.md`; in particular, Bevy
masks are **exclusion** masks and an `Add` node is not a generic pose
override.
**Inputs read:** `docs/research/animation.md`, `docs/research/eva.md`,
`docs/PLAN-v0.2.md`, `requirements.md`, and the Bevy 0.20.1 animation,
glTF, morph, and example sources listed at the end.

---

## 0. Decision summary

1. Use Bevy's native glTF loader, `AnimationPlayer`, `AnimationClip`,
   `AnimationGraph`, morph-weight curves, and GPU skinning. Build one graph
   per rig from `Gltf::named_animations`; do not reimplement sampling or
   vertex skinning.
2. Use a custom, presentation-side rig controller for gameplay state,
   speed-to-weight mapping, one-shot ownership, and fades when several graph
   nodes must remain active. Native `AnimationTransitions` is suitable for a
   simple player with one “main” clip, but it takes over animation weights
   and must not be mixed with manual weight control on that player.
3. Use static region masks for body-part ownership. A mask bit **disables**
   targets; it does not select a body part. Use `Blend` branches for ordinary
   absolute-pose clips, and reserve `Add` for clips actually authored as
   additive deltas.
4. Morph targets and their animation curves are native. Speech recognition,
   viseme selection, viseme-to-morph mapping, smoothing, and the final
   `MorphWeights` write are custom.
5. Terrain, moving-deck, IK, root-motion, and procedural pose adjustments are
   custom systems after `AnimationSystems`, before transform propagation (or
   before render extraction for morph weights). They must not write physics
   state or barycentric coordinates.
6. Sequence this after the v0.3 grounding/frame work, not in v0.2. The first
   rigged spike and core blending belong in v0.4; real-terrain IK and rotating
   vehicle/deck adjustments belong in v0.5 or later.

---

## 1. Native versus custom

| Capability | Bevy 0.20.1 | Stellar addition |
|---|---|---|
| glTF skins, joints, inverse bind poses, animation clips | **Native** | Validate rig/clip names and licence before use |
| `AnimationPlayer`, playback speed, repeat, seek, completion state | **Native** | Custom gameplay state machine and warp/time policy |
| `AnimationGraph` clip, `Blend`, and `Add` nodes | **Native** | Custom graph builder and per-rig node registry |
| Weighted simultaneous clips; normalized `Blend` siblings | **Native** | Custom speed/state-to-weight mapping |
| `AnimationTransitions` crossfade | **Native, constrained** | Custom multi-node fader for a continuously blended graph |
| Per-target mask groups (`AnimationTargetId`, `AnimationMask`) | **Native** | Custom rig descriptor, group assignment, and validation |
| Morph targets, `MorphWeights`, morph animation curves | **Native** | Custom viseme mapping and lip-sync driver |
| GPU vertex skinning | **Native** | No CPU skinning implementation |
| Speech-to-viseme analysis and phoneme/viseme mapping | **No** | Custom audio/presentation system |
| Foot IK, slope alignment, root-motion extraction, look-at overlays | **No** | Custom post-animation pose systems |
| Animation state machine / conditional transitions | **No** | Custom controller; `AnimationTransitions` is only a weight fader |

The existing Bevy `3d` feature path includes glTF animation and morph
animation in 0.20.1 (`3d` → `3d_bevy_render` → `gltf_animation`, and
`3d_api` → `morph`/`morph_animation`). Confirm this with a headless compile/
load spike rather than adding features speculatively.

---

## 2. Graph construction and weighted blends

### 2.1 Basic locomotion graph

Start with a root `Blend` containing Idle, Walk, and Run clip nodes. Attach
the resulting `AnimationGraphHandle` to the entity with the glTF-created
`AnimationPlayer`. Play each clip node and repeat it forever; the controller
then sets each `ActiveAnimation` weight with `set_weight`.

- Graph-node weight is static asset data. `ActiveAnimation.weight` is the
  per-player multiplier and is the appropriate per-character runtime control.
- A `Blend` normalizes its children's weights. Keep a positive idle/base
  fallback so an all-zero input cannot produce an undefined pose.
- Clamp controller inputs to finite, nonnegative weights. Do not rely on the
  API to sanitize gameplay values.
- Resolve clips once by name from `Gltf::named_animations` into a typed rig
  descriptor. Do not scatter numeric `GltfAssetLabel::Animation(n)` indices
  through gameplay code.
- Build graphs in code initially. `.animgraph.ron` loading/saving is native,
  but is an authoring workflow, not a requirement for the first version.

A graph asset can be shared by characters. Do not mutate its node weights or
masks per character: that changes every user of the asset. Keep topology and
region masks static per rig and put per-character variation in player weights.
If a character genuinely needs a different graph, give it a separate graph
asset/instance.

### 2.2 Body-region graph

For upper-body interactions, use region branches rather than adding ordinary
full-body action clips over locomotion:

```text
root (Blend)
├── lower (Blend; mask = UPPER | FACE)
│   ├── Idle / Walk / Run lower-body nodes
├── upper (Blend; mask = LOWER | FACE)
│   ├── Idle / Walk / Run upper-body nodes
│   └── action (Blend)
│       ├── Talk / Aim / Console / EVA_Reach upper-body nodes
└── face (separate branch; mask = LOWER | UPPER)
    ├── Blink / Mouth_Talk or other face nodes
```

The same clip handle may be used by multiple nodes, but each region needs its
own node because a node's mask applies to that node and all descendants.
The lower and upper branches own disjoint targets, so the root's normalization
does not make them compete. Within `upper`, an action weight ramping from 0 to
1 crossfades the current locomotion pose to that action while lower-body
locomotion continues independently. Only one upper-body action should own the
region at a time.

For a full-body one-shot, add a separate full-body branch and have the custom
fader scale the base branches down as the one-shot fades in. Restore them on
completion or cancellation. This is a weighted `Blend` crossfade, not an
additive overlay.

### 2.3 Additive nodes have different semantics

`AnimationNodeType::Add` does not normalize child weights. For transforms it
arithmetically adds sampled translation/scale and applies rotations
additively; it does **not** mean “replace this body region with this normal
clip.” Ordinary glTF clips are generally absolute local TRS/weights tracks.
Therefore:

- Use `Blend` region branches for Talk, Aim, Console, and similar absolute
  clips.
- Use `Add` only for deliberately authored additive clips or verified
  procedural delta curves. Spike the resulting pose before relying on it.
- Do not put two full-weight absolute locomotion clips in an `Add` node and
  expect superposition.

---

## 3. Crossfades and the custom state machine

### 3.1 Native transitions: when to use them

`AnimationTransitions::play(&mut player, node, duration)` starts a new graph
node and fades the previous main node's `ActiveAnimation` weight down. It is
appropriate for a simple sequence of exclusive full-body clips when **all**
playback starts go through `AnimationTransitions`.

Its documentation explicitly warns that direct `AnimationPlayer` manipulation
can confuse it. Consequently, do not attach it to a player whose Idle/Walk/Run
or face nodes are also being assigned weights every frame. For that design,
use a custom `RigAnimationController` with explicit fade envelopes instead.

### 3.2 Controller design

The controller consumes movement intent, measured speed, ground contact,
interaction requests, and mode (surface/EVA). It produces graph weights and
one-shot commands. Keep gameplay state out of Bevy's animation plugin.

- **Locomotion:** map speed continuously to Idle/Walk/Run weights; use
  hysteresis for discrete mode changes so thresholds do not chatter.
- **One-shot entry:** start/replay the selected node once, set
  `RepeatAnimation::Count(1)` or `Never`, and ramp its weight over roughly
  150–250 ms while reducing the outgoing weight. Do not restart it every
  frame.
- **Completion:** observe native `ActiveAnimation::is_finished()` /
  `just_completed()` and crossfade back to locomotion. Stop nodes after their
  outgoing weight reaches zero.
- **Interruption:** a new interaction or movement state cancels the current
  fade and starts a new one; define priority explicitly.
- **Time:** animation advances on render time. Use a separate character-time
  policy at high warp (pause or cap speed) rather than making a crew member
  run at warp speed. Deterministic movement inputs remain authoritative;
  animation is presentation-only.

---

## 4. Bone masks and rig ownership

`AnimationGraph::add_target_to_mask_group` assigns an `AnimationTargetId` to a
mask group. A node mask is a `u64` bitfield with at most 64 groups. A set bit
means “do not animate this group on this node or its descendants”; a target in
multiple groups is excluded if any owning group is masked. Targets not present
in the graph's mask-group map are not excluded by these masks.

Implementation rules:

1. Build mask groups from the animated node name paths using
   `AnimationTargetId::from_names`, following the glTF loader's target-ID
   contract. Store the paths in a per-rig descriptor, not as global bone-name
   assumptions.
2. Assign every target whose ownership matters to a region (for example
   `LOWER`, `UPPER`, `FACE`, and optionally `ROOT`/prop targets). Validate
   coverage: an ungrouped target can still be written by a full-body clip.
3. Keep masks static where possible. If a mask must change at runtime, mutating
   `Assets<AnimationGraph>` mutates the shared asset; use a per-character graph
   instance or a separate presentation system instead.
4. Test that legs remain locomotion-owned during an upper-body action and that
   face morph targets are not accidentally animated by body clips.

Bone-name changes in a re-export can silently break both animation targeting
and masks. The spike must record actual joint and morph names for each rig.

---

## 5. Morph targets and lip sync

### 5.1 Native face animation

glTF morph targets become mesh morph weights, and glTF weights animation uses
Bevy's morph `WeightsCurve` to write `MorphWeights`. `Mesh::morph_target_names()`
can be used to inspect names. Fixed Blink and Mouth_Talk clips can therefore
be graph nodes in a separate face branch. Use normal `Blend` semantics for
absolute morph tracks; additive morph weights are not automatically clamped
and are not the default lip-sync solution.

### 5.2 Custom viseme-driven lip sync

Bevy does not provide speech analysis or a viseme state machine. The custom
pipeline is:

```text
voice input → viseme estimator → per-rig viseme/morph-index map
            → attack/release smoothing → MorphWeights write
```

- Resolve viseme names to morph-target indices from the actual mesh; civilian
  rigs must not be assumed to share the Spacesuit's morph names.
- Reserve viseme-owned morph indices. Keep Blink and other face channels under
  a single explicit owner, or define a documented conflict rule (for example,
  a disjoint blink target set). Do not let two systems overwrite the same
  index unpredictably.
- Run the final driver after `AnimationSystems` and before render extraction.
  Read the current `MorphWeights`, replace only reserved viseme entries, clamp
  them to `[0, 1]`, and preserve all other entries. If Mouth_Talk is also
  playing on those entries, choose one owner rather than stacking both.
- Smooth viseme transitions to avoid robotic mouth popping. Audio analysis is
  presentation-side and must not affect physics or deterministic simulation.

---

## 6. Terrain and vehicle adjustment hooks

Bevy supplies no IK, slope alignment, root-motion controller, or moving-floor
character adjustment. Add a presentation adapter with an explicit ground
sample from the authoritative movement/grounding layer:

```text
GroundSample {
    grounded: bool,
    height / clearance,
    normal,
    surface_frame,
    surface_velocity,
    surface_angular_velocity,
}
```

Evaluate terrain and vehicle geometry in the existing f64 body-local or
barycentric frame. Convert the sample to the character's render-local f32
frame once through the existing `FrameOrigin`/frame-stack path. Do not sample
terrain from a large-scale f32 `GlobalTransform`, and do not write `Body`,
external acceleration, contacts, or barycentric positions from animation code.

Order the main pose hook as:

```rust
// Sketch only; this is a specification, not engine code.
PostUpdate:
    AnimationSystems
        → adjust_character_pose
        → TransformSystems::Propagate
```

For morph-only writes, the equivalent requirement is after `AnimationSystems`
and before render extraction. For foot IK, compose the animated local joint
chain explicitly (or otherwise evaluate the chain in the same local frame);
do not rely on stale `GlobalTransform`s from the previous propagation.

### 6.1 Slope and terrain alignment

When grounded, smoothly rotate the character root so its up vector follows the
sampled normal, preserving and parallel-transporting heading rather than
snapping. Reduce locomotion weight or select a more suitable clip on slopes
outside the authored range. Skip alignment and IK when airborne or when no
valid ground sample exists.

Phase-two foot IK is a custom analytic two-bone solve on thigh/shin/foot
chains. Run it only during stance, clamp targets to reachable positions, and
leave the foot orientation under an explicit clip/ground policy. A flat-plane
screenshot is not sufficient validation for terrain IK.

### 6.2 Moving vehicles and decks

A vehicle deck is a moving surface, not a new physics mode for the animator.
Its ground sample must include the deck frame and point velocity
`v + ω × r` (computed in f64 where required). Align the character to the deck
frame and drive locomotion relative to that frame, applying the vehicle
transform exactly once. This prevents skating on rotating station floors
without baking vehicle motion into bone clips.

Root motion is separately custom: first inspect the hips channels. If they
contain displacement, extract it only as a velocity suggestion/cap for the
movement controller and remove the visual double-move; if clips are in-place,
use externally driven movement and clip-speed/stride matching. Animation never
becomes the physics authority. Vehicle wheels, doors, and similar parts can
use ordinary native `AnimationPlayer` clips, with procedural rotation only as
a custom fallback.

Interaction hooks use the same ownership rules: native clip events can trigger
footstep/console effects, ECS parenting can attach a prop to a hand joint, and
upper-body graph branches provide the pose. Gameplay completion should be
driven by events or duration, not by a visually “arrived” hand.

---

## 7. Crate and precision boundaries

- `stellar-engine`: rig descriptor/graph construction, presentation components,
  and reusable pose-hook plumbing.
- Demo/game crate: character state machine, interaction priority, audio/viseme
  input, and terrain/vehicle controller adapter.
- `stellar-physics`: unchanged and Bevy-free; animation never writes it.
- Keep the frozen f64 barycentric and `FrameOrigin` contracts intact. Bones are
  local f32 presentation data; origin rebasing must not move the rig.
- Save animation state (mode, active one-shot and elapsed time, action/face
  ownership), not bone transforms. A first version may respawn characters in
  Idle if snapshot support is explicitly deferred.

---

## 8. v0.4+ sequence

| Stage | Deliverable | Gate / dependency |
|---|---|---|
| **v0.3 prerequisite** | Surface/grounding, frame stack, ground-normal and moving-surface queries | No rigged character yet; capsule actor is sufficient |
| **v0.4.1 spike** | Load a licensed/local rigged GLB, or Bevy Fox in CI; verify `AnimationPlayer`, clip names, joint paths, morph names, scale, and hips/root-motion channels | Written asset terms for BachNewton people; record a verification note |
| **v0.4.2 core blending** | Per-rig graph, Idle/Walk/Run weights, custom state machine and fades, basic slope alignment | Spike gate; headless graph/state tests plus a walking screenshot |
| **v0.4.3 interactions and masks** | Static lower/upper/face regions, upper-body action blends, one-shot completion, clip events and prop parenting | v0.4.2; verify no bone-region fights |
| **v0.4.4 face/lip sync** | Native Blink/morph clips plus custom viseme mapping and smoothed `MorphWeights` driver | Requires voice input and verified per-rig morph names; otherwise defer |
| **v0.5 terrain/vehicle pass** | Stance foot IK, procedural look-at, EVA graph mode, rotating-deck/vehicle ground samples | Real terrain and EVA/vehicle frame support, not just a flat plane |
| **Later** | Truly additive clips, authored graph editing, crowd LOD, additional rigs | Measured need and asset verification |

Each stage needs headless tests for graph construction, clip/name resolution,
mask coverage, weight/fade behavior, and morph bounds, plus screenshot
verification for visible posing. Do not tick the rigged-model, blending,
terrain-adjustment, or lip-sync requirements until their respective evidence
exists.

---

## 9. Sources

- Bevy 0.20.1 `bevy_animation/src/{graph.rs,transition.rs,lib.rs,morph.rs,
  animatable.rs}`: graph weights/normalization, exclusion masks, additive
  semantics, transitions, completion state, morph curves, and system ordering.
- Bevy 0.20.1 examples `animation/{animation_graph.rs,animation_masks.rs,
  animated_mesh_control.rs,morph_targets.rs,animated_mesh_events.rs}`.
- Bevy 0.20.1 `bevy_gltf` loader and `bevy_pbr` skinning sources for native
  skin/clip/morph loading and GPU skinning.
- Stellar `docs/research/animation.md`, `docs/research/eva.md`,
  `docs/PLAN-v0.2.md`, and `requirements.md`.
