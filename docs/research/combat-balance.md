# Combat balance: Newtonian phasers, torpedoes, shields, and tracking

**Status:** Research brief / design recommendation. No engine code.
**Scope:** Balance and feel for the v0.3 combat items in `requirements.md`
(shields, phasers, torpedoes, destructible modular ships), as frozen by
ADR-0010. This document supplies the *numbers and models*; it does not
re-decide architecture.
**Inputs read:** `docs/adr/0010-ship-modules.md` (authoritative),
`docs/research/ship-modules.md` (pre-ADR research; see §0 for where it
loses), `crates/stellar-demo/src/intent.rs` (`THRUST = 3000 m/s²`),
`docs/research/ship-modules.md` §1 for the existing flagship scale
(mass 1.5e9 kg, radius 20 m).

## 0. Authority and reconciliation

ADR-0010 supersedes `ship-modules.md` where they disagree. This brief
follows ADR-0010 on the load-bearing choices and flags the rest:

| Topic | ADR-0010 (adopted here) | `ship-modules.md` (rejected/deferred) |
|---|---|---|
| Phaser propagation | Hitscan ray at substep boundary; travel time is renderer-only | Finite-speed `BeamShot` at 5,000 m/s with TOI propagation |
| Shield facings | 4 (Fore/Aft/Port/Starboard) | 6 (adds dorsal/ventral) |
| Shield absorption | Full absorption, overflow continues to hull/module | Fractional absorption by damage type (0.85 energy, etc.) |
| Armour layer | None in v0.3 | Shield → armour → structural HP pipeline |
| Shield-generator bleed | None | Hits tick damage onto the generator |
| Torpedoes | Real `Body`s, contact detonation via frozen solver | Same, plus proximity fuse (deferred here to v0.4) |

Consequences for balance: phaser damage is *never* dodged by outrunning
a beam (there is no beam in physics); torpedoes are the only weapon
whose hit is genuinely contested by manoeuvre (§4). Shield numbers are
tuned against **overflow**, not fractional leakage.

All numbers below are content defaults, not physics constants. They are
chosen to be consistent with ADR-0010 §7 (shield 1000/facing, regen
50/s, delay 3.0 s, phaser range 1e7 m, ~25 damage / 0.2 s) and scaled
from the two reference classes in §6. Where a number is new, it is
marked *(new)*.

---

## 1. Phaser damage falloff with range

### 1.1 Model: piecewise-linear, deliberately not inverse-square

A physical directed-energy beam spreads by diffraction, so flux falls
approximately as 1/r² once the beam diverges [6][7]. Used literally,
that kills the weapon: normalising full damage at 2e5 m gives 4% at
2e6 m and 0.4% at 1e7 m — a 25-damage phaser does 0.1 damage at the
ADR's maximum range. The game therefore uses a **linear-in-range
falloff** between a full-damage knee and the hard range cutoff:

```
f(r) = 1.0                                              r <= 2.0e5 m
f(r) = 1 - 0.65 * (r - 2.0e5) / (1.0e7 - 2.0e5)        2.0e5 < r < 1.0e7 m
f(r) = 0.0   (out of range)                             r >= 1.0e7 m
raw_damage = base_damage * f(r)
```

`raw_damage` is what enters the `DamageEvent` (ADR-0010 §2.2) — falloff
is applied *before* shields, so a distant shot also does less shield
work. Falloff is a pure function of `range` at the substep boundary;
no RNG, no per-shot variance.

### 1.2 Falloff table

| Range | f(r) | Corvette bank (25 dmg) | Frigate bank (30 dmg) |
|---:|---:|---:|---:|
| 1.0e5 m | 1.000 | 25.0 | 30.0 |
| 2.0e5 m | 1.000 | 25.0 | 30.0 |
| 1.0e6 m | 0.947 | 23.7 | 28.4 |
| 3.0e6 m | 0.814 | 20.4 | 24.4 |
| 5.0e6 m | 0.682 | 17.1 | 20.5 |
| 8.0e6 m | 0.487 | 12.2 | 14.6 |
| 1.0e7 m | 0.350 → 0 beyond | 8.8 → 0 | 10.5 → 0 |

### 1.3 Why linear, and what it must not become

- **Linear** keeps long-range fire useful for shield attrition and
  module sniping at exposed facings while making close range ~3× more
  lethal per second. The 0.35 floor at maximum range means a shot at
  9.9e6 m still does something; the hard cutoff at 1e7 m is a
  fire-control limit, not a physics claim.
- **Not** a per-bank `min_range` (the Elite-style hard step at 500 m
  [5]) — a step makes the effective range a cliff and rewards hovering
  exactly on it. The knee at 2e5 m is soft by construction.
- **Not** inverse-square (see above). If a future design wants
  diffraction realism, it needs a much larger base damage and a
  shorter `max_range` (order 1e6 m), which is a different game scale
  than the pocket system ADR-0010 §7 assumes. Do not retrofit 1/r²
  onto these HP numbers.

Per-bank rate (ADR-0010 §7): corvette 25 dmg / 0.2 s = 125 dps;
frigate 30 dmg / 0.25 s = 120 dps. Forward-facing banks only (§6.2):
a corvette brings 2 banks to bear head-on, a frigate 2 of its 4.
Effective forward DPS at 1e6 m: corvette 237, frigate 227.

---

## 2. Torpedoes: speed, arm delay, and the burn cutoff

### 2.1 Numbers *(new unless noted)*

| Parameter | Corvette | Frigate |
|---|---:|---:|
| Dry mass | 1500 kg | 1500 kg |
| Radius | 1.0 m | 1.0 m |
| Launch separation velocity | +1500 m/s along launcher axis *(new)* | same |
| Burn acceleration | 2500 m/s² *(new)* | 2500 m/s² *(new)* |
| Burn cutoff (relative to shooter at launch) | 4500 m/s *(new)* | same |
| Turn rate (guidance) | 0.8 rad/s *(new)* | 0.8 rad/s *(new)* |
| Guidance | Proportional navigation, gain N = 3.5 *(new)* | same |
| Arm delay | 2.0 s *(new)* | 2.0 s *(new)* |
| Max lifetime | 60 s (ADR-0010 §7) | 60 s |
| Warhead `raw_damage` | 900 *(new)* | 1200 *(new)* |
| Tubes / reload | 2 tubes, 12 s/tube *(new)* | 4 tubes, 15 s/tube *(new)* |
| Max in flight per ship | 4 *(new)* | 8 *(new)* |

A 1500 kg torpedo is 0.25% of a corvette's mass and 0.1% of a
frigate's — negligible as a gravity source, but it is an ordinary
`Body` and enters the force loop like everything else
(`ship-modules.md` §5.2). No special case.

### 2.2 Newtonian speed rules (the important part)

- **Launch inherits the shooter's velocity.** A torpedo fired forward
  from a ship doing 20,000 m/s starts at 21,500 m/s absolute; fired
  astern it starts at 18,500 m/s and may *never* catch a target ahead
  of the shooter. There is no "torpedo speed" in the inertial frame —
  only speed relative to the shooter at launch and burn from there.
- **Burn cutoff, never a clamp.** Burn stops when speed *relative to
  the shooter's launch-frame velocity* reaches 4500 m/s. If the
  torpedo is pushed above cutoff by gravity or a contact, it coasts —
  it is not decelerated to the cap. This preserves the no-speed-limit
  invariant (ADR-0010 §2.2, `ship-modules.md` §5.2) while keeping
  normal engagements sane. A hard clamp would silently violate
  momentum conservation in the integrator.
- **Time to cutoff:** 4500 / 2500 = 1.8 s of burn, covering
  ~4,050 m from launch. After that the torpedo is a ballistic body
  with guidance steering only (steering writes `external_accel`
  perpendicular to velocity, capped by turn rate; see ADR-0010 §2.2).
- **Arm delay 2.0 s** is a physics fuse, not a UI timer: before
  `armed_at_s` the torpedo's `excluded_pairs` filter keeps it from
  detonating on its own launcher/hull, and contacts during the delay
  are ordinary impulses (ADR-0010 §2.2). 2.0 s at 1500 m/s separation
  puts the torpedo ~3,000 m clear — comfortably outside a 28–38 m
  hull sphere, so a well-fired torpedo cannot self-destruct, while a
  1 s delay would still leave ~1,500 m of margin against a hull that
  turns into its own shot. Do not shorten below 1.5 s without a
  dedicated regression test.

### 2.3 Why torpedoes are short-range weapons here

With a 4500 m/s relative cap and a target able to accelerate
laterally at up to 3000 m/s² (full thrust), a torpedo fired at 1e5 m
needs ~22 s to close (at 4500 m/s) during which a weaving target
displaces ~0.5 · 3000 · 22² ≈ 7.3e5 m — seven times the engagement
range. Long-range torpedoes are therefore a *forecasting* problem,
not a shooting problem: they work when fired from < 3e4 m, at a
target whose velocity vector is already committed (e.g. a ship in a
brake burn), or against a target whose facing is shield-down and
whose pilot is busy closing. Proportional navigation (commanded turn
∝ line-of-sight rate) is the right default because it drives LOS rate
to zero instead of chasing the target's position, which pure pursuit
cannot do against a manoeuvring target [1][2][3]. Pure pursuit is
retained only as a terminal fallback when the target is lost.

---

## 3. Shield recharge rates

### 3.1 Model (ADR-0010 §4, numbers tuned in §6)

- **4 facings**, each an independent pool: `charge`, `max_charge`,
  `regen_rate`, `recharge_delay_s`, `last_hit_s`. Facing is the
  dominant axis of the hit direction in hull-local space
  (ADR-0010 §4.3); ties break Fore > Aft > Port > Starboard.
- **Absorption is full, then overflow** (ADR-0010 §3.2 step 1):
  a hit subtracts from the facing charge up to the charge present;
  only the remainder reaches modules/hull. There is no fractional
  leakage in v0.3.
- **Recharge** advances once per logical substep, closed-form:
  `if sim_time - last_hit_s >= recharge_delay_s: charge += regen_rate * dt`
  (capped at `max_charge`). No transcendentals, no frame-rate
  dependence.
- **Emitter dependence:** one surviving, online `ShieldEmitter` per
  facing grants that facing's design `regen_rate`. Emitter destroyed
  or power-off ⇒ that facing's `regen_rate` = 0 and it holds its
  remaining charge (no fast decay). Regeneration starts from 0 —
  there is no "must be at max before regen" trap.

### 3.2 Numbers

| | Corvette | Frigate |
|---|---:|---:|
| `max_charge` per facing | 1000 (ADR-0010 §7) | 1500 *(new)* |
| `regen_rate` per facing | 50 /s (ADR-0010 §7) | 65 /s *(new)* |
| `recharge_delay_s` | 3.0 s (ADR-0010 §7) | 3.0 s |
| Recharge from 0 to full | 20.0 s | 23.1 s |
| Single-bank DPS (at knee) | 125 | 120 |

Design rule that falls out of these numbers: **one phaser bank
out-damages one facing's regen** (125 > 50, 120 > 65), so focused
fire always eventually drains a facing, while spread fire across two
facings drains neither. This is the intended shield tactic: concentrate
on one facing, accept that the defender can turn to present a fresh
facing (see §5). A torpedo (900/1200 raw) against a *full* facing
(1000/1500) is fully absorbed; against a drained facing it hits the
hull for full warhead damage. Torpedoes are therefore a
shield-down weapon, or a facing-drain weapon when fired in a salvo
of two (first torpedo drains, second — arriving within the 3.0 s
recharge delay — overflows). Do not raise warhead damage above
`max_charge` of the smallest facing without rebalancing §6: a
one-shot-through-shields torpedo collapses the phaser/torpedo role
split.

Shield-hit feedback must use the resulting `DamageEvent`, not the raw
`ContactEvent` — a torpedo absorbed by shields still transfers its
contact impulse to the hull (ADR-0010 §4.4). That is physical, not a
bug: the shield stops the warhead, not the momentum.

---

## 4. Hit probability vs relative velocity (tracking)

### 4.1 The determinism constraint comes first

**There are no hit rolls in v0.3.** ADR-0010 §3.2/§5: no RNG in
damage resolution; phaser hits are swept-ray queries at a substep
boundary, torpedo hits are contact-solver events. "Hit probability"
in this document therefore means two different, deterministic things:

1. **Phaser tracking quality** — a geometric predicate evaluated at
   fire time (does the bank have the target in arc, and has it slewed
   close enough?), and
2. **Torpedo capture forecast** — an analytic `P_hit` used by fire
   control/AI to decide *whether to fire at all*. The actual hit or
   miss is decided by integration and the contact solver.

Any future implementation that replaces either with `rng() < p` breaks
bitwise replay (ADR-0007) and must be rejected.

### 4.2 Phasers: a step function, smoothed only by slew lag

A hitscan ray evaluated against the target's swept substep chord
(ADR-0010 §2.1) hits if and only if the target is inside the bank's
mount arc and inside `max_range`. Relative velocity does **not**
enter the hit test directly — a target crossing at 50,000 m/s is hit
exactly as reliably as a stationary one, provided it is in arc. What
relative velocity changes is *whether the bank gets the shot*:

- **Required LOS rate** `ω_req = |v_rel,perp| / r` (perpendicular
  component of relative velocity over range). The bank slews toward
  the lead-predicted aim point at `traverse_rate` (corvette 0.9 rad/s,
  frigate 0.7 rad/s *(new)*) and fires only when angular error <
  0.0087 rad (0.5°).
- **Acquisition time** ≈ angular separation / traverse. A 1 rad
  separation costs 1.1 s (corvette) / 1.4 s (frigate) of slew during
  which the target may leave the arc. At pocket-system ranges
  `ω_req` itself is tiny (3,000 m/s at 1e6 m ⇒ 0.003 rad/s, ~0.3% of
  traverse), so traverse is *not* the binding constraint at range —
  arc coverage and the defender's ability to turn a fresh facing
  toward the shooter are. This is correct Newtonian behaviour and
  must not be "fixed" by adding a spurious accuracy roll: in a
  hitscan model with an in-arc target, the shot is a fact, not a
  probability.

Emergent hit *rate* over a duel is therefore the fraction of
substeps the target spends in arc with aim converged — a property of
both pilots' velocity vectors, measured, never rolled.

### 4.3 Torpedoes: capture forecast

Proportional navigation can capture only if the torpedo's turn
capability exceeds the target's crossing rate in the torpedo frame
[1][2]:

```
capture condition:  v_t * Ω  >  v_perp        (v_t = torpedo speed,
                                                Ω = turn rate,
                                                v_perp = target
                                                lateral speed)
```

Forecast hit probability (fire-control/AI planning only):

```
P_hit = clamp( 1 - (v_perp / (v_t * Ω))^2 * range / (range + 2.0e4),
               0, 0.9 )
```

With `v_t = 4500 m/s`, `Ω = 0.8 rad/s` ⇒ `v_t · Ω = 3600 m/s`:

| v_perp | 1.0e4 m | 5.0e4 m | 1.0e5 m | 3.0e5 m |
|---:|---:|---:|---:|---:|
| 1,000 m/s | 0.90 (cap) | 0.90 (cap) | 0.90 (cap) | 0.90 (cap) |
| 2,000 m/s | 0.85 | 0.79 | 0.76 | 0.72 |
| 3,000 m/s | 0.77 | 0.50 | 0.42 | 0.31 |
| 3,600 m/s | 0.67 | 0.29 | 0.17 | 0.07 |

The 0.9 cap acknowledges gravity curvature, arm-delay geometry, and
steering saturation that the forecast ignores. Firing at
`P_hit < 0.25` wastes a 12–15 s reload; AI should hold. The forecast
is a pure function of state at launch; the outcome is whatever the
contact solver reports.

### 4.4 Contrast with arcade shooters

Arcade games usually model "hit probability vs relative velocity" as a
spread cone growing with target speed, resolved by a random roll.
That hides the real Newtonian mechanism: in this sim the phaser's
misses come from *geometry over time* (arc, slew, facing), and the
torpedo's misses come from *insufficient turn authority against a
committed velocity vector*. Both are deterministic, inspectable, and
replayable — and both reward the same skill: firing when the
target's velocity vector is committed, not when it is merely visible.

---

## 5. Newtonian motion changes combat feel — and the trap

### 5.1 What is different from an arcade shooter

| Arcade | This sim (Newtonian, ADR-0003 integrator) |
|---|---|
| Velocity follows heading; ship stops when thrust stops | Thrust changes velocity only. Velocity persists indefinitely; heading and velocity are independent vectors |
| Speed cap / drag | No cap, no drag. Speed is a state, not a setting |
| Weapons aimed at the target's current position | Phaser: hitscan at fire instant (lead irrelevant). Torpedo: inherits shooter velocity, then burns — lead and closing geometry decide everything |
| Shield hit = no effect on motion | Shield absorption stops damage, **not momentum**: a shielded torpedo still impulses the hull (ADR-0010 §4.4) |
| Death = explosion, respawn | Mass ledger: modules subtract mass/volume, wreck inherits surviving mass and velocity (§7) |

Consequences a player must learn: stopping from 10,000 m/s at
3000 m/s² takes 3.3 s and 16,700 m; from 100,000 m/s it takes 33 s
and 1.7e6 m — a third of the phaser range. "Turning toward the
target" does not change where you are going. A head-on pass closes
at the *sum* of speeds; a chase closes at the *difference*, and a
target receding faster than your maximum speed can never be caught
by thrust alone (only by cutting across its velocity vector or by
gravity). Brachistochrone burns — accelerate, flip, decelerate — are
the honest replacement for arcade "brake" [4].

### 5.2 The Newtonian combat trap

**Balancing DPS in isolation makes combat unplayable, because in a
Newtonian sim the engagement is decided by velocity, not by damage
per second.** Three specific failure modes, all seen in real
Newtonian space games [4]:

1. **The runaway duel.** If the faster ship also has equal or better
   DPS, the fight never happens: the weaker ship simply flies away
   forever and the stronger cannot force an engagement. Mitigation
   used here: torpedoes (long reach, committed-velocity kills) and
   shield-facing mechanics (a fleeing ship presents its aft facing
   at reduced `max_charge`/regen if content authors it so — *not*
   adopted in v0.3; the mitigation in v0.3 is that both classes have
   the same `THRUST`, so neither out-accelerates the other, and the
   frigate's advantage is sustained DPS, not speed). Do not give one
   class a higher thrust acceleration without re-checking §6.
2. **The momentum anchor.** A ship that takes heavy damage but keeps
   50,000 m/s of velocity is not "slowed" — it is a wreck on rails.
   Players expect damage to slow a ship; Newtonian damage does not
   (except via the contact impulse and lost engine modules). Module
   loss is the *only* way damage changes acceleration, and only
   through the power cascade (ADR-0010 §3.2 step 4). If a designer
   wants damage to hurt motion, they must destroy engines — there is
   no drag shortcut.
3. **The invisible speed debt.** Because there is no speed cap, a
   pilot can accumulate 200,000 m/s over a minute of burning and
   discover they cannot stop, cannot turn the velocity vector
   quickly, and cannot be hit by their own torpedoes fired astern.
   The HUD must show velocity vector magnitude and direction, not
   just heading; fire control must warn when a torpedo's inherited
   velocity makes capture impossible (`P_hit` forecast, §4.3).

The design rule that avoids all three: **balance time-to-close and
time-to-kill together, at a stated initial geometry** (§6). A ship
that wins every DPS table but cannot close is not a better ship.

---

## 6. Reference duel: corvette vs frigate

### 6.1 Class specifications

Both classes use `THRUST = 3000 m/s²` base acceleration, scaled by
surviving-engine fraction (ADR-0010 §3.2). Masses sum exactly to the
class total (see §7).

**Corvette** — mass 6.0e8 kg, radius 28 m, volume 21,952 m³.
Shields: 1000/facing, regen 50/s, delay 3.0 s.
Phasers: 2 banks (25 dmg, 0.2 s cd, forward arc), traverse 0.9 rad/s.
Torpedoes: 1 launcher, 2 tubes, 12 s reload, 900 dmg, 4 ammo.

**Frigate** — mass 1.5e9 kg, radius 38 m, volume 54,872 m³
(matches the existing flagship mass in `ship-modules.md` §1).
Shields: 1500/facing, regen 65/s, delay 3.0 s.
Phasers: 4 banks (30 dmg, 0.25 s cd, 2 forward / 2 aft), traverse
0.7 rad/s. Torpedoes: 2 launchers, 4 tubes, 15 s reload, 1200 dmg,
8 ammo.

Hull HP: corvette 4000, frigate 9000 *(new)*. Module HP in §7.

### 6.2 Worked numbers (initial range 1.0e6 m, closing head-on)

Forward DPS at 1.0e6 m (falloff 0.947): corvette 237, frigate 227
(2 forward banks each — the frigate's 4th bank is aft-facing and
does nothing head-on).

| Scenario | Time to drain one facing | Time to kill hull (facing down) | Total, perfect fire |
|---|---:|---:|---:|
| Frigate → corvette | 1000/227 = 4.4 s | 4000/227 = 17.6 s | **22.0 s** |
| Corvette → frigate | 1500/237 = 6.3 s | 9000/237 = 38.0 s | **44.3 s** |

Perfect fire assumes the target holds one facing toward the shooter
and the shooter holds the arc — an upper bound, not an expectation.
With the defender weaving (lateral acceleration, turning a fresh
facing toward the attacker every ~8 s), effective tracking uptime
is roughly 40%, giving **~55 s (frigate → corvette)** and
**~110 s (corvette → frigate)**. The frigate wins the attrition
race about 2:1, but the corvette has time to (a) break off — both
ships accelerate identically, so a clean break is a matter of
velocity commitment, not raw speed — or (b) land torpedoes.

**Torpedo exchange:** one frigate torpedo (1200) vs a full corvette
facing (1000) overflows 200 into the hull — about 1 s of phaser
fire's worth. Two frigate torpedoes in a staggered salvo (second
arriving within the 3.0 s recharge delay) do 1200 + 1200 − 1000 =
1400 hull damage ≈ 6.2 s of phaser fire, for a 15 s reload. One
corvette torpedo (900) vs a full frigate facing (1500) is fully
absorbed; vs a drained facing it does 900 hull damage ≈ 3.8 s of
phaser fire. Torpedoes are therefore a *facing-management* weapon:
fire when the facing is down or when a second torpedo can beat the
recharge delay.

**Break-off check:** at 1.0e6 m initial range and a head-on closing
speed of 6,000 m/s (each ship at 3,000 m/s), the ships meet in
~167 s — longer than either perfect-fire TTK. The duel is decided
before the ships get close unless one pilot brakes early; a pilot
who holds full thrust head-on and fights at 5.0e5 m (falloff 0.71)
loses 29% of their damage rate. Optimal play is to close under
thrust, brake at ~2.0e5 m (full damage), and fight in the knee —
exactly the behaviour the falloff knee is designed to reward.

### 6.3 What would break this balance

- Raising frigate forward banks to 4 (DPS 455 at 1e6 m) halves the
  corvette's TTK to ~22 s perfect / ~55 s weaving — the frigate
  becomes a delete key and torpedoes become irrelevant. Keep 2
  forward.
- Dropping `recharge_delay_s` below 2.0 s makes torpedo salvos
  pointless (the facing regens 100+ between shots).
- Giving torpedoes a proximity fuse in v0.3 would raise `P_hit` at
  long range sharply; defer it (ADR-0010 §2.2/§6) or re-tune §4.3.

---

## 7. Damage-to-mass bookkeeping

### 7.1 The ledger (ADR-0010 §3.1, §1.3)

There is exactly one mass ledger. After any module loss, through
`apply_hull_edit` and nothing else:

```
body.mass   = core_mass + Σ dry_mass(surviving modules)
body.radius = cbrt(core_volume + Σ volume(surviving modules))
clear world.accel_cache   // is_valid_for checks position/softening, NOT mass
```

Position and velocity are **not** changed by module loss. Ejected
mass is treated as leaving at hull velocity: linear momentum is not
conserved (documented, ADR-0010 §3.1), and v0.3 spawns no physical
debris. If debris bodies are added later, the recoil rule is fixed:
`v_hull -= (m_debris / (m_hull + m_debris)) * (v_debris - v_hull)`.

`AccelCache` clearing is the trap: an edit that forgets it reuses
accelerations from the pre-destruction mass distribution and snapshot
replay diverges silently. Every test that destroys a module must
assert the cache is cold and replay is bitwise identical.

### 7.2 Module masses (sum to class total)

**Corvette — 6.0e8 kg, radius 28 m:**

| Module | Count | Mass each | Total | HP each |
|---|---:|---:|---:|---:|
| Hull (core) | 1 | 3.00e8 kg | 50.0% | 4000 |
| Reactor | 1 | 6.0e7 kg | 10.0% | 600 |
| Engine | 2 | 4.5e7 kg | 15.0% | 500 |
| ShieldEmitter | 4 | 1.5e7 kg | 10.0% | 300 |
| PhaserBank | 2 | 1.5e7 kg | 5.0% | 250 |
| TorpedoLauncher | 1 | 3.0e7 kg | 5.0% | 300 |
| Cargo | 1 | 3.0e7 kg | 5.0% | 200 |

**Frigate — 1.5e9 kg, radius 38 m:**

| Module | Count | Mass each | Total | HP each |
|---|---:|---:|---:|---:|
| Hull (core) | 1 | 7.50e8 kg | 50.0% | 9000 |
| Reactor | 1 | 1.50e8 kg | 10.0% | 1200 |
| Engine | 3 | 7.5e7 kg | 15.0% | 800 |
| ShieldEmitter | 4 | 3.75e7 kg | 10.0% | 500 |
| PhaserBank | 4 | 1.875e7 kg | 5.0% | 400 |
| TorpedoLauncher | 2 | 3.75e7 kg | 5.0% | 500 |
| Cargo | 1 | 7.5e7 kg | 5.0% | 400 |

HP is *not* proportional to mass: shield emitters and phaser banks
are fragile relative to their mass (they are the intended first
targets once a facing is down), while the hull core is over-built.
A corvette that loses both engines (15% of mass) keeps 6.0e8 − 9.0e7
= 5.1e8 kg and a radius of cbrt(0.85 × 21,952) ≈ 26.6 m, but its
acceleration falls to 0 — it coasts on its velocity vector, which is
the Newtonian point of §5.2.2.

### 7.3 Wreck mass

On hull destruction the wreck `Body` inherits
`core_mass + Σ dry_mass(surviving modules)` — the mass at the
moment of death, not the design mass — with position/velocity copied
bitwise (ADR-0010 §3.3). A frigate killed after losing all four
shield emitters and both torpedo launchers becomes a 1.5e9 × 0.85 =
1.275e9 kg wreck. Mass destroyed with the ship is exactly the mass
of modules already lost plus the hull core's own destruction; no
hidden mass appears or disappears in `remove`/`add`.

---

## 8. Determinism rule for hit resolution

The rule, stated once, binding on every implementation:

> **Hits are resolved only at logical substep boundaries, from
> f64 state, in a fixed total order, with no randomness. Phaser
> hits are swept-ray queries against the substep-start state;
> torpedo hits are contact-solver events carrying pre-impulse
> `relative_speed`. Damage events are sorted by `(toi_s, target
> BodyId, source id)` and applied to shields, then modules, in
> ascending `ModuleId` order. All iteration is over `BTreeMap`s.
> Snapshots are taken only at substep boundaries. Any mass or
> radius edit goes through `apply_hull_edit` and clears
> `AccelCache`.**

Consequences:

- **Warp invariance:** warp 1 vs warp 100 produce the same substep
  state sequence; fire control and guidance are evaluated per
  substep, never per render frame (ADR-0010 §5, §6 Wave 1 test
  `warp_invariance_of_combat_replay`).
- **Probability is never a roll.** §4's `P_hit` is a pure-function
  forecast for fire-control decisions. The hit itself is a
  geometric/contact fact. A stored counter-keyed PRNG may be added
  later for debris jitter, but never for hit resolution (ADR-0010
  §5).
- **No wall-clock time anywhere** in shield recharge, arm delay,
  cooldowns, or guidance. All timers compare against `sim_time_s`.
- **Renderer travel time is presentation only.** The visible beam
  delay (`range / c`, ADR-0010 §2.1) never feeds back into damage
  timing; damage applies at `t_fire`.

Acceptance tests (ADR-0010 §6, plus balance-specific): replay from a
snapshot taken before a module loss is bitwise identical; a shielded
torpedo contact still produces the contact impulse *and* a
shield-absorbed `DamageEvent`; `phaser_ray_hits_nearest_body_deterministically`
at two relative velocities (swept chord, not point query).

---

## 9. Consolidated parameter defaults

| Parameter | Corvette | Frigate | Source |
|---|---:|---:|---|
| Mass / radius | 6.0e8 kg / 28 m | 1.5e9 kg / 38 m | §6.1 *(new)* |
| Base acceleration | 3000 m/s² | 3000 m/s² | `intent.rs` `THRUST` |
| Hull HP | 4000 | 9000 | §6.1 *(new)* |
| Shield max / facing | 1000 | 1500 | ADR-0010 §7 / *(new)* |
| Shield regen / facing | 50/s | 65/s | ADR-0010 §7 / *(new)* |
| Shield recharge delay | 3.0 s | 3.0 s | ADR-0010 §7 |
| Phaser damage / cooldown | 25 / 0.2 s | 30 / 0.25 s | ADR-0010 §7 / *(new)* |
| Phaser max range / knee | 1.0e7 m / 2.0e5 m | same | ADR-0010 §7 / *(new)* |
| Phaser falloff floor | 0.35 | 0.35 | §1.1 *(new)* |
| Phaser traverse | 0.9 rad/s | 0.7 rad/s | §4.2 *(new)* |
| Torpedo damage | 900 | 1200 | §2.1 *(new)* |
| Torpedo burn / cutoff | 2500 m/s² / 4500 m/s rel. | same | §2.1 *(new)* |
| Torpedo arm delay / lifetime | 2.0 s / 60 s | same | §2.1 / ADR-0010 §7 |
| Torpedo turn / PN gain | 0.8 rad/s / 3.5 | same | §2.1 *(new)* |

## 10. Open decisions and deferred work

1. **Aft-facing shield penalty** (e.g. aft `max_charge` × 0.7) to
   punish pure flight-away tactics — not adopted; needs playtest
   evidence that §5.2.1 is actually a problem with equal thrust.
2. **Torpedo proximity fuse** and splash damage — deferred to v0.4
   (ADR-0010 §2.2/§6); both raise long-range torpedo effectiveness
   and require re-tuning §4.3.
3. **Shield-generator bleed and fractional absorption** from
   `ship-modules.md` §3–§4 — deferred; adopting either invalidates
   the overflow-based torpedo doctrine in §3.2.
4. **Fuel / burn budget.** No fuel exists in v0.3, so "time-to-close"
   is limited only by patience. A fuel budget is the cleanest lever
   if break-offs become too easy, and unlike a speed cap it does
   not break Newtonian invariants.
5. **Attitude integration** (ADR-0010 §6): facing selection and
   module hit geometry are only as good as the supplied `frame`;
   torque from off-axis hits is deferred.

## References

- [1] Murtaugh, S. A. & Criel, H. E., "Fundamentals of Proportional
  Navigation and Its Application to an Antisatellite Interceptor",
  *IEEE Trans. Aerospace & Electronic Systems*, 1966.
  https://doi.org/10.1109/taes.1966.4501905
- [2] Lee, S. et al., "Data-Driven Capturability Analysis for Pure
  Proportional Navigation Guidance Considering Target Maneuver",
  *Int. J. Aeronautical and Space Sciences*, 2021.
  https://link.springer.com/article/10.1007/s42405-021-00387-7
- [3] Kolon, C., "Testing Torpedos Part 2" (2021) — naive pursuit vs
  leading/proportional guidance against manoeuvring targets.
  https://carlkolon.com/2021/11/08/testingtorpedos2/
- [4] Jamison, B., "Modeling Newtonian Physics in Space" (2015) —
  momentum, no speed limit, honest deceleration burns.
  https://jmpdrv.com/2015/04/10/modeling-newtonian-physics-in-space/
- [5] Frontier Forums, "FD please answer this enquiry" (2018) —
  hard `min_range` falloff steps and why they read as cliffs.
  https://forums.frontier.co.uk/threads/fd-please-answer-this-enquiryive-touched-upon-this-before.460362/
- [6] Chung, W., "Space Weapons Intro", *Atomic Rockets* — laser
  diffraction and power falloff with distance.
  https://www.projectrho.com/public_html/rocket/spacegunintro.php
- [7] Frontier Forums, "Why do kinetic weapons have such low range
  in space?" (2016) — inverse-square laser flux vs unlimited
  kinetic range. https://forums.frontier.co.uk/threads/why-do-kinetic-weapons-have-such-low-range-in-space.235993/
- Project-internal: `docs/adr/0010-ship-modules.md` (authoritative),
  `docs/research/ship-modules.md`, `docs/adr/0003` (integrator),
  `docs/adr/0007-snapshot-schema.md` (determinism scope),
  `crates/stellar-demo/src/intent.rs` (`THRUST = 3000`).
