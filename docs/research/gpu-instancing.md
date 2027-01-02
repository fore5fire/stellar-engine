# GPU instancing research — Bevy 0.20.1

Status: research/design only; no engine code. Scope is decorative debris and
the starfield on the AMD Radeon 740M, with the existing LOD and `FrameOrigin`
contracts in `docs/research/lod.md`, `docs/research/textures.md`, and ADR-0008.

## Recommendation

Use **Bevy's automatic entity batching** for the approximately 2,000 decorative
rocks: ordinary visual-only entities sharing one low-detail `Mesh` and a small
fixed set of shared `StandardMaterial` handles. Bevy 0.20.1 has no core
`InstancedMesh` component in the `bevy_pbr`, `bevy_render`, or `bevy_mesh`
sources; do not design against that type. The official 0.20.1 examples describe
automatic instancing with shared mesh/material handles and one draw call for a
compatible set, while the custom-shader example is an advanced-user fallback
[1][2][3].

Keep the existing camera-following, textured UV-sphere starfield unchanged.
It is already one draw, needs no per-star entities, and ADR-0008 explicitly
freezes it as the v0.2 GPU showcase [4][6].

## Options

| Approach | Bevy 0.20.1 behaviour | Decision |
|---|---|---|
| Core `InstancedMesh` | No such component was found in the 0.20.1 source audit [3]. | Do not use; it is not a Bevy API to implement. |
| Automatic batching: entities + shared `Handle<Mesh>` / `Handle<Material>` | Compatible entities are grouped into instanced draws; the official example works with `StandardMaterial` and WebGL2 [1]. Entity/extract CPU cost remains. | **Default for debris.** Preserves the existing PBR, lighting, shadow tags, and WebGL2 path. Use shared rock variants, not per-rock materials/textures [7]. |
| Custom instance buffer / custom batch | One mesh entity can own an instance buffer and a custom render command/draw call using Bevy's low-level render API [2]. | Fallback only after measurement. Requires pipeline/shader/draw work, explicit PBR/shadow integration, and correct culling. A single entity spanning a belt should use `NoFrustumCulling` or a correct combined bounds, as the example does [2]. |
| Per-star entities or instanced star points | Possible with a custom renderer, but unnecessary for the current textured sphere and risks point-size/WebGL2 and appearance regressions. | Reject for v0.2; revisit only behind a measured trigger and a lighting-spec change [4][6]. |

Automatic batches can split when mesh, material, pipeline, or relevant render
flags differ. In particular, budget conservatively around LOD mesh tiers and
shadow-caster flags rather than assuming that every entity with a shared mesh
is always one draw [3][7].

## Draw-call and frame budgets on the 740M

The 740M is a Phoenix/RDNA 3 integrated GPU with 4 CUs (256 shaders) and shared
memory [5]. Its hardware specification does **not** provide a defensible
vendor draw-call throughput limit. Draw count is therefore a diagnostic and
engineering tripwire, not a promise that a particular count meets 60 FPS.

| Item | Starting budget / expectation |
|---|---|
| Decorative debris, automatic | One shared mesh × four shared materials, all `NotShadowCaster`: **≤4 opaque draws** and no debris shadow-pass draws. One material gives one compatible batch. |
| Starfield | **1 sphere draw**; it is tagged `NotShadowCaster` and `NotShadowReceiver`. |
| Whole scene | The LOD research's proposed engineering tripwire is about **60 typical opaque draws**, with **>110** warranting investigation [7]. This is not an AMD hardware limit; body palette × tier × caster splits can increase it. |

The authoritative gates remain frame-time gates: at native 1920×1080 Vulkan,
release build, vsync off, Medium p95 total **≤16.6 ms**, render GPU **≤11.0 ms**,
and render CPU **≤1.5 ms** [4]. Record actual draw calls, instance count, and
phase timings in the bench metadata. Revisit a custom batch only if the
automatic path fails to collapse, debris entity/extract CPU exceeds the
proposed **0.3 ms p95** trigger, or debris grows beyond roughly **10k**; first
consolidate material/tier splits [7].

## Integration with LOD and `FrameOrigin`

```text
f64 PhysicsState / DecorativeRock anchors (read-only)
                  |
                  v
       FrameOrigin::to_local -> f32 Transform or instance buffer
                  |
                  v
          render before extraction

f64 camera position = FrameOrigin.origin + camera-local offset
                  -> existing angular-size LOD / optional debris cull
                  -> presentation components only
```

1. Reuse the deterministic `DecorativeRock` anchors from `lod.rs`. They are
   visual data, not `Body`/`BodyId` values: no `PhysicsWorld` entry, collider,
   gravity, snapshot state, or `PerfStats.n_bodies` contribution [4][6].
2. For automatic batching, spawn visual entities with shared mesh/material
   handles and `NotShadowCaster` on every preset. Keep them separate from
   `BodyVisual` reconciliation. If textures are added later, use the shared
   rock-variant cache from `textures.md`, not a unique material per rock [7].
3. After `FrameOrigin` recentring, and in the same pre-render transform-sync
   path as `sync_body_transforms`, recompute every local translation from the
   f64 anchor with `origin.to_local(anchor.position)`; convert rotation and
   radius to f32 only at the write. Do not incrementally update cached f32
   positions. A custom buffer receives the same local values; rewrite it on
   origin change (or every frame for the simple 2,000-instance path) before
   render extraction [4][6].
4. Existing body LOD remains read-only with respect to physics: it may swap
   `Mesh3d`, `Visibility`, and owned `NotShadowCaster` state, but never changes
   `Body`, `BodyId`, `PhysicsWorld`, collision/gravity radii, masses, or
   snapshots. Optional debris angular culling needs its own presentation state,
   not a fake `BodyId`, and must use f64 camera/anchor distances [4][6].
5. Leave `starfield.rs` camera-local and exempt from body LOD and origin
   conversion. Its existing `follow_camera` and shadow tags are sufficient
   [4][6].

Acceptance should include a headless recenter test (`local == origin.to_local`
for every anchor), bitwise-identical physics with debris/LOD enabled versus
disabled, no debris in physics/body counts, and 740M profiler/bench draw-count
and p95 measurements plus a WebGL2 smoke test [4].

## Sources

1. Bevy 0.20.1 `automatic_instancing` example (shared handles and one draw):
   https://docs.rs/crate/bevy/0.20.1/source/examples/shader/automatic_instancing.rs
2. Bevy 0.20.1 `custom_shader_instancing` example (low-level instance buffer,
   advanced users, `NoFrustumCulling`):
   https://docs.rs/crate/bevy/0.20.1/source/examples/shader_advanced/custom_shader_instancing.rs
3. Bevy 0.20.1 PBR mesh/render flags (`RenderMeshInstanceFlags`, automatic
   batching eligibility); local registry audit of `bevy_pbr-0.20.1`,
   `bevy_render-0.20.1`, and `bevy_mesh-0.20.1` found no `InstancedMesh`:
   https://docs.rs/bevy_pbr/0.20.1/src/bevy_pbr/render/mesh.rs.html
4. `docs/adr/0008-perf-budget-and-lod.md` §§1–4 (740M frame gates,
   presentation-only data flow, debris and starfield contracts).
5. AMD Radeon 740M specifications (Phoenix, RDNA 3, 4 CUs/256 shaders, shared
   memory): https://www.notebookcheck.net/AMD-Radeon-740M-GPU-Benchmarks-and-Specs.716455.0.html
6. `crates/stellar-engine/src/render/{frame_origin.rs,starfield.rs,lod.rs}`
   (f64-to-local conversion, camera-following starfield, decorative anchors).
7. `docs/research/lod.md` §§1, 3, 5–7 and `docs/research/textures.md` §§1, 3
   (automatic-batching decision, shared rock variants, budgets and tests).
