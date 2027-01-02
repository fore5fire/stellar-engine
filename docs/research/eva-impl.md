# EVA implementation plan

**Status:** Implementation plan only; no engine changes.  
**Sources:** `docs/adr/0011-eva-nested-frames.md` and `docs/research/eva.md`, cross-checked against the current physics, attachment, and render modules.

## 1. Contract reconciliation

ADR-0011 is the design contract wherever the earlier research brief differs. In particular:

- Use `Kind::Agent`, a test-particle suit excluded from the n-body step, and a dedicated micro-substep solver. Do **not** use `Kind::Suit`, put the suit through Yoshida-4 at the macro `1 s` substep, or globally reduce the world to `1/120 s`.
- Use the closed `System → Body(body) → Surface(body, anchor)` frame vocabulary. Do not build an arbitrary parent graph or serialise derived frame poses.
- Keep suit, contact, gravity, tether, capture, and walking state in barycentric f64. Do not integrate in a surface frame or store authoritative camera motion in a render-local transform.
- Render interpolation occurs between barycentric f64 physics endpoints, then converts through one active frame. Do not lerp local transforms across frame changes or maintain a frame-local camera that is incrementally counter-rotated.
- Walking uses the ADR grounded acceleration servo and slope limit, not instantaneous tangent-velocity assignment. Free-flight thrust and velocity remain uncapped.
- The existing attitude side table and docking capture/attachment machinery are reusable foundations; the older brief's suggestion to add attitude fields to `Body` is not.

## 2. Module layout

| Path | Planned responsibility |
|---|---|
| `crates/stellar-physics/src/body.rs` | Add `Kind::Agent`; leave the `Body` fields and serde shape unchanged. |
| `crates/stellar-physics/src/world.rs` | Add defaulted `suits` and `tethers` `BTreeMap` side tables; skip agents in n-body integration; orchestrate macro and suit stepping; prune EVA state on remove/merge. |
| `crates/stellar-physics/src/suit.rs` | `SuitConfig`, `SuitState`, `GroundState`, flags, analog thrust, gravity sampling, fixed micro-steps, grounded walking, jump, and suit integration order. |
| `crates/stellar-physics/src/tether.rs` | `Tether`, `TetherAnchor`, one-sided constraint, moving-anchor state, terrain interaction, and cleanup. |
| `crates/stellar-physics/src/surface.rs` | Pure `SurfaceProbe`, `SurfaceHit`, and the analytic-sphere backend; later mesh backends plug in here. |
| `crates/stellar-physics/src/force.rs` | Expose/reuse the existing gravity calculation for a test particle; do not create a second gravity formula or change Yoshida-4. |
| `crates/stellar-physics/src/attachment.rs` | Make port/attachment math consume shared body attitude; reuse capture, residual pose, pinning, dwell, and undock for boarding. |
| `crates/stellar-physics/src/contact.rs` | Add agent collision-filter rules while preserving existing sphere TOI and ship/body contact paths. |
| `crates/stellar-engine/src/render/frames.rs` | Replace the current skeleton deviations with the exact ADR frame IDs, anchors, fallible resolution, attitude composition, and ENU surface basis. |
| `crates/stellar-engine/src/render/active_frame.rs` | New `ActiveFrame`, focus selection, hysteresis, surface rebasing, and atomic render-frame updates. |
| `crates/stellar-engine/src/render/first_person.rs` | New presentation-only eye/camera pose and tether-rope conversion through `ActiveFrame`. |
| `crates/stellar-engine/src/render/{body_render,starfield,lighting}.rs` | Migrate world visuals from direct `FrameOrigin` use to `ActiveFrame`; keep `frame_origin.rs` API unchanged. |
| `crates/stellar-demo/src/eva.rs` | New suit intent/input adapter, EVA spawn/exit, airlock targeting, boarding driver, HUD state, and demo scenario. |
| `crates/stellar-physics/tests/eva.rs`, `crates/stellar-engine/tests/eva_frames.rs` | Headless physics and `MinimalPlugins` acceptance tests; extend existing replay tests for EVA snapshots. |

## 3. Implementation sequence

### Wave A — attitude-aware frame stack foundation

1. Reuse `PhysicsWorld.attitudes`; update port state, attachment projection, and future tether anchors to use the same body orientation and angular velocity rather than independent spin state.
2. Implement ADR-exact `FrameId`, `SurfaceAnchor { normal, heading }`, `FramePose`, `frame_pose(...) -> Option<FramePose>`, and f64 local/barycentric conversions. Unknown bodies return `None`, never a silent System fallback.
3. Compose body pose from position and attitude. Compose surface pose from the body pose, `normal * surface_radius(...)`, and a deterministic orthonormal ENU basis with finite pole/degenerate-heading fallbacks. Share `surface_radius` with the sphere probe so both use `Body.radius`.
4. Add `ActiveFrame` conversions that subtract and rotate in f64 and cast to f32 once. Preserve every existing `FrameOrigin` method and value as the translation-only compatibility projection.
5. Add focus-based System/Body/Surface selection with enter/exit hysteresis and tangential surface-anchor rebasing. In one ordered render step, resolve the focus and new pose, switch frame state, then recompute camera and every visible transform. Never feed `ActiveFrame` back into physics or interpolate across different frames.
6. Migrate body transforms, star lights, starfield, camera, and HUD to the frame-aware path; verify the v0.2 scenes remain visually unchanged.

**Exit gate:** all frame acceptance tests and existing `FrameOrigin` tests pass; ship-only gameplay is unchanged.

### Wave B — suit actor, free flight, tether, and persistence

1. Spawn a normal monotonically identified `Kind::Agent` body (default about 100 kg and 0.4 m radius) and its `SuitState`. EVA exit initialises position from the ship exit offset and velocity from ship velocity plus a small separation velocity; spawning does not use capture or dwell.
2. Add defaulted world side tables for suit state and tethers. Exclude agents from force accumulation and Yoshida integration exactly like other non-free bodies, leaving celestial trajectories bitwise unchanged. Add agent-vs-body/ship contacts and disable agent-vs-agent for v0.3.
3. After each macro step, call `advance_suits` with a deterministic number of micro-steps no larger than `1/60 s`, shortening only the final step as needed. Hold the celestial field at the macro endpoint for the micro window.
4. Sample gravity through the existing force kernel with its softening and mass exclusions, without suit back-reaction. Rotate analog suit-local thrust through f64 look attitude; apply no drag or free-flight speed cap. Use the documented leapfrog micro-integrator without changing the macro integrator.
5. Implement tethers as one-sided distance constraints. Slack applies no force. A taut tether projects the test-particle suit back to the allowed sphere and removes outward radial relative velocity with configured restitution; the anchor carrier is not pulled. Body-point anchors include body attitude and `ω × r`.
6. Resolve tether projection before terrain support so terrain wins and the suit never finishes inside a surface; record `TetherBlocked` when this occurs. Prune tethers referencing removed bodies and keep rope rendering presentation-only.
7. Serialise suit intent/state, ground state, attitudes, attachments, and tethers with deterministic `BTreeMap` iteration and backward-compatible defaults. Verify replay from mid-flight, mid-tether, and mid-walk states.

**Exit gate:** headless free-flight, gravity, thrust, tether, cleanup, and snapshot tests pass; a demo ship-to-EVA vertical slice works without changing planet trajectories.

### Wave C — sphere walking, first person, and boarding

1. Add the pure `SurfaceProbe` API with closest-point/normal/distance/surface-velocity queries and swept actor queries. The sphere backend delegates sweeping to the frozen `time_of_impact` quadratic; suit walking never calls TOI directly. Keep suit-vs-ship collision on the existing collider path.
2. Ground the suit through probe distance or active contact. While grounded, project out penetration and remove inward velocity relative to the moving surface point. Drive tangent velocity toward the analog walk target with the configured acceleration clamp; disable traction above the slope limit and let gravity slide the suit.
3. Use `v_surface = v_body + ω × r` for rotating spheres. Jump clears grounding and adds the configured upward push-off; free flight then resumes until probe/contact support returns.
4. Derive the first-person eye and orientation from barycentric f64 suit/support state and look attitude. Project look forward onto the tangent plane with deterministic fallbacks. Convert the interpolated barycentric pose through the active Surface frame in the same atomic update as all visuals; head bob and optional orientation smoothing remain presentation-only.
5. Implement boarding through a physics `DockPort` representing the airlock, not the demo's separate station-port math. Drive `evaluate_capture` at fixed simulation steps with human-specific gates (starting targets: distance `0.3 m`, relative speed `0.2 m/s`, dwell `0.5 s`) and explicit lateral/alignment criteria.
6. On acceptance, leave suit position and velocity untouched, store the residual port-local pose, suspend suit micro-stepping and thrust/ground control, and let existing attachment projection carry the pinned suit. Keep tether solving dormant while pinned and re-evaluate it after undock. Undock restores free suit integration with the existing separation-velocity rule. Interior traversal and hatch geometry remain outside v0.3.
7. Add the demo scenario: exit ship, thrust and tether, board a ship/station airlock, undock, land, walk, jump, and save/reload during each state.

**Exit gate:** no capture teleport or render-frame pop; walking stays on the sphere; the complete headless and demo EVA loop passes.

### Wave D — artificial-gravity content and polish

Add suit-local magnetic/plating fields and mag-boot flags without changing the shared gravity kernel. Exercise rotating-surface content, relative-navigation HUD, and the micro-step performance budget; the on-foot demo may cap warp as a UI policy. Mesh terrain, interior/local-room frames, vehicles, NPC suits, and full rotating habitats remain deferred behind their existing seams.

## 4. Acceptance test matrix

### Physics, headless

- `suit_skipped_by_nbody_step`: celestial trajectories are bitwise unchanged and agents advance only through `advance_suits`.
- `suit_freefall_matches_reference` and `suit_feels_all_bodies`: acceleration matches the existing gravity kernel, including softening and mass exclusions.
- `thrust_is_analog_and_unclamped`: impulse equals rotated local thrust times acceleration and micro-dt; no speed cap.
- `suit_falls_on_planet` and `suit_substep_contact_no_tunnel`: swept sphere TOI matches the frozen quadratic, with no penetration or unintended bounce, including high relative speed.
- `walk_on_sphere_follows_curvature`: long walking runs preserve altitude, accumulate great-circle distance, handle poles, and slide above the slope limit.
- `walk_matches_spinning_surface_velocity`: grounded and released velocity agrees with `v_cm + ω × r`.
- `tether_one_sided_and_taut`: slack is force-free; taut length and radial velocity obey the constraint; spinning anchors drag correctly; terrain wins; release is continuous.
- `boarding_capture_no_teleport`: acceptance leaves position/velocity unchanged, stores a bounded residual, requires dwell, resets dwell on gate failure, pins correctly, and undocks without a snap.
- `remove_prunes_eva_state`: body removal/merge cleans suits, tethers, contacts, attitudes, and attachments deterministically.
- `save_with_suit_and_tether_roundtrip`: mid-walk, mid-tether, mid-flight, and boarded snapshots replay 100 macro steps bitwise; pre-EVA snapshots still load.
- `frame_switch_does_not_change_suit_result`: arbitrary active-frame changes leave suit physics bitwise identical.

### Engine, headless `MinimalPlugins`

- `frame_origin_methods_unchanged`: all legacy signatures and values remain green.
- `frame_pose_system_body_surface_chain`: System/Body/Surface composition matches an independent f64 reference at barycentric scale around `1e9 m`.
- `surface_frame_is_metre_precise`: eye/prop round trips meet the f32 local precision bound.
- `frame_transition_is_continuous`: hysteresis prevents flip-flop and frame switches cause no barycentric camera jump.
- `frame_switch_is_atomic`: camera and all world visuals use the same new pose in the switch update.
- `pole_anchor_is_finite`: pole and degenerate headings produce finite orthonormal bases.
- `load_recomputes_render_frame`: loading restores physics exactly and deterministically reconstructs presentation state.
- `render_screen_matches_reference`: v0.2 verification scenes A/B/C retain screenshot parity within f32 rounding.

### Demo/integration

Verify ship velocity inheritance on exit, analog free flight, tether safety, capture/undock, landing/walking/jump, and save/replay continuity. Exercise frame rebasing while walking and measure the micro-step cost against the ADR-0008 budget or emit the required warning.
