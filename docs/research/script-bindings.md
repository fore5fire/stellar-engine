# Script bindings: v1 Rhai API surface for content designers

**Status:** Research brief / proposed API. No engine code. No Rhai
dependency exists in the workspace yet.
**Scope:** The Rhai binding surface a content designer uses to tune flight
and combat, spawn/despawn bodies, react to contacts, docking and
proximity, drive the HUD, and run quests — without touching Rust.
**Inputs read:** `crates/stellar-physics/src/{body.rs, world.rs,
contact.rs, attachment.rs}`, `crates/stellar-engine/src/render/body_render.rs`,
`crates/stellar-demo/src/{main.rs, intent.rs, system.rs}`,
`docs/adr/0006-contacts-and-attachments.md`,
`docs/adr/0010-ship-modules.md` (Proposed), `docs/research/combat-balance.md`,
`docs/research/quests.md`, `docs/research/docking-nav.md`.

> **Missing prerequisite, stated plainly:** `docs/adr/0013-scripting-hot-reload.md`
> does not exist in the tree at the time of writing (ADRs end at 0012).
> §8 below therefore treats hot reload as a *requirement to ratify in
> ADR 0013*, not as an existing decision. Nothing in this document
> depends on a hot-reload mechanism other than "a reload must not
> invalidate physics state" (§8.1).

## 0. TL;DR

1. **One global namespace, snake_case, no custom types in v1.**
   Bodies are `int` ids (`BodyId.0`); vectors are `[x, y, z]` arrays of
   `float`; events are maps. This keeps scripts readable and avoids a
   Rhai custom-type layer until a second consumer demands it.
2. **Side effects are tiered, and physics mutations are never immediate.**
   Reads are free; tuning values are *staged* and take effect at the next
   substep boundary; body/physics mutations are *deferred* onto a FIFO
   command queue drained before each fixed substep; only HUD, quest
   state, and scene/warp requests act outside the substep loop (§2).
   A script can never mutate `PhysicsWorld` between substeps, so the
   contact solver's `external_accel` snapshot/restore invariant and the
   `AccelCache` mass rule (ADR-0010 §0.3) cannot be broken from a script.
3. **Events are fired by the host after a substep commits, never during
   integration.** Handlers may only read and queue; their mutations land
   at the *next* substep boundary (§2.3, §5).
4. **Combat and quest bindings are prospective.** Combat has no runtime
   (ADR-0010 is Proposed; `docs/research/combat-balance.md` supplies
   numbers only) and quests exist only as a state machine in
   `docs/research/quests.md`. Their signatures below are frozen for
   content authors now; their host state lands with those features.
   Flight/body/contact/dock bindings map onto code that already exists.

## 1. Conventions

| Rhai type | Meaning |
|---|---|
| `int` | `i64`. Body ids, port ids, trigger ids, step counts. `0` is never a valid id (`PhysicsWorld::add` auto-allocates from 1; `next_id` is monotonic and ids are never reused — `world.rs`). |
| `float` | `f64`, SI units, barycentric frame. Physics quantities are f64 in `Body` (`body.rs`); scripts must write floats as `1.0`, not `1`, for numeric parameters. |
| `string` | Kind names, facing names, quest ids, scene paths, HUD text. |
| `bool` | Success / state flags. Mutators return `bool`; a rejected call returns `false`, mutates nothing, and records `last_error()`. |
| `[float, float, float]` | Vector: barycentric position / velocity / acceleration in metres, m/s, m/s². |
| `#{ ... }` map | Event payloads (§5). Read with `ev["a"]`, `ev["point"]`, … |

Kind strings (from `Kind`, `body.rs`): `"star"`, `"planet"`, `"moon"`,
`"dwarf_planet"`, `"asteroid"`, `"comet"`, `"ship"`, `"other"`.
Shield facings (ADR-0010: four): `"fore"`, `"aft"`, `"port"`,
`"starboard"`.

**Error policy.** No binding panics on bad input. Unknown id, non-finite
number, non-positive mass, negative radius, out-of-range facing, or an
invalid quest transition returns the documented sentinel (`false`, `0`,
or `""`) and sets `last_error()` for the next read. Script runtime
errors (indexing a bad array, calling an undefined function) are caught
by the host, logged with script name and line, and the offending
handler is skipped — the substep loop keeps running. A script error
never aborts a substep and never leaves a half-applied command: each
queued command is validated at drain time, and a rejected one is
dropped individually.

**Units/frame.** All positions are barycentric f64, matching `Body`
(`body.rs`). Render `Transform`s and `FrameOrigin` local offsets are
never exposed; `body_render.rs` derives visuals from physics and
"rendering never writes back into the world". Scripts likewise never
see render state.

## 2. Side-effect policy (the fixed-step rule)

### 2.1 Tiers

| Tier | Bindings | When they take effect | Examples |
|---|---|---|---|
| **READ** | All getters (`get_position`, `phaser_damage`, `quest_state`, …) | Immediately, against the last *committed* substep state. Never mutates. | `get_velocity(ship_id())` |
| **STAGED** | Tuning setters: thrust/damping, phaser/shield/torpedo parameters | Written to a staged parameter block; applied by `step_physics` before the next substep's `apply_thrust` / combat resolution. Last write in a frame wins. | `set_thrust_scale(1.25)` |
| **DEFER** | Physics mutations: `set_position`, `set_velocity`, `set_mass`, `set_radius`, `set_external_accel`, `spawn_body`, `despawn_body`, `apply_impulse`, `set_ship_thrust`, `fire_phaser`, `launch_torpedo`, `try_dock`, `undock` | Appended to a FIFO queue; drained in order at the start of the next substep, before `advance_with_contacts`. Handlers called during event dispatch only affect the *following* substep. | `set_velocity(id, [0.0, 0.0, 0.0])` |
| **IMMEDIATE** | HUD (`message`, `set_objective`), quest transitions, `set_warp`/`warp_step` (via the same edge path as keys), `set_paused`, `load_scene` (request only) | Now, but through the same validated edge/resource path as the equivalent input. `load_scene` only *requests* a swap; the swap happens at a frame boundary (§4.3). | `message("Contact!", 5.0)` |

The rule in one sentence: **a binding that writes `PhysicsWorld` state
runs only inside the fixed-step schedule, on a substep boundary, in
queue order — never from `Update`, never re-entrantly from an event
handler, never mid-integration.**

### 2.2 Why

- `advance_with_contacts` snapshots `external_accel` at substep start
  and restores it across trial integrations, zeroing it once at the
  end (`contact.rs`). A script writing `external_accel` mid-substep
  would silently lose or double-count impulse; `set_external_accel`
  is therefore DEFER and is zeroed by the integrator like any thrust.
- `PhysicsWorld::add`/`remove`/`merge` clear the acceleration cache
  and prune contact/attachment state (`world.rs`); a script mutating
  `bodies` directly would bypass all of that. DEFER commands are
  applied *through* those methods, never by direct vector edits.
- Mass edits invalidate cached accelerations (ADR-0010 §0.3, §3).
  `set_mass` is DEFER and the drain clears the cache after applying
  it; scripts never see the cache.
- Determinism (ADR-0007): queue order is fixed, dispatch order is
  `ContactEvent` order (chronological, canonical `BodyId` tie-break,
  `contact.rs`), and no handler can observe a partially-integrated
  state. Replaying the same scripts yields the same world.

### 2.3 Schedule

```
reset_intent -> (keyboard, mouse, script_tick) -> apply_intent
             -> step_physics (per substep):
                    1. drain DEFER queue (FIFO) into PhysicsWorld
                    2. apply STAGED params; apply_ship_thrust(intent)
                    3. advance_with_contacts(SUBSTEP = 1.0 s)
                    4. dispatch events (on_contact, on_dock,
                       on_enter_radius) — handlers read + queue only
             -> Update: reconcile_body_visuals, sync_body_transforms,
                        update_hud, ...
```

`script_tick` runs once per rendered frame, before the substep loop,
exactly like the other intent producers in `main.rs`/`intent.rs`.
`on_tick` handlers run there. `load_scene` requests are honoured
between frames, after `Update`, before the next `script_tick`.

### 2.4 Deferred ids

`spawn_body` pre-allocates the id at queue time (host increments the
same monotonic counter `PhysicsWorld::add` uses) and returns it
immediately; the body materialises at the next substep drain. The id
is guaranteed unique and never reused. A `despawn_body` of a
not-yet-materialised id cancels the pending spawn. Reads of a
pending id return the sentinel (body not yet in the world), which is
documented behaviour, not an error.

## 3. Binding surface

### 3.1 Flight model

Defaults are the live demo constants: `THRUST = 3000.0 m/s²`,
`BOOST = 4.0` (`intent.rs`); no drag and no speed cap today, so
damping defaults to `0.0` and preserves current behaviour.

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `base_thrust() -> float` | Current base acceleration, m/s². | READ | Default `3000.0`. |
| `set_base_thrust(a: float) -> bool` | `false` if non-finite or `<= 0.0`. | STAGED | Replaces the `THRUST` constant for the ship. |
| `thrust_scale() -> float` | Multiplier on `base_thrust`. | READ | Default `1.0`. |
| `set_thrust_scale(f: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | Content knob for "sluggish hauler / hot-rod fighter" without touching `base_thrust`. |
| `boost_multiplier() -> float` | Multiplier while boosting. | READ | Default `4.0`. |
| `set_boost_multiplier(f: float) -> bool` | `false` if non-finite or `< 1.0`. | STAGED | Applied only while the ship is boosting (`ShipIntent.boost`). |
| `damping() -> float` | Linear damping coefficient, 1/s. | READ | Default `0.0` (no drag, as in `main.rs`). |
| `set_damping(k: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | Applied in the substep as `v *= exp(-k * dt)` after contact resolution. A new host mechanism — there is no drag in the integrator today. |
| `set_ship_thrust(v: [float;3], boost: bool) -> bool` | `false` if `v` is not a finite 3-vector. | DEFER | Ship-local desired thrust, clamped to unit length like `ShipIntent::merge`. Replaces the input producers' intent for that frame only; next frame's input reasserts. |
| `ship_id() -> int` | Id of the `Kind::Ship` body, `0` if none. | READ | The demo has exactly one ship; scripts should not assume more. |

`set_ship_thrust` is the scripted-autopilot seam: it writes the same
`ShipIntent` the keyboard/mouse producers write, so attitude, warp
edges, and the per-substep `apply_thrust` path are unchanged.

### 3.2 Combat (prospective — ADR-0010 is Proposed, no runtime exists)

All parameters are STAGED and apply before the next substep, matching
ADR-0010's "hitscan at substep boundary" (phasers) and "torpedoes are
ordinary thrusting `Body`s" (torpedoes). Defaults are ADR-0010 §7 /
`docs/research/combat-balance.md` corvette values.

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `phaser_damage() -> float` | Damage per shot (pre-falloff). | READ | Default `25.0`. |
| `set_phaser_damage(d: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | Falloff is applied before shields (§1.1 of combat-balance). |
| `phaser_range() -> float` | Hard range cutoff, m. | READ | Default `1.0e7`. |
| `set_phaser_range(r: float) -> bool` | `false` if non-finite or `<= 0.0`. | STAGED | Beyond range a shot is a no-op, not a miss. |
| `phaser_cooldown() -> float` | Seconds between shots per bank. | READ | Default `0.2`. |
| `set_phaser_cooldown(s: float) -> bool` | `false` if non-finite or `<= 0.0`. | STAGED | |
| `set_phaser_falloff(f: float) -> bool` | `false` unless `0.0 <= f <= 1.0`. | STAGED | Damage fraction at `phaser_range` (linear between knee `2.0e5` m and range; default `0.35`). |
| `fire_phaser(target: int) -> bool` | `false` if target missing / out of range / on cooldown. | DEFER | Resolved as a swept ray at the next substep boundary (ADR-0010 §2.2). No body is spawned; beam travel time is renderer-only. |
| `shield_capacity() -> float` | HP per facing. | READ | Default `1000.0`. |
| `set_shield_capacity(hp: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | Full absorption, overflow to hull (ADR-0010). |
| `shield_recharge() -> float` | HP/s per facing. | READ | Default `50.0`. |
| `set_shield_recharge(rate: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | |
| `shield_recharge_delay() -> float` | Quiet seconds before recharge resumes. | READ | Default `3.0`. |
| `set_shield_recharge_delay(s: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | |
| `shield(facing: string) -> float` | Current HP for `"fore"`, `"aft"`, `"port"`, `"starboard"`; `-1.0` for a bad facing. | READ | |
| `set_shield(facing: string, hp: float) -> bool` | `false` on bad facing or `hp` outside `[0, shield_capacity()]`. | DEFER | Scenario setup / scripted damage, not a weapon path. |
| `torpedo_speed() -> float` | Burn-cutoff (max) speed, m/s. | READ | Default `4500.0`. |
| `set_torpedo_speed(v: float) -> bool` | `false` if non-finite or `<= 0.0`. | STAGED | "Torpedo speed" as a designer sees it: the cutoff the burn drives toward (combat-balance §2). |
| `set_torpedo_burn_accel(a: float) -> bool` | `false` if non-finite or `<= 0.0`. | STAGED | Default `2500.0 m/s²`. |
| `set_torpedo_launch_speed(v: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | Default `1500.0 m/s` separation velocity along the launcher axis. |
| `set_torpedo_damage(d: float) -> bool` | `false` if non-finite or `< 0.0`. | STAGED | Default `900.0` (corvette, combat-balance §2). |
| `set_torpedo_lifetime(s: float) -> bool` | `false` if non-finite or `<= 0.0`. | STAGED | Default `60.0` s (ADR-0010 §7). |
| `launch_torpedo(target: int) -> bool` | `false` if target missing, no tube free, or arm delay active. | DEFER | Spawns a real `Body` (mass `1500` kg, radius `1.0` m) driven by per-substep guidance; detonates via the contact solver. Find the torpedo with `find_body` / `body_kind` after the drain. |
| `torpedo_count() -> int` | Torpedoes currently in flight. | READ | |

### 3.3 Bodies

Backed by `Body` (`body.rs`) and `PhysicsWorld::{add, remove, get,
get_mut, merge}` (`world.rs`). Rendering follows automatically:
`reconcile_body_visuals` spawns/despawns a visual per body and
`sync_body_transforms` writes transforms from f64 positions
(`body_render.rs`) — scripts never touch visuals.

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `find_body(name: string) -> int` | First id with that name, `0` if none. | READ | Names are not unique in the kernel; first match in insertion order. Prefer ids once known. |
| `body_exists(id: int) -> bool` | | READ | |
| `body_name(id: int) -> string` | `""` if missing. | READ | |
| `body_kind(id: int) -> string` | Kind string (§1); `""` if missing. | READ | |
| `body_ids() -> [int]` | Ids in insertion order. | READ | |
| `get_position(id: int) -> [float;3]` | Barycentric position, m; `[0.0, 0.0, 0.0]` if missing. | READ | |
| `set_position(id: int, p: [float;3]) -> bool` | `false` if missing or non-finite. | DEFER | Teleports at the substep boundary. Use for scenario placement / respawn, not steering — see `set_ship_thrust`. |
| `get_velocity(id: int) -> [float;3]` | m/s; zero vector if missing. | READ | |
| `set_velocity(id: int, v: [float;3]) -> bool` | `false` if missing or non-finite. | DEFER | |
| `get_mass(id: int) -> float` | kg; `-1.0` if missing. | READ | |
| `set_mass(id: int, m: float) -> bool` | `false` if missing, non-finite, or `<= 0.0`. | DEFER | Drain clears the accel cache (ADR-0010 §0.3). |
| `get_radius(id: int) -> float` | Collision radius, m; `-1.0` if missing. | READ | Radius `<= 0` or non-finite means "no collider" (`collider_of`, `contact.rs`). |
| `set_radius(id: int, r: float) -> bool` | `false` if missing or non-finite. | DEFER | Negative radius is accepted and means decorative; host clears the accel cache. |
| `get_external_accel(id: int) -> [float;3]` | m/s² set for the current substep. | READ | Zeroed by the integrator at substep end. |
| `set_external_accel(id: int, a: [float;3]) -> bool` | `false` if missing or non-finite. | DEFER | Applied for exactly one substep (same semantics as ship thrust). |
| `apply_impulse(id: int, dv: [float;3]) -> bool` | `false` if missing or non-finite. | DEFER | Adds `dv` (m/s) to velocity at the substep boundary. Prefer this over read-modify-write `set_velocity` in handlers. |
| `distance_between(a: int, b: int) -> float` | Centre distance, m; `-1.0` if either missing. | READ | |
| `speed(id: int) -> float` | `\|v\|`, m/s; `-1.0` if missing. | READ | |
| `relative_speed(a: int, b: int) -> float` | `\|v_a - v_b\|`; `-1.0` if either missing. | READ | |
| `spawn_body(name: string, kind: string, mass: float, radius: float, pos: [float;3], vel: [float;3]) -> int` | Pre-allocated id (see §2.4); `0` on invalid kind or non-finite / non-positive mass. | DEFER | Materialises at the next substep drain via `PhysicsWorld::add`; visual appears via `reconcile_body_visuals`. |
| `despawn_body(id: int) -> bool` | `false` if already gone. | DEFER | Applied via `PhysicsWorld::remove`: releases attachments, prunes contact records. Cancels a pending spawn of the same id. |
| `merge_bodies(a: int, b: int) -> bool` | `false` if either missing or `a == b`. | DEFER | Heavier survivor (tie: lower id), momentum-conserving — `PhysicsWorld::merge`. For scripted coalescence; ordinary asteroid collisions already merge in the solver. |

### 3.4 Scenes and time

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `current_scene() -> string` | Active scene path. | READ | |
| `load_scene(path: string) -> bool` | `false` if the path is not a known scene. | IMMEDIATE (request) | Honoured at a frame boundary: world rebuilt, all body ids invalidated, DEFER queue and handlers re-registered from the new script, `on_load` fired. Quest state survives (§3.6). |
| `warp() -> float` | Current time warp. | READ | Default `1.0`. |
| `set_warp(f: float) -> bool` | `false` if non-finite or `<= 0.0`. | IMMEDIATE | Same validation as `WarpIntent::Set` (`resolve_warp`, `intent.rs`). Applies to the accumulator in `step_physics` next frame. |
| `warp_step(dir: int) -> bool` | `false` unless `dir` is `+1` or `-1`. | IMMEDIATE | Walks `WARP_LADDER = [1, 10, 100, 1000]` like DPad, clamping at the ends. |
| `is_paused() -> bool` | | READ | |
| `set_paused(p: bool) -> bool` | Always `true`. | IMMEDIATE | Same resource as the `P` key. |
| `sim_time() -> float` | `PhysicsWorld::sim_time_s`, s. | READ | Advances by `SUBSTEP` per substep, warp included. |
| `step_count() -> int` | `PhysicsWorld::step_count`. | READ | |
| `body_count() -> int` | | READ | |

### 3.5 Interactions: docking and proximity

Docking host primitives are `evaluate_capture` / `undock` and
`AttachmentState` (`attachment.rs`, ADR-0006 §2). Capture is a pure
gate evaluation — distance, lateral offset, relative speed,
alignment, dwell — and never teleports the child. Scripts request
attempts; the host evaluates them in the fixed step.

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `try_dock(child: int, carrier: int, port: int) -> bool` | `false` if ids/port unknown or gates fail at evaluation. | DEFER | Evaluated once at the next substep boundary against current port state. On success the child is pinned and `on_dock` fires. No teleport: residual pose is stored (ADR-0006 §2.3). |
| `undock(child: int) -> bool` | `false` if not docked. | DEFER | Restores free integration with separation velocity (`undock`, `attachment.rs`). |
| `is_docked(id: int) -> bool` | | READ | |
| `docked_parent(id: int) -> int` | Carrier id, `0` if free. | READ | |
| `ports_for(carrier: int) -> [int]` | Port ids registered for the carrier. | READ | |

Proximity triggers (host feature; no radius-query exists in the
kernel today — the closest analogue is the per-frame nearest-body
scan in `update_hud` / `update_predicted_orbit`):

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `on_enter_radius(center: int, radius: float, body: int, fn) -> int` | Trigger handle; `0` on invalid args. | Registration | Edge-triggered: fires once when `body` crosses from outside to inside. `body = 0` means the ship. Re-arms only after an exit. Evaluated after each substep. |
| `on_exit_radius(center: int, radius: float, body: int, fn) -> int` | Trigger handle; `0` on invalid args. | Registration | Mirror of the above, on exit. |
| `cancel_trigger(handle: int) -> bool` | `false` if unknown. | IMMEDIATE | |

### 3.6 HUD

Backed by `ShipControl::{message, message_time}` and `update_hud`
(`main.rs`): transient messages expire on real time, even while
paused. HUD bindings are the only presentation writes scripts may
make; they never touch `Transform` or camera state.

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `message(text: string, duration: float) -> bool` | `false` if `duration <= 0.0` or non-finite. | IMMEDIATE | Transient line appended under the HUD body; `duration` in real seconds. Default in callers: `5.0`, matching contact/respawn notices. |
| `set_objective(text: string) -> bool` | Always `true` (empty string clears). | IMMEDIATE | Persistent objective line, shown until replaced. Distinct from `message`: survives message expiry and pause. |
| `clear_objective() -> bool` | Always `true`. | IMMEDIATE | |
| `objective() -> string` | Current objective text. | READ | |
| `set_hud_visible(v: bool) -> bool` | Always `true`. | IMMEDIATE | Same flag as the `H` key. |

### 3.7 Quests (prospective — state machine from `docs/research/quests.md` §3)

Quest *definitions* (stages, objectives, prereqs) are data files, not
script; scripts only drive transitions. The spine is
`unavailable -> offered -> active -> complete | failed`
(quests.md §3.2); `decline` stays in `offered`.

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `quest_offer(id: string) -> bool` | `false` unless `unavailable`. | IMMEDIATE | Records the offer; does not start it. |
| `start_quest(id: string) -> bool` | `false` unless `offered`. | IMMEDIATE | `offered -> active`. |
| `complete_quest(id: string) -> bool` | `false` unless `active`. | IMMEDIATE | `active -> complete`. Host may additionally require all stage objectives satisfied (quests.md §3.2) — the binding reports `false` rather than forcing. |
| `fail_quest(id: string) -> bool` | `false` unless `active`. | IMMEDIATE | `active -> failed`. |
| `quest_state(id: string) -> string` | `"unavailable"`, `"offered"`, `"active"`, `"complete"`, `"failed"`, or `""` for an unknown id. | READ | |
| `is_quest_active(id: string) -> bool` | | READ | |
| `active_quests() -> [string]` | Ids in `active` state. | READ | |

### 3.8 Lifecycle and introspection

| Signature | Returns | Tier | Notes |
|---|---|---|---|
| `on_load(fn)` | `()` | Registration | Fires once per scene load, after the world is built and before the first substep. Single handler; re-registration replaces it. |
| `on_tick(fn)` | `()` | Registration | Fires once per rendered frame from `script_tick`, before the substep loop. Handler receives `sim_time: float`. Single handler. |
| `last_error() -> string` | Most recent rejection reason; `""` if none. | READ | Cleared by the next successful binding call. Debugging aid, not a control flow channel. |

## 4. Events

Handlers are Rhai closures. `on_contact` and `on_dock` take exactly
one handler each (last registration wins); `on_enter_radius` /
`on_exit_radius` take many, keyed by handle. All handlers run
**after** a substep commits, in event order, and may only READ or
queue (DEFER/STAGED/IMMEDIATE tiers); their physics effects land at
the next substep. A handler that calls a DEFER binding during
`on_contact` therefore cannot affect the substep that produced the
contact — by design (§2).

### 4.1 `on_contact(ev)`

Payload from `ContactEvent` (`contact.rs`); `a < b` by `BodyId`,
`normal` points from `b` to `a`, speeds are pre-response:

```rhai
on_contact(|ev| {
    // ev["a"], ev["b"]        : int body ids
    // ev["toi"]               : float, seconds into the substep
    // ev["time"]              : float, sim_time_s at dispatch
    // ev["point"]             : [float;3] barycentric contact point
    // ev["normal"]            : [float;3] unit normal, b -> a
    // ev["relative_speed"]    : float, |v_a - v_b| at TOI
    // ev["normal_speed"]      : float, (v_a - v_b) . normal (negative = approaching)
    // ev["outcome"]           : "impulse" | "merge"
    // ev["impulse"]           : float, normal impulse magnitude (0.0 for merges)
    // ev["survivor"]          : int, merge survivor (0 for impulses)
    // ev["absorbed"]          : int, merge absorbed body (0 for impulses)
});
```

Fires once per contact *episode*: persistent contacts are enforced
silently by hysteresis (`ContactState`) and do not re-fire while
touching (`contact.rs`). Ship contacts are the demo's normal
stop/slide response — `on_contact` is where a mission script turns
"Velocity damped" into a narrative beat, not where it respawns the
ship (that remains the `respawn_if_inside` fallback for saturated
substeps only).

### 4.2 `on_dock(ev)`

```rhai
on_dock(|ev| {
    // ev["child"], ev["carrier"] : int body ids
    // ev["port"]                 : int port id
    // ev["time"]                 : float, sim_time_s at dispatch
});
```

Fires only on accepted capture (all gates + dwell passed, ADR-0006
§2.3). Rejected attempts fire nothing; polling `is_docked` in
`on_tick` is the way to observe a failed approach.

### 4.3 `on_enter_radius` / `on_exit_radius`

```rhai
on_enter_radius(center_id, radius_m, watched_id, |ev| {
    // ev["center"], ev["body"] : int body ids
    // ev["radius"]             : float, the trigger radius
    // ev["distance"]           : float, centre distance at crossing
    // ev["time"]               : float, sim_time_s
});
```

Edge-triggered per §3.5. A body already inside when the trigger is
registered does not fire until it exits and re-enters.

## 5. Worked example

A complete scene script: tune the ship, accept a delivery quest on
approach to Veyra, drop a marker buoy on first station contact, and
complete the quest on docking. Deferred calls are annotated; note
that `spawn_body` returns a usable id immediately (§2.4) while the
body itself appears next substep.

```rhai
// mission_first_contact.rhai — loaded with the pocket-system scene.

fn on_load_setup() {
    // STAGED: take effect before the first substep.
    set_thrust_scale(1.25);
    set_boost_multiplier(4.0);
    set_damping(0.002);              // gentle drift-kill; 0.0 = old behaviour
    set_phaser_damage(30.0);
    set_phaser_range(1.0e7);
    set_torpedo_speed(4500.0);

    // IMMEDIATE: HUD and quest offer.
    message("Delivery window opens at Veyra.", 5.0);
    set_objective("Travel to Veyra and dock at the station.");
    quest_offer("first_contact");

    // DEFER: the patrol drone materialises at the first substep
    // drain; its id is already valid to reference.
    let drone = spawn_body("PatrolDrone", "asteroid", 1.5e6, 12.0,
        [1.0e8, 0.0, 0.0], [0.0, 100.0, 0.0]);
    if drone != 0 {
        // DEFER: queued behind the spawn, applied in the same drain.
        set_velocity(drone, [0.0, 100.0, 0.0]);
    }
}
on_load(|| { on_load_setup(); });

// Edge-triggered: once, on crossing 2.0e8 m from Veyra (body 0 = ship).
on_enter_radius(find_body("Veyra"), 2.0e8, 0, |ev| {
    if quest_state("first_contact") == "offered" {
        start_quest("first_contact");                       // IMMEDIATE
        message("Delivery accepted. Dock at the station.", 5.0);
        set_objective("Dock at the Veyra station.");
    }
});

// Only ship contacts: drop a marker buoy and warn. The spawn is
// DEFER, so it appears next substep, never inside this dispatch.
on_contact(|ev| {
    let ship = ship_id();
    if ev["a"] == ship || ev["b"] == ship {
        message("Contact! Velocity damped.", 5.0);
        if ev["outcome"] == "impulse" {
            let buoy = spawn_body("MarkerBuoy", "other", 100.0, 1.0,
                ev["point"], [0.0, 0.0, 0.0]);
            if buoy != 0 {
                set_external_accel(buoy, [0.0, 0.0, 0.0]);
            }
        }
    }
});

// Docking completes the delivery. Quest state is the guard, so a
// re-dock cannot double-complete.
on_dock(|ev| {
    if quest_state("first_contact") == "active" {
        complete_quest("first_contact");
        set_objective("");
        message("Delivery complete. Thank you, pilot.", 8.0);
        set_warp(10.0);                 // IMMEDIATE edge, like key "2"
    }
});

// Per-frame read-only polling: keep the objective honest if the
// player leaves the system without docking.
on_tick(|t| {
    if quest_state("first_contact") == "active"
        && distance_between(ship_id(), find_body("Veyra")) > 5.0e8 {
        message("Veyra is behind you. Turn back.", 4.0);
    }
});
```

## 6. What v1 deliberately does not expose

- **Direct `PhysicsWorld` / `Body` field access.** `external_accel`
  is the only write-through field, via DEFER; everything else goes
  through validated bindings (§3.3). Render, camera, `FrameOrigin`,
  LOD, and lighting state are presentation-only (`body_render.rs`)
  and out of scope.
- **Attitude control.** Ships have kinematic attitude in the demo
  (`ShipControl::orientation`); no binding writes it. `set_ship_thrust`
  accepts ship-local thrust only. Rotation bindings arrive with an
  attitude model (ADR-0011 territory).
- **Module-level combat.** ADR-0010's module HP / facing damage is
  host state; v1 exposes whole-ship shields and phaser/torpedo
  tuning. Per-module bindings are v2, after ADR-0010 lands.
- **Script-to-script calls, file I/O, networking, randomness.**
  Scripts are deterministic data-driven content; `load_scene` is the
  only path operation, and it is a validated request, not I/O.
- **Mid-substep queries.** There is no way to observe or alter state
  during `advance_with_contacts`; that is the point of §2.

## 7. Open questions for ADR 0013 / implementers

1. **Hot reload mechanics.** Compile-and-swap on file change,
   keeping the last good script on parse error and preserving quest
   state and staged params — to be specified in ADR 0013 (which does
   not exist yet). Handlers must be re-registered atomically with the
   new script; a half-reloaded handler set must not dispatch.
2. **Execution budget.** A per-handler instruction cap (Rhai
   `set_max_call_stack_depth` / operation limit) so a looping script
   cannot stall the fixed step. Cap value and overflow behaviour
   (drop handler vs. disable script) are open.
3. **Script storage and save interaction.** Whether quest state and
   staged tuning persist in the ADR-0007 snapshot envelope, and
   whether a save records the script version used.
4. **`on_tick` granularity.** Once per rendered frame (proposed, §2.3)
   vs. once per substep — the latter would make `on_tick` warp-rate
   dependent and is not recommended.
5. **Multi-ship.** Every binding that defaults to "the ship" assumes
   one `Kind::Ship` body. If a second ship appears, `ship_id()` /
   `body 0` defaults need an explicit ship argument.

## Sources

- `crates/stellar-physics/src/body.rs` — `Body` fields, `BodyId`,
  `Kind`, `external_accel` semantics.
- `crates/stellar-physics/src/world.rs` — `add`/`remove`/`merge`
  (cache clearing, contact pruning, monotonic ids), `step`,
  `step_with_contacts`, `sim_time_s`.
- `crates/stellar-physics/src/contact.rs` — `ContactEvent` shape,
  TOI resolution, hysteresis (once-per-episode), `collider_of`
  (radius `<= 0` = decorative).
- `crates/stellar-physics/src/attachment.rs` — `evaluate_capture`,
  `undock`, `DockPort`, `AttachmentState` (ADR-0006 §2).
- `crates/stellar-engine/src/render/body_render.rs` — visuals are
  derived from physics; reconcile/sync spawn and follow bodies
  automatically; rendering never writes back.
- `crates/stellar-demo/src/main.rs` — fixed substep (`SUBSTEP = 1.0`),
  `SimConfig` warp accumulator, `ShipControl` message/HUD, contact
  handling, `respawn_if_inside` fallback, `update_hud`.
- `crates/stellar-demo/src/intent.rs` — `THRUST = 3000.0`,
  `BOOST = 4.0`, `WARP_LADDER`, `ShipIntent`/`apply_thrust` seam.
- `docs/adr/0006-contacts-and-attachments.md` — contact/attachment
  contract, capture gates, no-teleport capture.
- `docs/adr/0010-ship-modules.md` (Proposed) — hitscan phasers,
  torpedoes as bodies, four shield facings, §7 defaults, mass/cache
  rule.
- `docs/research/combat-balance.md` — phaser falloff (§1), torpedo
  table (§2).
- `docs/research/quests.md` §3 — quest state machine
  (`unavailable -> offered -> active -> complete/failed`).
- `docs/research/docking-nav.md` §3–4 — capture gates and dwell.
