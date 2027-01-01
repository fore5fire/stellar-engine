# Planetary Body Destruction: Roche Limit, Collisional Shattering, and Debris

**Status:** Research brief / design specification. No engine code.
**Predecessors:** `docs/research/collider-shapes.md`, `docs/research/determinism.md`,
`docs/adr/0006-contacts-and-attachments.md` §1 and §6 (v0.2 merge-only),
`docs/demo-system.md`, `crates/stellar-demo/src/system.rs`,
`crates/stellar-physics/src/{force,contact,world,body}.rs`.
**Scope:** Gravitating non-ship bodies (`Kind::Moon`, `DwarfPlanet`, `Asteroid`,
`Comet`, `Planet`) in the f64 `stellar-physics` kernel. Ship/structure
destruction is ADR-0010 / `docs/research/ship-modules.md` and is **out of scope**
except for the explicit exclusion in §5.1.

## 0. Recommendation (TL;DR)

1. **Roche disruption is a density criterion computed from `Body.mass` and
   `Body.radius` — never from a hard-coded real-world density.** In the mass/radius
   form, `d_Roche = C · r_sat · (M_primary / M_sat)^(1/3)`, with `C = 2.44` for a
   fluid (gravity-dominated, strengthless) satellite and `C ≈ 1.26`–`1.44` for a
   rigid/monolithic one. The kernel has no material or strength field, so v0.3 uses
   the **fluid** value by default (conservative: disrupts farther out) and the
   rigid value only for a kind explicitly configured as monolithic.
2. **Do not enable a naive `d < d_Roche` check on the current pocket system.**
   Pocket planets have densities of 1.4–3.3×10⁷ kg/m³ (see §2.3), so every one of
   the 12 moons sits at 6–17% of its fluid Roche limit and 10–31% of its rigid
   limit — deep *inside* the disruption zone. A naive check shreds the entire
   system on the first substep. Tidal breakup must be **crossing-armed** (§2.4):
   only a body that was last seen outside the limit and is now inside may break.
   The `docs/demo-system.md` claim "at least one moon should sit near its Roche
   limit" and the `system.rs` comment that a 3.5-radius floor is "clear of the
   planet's Roche/overlap zone" are both false under the actual table; they are
   corrected in §2.3 and must be fixed in the content, not papered over in physics.
3. **Collisions use the Leinhardt & Stewart (2012) gravity-regime scaling, not a
   single energy number.** Compute the centre-of-mass specific energy
   `Q_R = ½ μ V_rel² / M_tot` and the scenario-specific catastrophic criterion
   `Q*_RD` (mass ratio + impact angle corrections), then use their universal
   largest-remnant law. Belt asteroids can *never* shatter a pocket planet
   (§3.4); equal-mass moon–moon and planet–planet hits at orbital speeds can.
4. **Breakup is an atomic replacement inside `resolve_hit`, before the merge
   branch.** The remnant keeps the heavier parent's `BodyId`; fragments are new
   bodies via `world.add` (monotonic ids, never reused). Momentum and mass are
   conserved by construction: fragment masses are normalised with the last
   fragment taking the remainder, and the remnant's velocity is solved *last*
   from `P_total − Σ p_fragment` (§4.3). Kinetic energy is **not** conserved —
   exactly as `world.merge` already documents.
5. **The debris budget is a hard cap checked before any parent is removed.**
   `O(N²)` gravity (§1, `force.rs`) means doubling the live population from ~254
   to ~500 costs ~3.9× the pair evaluations. Per-event and global caps (§4.5)
   degrade a breakup to a plain merge when exhausted — never spawn then prune.
6. **All fragment randomness comes from a hash of `(body ids, world.step_count)`**
   (§4.6). No global RNG, no `thread_rng`, no `HashMap` iteration, no
   transcendentals in the fragment path. Replaying the same step reproduces the
   same fragments bit-for-bit.

## 1. What exists today, and what destruction must not break

- `force.rs::compute_accelerations` is a symmetric, index-ordered `O(N²)` pair
  loop. Fragments need no change here: they are ordinary `Body`s and momentum is
  conserved by the symmetric single-`inv` evaluation. But every fragment adds
  `N` pair evaluations per force call — the budget trap of §4.5.
- `contact.rs::advance_with_contacts` trial-integrates all bodies over the
  remaining substep, finds the earliest contact on the integrated chord
  (swept closest-approach prefilter + frozen sphere `time_of_impact`), rewinds
  to the time of impact by chord interpolation, calls `resolve_hit`, and loops
  on the remainder, at most `ContactConfig::max_contacts_per_substep` (default 4)
  resolutions; on exhaustion it sets `saturated` and discards the remainder.
- `resolve_hit` currently has exactly two outcomes: `ContactOutcome::Merge`
  (non-ship pairs, `body_body_merge` on — heavier survivor, tie by lower
  `BodyId`, mass summed, barycentre position/velocity, volume-additive radius,
  via `PhysicsWorld::merge`) and `ContactOutcome::Impulse` (ship pairs, or
  merge off — normal velocity removed, tangent preserved, hysteresis record in
  `PhysicsWorld::contact_state`). Destruction inserts a third decision *between*
  TOI and those two, using the pre-response `relative_speed`, `normal_speed`,
  `normal`, and `point` that `resolve_hit` already computes. The chord/TOI
  machinery, saturation semantics, and one-event-per-episode hysteresis are
  unchanged.
- `Body` has only `id`, `name`, `kind`, `mass`, `radius`, `position`,
  `velocity`, `external_accel` (`body.rs`). There is **no** density, material,
  strength, spin, damage, or parent field, and adding one would break the
  serde/struct contract that ADR-0006 §1.1/§5.7 and the snapshot work rely on.
  Density is therefore always *derived* (`3m / 4πr³`), and all new state lives
  in side tables keyed by `BodyId` — the same pattern as `CollisionFilter`,
  `ContactState`, and `AttachmentState`: a `BTreeMap`, `#[serde(default)]` on
  `PhysicsWorld`, additive to old snapshots.
- `world.remove` already prunes `contact_state` and releases attachments, and
  `next_id` is monotonic. Breakup reuses both; it must not invent a second
  removal path.
- Colliders are sphere-only in the kernel (`Collider::Sphere { radius }`,
  `collider_of` returns `None` for non-finite or `≤ 0` radius). Fragments are
  spheres. `docs/research/collider-shapes.md` §4.2 already warns against
  non-sphere colliders for ~2,250 debris bodies; that warning applies a fortiori
  to *physical* fragments.
- Plummer softening (`StepConfig.softening`, recommended 0.5 × smallest radius,
  i.e. 10 m for the ship) is a force-law regularisation only. It does **not**
  suppress tidal disruption and does not make overlapping bodies safe: the
  Roche check (§2) is an explicit geometric test, and fragment placement (§4.4)
  must respect real sphere separations, not `eps`.

## 2. Roche limit: tidal disruption criterion

### 2.1 Derivation and the two coefficients

A satellite of radius `r_s`, mass `M_s` at centre distance `d` from a primary
of radius `R_p`, mass `M_p` feels a tidal acceleration across its diameter of
order `2 G M_p r_s / d³` (near side pulled harder than the centre, far side
less, to first order in `r_s/d`). Its self-gravity at the surface is
`G M_s / r_s²`. Equating the two gives the spherical, strengthless estimate

```
d³ = 2 (M_p / M_s) r_s³      ⇒      d_R = 2^(1/3) (ρ_p / ρ_s)^(1/3) R_p ≈ 1.26 (ρ_p/ρ_s)^(1/3) R_p
```

where the density form follows from `M ∝ ρR³`. This is the **rigid-body**
limit in the form most often quoted (1.26; a refined rigid treatment gives
≈1.44). It assumes a spherical satellite and ignores deformation.

A self-gravitating **incompressible fluid** satellite distorts into a
prolate ellipsoid elongated toward the primary, which *lowers* the distance at
which self-gravity can hold it — the classical Roche (1877) result is

```
d_R,fluid = 2.44 (ρ_p / ρ_s)^(1/3) R_p          (some sources: 2.46)
```

The two coefficients differ by almost a factor of two, so the limit is a
**band, not a magic line**; which one applies is a statement about the
satellite's strength, not about the primary. A body with no tensile strength
(rubble pile, liquid, loosely bound aggregate) follows the fluid value. A
monolithic body with appreciable tensile/compressive strength can survive
inside it, down toward the rigid value — and with large enough strength, below
even that (the ship at 6 radii around Veyra, §2.3, is the limiting case: its
cohesion is structural, and the self-gravity criterion does not apply at all).

In the form the kernel can evaluate from `Body` fields alone, density cancels:

```
d_R = C · r_sat · (M_primary / M_sat)^(1/3),     C = 2.44 (fluid) or 1.26–1.44 (rigid)
```

This is algebraically identical to the density form; it uses only `mass` and
`radius`. Use it. Never hard-code `ρ_p` or `ρ_s` from a real-world table: the
pocket system (§2.3) makes that a factor-of-thousands error.

### 2.2 Which pairs, and which coefficient

- Primary = the more massive body of the pair; satellite = the less massive.
  Equal-mass pairs use the lower `BodyId` as primary for the orientation
  decision only (the formula is symmetric up to the coefficient choice).
- Eligible satellites: `Kind::Moon | DwarfPlanet | Asteroid | Comet | Planet`.
  **Never `Ship`** (structural strength; ADR-0010 owns ship damage) and never a
  docked child (`attachments.is_child`, mirroring the contact filter).
- Eligible primaries: any non-ship body, including a `Star` (planet around a
  star) and another `Planet`. Star *as satellite* is excluded by the
  more-massive rule in practice; state it explicitly so a future stellar-mass
  dwarf cannot be shredded by a planet.
- Coefficient by kind (v0.3 default, config-overridable per kind, never per
  body — there is no material field): fluid `2.44` for `Asteroid`, `Comet`,
  `DwarfPlanet`, `Moon` (gravity-dominated aggregates; the engine's moons are
  built at bulk densities 1200–2000 kg/m³ with no strength model). Rigid `1.26`
  only if a kind is explicitly configured monolithic. When in doubt, fluid:
  it disrupts farther out, which is the conservative, self-consistent choice
  for strengthless bodies, and a wrongly-rigid moon would sit visibly inside
  its own disruption zone doing nothing.
- The check is on **instantaneous centre distance** `d`, not semi-major axis:
  an eccentric moon only disrupts near periapsis, and a body migrating inward
  (the physical Roche-crossing scenario, e.g. Leinhardt & Ogilvie 2012) is
  caught on the step it crosses. It is *not* a force integration — point-mass
  gravity in `force.rs` will never tear a sphere apart on its own.

### 2.3 Numbers for this pocket system — none is near, all are inside

Planet densities from the actual `PLANETS` table in
`crates/stellar-demo/src/system.rs` (`ρ = M / (4/3 π R³)`). Moon densities are
drawn in `1200–2000` kg/m³ and moon orbits in `3.6–8.0` planetary radii
(`system.rs`); the table uses the midpoint `ρ_m = 1600` kg/m³. Roche distances
scale as `(1600/ρ_m)^(1/3)`, i.e. ±5% over the drawn range — irrelevant against
the factor of 6–14 below.

| Planet | ρ_p (kg/m³) | Fluid `d_R` | Rigid `d_R` (1.26) | Moon orbits | `d / d_R,fluid` | `d / d_R,rigid` |
|---|---|---|---|---|---|---|
| Veyra | 1.38×10⁷ | 50.1 R_p (1.20×10⁷ m) | 25.9 R_p (6.20×10⁶ m) | 3.6–8.0 R_p | 0.07–0.16 | 0.14–0.31 |
| Ondine | 1.77×10⁷ | 54.4 R_p (1.63×10⁷ m) | 28.1 R_p (8.42×10⁶ m) | — (0 moons) | — | — |
| Corvina | 2.33×10⁷ | 59.6 R_p (4.77×10⁷ m) | 30.8 R_p (2.46×10⁷ m) | 3.6–8.0 R_p | 0.06–0.13 | 0.12–0.26 |
| Thalia | 1.74×10⁷ | 54.0 R_p (3.51×10⁷ m) | 27.9 R_p (1.81×10⁷ m) | 3.6–8.0 R_p | 0.07–0.15 | 0.13–0.29 |
| Kestrel | 3.34×10⁷ | 67.2 R_p (2.35×10⁷ m) | 34.7 R_p (1.21×10⁷ m) | 3.6–8.0 R_p | 0.05–0.12 | 0.10–0.23 |
| Sirocco | 3.14×10⁷ | 65.8 R_p (2.96×10⁷ m) | 34.0 R_p (1.53×10⁷ m) | 3.6–8.0 R_p | 0.05–0.12 | 0.11–0.24 |

The most favourable possible draw (8.0 R_p, densest moon, lowest-density
planet Veyra) still reaches only **17% of the fluid limit and 31% of the rigid
limit**. The answer to "which moons are near the Roche limit?" is: **none —
every moon is a factor of 3–14 inside it**, and the `3.5`-radius floor in
`system.rs` was chosen for overlap avoidance, not tides. The underlying cause
is the pocket scaling itself: radii ÷100 and masses ÷100 raise bulk density
by 10⁴, so a satellite of realistic density is tidally fragile at distances
that look safe in radius units. The same arithmetic applied to planets around
the stars is safe: fluid Roche for a planet around Astraea/Vesper is only
~4.4–6.1 stellar radii, against planet orbits of ~50–94 stellar radii
(`d / d_R ≈ 0.05–0.11`).

**Consequence (blocker, not a tuning knob).** Enabling `d < d_R` as a trigger
would destroy all 12 moons in the first substep, including in the 2-hour
stability soak. One of two things must happen before tidal breakup is turned
on for initial bodies: (a) the content is rebalanced so moons start outside
their computed limit (which, at these planet densities, means orbits of
≥50 R_p — destroying the demo's compact visuals — or planet masses reduced
toward real densities, which changes every orbital period), or (b) the
crossing-armed rule of §2.4 is adopted and the initial moons are accepted as
"already inside, historically survived" — i.e. the demo system is treated as
an unphysical but stable fixture, and Roche breakup applies only to bodies
that *enter* the zone during play (a moon on an eccentric orbit, a ship-dropped
or slingshot body, a test fixture). This spec mandates (b) for v0.3 and flags
(a) as a content decision. The `demo-system.md` "near Roche" claim should be
corrected to match whichever is chosen; do not leave a spec sentence that
physics contradicts.

### 2.4 Trigger rule: crossing-armed, once, with hysteresis

Tidal breakup is evaluated **at the start of a substep, before the contact
trial loop** (the same position as `enforce_active_contacts`), over ordered
pairs in `world.bodies` index order. It must not run inside the trial loop:
breaking a body mid-trial invalidates the chord every other body's TOI was
computed against.

State (side table, `BTreeMap<BodyId, TidalRecord>` on `PhysicsWorld`,
`#[serde(default)]`): `last_outside: bool` — whether the satellite was last
seen at `d >= d_R` (using the limit recomputed from current masses/radii).

1. If the satellite has never been seen outside the limit (initial moons),
   set `last_outside = false` and **never trigger** on the strength of the
   current distance alone.
2. If `d >= d_R`: set `last_outside = true` and do nothing. This is the arming
   edge.
3. If `d < d_R` and `last_outside == true` and `d < 0.98 · d_R`: break up
   (§4.4, tidal mode), remove the satellite, set `last_outside = false` for any
   surviving fragment that is itself an eligible satellite, and emit a
   `TidalBreakupEvent`. The 2% margin is hysteresis against limit jitter from
   mass/radius changes of the primary by an unrelated merge; it must be
   inside, not outside, the limit.
4. At most **one** tidal breakup per substep (the first in index order). The
   rest are rechecked next substep. This bounds the cost of a bad state and
   keeps the event order deterministic when several bodies cross together.
5. `last_outside` is serialised state. If it is not saved, a snapshot taken
   just outside the limit replays as a body that was never armed, and the two
   runs diverge — the same class of bug `ContactState` serialisation exists
   to prevent.

A body that is born inside the limit (fragment spawned at a breakup, asteroid
injected by a test) starts unarmed, per rule 1. That is deliberate: breakup
fragments must be allowed to exist inside the zone they were born in (§4.4
places them on near-circular orbits at the breakup radius, which may be
inside the limit by construction).

## 3. Collisions: merge vs. shatter

### 3.1 The criterion is a ratio, not an energy

For a pair with reduced mass `μ = M_a M_b / (M_a + M_b)`, total mass
`M_tot`, and pre-response relative speed `V_rel = |v_a − v_b|` at TOI,
Leinhardt & Stewart (2012) define the centre-of-mass specific impact energy

```
Q_R = ½ μ V_rel² / M_tot
```

and the **catastrophic disruption criterion** `Q*_RD`: the `Q_R` at which the
largest post-collision remnant contains half the total mass
(`M_lr = 0.5 M_tot`). The outcome is a function of `Q_R / Q*_RD`, the mass
ratio `γ = M_projectile / M_target`, and the impact angle — not of `Q_R`
alone. A fixed J/kg threshold would shatter a planet hit by a belt asteroid
and merge two moons that should have destroyed each other.

`Q*_RD` has two physical components (Housen & Holsapple π-scaling, as used
in LS12): a **strength term** that dominates for small bodies and *decreases*
with size (more flaws, longer loading), and a **gravity term** that dominates
for large bodies and *increases* with size (dispersal must also beat
self-gravity). The transition is at radii of a few hundred metres to a few
kilometres depending on material. Pocket asteroids (1.5–6 km radius) straddle
it; moons, dwarfs, and planets are gravity-regime. v0.3 therefore:

- Uses the LS12 gravity-regime machinery (mass-ratio and impact-angle
  corrections to the equal-mass "principal disruption curve",
  `Q*_RD,γ=1 = c* · (4/5) π ρ₁ G R_C1²`, with `R_C1` the radius of the total
  mass at reference density `ρ₁ = 1000 kg/m³` and `c* ≈ 5 ± 2` for
  planetesimal compositions, `μ̄ ≈ 0.37` for the coupling exponent). The
  implementer must implement the LS12 Appendix algorithm (interacting-mass
  fraction from impact angle, then mass-ratio correction) — quoting only the
  principal curve, which is the *minimum* over mass ratios, would overstate
  disruption for disparate pairs by orders of magnitude.
- Applies a **strength floor** for the smallest bodies: `Q*_RD = max(Q*_gravity,
  Q*_strength)` with `Q*_strength` from the Housen–Holsapple strength term
  using a per-kind strength constant. If a future material field lands, the
  constant becomes a lookup; until then it is a `DestructionConfig` value per
  `Kind`, defaulting to rock-like `S ~ 10⁶–10⁷ Pa` scaling. This floor is what
  prevents 1.5-km asteroids from having sub-J/kg disruption thresholds
  (the pure gravity principal curve gives `Q* ≈ 0.3 J/kg` for a 10¹² kg body —
  correct for a strengthless rubble pile, wrong for rock).
- Uses the LS12 **universal law** for the remnant in the disruption regime
  (10–90% mass loss):

  ```
  M_lr / M_tot = 1 − ½ · (Q_R / Q*_RD)        for Q_R / Q*_RD < 1.8
  ```

  At `Q_R = Q*_RD` this gives 0.5 (by definition); at 1.8 it gives 0.1. Above
  1.8 the event is *super-catastrophic*: no dominant remnant, largest fragment
  ≤ 10% of `M_tot`.

### 3.2 Decision ladder in `resolve_hit`

Computed **after** the TOI advance (positions/velocities are the interpolated
TOI state), from pre-response values, **before** the existing `is_merge`
branch. Impact angle from the contact geometry already present:
`cos θ = −normal_speed / relative_speed` (θ between the centre line and the
relative velocity; `sin θ` is the impact parameter in units of `r_a + r_b`).

| Condition | Outcome |
|---|---|
| Either body is `Kind::Ship`, or either is a docked child | Existing impulse path (ADR-0010 damage is a separate resolver fed by this event). No planetary damage from a ship: even a 10⁹ kg ship at 0.9c gives `Q_R/Q*_RD ≲ 10⁻⁶` against a planet. |
| `V_rel < V_esc,mutual = √(2G M_tot / (r_a + r_b))` | **Merge** (existing `world.merge`). LS12 II: below mutual escape velocity, grazing geometry cannot separate the pair. |
| `Q_R / Q*_RD < 0.1` (cratering regime) | **Merge** (existing path). Mass loss is < 10% and is absorbed by the survivor; recording it as damage for diagnostics only (§3.3). |
| `0.1 ≤ Q_R / Q*_RD < 1.8` | **Partial disruption**: largest remnant by the universal law + debris for the rest (§4). |
| `Q_R / Q*_RD ≥ 1.8` | **Super-catastrophic breakup**: no remnant distinction; both parents become fragments, largest ≤ 0.1 `M_tot` (§4). |
| `body_body_merge == false` (config) | Existing impulse path, as today. Destruction does not override an explicit impulse configuration. |

Note the ladder is evaluated on the *ratio*, so the `V_esc` guard and the
cratering cut are both needed: a slow equal-mass hit can have a high ratio
while still being sub-escape (LS12 treats it as merging because the debris
reaccumulates), and a fast small-projectile hit can exceed mutual escape
velocity while having negligible `Q_R`.

### 3.3 Accumulated damage (diagnostic, with a real threshold)

Sub-threshold hits do not accumulate into a shatter in v0.3 — a single
cratering hit loses < 10% of the target and the survivor is the physical
answer. What *is* recorded is a `DamageState` side table
(`BTreeMap<BodyId, DamageRecord>`, `#[serde(default)]`, as for `ContactState`):

- On every non-ship contact that reaches the ladder: `record.accumulated_q_ratio
  += Q_R / Q*_RD` for the *lighter* body (the one at risk), and a
  `DamageEvent` (pair, `toi_s`, `Q_R`, `Q*_RD`, ratio, outcome) is emitted in
  the same order as `ContactEvent`s. This is the "contact → damage" link the
  demo/HUD needs, and it costs nothing when no breakup occurs.
- **Accumulation alone never breaks a body.** If a future version wants
  cumulative-erosion breakups, the rule must be `accumulated ≥ 1.0` evaluated
  *at a contact* (not per substep, so the seed and event are well-defined),
  using the universal law with the accumulated ratio. Do not let damage tick
  upward on a timer — there is no continuous damage source in the kernel.
- `DamageRecord` is cleared when its body is removed/merged/broken up
  (`world.remove` already prunes `contact_state`; the same hook prunes damage
  and tidal state). A survivor of a merge inherits the *heavier* parent's
  record, mirroring merge survivor selection.

### 3.4 What actually shatters in this system

Using the equal-mass principal curve only as an *order-of-magnitude* reference
(`c* = 5`, gravity regime; real thresholds for disparate pairs are higher via
§3.1 corrections):

| Pair | `Q*` scale (equal-mass ref.) | Typical `V_rel` | Verdict |
|---|---|---|---|
| Belt asteroid (10⁹–10¹² kg) → planet (8×10²³–5×10²⁵ kg) | 10⁷–10⁸ J/kg | ≤ 10⁵ m/s | `Q_R/Q* ≲ 10⁻⁸` even at 1000 km/s. **Always merge.** The entire belt is harmless to planets. |
| Moon–moon (10¹⁸ kg each) | ~3×10³ J/kg | 1–6 km/s (orbital) | `Q_R/Q* ~ 10–10³`. **Super-catastrophic** on head-on contact. |
| Dwarf–dwarf (10¹⁸ kg) | ~3×10³ J/kg | 1–10 km/s | Same as moon–moon: shatter, not merge. |
| Planet–planet (equal-ish) | ~3×10⁷ J/kg (Veyra scale) | 10–30 km/s (circumbinary orbital) | Near threshold: ratio of order unity. This is the only *planet-destroying* regime in the system, and it is the one a naive energy threshold would get wrong by mass ratio. |
| Asteroid → moon | Moon `Q*` raised by γ-correction (projectile ≪ target) | 1–6 km/s | Usually cratering/merge; shatter only for large asteroids at high speed. Must use the γ-corrected `Q*`, not the equal-mass value. |

The practical consequence: **today's unconditional merge is wrong exactly
where it matters** — moon–moon, dwarf–dwarf, and planet–planet collisions,
which are the collisions a destruction demo wants to show. The belt-asteroid
case that dominates the body count is correctly merged by both models.

## 4. Breakup: contact → damage → N debris bodies

### 4.1 Placement in the solver

```
advance_with_contacts
  ├─ enforce_active_contacts (existing)
  ├─ tidal pass (§2.4)          ← new, before any trial
  └─ loop: trial-integrate → earliest TOI → rewind to s* → resolve_hit
        ├─ (existing) ship / impulse cases
        ├─ (new) destruction ladder (§3.2) → breakup (§4.2–4.4) or merge
        └─ loop on remainder (max_contacts_per_substep, saturated unchanged)
```

A breakup inside `resolve_hit` is atomic: both parents are removed and all
fragments (plus the remnant) are inserted before `resolve_hit` returns, so the
remainder loop's next trial sees a consistent world. A partial spawn followed
by saturation would leave mass created or destroyed; saturation may only ever
discard *time*, never a half-finished breakup.

New event types are additive: `ContactOutcome::Breakup { remnant, fragments,
q_ratio, remnant_mass_fraction }` on the existing `ContactEvent` (which
already carries `toi_s`, `point`, `normal`, `relative_speed`, `normal_speed`),
and a separate `TidalBreakupEvent` in a new `tidal_events` field on
`ContactStepResult`. `ContactStepResult` is not serialised, so the new field
is safe; `ContactOutcome` gains a variant, so every exhaustive `match` on it
in the tree must be updated — that is the intended forcing function, not an
accident.

### 4.2 Mass partition

- `M_lr` from the universal law (§3.1) for partial disruption, clamped to
  `[0.1, 0.9] · M_tot` (the regime's definition); for super-catastrophic,
  `M_lr = 0.1 · M_tot` for the largest fragment and no "remnant" role.
- The remainder `M_debris = M_tot − M_lr` is split into `N` fragments by a
  fixed geometric sequence (ratio ~3 between successive fragments, largest
  first), **normalised in fixed order**: generate `N − 1` masses, then set the
  last fragment's mass to `M_debris − Σ previous`. This makes mass
  conservation exact to the order of summation, not approximate — there is
  no rounding residue to absorb into the remnant.
- `N` (see §4.5 for caps): start from the debris fraction,
  `N = clamp(⌈4 · M_debris / M_tot⌉, 2, max_debris_per_event)`, i.e. 2
  fragments for a marginal hit up to the cap for a super-catastrophic one.
  A marginal `0.1 ≤ ratio < 0.2` hit therefore yields 2 fragments — visible
  erosion without a debris explosion.
- Minimum fragment mass: `max(1e9 kg, M_parent / 64)`. The 10⁹ kg floor is
  `MIN_GRAVITATING_MASS` from `system.rs` (the n-body threshold: below it a
  body is visual-only in this project). The 1/64 floor bounds the fragment
  count for a single parent and prevents a moon from becoming 10⁶ dust grains.
  If the geometric sequence would push a fragment below the floor, that mass
  is folded into the *largest* fragment (not dropped) and `N` is reduced.
  **Never spawn a body below the floor, and never drop mass silently.**
- Radii from the remnant parent's bulk density: `r_f = r_parent ·
  (m_f / m_parent)^(1/3)`, so volume is conserved fragment-by-fragment.
  Minimum radius 100 m (below the smallest asteroid, 1.5 km; well above the
  10 m softening, so fragments are real colliders, not softened points).
  If a fragment's mass-derived radius is below 100 m, the floor-mass rule
  above already prevents it; assert it in tests rather than clamping radius
  independently (clamping radius without changing mass would corrupt density).
- Fragment kind: `Kind::Asteroid` for all collisional debris, regardless of
  parent kind. A fragment of a planet is not a `Planet` — it has no orbit
  table, no moons, and counting it as one would break `composition_counts`
  and the soak's planet-count assertion. Tidal fragments take the satellite's
  kind (`Moon` stays `Moon`) only if the satellite was a `Moon`; otherwise
  `Asteroid`. Names: `"{survivor} Debris {k}"` / `"{satellite} Ring {k}"`,
  deterministic from parent name and fragment index.

### 4.3 Momentum conservation — remnant solved last

1. Compute the pair barycentre position `p_c` and total momentum `P_tot`
   from the TOI state (the same mass-weighted formulas `world.merge` uses).
2. Generate fragment masses (§4.2), positions (§4.4), and velocities (§4.4)
   in fixed `k = 0..N` order. Fragments get velocities relative to the pair
   barycentric velocity `v_c = P_tot / M_tot`.
3. **Only then** set the remnant: mass `M_lr`, position `p_c` (the barycentre
   — the same choice `merge` makes, so the pair's centre of mass is
   unchanged by the split), and velocity
   `v_remnant = (P_tot − Σ_k m_k v_k) / M_lr`, summed in `k` order.
4. The result conserves total linear momentum to f64 roundoff (residual
   `≤ ~1e-12` relative, the same bound `body_body_merge_conserves_momentum`
   uses) and total mass exactly by construction. Kinetic energy is *not*
   conserved — fragment kinetic energy is created by the impact, exactly as
   merge destroys it. Do not assert energy conservation on breakup tests.
5. The remnant keeps the heavier parent's `BodyId`, name, and kind (tie:
   lower `BodyId`, mirroring `merge`). The other parent is removed via
   `world.remove` (which prunes contact/damage/tidal records and releases
   attachments). If the heavier parent was a docked carrier, children are
   released by `remove`/`merge` semantics and must be re-projected after the
   split, as `advance_with_contacts` already does after `resolve_hit`.
   **Breaking up a body with docked children is prohibited in v0.3**: if
   either parent is a carrier with live attachments, fall back to the merge
   path (which handles carrier removal) and emit the damage event only.
   This avoids inventing child-orphan rules for a case the demo never hits.

### 4.4 Positions and velocities of fragments

- **Collisional:** fragment `k` is placed on a shell around `p_c` at
  `|p_k − p_c| = r_remnant + r_k + clearance`, `clearance = 0.25 · (r_a + r_b)`
  (minimum separation, so no fragment starts inside the remnant or inside
  another fragment — check pairwise and, on overlap, increase the shell
  radius deterministically rather than re-rolling). Directions are a
  **golden-angle spiral** in a basis built from the contact normal:
  `z_k = 1 − 2(k + ½)/N`, `φ_k = k · 2.399963`, then mapped through
  `(normal, any-perpendicular, cross)` with the perpendicular chosen by a
  fixed rule (largest component of `normal` replaced by the axis). No RNG is
  needed for directions, which removes a whole class of rejection-sampling
  nondeterminism. Velocities: `v_k = v_c + Δv_k`, with `Δv_k` along the
  fragment direction (outward) plus a tangential component, magnitude
  `s_k · V_esc,mutual` where `s_k ∈ [0.7, 1.3]` is the seeded draw (§4.6).
  The outward radial bias is what prevents the shell from immediately
  re-colliding on the next trial; fragments slower than mutual escape
  reaccumulate physically on later substeps (acceptable — that *is* the
  LS12 reaccumulation regime), fragments faster escape.
- **Tidal:** fragments stay bound to the primary. Positions on a ring at the
  breakup distance `d` (the satellite's distance at trigger), angular offsets
  by the same golden-angle spiral in the orbit plane (normal = satellite
  relative velocity direction, tangential = `normal × radial`). Velocities:
  primary velocity + circular-orbit velocity about the primary at distance
  `d`, perturbed tangentially by `±0.15 · v_circ` (seeded), so the ring is
  slightly eccentric but bound. A tidal breakup that flings fragments
  unbound is a bug — the fragments are ring material, not ejecta.
- Fragments spawned in a substep are **excluded from new-contact queries for
  the remainder of that substep** (a local set in `advance_with_contacts`,
  not serialised state). Without this, a fragment placed on a shell can
  re-hit the remnant in the same remainder loop and either merge back
  (net effect: nothing happened, but events fire) or trigger a second
  breakup of a body that did not exist at substep start. Next substep they
  are ordinary bodies. This mirrors the existing `contact_state` hysteresis
  idea, scoped to one substep because the shell separation already guarantees
  they are not *in* contact.

### 4.5 Debris budget — the trap

The trap is that mass conservation and body count pull in opposite
directions, and either naive rule destroys the simulation:

- **"Spawn as many fragments as the mass allows"** (min mass 10⁹ kg) turns a
  5×10¹⁸ kg moon into up to 5×10⁹ bodies. The `O(N²)` force loop
  (`force.rs`) and the all-pairs contact scan go from 32,131 pairs at
  N = 254 to 124,750 at N = 500 and ~500,000 at N = 1000 — a 3.9× and 15.5×
  cost multiplier for one event. `max_contacts_per_substep = 4` is also
  exceeded by a debris cloud's first contact burst, so the solver saturates
  and discards the remainder of the substep on every step until the cloud
  disperses.
- **"Cap the count and drop the excess mass"** breaks the momentum/mass
  invariants every other test in the tree asserts, and makes the result
  depend on how many fragments happened to fit — a silent, order-dependent
  mass leak.
- **"Cap the count and merge fragments back into the remnant"** is correct
  but only if checked *before* the parents are removed; checking after
  means spawning bodies that are then immediately deleted (wasted work,
  misleading events, and a window where `next_id` and the body list are
  inconsistent).

Rules (all in `DestructionConfig`, defaults below, checked in this order
before any mutation):

| Knob | Default | Meaning |
|---|---|---|
| `max_debris_per_event` | 8 | Fragment count cap for one breakup. |
| `max_live_bodies` | 400 | Global cap on `world.bodies.len()` after the event. |
| `max_debris_per_substep` | 1 (tidal), 1 per contact (collisional) | One breakup event class per substep; the contact loop already bounds resolutions at 4. |
| `min_fragment_mass_kg` | 10⁹ | `MIN_GRAVITATING_MASS`; below it a body is visual-only, not a physics body. |
| `min_fragment_mass_fraction` | 1/64 of parent | Per-parent count bound independent of the absolute floor. |

When `max_live_bodies` would be exceeded, the breakup **degrades to the
existing merge path** (momentum and mass conserved, no fragments) and emits
a `DamageEvent` with outcome `BudgetExhausted` instead of a breakup event.
When only `max_debris_per_event` is hit, fragments are merged into the
largest fragment (mass conserved, `N` reduced) and the breakup proceeds.
Visual debris (the ~2,000 instanced rocks of ADR-0008 / `lod.rs`) is
presentation only and is never promoted into the physics budget; a breakup
may *also* spawn visual debris for the renderer, but that is engine-side
and must not feed back into `world.bodies`.

### 4.6 Determinism rule

> **Breakup seed = integer hash of `(min_id, max_id, world.step_count)` for
> collisions, `(satellite_id, world.step_count)` for tidal events. The RNG
> is a local, integer-only xorshift64\* (as in `system.rs` and the
> `collision.rs` tests) seeded from that hash, used only for the scalar
> magnitudes `s_k` in §4.4. Directions are golden-angle, not random. No RNG
> state is stored.**

Why this exact form:

- `world.step_count` is the only clock that is (a) monotonic, (b) part of
  serialised state, and (c) not advanced until the end of the substep being
  computed — so the seed is well-defined at the moment of the breakup and
  identical on replay from a snapshot. `sim_time_s` is *not* used: it
  accumulates f64 rounding and differs for runs that reach the same step
  count via different `dt` history (see `determinism.md` §1).
- `min_id, max_id` (canonical pair order, as in `contact.rs`) make the seed
  independent of which body the scan visited first and of `Vec` order.
  Two bodies breaking in the same substep get different seeds; the same
  pair breaking at different steps gets different seeds; a body that is
  removed and a new body spawned never share an id (`next_id` monotonic),
  so no seed is ever reused for a different physical event.
- Mixing must be integer-only (shifts, xor, `wrapping_mul` by the
  xorshift64\* constant `0x2545_F491_4F6C_DD1D`, as in `system.rs::Rng`).
  `next_f64` takes the top 53 bits over 2⁵³ (exact). No `ln`/`exp`/`sin`/
  `cos` in the fragment path — those are libm-dependent across platforms
  (`determinism.md` §6). The golden-angle direction uses a precomputed
  decimal constant `2.399963229728653` (π·(3−√5)) and one `sin`/`cos` pair
  per fragment — if even that is considered too libm-sensitive for the
  bitwise contract, evaluate the spiral with integer fixed-point
  precomputation; the spec requires only that the *same* evaluation be used
  on both sides of a replay test, which a single binary guarantees.
- Fragment generation iterates `k` in fixed order, draws in fixed order,
  and appends to `world.bodies` in that order. `DamageState`/`TidalRecord`
  are `BTreeMap`s; no `HashMap`/`HashSet` may be iterated anywhere in the
  breakup path (`determinism.md` §3: `RandomState` is per-process, so a
  hash-iteration bug passes in-process double-runs and fails across
  processes).
- Acceptance test (mirrors `determinism.md` §7): build the same two-body
  world twice, step each to a shattering contact, and require `to_bits()`
  equality of every `Body` field, the ordered id list, `next_id`,
  `step_count`, and the full event list — then again after a
  serialise→load at a substep boundary. A breakup that passes the first
  check but fails the second has unserialised state (usually
  `last_outside` or the damage record).

## 5. Exclusions and interactions

1. **Ships:** no damage, no breakup from the planetary path. Ship–body
   contacts keep the impulse response; ADR-0010's damage resolver reads the
   event's `point`/`normal`/`relative_speed` and owns hull/module loss.
   A ship hitting a moon at 100 m/s must not shatter the moon: the ladder's
   first row excludes it, and `Q_R` for a 10⁹ kg ship against a 10¹⁸ kg
   moon is ~10⁻⁹ of `Q*_RD` anyway.
2. **Docked children:** excluded from Roche checks and from breakup
   (carrier-with-children falls back to merge, §4.3). Attachment state is
   released by `world.remove`/`merge`; breakup must call the same path.
3. **Stars:** primaries only. A star inside another star's Roche limit is a
   different (stellar-merger) problem with no strengthless-fluid model;
   the more-massive rule plus `Kind::Star` exclusion from satellite roles
   keeps v0.3 honest about its limits.
4. **Visual-only bodies:** `radius ≤ 0` or non-finite → no collider
   (`collider_of`), no contact, no damage. They are not Roche satellites
   either: a visual rock has no self-gravity model, so checking it would
   shred decoration. Require `mass > 0` and finite `radius > 0` for both
   roles.
5. **Energy bookkeeping:** merges and breakups both break kinetic-energy
   conservation by design. Any test asserting energy drift must either
   exclude substeps containing a `Breakup`/`Merge` event or assert only
   momentum and mass. The 2-hour soak (`stability_2h`) asserts body count
   and planet count are constant — it will fail, correctly, the first time
   a breakup fires, and must be re-scoped (count *mass* conserved, not
   bodies) before destruction is enabled in it.
6. **Relativistic speeds:** `Q_R` uses Newtonian `½μV²` as LS12 does. A
   0.9c ship impact is excluded by rule 1; a 0.9c *asteroid* (not in the
   demo) would be mis-modelled. Document the `V_rel ≪ c` assumption in the
   config; do not add a relativistic correction until the relativistic
   dynamics work (`docs/research/relativistic.md`) lands.

## 6. Implementation order and tests

1. **Criterion helpers only** (pure functions of two `Body`s): Roche distance
   (mass/radius form), `Q_R`, `Q*_RD` (principal curve + γ/angle corrections),
   universal-law remnant. Tests: fluid/rigid ratio against hand-computed
   values; `Q*_RD,γ=1` for a 10¹² kg and a 10¹⁸ kg body against the LS12
   principal curve; `Q_R/Q*` for the §3.4 table (belt→planet ≪ 1,
   moon–moon ≫ 1).
2. **Pocket-system audit test:** assert the §2.3 table's *bounds* (every
   moon's `d/d_R,fluid < 0.2`) so a future content change that moves a moon
   outside the limit fails loudly instead of silently arming the tidal
   path. This test pins the "all inside" fact that §2.4 exists because of.
3. **Collision breakup in `resolve_hit`** (ladder + mass partition +
   momentum-last remnant), with the seeded fragment generator. Tests:
   mass conserved to the ulp, momentum to 1e-12 relative, remnant fraction
   from the universal law at `Q_R/Q* ∈ {0.1, 0.5, 1.0, 1.8}`, super-catastrophic
   largest ≤ 10%, sub-escape merge, ship exclusion, budget-exhausted
   degrades to merge, two-run bitwise equality including after
   serialise→load.
4. **Tidal pass** (crossing-armed, one per substep). Tests: body born inside
   never breaks; body placed outside then moved inside breaks exactly once;
   fragments bound to the primary (specific energy < 0 about it); ring
   fragments do not re-break in the same substep.
5. **Soak re-scope:** `stability_2h` gains a mass-conservation assertion and
   drops the body-count assertion when destruction is enabled; the default
   run (destruction off / unarmed moons) must remain byte-identical to the
   pre-destruction baseline — `advance_with_contacts` with no qualifying
   pair must be bitwise identical to `world.step`, as the existing
   `no_contact_matches_plain_step_bitwise` test requires.

## 7. Open questions (do not block v0.3.0)

- **Content fix (§2.3):** rebalanced densities, or accept unarmed initial
  moons? The physics spec is correct under either; the demo-system claim
  cannot survive both.
- **Strength model:** per-kind constants vs. a `material` field on `Body`.
  The latter is the right long-term answer and is a serde-breaking change
  that should ride with ADR-0007's snapshot version bump.
- **Reaccumulation:** fragments below mutual escape velocity will merge back
  over later substeps. Is that desired (physical) or should debris be
  marked non-merging for a dwell period (gameplay)? The substep-spawn
  exclusion (§4.4) already prevents same-substep re-merging; a longer dwell
  needs serialised state and is deferred.
- **Fragment size distribution:** the geometric sequence in §4.2 is a
  stand-in for the LS12 power-law fragment distribution. Replace it only
  when a test shows the shape matters; the budget caps bound the damage
  either way.

## 8. Sources

- Roche, E. (1877). "Théorie de la pesanteur dans l'intérieur d'un
  ellipsoïde homogène et en rotation" — classical fluid Roche limit.
  Fluid coefficient 2.44: Roche radius, University of Texas (Farside)
  lecture notes, <https://farside.ph.utexas.edu/teaching/336k/lectures/node112.html>;
  rigid 1.26 / refined 1.44: <https://www.mathscinotes.com/2016/03/roche-limit-examples/>;
  density-form summary: <https://en.wikipedia.org/wiki/Roche_limit>.
- Leinhardt, Z. M. & Ogilvie, G. I. (2012). "Tidal disruption of satellites
  and formation of narrow rings", *MNRAS* 424, 1419–1431.
  <https://doi.org/10.1111/j.1365-2966.2012.21328.x> — migrating rubble
  piles disrupted inside the Roche limit.
- Leinhardt, Z. M. & Stewart, S. T. (2012). "Collisions between
  gravity-dominated bodies. I. Outcome regimes and scaling laws", *ApJ*
  745, 79. <https://doi.org/10.1088/0004-637X/745/1/79> (arXiv:1106.6084) —
  `Q_R`, `Q*_RD`, principal disruption curve `Q*_RD,γ=1 = c*·(4/5)πρ₁GR_C1²`,
  `c* ≈ 5 ± 2`, `μ̄ ≈ 0.37`, universal law `M_lr/M_tot = 1 − ½(Q_R/Q*_RD)`,
  strength/gravity transition at a few 100 m to a few km.
- Stewart, S. T. & Leinhardt, Z. M. (2012). "Collisions between
  gravity-dominated bodies. II. The diversity of impact outcomes", *ApJ*
  745, 80 (arXiv:1109.4588) — below mutual escape velocity, perfect merging.
- Housen, K. R. & Holsapple, K. A. (1990). "Scaling of impact cratering
  outcomes. I. Dimensionless groups and scaling of point source strength
  cratering", *JGR* 95 — π-scaling, strength vs. gravity regimes (via LS12
  §III, Eq. 3).
- Benz, W. & Asphaug, E. (1999). "Catastrophic disruption of asteroids",
  *ARA&A* 37, 547 — SPH disruption thresholds, `Q*_D` definition
  (largest remnant = 50% of target).
- Gabriel, T. S. J., Jackson, A. P. & Asphaug, E. I. et al. (2020).
  "Gravity-dominated collisions: a model for the largest remnant masses",
  *MNRAS* 495 — modern largest-remnant fits used to cross-check §3.1.
- Project contracts: `docs/adr/0006-contacts-and-attachments.md` §1
  (merge/impulse, hysteresis, determinism), `docs/research/determinism.md`
  (fixed-step, integer-only RNG, serialised side tables),
  `docs/research/collider-shapes.md` §4.2 (debris must stay spheres),
  `docs/adr/0010-ship-modules.md` (ship damage ownership),
  `docs/demo-system.md` and `crates/stellar-demo/src/system.rs` (planet
  table, moon density/orbit ranges, `MIN_GRAVITATING_MASS`).
