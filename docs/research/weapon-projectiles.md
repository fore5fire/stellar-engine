# Weapon projectiles: torpedo/missile physics

**Status:** Research specification / implementation contract. No engine code.
**Scope:** v0.3 torpedoes and missile-like projectile content. A missile is a
content configuration of the same projectile model, not a second physics path.

## 0. Authority and scope

ADR-0010 is authoritative for the combat architecture; `combat-balance.md`
supplies the content defaults. ADR-0003, ADR-0004, ADR-0006, and ADR-0007 remain
authoritative for integration, swept contacts, filters, and snapshots. Where the
older `ship-modules.md` research disagrees, this brief follows ADR-0010:

- projectiles are ordinary, finite-mass `Body`s with `Kind::Projectile` and a
  `CombatState.projectiles` sidecar record;
- propulsion and steering use `Body.external_accel` once per logical substep;
- v0.3 uses a **contact fuse only**—no proximity fuse, splash damage, fractional
  shield absorption, or random hit roll;
- a projectile never merges, including with a planet or another projectile;
- shields affect damage, not the ordinary contact impulse.

All positions and velocities are barycentric f64 SI. All timers use `sim_time_s`;
render frame time, render transforms, and wall-clock time never enter guidance,
fusing, or damage.

## 1. State and launch

A projectile needs both its ordinary body and a sidecar record keyed by
`BodyId`/`ShotId` (BTree-map ordering). The dynamic record must contain, at
minimum:

```text
shooter: Option<BodyId>                 attribution; may disappear
target: Option<BodyId>                  guidance target
launch_axis: Vec3d                      barycentric unit launch direction
launch_frame_velocity: Vec3d            shooter velocity captured at firing
fired_at_s, armed_at_s, expires_at_s     absolute simulation times
guidance: Dumbfire | ProportionalNavigation | Coast
burn_active: bool                       latched motor state
```

Immutable content supplies mass, radius, burn acceleration/cutoff, turn rate,
PN gain, arm delay, lifetime, and warhead damage. Content identity or all
immutable values needed after reload must be represented in the snapshot; a
mid-burn snapshot cannot reconstruct a projectile from its visual component.

Defaults from `combat-balance.md` §2.1 are 1500 kg and 1 m for both reference
torpedoes, launch separation speed 1500 m/s, burn acceleration 2500 m/s²,
relative-speed cutoff 4500 m/s, turn rate 0.8 rad/s, PN gain 3.5, arm delay 2 s,
lifetime 60 s, and raw warhead damage 900 (corvette) / 1200 (frigate). These are
content values, not physics constants.

At firing:

```
position = launcher hardpoint world position
velocity = shooter.velocity + launch_axis * 1500 m/s
launch_frame_velocity = shooter.velocity       // fixed forever
armed_at_s = fired_at_s + 2 s
expires_at_s = fired_at_s + 60 s
```

The shooter velocity is inherited; there is no inertial “torpedo speed” cap.
The launch frame velocity, rather than the shooter's later velocity, is used for
the burn cutoff. A missing shooter does not invalidate an existing projectile.
No drag or terminal velocity is introduced. Gravity and all ordinary body
forces apply to the projectile.

While a projectile is unarmed, its canonical `(min(shooter, projectile),
max(...))` pair is added to the per-call `CollisionFilter.excluded_pairs` for
that substep. This prevents immediate launcher/hull contact. Other contacts are
not excluded: before arming they produce the normal impulse but no warhead
damage. The exclusion is evaluated at substep boundaries, so an arming transition
inside a substep takes effect on the next boundary.

## 2. Thrust burn

Burn is a latched programme, not a velocity clamp. At each substep boundary:

```
relative_velocity = body.velocity - launch_frame_velocity
relative_speed = |relative_velocity|
if burn_active && relative_speed >= burn_cutoff:
    burn_active = false                     // one-way latch
```

If `burn_active` is true, axial acceleration is
`burn_accel * velocity_unit`; otherwise it is zero. `velocity_unit` is
`body.velocity / |body.velocity|`, with `launch_axis` as the deterministic
zero-speed fallback. Guidance steering, when present, is added separately as
described in §3.

Consequences required by the model:

- The cutoff is measured relative to the fixed launch-frame velocity, not to
  the current shooter velocity or the barycentric speed.
- Once above cutoff, the motor stays off even if gravity later reduces relative
  speed below cutoff. It is never decelerated to 4500 m/s.
- The check is quantized to logical substeps. A step can cross the threshold;
  the next boundary latches the motor off. There is no mid-step velocity clamp.
- After motor cutoff, a dumbfire projectile is ballistic apart from gravity.
  A guided projectile may still receive lateral steering acceleration.
- `Coast` mode disables both axial burn and steering. Target loss transitions a
  guidance projectile to `Coast`; it does not retain an invisible target.

With the nominal values, the no-gravity, no-steering burn time is
`(4500 - 1500) / 2500 = 1.8 s`. The distance travelled during that burn is
`1500*1.8 + 0.5*2500*1.8² = 6750 m`; the often-quoted 4050 m is only the
acceleration-only `0.5*a*t²` term and omits the initial separation speed.

`external_accel` is held constant for the whole logical substep, including all
trial and partial integrations in the contact loop. Thus its total impulse is
`a_ext * dt` before contacts, rather than one Yoshida weight's worth of impulse.
The contact solver restores that snapshot for rewinds and zeroes it once at the
substep boundary.

## 3. Guidance

Guidance is evaluated once per logical substep, in ascending projectile
`BodyId` order, from the substep-start f64 state. It writes (does not add to) the
projectile body's `external_accel`. The target's position and velocity are read
from that same state; there is no render-frame prediction or per-frame update.

For `ProportionalNavigation`, define:

```
r        = target.position - projectile.position
R        = |r|
lambda   = r / R                         when R > 0
v_rel    = target.velocity - projectile.velocity
lambda_dot = (v_rel - lambda * (lambda · v_rel)) / R
v_close  = -(v_rel · lambda)
a_pn     = pn_gain * v_close * lambda_dot
```

`a_pn` is the standard line-of-sight-rate command. If `R == 0`, the target is
missing, or `v_close <= 0`, set `a_pn = 0`; do not normalize a zero vector or
invent a target. For a nonzero projectile velocity `v = |body.velocity|` and
unit velocity `u`, project and cap the steering command:

```
a_steer = a_pn - u * (a_pn · u)
if |a_steer| > v * turn_rate:
    a_steer *= (v * turn_rate) / |a_steer|
external_accel = axial_burn + a_steer
```

At zero velocity, steering is zero; axial burn uses the launch-axis fallback.
The cap is on **commanded lateral acceleration**, so `|a_steer| / v <= turn_rate`
when `v > 0`. Gravity and the axial burn can change the actual path's turn rate;
the cap is not a claim that gravity is absent. Steering remains perpendicular to
the current velocity and therefore does not directly add axial speed.

`Dumbfire` uses only the axial burn programme. `Coast` writes zero external
acceleration. If a PN target is removed, the projectile transitions to `Coast`
at the next substep; it does not track a wreck or use stale target coordinates.
No proximity fuse or terminal pure-pursuit fallback is required in v0.3.

## 4. Arming, contact fuse, and warhead

### 4.1 Arming

A contact event has an absolute time
`t_event = substep_start_s + ContactEvent.toi_s`. An event before
`armed_at_s` is impulse-only. An event at or after `armed_at_s` can detonate an
armed projectile. Arming does not retroactively damage a target for an earlier
contact.

Contact hysteresis means an already-active pair does not emit a fresh event on
every substep. To avoid arming being swallowed by that rule, at the first
substep boundary where a projectile becomes armed, combat checks its still-active
non-shooter contact pairs before integration and detonates each such projectile
once at that boundary. This arm-boundary check uses current contact geometry and
does not apply a second impulse. Thereafter, only new contact episodes are used.
The shooter pair remains excluded until the arming boundary; normal launch
clearance makes an immediate post-arm self-hit unlikely, not impossible.

### 4.2 Contact policy

The contact solver must treat every pair containing `Kind::Projectile` as
**impulse, never merge**, even when `body_body_merge` is true. Add explicit
projectile filter classes (or equivalent canonical-pair rules) for projectile
vs ship, projectile vs body, and projectile vs projectile. Defaults must not
accidentally route a projectile through the non-ship merge branch.

For an armed projectile contact:

- **Ship target:** emit one `DamageEvent` with `source = Warhead { body:
  projectile_id }`, `point = ContactEvent.point`, fixed warhead `raw_damage`,
  and the contact's pre-impulse speeds retained for diagnostics. Determine the
  travel direction from the canonical event orientation: if the projectile is
  `event.a`, `direction = -event.normal`; otherwise `direction = event.normal`.
  Transform that direction into the target hull frame to select the shield
  facing and deterministic module/hull hit. Apply shield absorption and overflow
  exactly as for other damage.
- **Planet, asteroid, or other non-damageable body:** consume the projectile,
  emit no ship `DamageEvent`, and leave the other body's identity and mass
  unchanged. The ordinary contact impulse still applies.
- **Projectile vs projectile:** no warhead damage is applied to another
  projectile. Each armed projectile in the pair is consumed at most once; an
  unarmed projectile is not destroyed merely by being in the pair.

The fixed warhead damage is not multiplied by `relative_speed` in v0.3. The
contact solver's inelastic impulse is the physical momentum transfer; do not add
a second explosion impulse. A shielded hit therefore still changes the target's
velocity while its shield absorbs some or all of the `DamageEvent`.

Expiry at `expires_at_s` removes the body and sidecar record without a damage
event or splash. A visual expiry effect is presentation only. Removal through
`PhysicsWorld::remove` must prune contact/attachment state and clear the
acceleration cache.

### 4.3 One warhead per projectile

Process contact events in solver order (absolute TOI, then canonical pair) and
keep a per-substep consumed set. Skip pre-arm events; the first armed event for
a projectile detonates it, and all later events for that projectile are ignored
for damage. A single event can consume each armed projectile in a
projectile-projectile pair once, but never creates projectile damage.

The frozen solver returns events only after completing the substep. Consequently
it may already have applied later contact impulses before combat removes the
projectile. The compatibility rule above guarantees exactly one warhead, but
not exactly one physical contact. If exactly one physical contact is required,
solver-side detonation/a projectile-specific remaining-time policy must be
approved as a separate contact-solver change; combat must not silently rewind
or duplicate solver work.

## 5. Substep integration and determinism

The required order is:

1. At each logical substep boundary, advance timers, expire projectiles, perform
   the arm-boundary active-contact check, and transition lost targets to Coast.
2. Evaluate guidance and burn in ascending projectile `BodyId` order and write
   `external_accel` from substep-start state.
3. Build the per-call collision filter, including temporary shooter exclusions.
4. Run `advance_with_contacts`. Its trial integration uses the constant
   external acceleration; swept sphere TOI and the existing chord interpolation
   detect the earliest contact. Resolve contacts chronologically with canonical
   pair tie-breaking and the configured resolution cap.
5. Convert eligible contact events to `DamageEvent`s, then sort damage events by
   `(toi_s, target BodyId, source id)` and apply shields/modules in deterministic
   order. Contact impulses are not recomputed by the damage resolver.
6. Remove consumed/expired projectiles and their records; run destruction and
   power cascades in their specified order.
7. At the boundary, `external_accel` is zero and snapshots may be taken. Save the
   projectile sidecar, fixed launch-frame velocity, guidance mode, target, and
   latched burn state. Older snapshots use empty/default combat state.

No random numbers, unordered map iteration, wall-clock timers, or render-frame
state are permitted. The contact solver's sagitta approximation remains in force:
substeps must keep `0.5 * |a_rel| * remaining²` small compared with the smallest
relevant collider radius. `ContactEvent.toi_s` is relative to the start of the
logical substep, not an absolute simulation timestamp.

## 6. Required tests

All tests are headless physics/combat tests unless noted; use deterministic
f64 fixtures and no renderer input.

1. **`launch_inherits_shooter_velocity`** — with a 20,000 m/s shooter and a
   +Z launch axis, assert initial velocity is 21,500 m/s; repeat astern and with
   a moving shooter to prove the launch frame is captured, not tracked.
2. **`burn_impulse_and_cutoff_are_relative`** — in zero gravity, integrate the
   nominal burn and check `Δv = a*dt` over each step, the 1.8 s nominal cutoff,
   and no clamp. Add gravity/contact that pushes relative speed above cutoff;
   verify the motor latches off and never restarts when gravity slows it again.
3. **`external_accel_survives_contact_trials`** — force multiple TOI resolutions
   and verify split integrations still deliver the constant-acceleration impulse
   for the full logical substep and leave zero acceleration at the boundary.
4. **`pn_intercepts_manoeuvring_target`** — use a deterministic crossing target
   for which PN captures and dumbfire misses. Assert the steering component is
   perpendicular to velocity and its magnitude is capped by `v * 0.8`.
5. **`guidance_degeneracies_are_deterministic`** — cover zero range, zero
   velocity, non-closing target, missing target, and target removal; assert no
   NaNs, no stale tracking, and the specified Coast transition.
6. **`arm_delay_blocks_damage_and_shooter_contact`** — verify pre-arm contacts
   are impulse-only, the shooter pair is excluded, and an armed contact at the
   2 s boundary detonates once. Include an active contact crossing the arming
   boundary to test the arm-boundary rule.
7. **`torpedo_hits_hull_through_contact_solver`** — fire a high-speed projectile
   through a hull sphere; assert swept contact, event point/normal and
   pre-impulse speeds, the correct 900/1200 raw damage, one removal, and the
   ordinary target impulse.
8. **`shielded_torpedo_contact_impulse_and_absorbed_damage`** — verify full
   shield absorption still leaves the contact impulse intact, and overflow
   reaches the module/hull only after shield charge is exhausted.
9. **`projectile_never_merges`** — projectile vs planet/asteroid and projectile
   vs projectile with merging enabled; assert no merge, unchanged non-projectile
   mass/radius/ID, and the specified consumption/no-damage policy.
10. **`multiple_contacts_emit_one_warhead`** — give one projectile two contacts
    in one substep and simultaneous contacts with tied TOIs; assert earliest
    eligible event wins, canonical tie order is stable, and later events produce
    no additional DamageEvent. Include contact-cap saturation.
11. **`ttl_removes_projectile_without_damage`** — at 60 s assert body and record
    removal, no DamageEvent, and cache/contact-state cleanup.
12. **`combat_snapshot_replay_bitwise`** — snapshot a projectile mid-burn with a
    live target, reload, and replay the same inputs; assert bitwise body and
    sidecar equality, including `launch_frame_velocity` and `burn_active`.
13. **`warp_invariance_of_combat_replay`** — same scripted inputs at warp 1 and
    warp 100 must produce the same logical-substep state sequence and contact
    results, never the same render-frame sequence.
14. **`contact_speed_and_curvature_regression`** — repeat equivalent impacts over
    a wide speed range and compare a gravity-curved path with a fine-step
    reference; assert no tunnelling and an explicit sagitta tolerance.

## 7. Deferred / deliberately not included

Proximity fuzes, splash damage, shield-envelope colliders, shield reflection,
fractional shield absorption, extra explosion impulses, physical debris,
countermeasures, and random hit resolution are outside v0.3. They require their
own balance and determinism analysis; none may be added implicitly by the
projectile integrator or contact resolver.
