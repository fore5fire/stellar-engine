# Procedural Pocket Solar Systems — Research & Specification

Status: research/spec only. No engine code is changed by this document.
Baseline: `crates/stellar-demo/src/system.rs` (`build_pocket_system`,
seed 42) and `docs/demo-system.md`. Integration/validation reuses the
existing kernel and soak conventions in `docs/research/integrator.md`
(Yoshida-4, Plummer softening) and the `stability_2h` test in
`system.rs`.

## 1. Problem

Generate, from a seed, a pocket system that (a) looks interesting at
`t = 0` — an uneven binary, several recognisable planet types, moons,
a belt, dwarfs and comets, a ship parking orbit; and (b) survives
~2 hours of simulated time without visible collapse. "Survives" is
operationalised exactly as the hand-authored system already defines
it: 7200 s of integration, no escape beyond 2e9 m, no overlapping
pair, finite state, planet/body counts intact, total-energy drift
< 1e-3 (softened potential). Anything weaker is not a 2-hour system,
and anything stronger (e.g. Myr stability) is a different, much more
expensive product (§4.3).

The hand-authored builder is one point in this space, not a separate
code path. §7 makes seed 42 an archetype seed of the generator.

## 2. The central tension: long-term criteria reject the pocket system

The classical analytic criteria are long-term criteria. Applied
strictly, they reject the shipped system:

- **Holman–Wiegert (1999)** critical circumbinary semi-major axis,
  `a_c / a_bin = f(e_bin, μ)`, `μ = m₂/(m₁+m₂)`:

  ```
  a_c/a_bin = 1.60 + 5.10e − 2.22e² + 4.12μ − 4.27eμ − 5.09μ² + 4.61e²μ²
  ```

  For seed 42 (`μ = 0.20`, `e = 0.15`): `a_c/a_bin ≈ 2.81`, i.e.
  `a_c ≈ 6.6e8 m`. The innermost planet sits at `a/a_bin = 1.27`
  (HW factor 0.45) — deep inside the HW-unstable zone. HW's boundary
  is empirical, from restricted-three-body integrations over many
  binary periods; it predicts chaotic diffusion / ejection on those
  timescales, not collapse in one binary period. Pocket systems live
  for ~1 binary period (7200 s), so HW is a *longevity* criterion,
  not a *2-hour* criterion.

- **Mutual Hill spacing.** Seed 42's adjacent planets are only
  `Δa/R_H,mut = 4.1–5.7` (one pair 12.8), where the commonly used
  long-term packing rule is `Δa ≳ 8–10 R_H,mut`. Gladman's
  `2√3 ≈ 3.46 R_H,mut` is a topological Hill-stability threshold for
  two circular, coplanar planets — necessary, not sufficient for a
  multi-planet, eccentric, circumbinary chain.

- **Moon Hill fraction.** Domingos et al. (2006) give the prograde
  stability edge `a_E ≈ 0.4895 (1 − 1.0305e_p − 0.2738e_sat) R_H`.
  Seed 42's widest moon (Veyra, 8 R_p) sits at `0.53 R_H` — slightly
  beyond the long-term edge, again harmless over a 2-hour horizon.

**Consequence — two tiers, never conflated:**

| Tier | Purpose | Gates |
|---|---|---|
| `Pocket` (default) | Survive the 2 h soak, be interesting. | Calibrated short-horizon gates (§4.1–4.2), HW factor recorded as advisory only. |
| `LongLived` (opt-in) | Survive ≫ 2 h. | HW factor ≥ 1.1, `Δa ≥ 8 R_H,mut`, moon edge 0.4895 `R_H` (prograde). Expect low yield; rejection budget must grow. |

All `Pocket` hard gates below are chosen to *pass seed 42* (verified
numerically in §8). A gate that rejects seed 42 is a bug in the gate,
not evidence the seed is bad.

## 3. Parameter space

Pocket scale inherited from `docs/demo-system.md`: distances /1000,
masses /100 vs. real, densities ×10, planet periods ~2.9–15 h,
binary period ~2 h. All masses/radii in SI, as in `system.rs`.

| Parameter | `Pocket` range | Notes |
|---|---|---|
| Architecture | single (20%), binary (65%), hierarchical triple (15%) | Triple: inner binary + outer tertiary; see §4.4. |
| Total stellar mass `M*` | log-uniform 0.8e29 – 2.2e29 kg | Seed 42: 1.5e29. |
| Binary period `P_bin` | log-uniform 1 – 4 h (default anchor 2 h) | `a_bin` derived by Kepler's third law, never hand-picked — as in `system.rs`. |
| Mass ratio `q = m₂/m₁` | 0.15 – 0.5 (`μ = q/(1+q)`) | Primary always the more massive; radius from mass via a fixed mass–radius ladder (star-photometry convention). |
| `e_bin` | 0 – 0.25, default draw 0.10 – 0.18 | Above 0.3 the inner edge (§4.1) pushes planets out and starves the interesting zone. |
| Planet count | 4 – 7 | Type template by order (§3.1). |
| Planet period ratio | 1.18 – 1.45 per step, subject to Hill floor | Seed 42 ratios: 1.22–1.27. Outer period capped at 16 h, outer `a ≤ 1.0e9 m`. |
| Planet `e`, inclination | `e` 0 – 0.05, `\|i\| ≤ 3°` | Inner planet `e ≤ 0.02`. |
| Belt population | 150–250 asteroids (≥1e9 kg), 15–30 dwarfs, 6–10 comets | Same gravitating floor `MIN_GRAVITATING_MASS = 1e9 kg` as `system.rs`. |

### 3.1 Planet types by order

Rocky (5e23–3e24 kg, 2.4e5–3.5e5 m) → rocky/terrestrial →
gas giant (3e25–8e25 kg, 7e5–8.5e5 m, ≥3 moons) → ice giant
(1e25–3e25 kg, 5e5–7e5 m) → desert/cold world (5e24–2e25 kg,
3.5e5–5e5 m) → outer cold world. Fewer than 6 planets truncates the
template from the outside in; more than 6 repeats desert/cold.
Mass is derived from radius and a density draw (1200–2000 kg/m³
rocky, lower for gas giants), floored at the gravitating threshold —
the existing `mass_from_radius` pattern. The gas giant is mandatory
in `Pocket` mode: it is the moons/belt interest anchor and the only
planet guaranteed ≥3 moons.

## 4. Stability criteria (the analytic pre-filter)

These gates run before any integration. They reject cheaply; the
soak (§5) is the authority. All are computed from the *drawn*
elements, never from integrated state.

### 4.1 Circumbinary inner edge (binary → planets)

Hard gate (both must hold):

1. `a_inner(1 − e_inner) > a_bin(1 + e_bin) + margin`, with
   `margin = max(2.5e7 m, 0.10 a_bin)` — the existing
   `planet_periapsides_clear_of_binary_apastron` rule, generalised.
2. `a_inner ≥ 1.15 a_bin` — keeps the planet outside the binary's
   strong perturbation zone at periapsis passage. Seed 42: 1.27.

Advisory only: `HW factor = a_inner / a_c(e_bin, μ)`. Recorded in
provenance (§6); `Pocket` accepts any factor, `LongLived` requires
≥ 1.1. A planet *inside* the binary (s-type, around one star) is out
of scope: pocket systems are p-type only, matching `system.rs`.

### 4.2 Planet–planet spacing (mutual Hill radii)

For adjacent planets, mutual Hill radius about the stellar barycentre:

```
R_H,mut = ((m_i + m_{i+1}) / (3 M*))^(1/3) · (a_i + a_{i+1}) / 2
```

Hard gates (`Pocket`):

- `Δa = a_{i+1} − a_i ≥ 4.0 R_H,mut` (Gladman's `2√3 ≈ 3.46` plus a
  15% buffer; seed 42 minimum is 4.1).
- Non-crossing with margin: `a_{i+1}(1−e_{i+1}) − a_i(1+e_i) ≥ 2.0 R_H,mut`
  (seed 42 minimum is 2.8).
- Generation is sequential: draw `a_{i+1}` from the Hill floor
  upward, never place a planet and then check. If the Hill floor
  exceeds the period-ratio cap, the planet is dropped and the chain
  ends — a 4-planet wide system beats a 7-planet packed one.

`LongLived` raises the first gate to `Δa ≥ 8 R_H,mut`. Eccentricity
and inclination weaken every Hill argument (Chambers, Wetherill &
Boss 1996); the `e ≤ 0.05`, `\|i\| ≤ 3°` caps are part of the
criterion, not decoration. Kratter et al. (2013) show circumbinary
packing is *tighter* than single-star packing at fixed `R_H,mut`
because the binary pumps eccentricities; the soak catches what the
spacing rule misses.

### 4.3 Belts, dwarfs, comets

- **Asteroid belt:** in the widest adjacent-planet gap (by
  `gap/R_H,mut`), if it can hold `a(1+e) ≤ a_out(1−e_out) − 0.5 R_H,mut`
  and `a(1−e) ≥ a_in(1+e_in) + 0.5 R_H,mut`; else an outer belt
  beyond the outermost apastron + `2 R_H,mut`. Sample `a` in the
  feasible interval and `e ≤ min(0.03, 0.4·gap_width/a_mid)`, then
  re-check periapsis/apastron containment per body (draw-and-reject
  within the stage, not after the fact).
- **Dwarfs:** Kuiper-like `e ≤ 0.08` in `a ∈ [1.2 a_outer, 1.6 a_outer]`
  plus scattered `e` 0.25–0.45, with the hard floor
  `a(1−e) ≥ a_inner(1−e_inner)` (never inside the inner planet).
- **Comets:** sample perihelion `q ≥ a_bin(1+e_bin) + margin` and
  aphelion `Q ≥ 2q`, derive `a, e` from `(q, Q)` exactly as
  `system.rs` does; require `e > 0.1`.

### 4.4 Moons (Hill sphere + Roche floor)

Planet Hill radius `R_H = a_p (m_p / (3 M*))^(1/3)`. Hard gates:

- Prograde (default): `a_moon ≤ 0.55 R_H` — a short-horizon relaxation
  of Domingos et al.'s 0.4895 edge, calibrated to seed 42 (0.53).
  `LongLived` uses 0.4895 with the full
  `(1 − 1.0305e_p − 0.2738e_sat)` correction.
- Retrograde (optional, ≤1 per planet): `a_moon ≤ 0.85 R_H`
  (Domingos retrograde edge 0.9309, relaxed the same way).
- Inner floor: `a_moon ≥ 3.5 R_p` (existing test) and
  `≥ 1.5 × r_Roche,fluid`, `r_Roche ≈ 2.44 R_p (ρ_p/ρ_moon)^(1/3)`
  (Eggleton 1983) — one flagged moon per system may sit at
  1.2× Roche for a future destruction demo, flagged in the spec,
  never by default.
- Moon–moon: sorted distinct `a`, ratio ≥ 1.25 between neighbours,
  phases separated ≥ 60° at `t = 0`; circular (`e = 0`), as in
  `system.rs`. Moon mass from radius/density, floored at 1e9 kg.

### 4.5 Multiples

- **Binary:** §4.1 inner edge plus a stellar non-overlap gate
  `a_bin(1−e_bin) > 3 (r₁ + r₂)` (seed 42: periapsis 2.0e8 m vs.
  2.8e7 m — comfortable).
- **Hierarchical triple:** inner binary as above; tertiary on a
  p-type orbit about the inner-binary barycentre. Gate:
  `a_ter(1−e_ter) ≥ 5 a_bin` (conservative hierarchical-separation
  proxy; Mardling & Aarseth's published criterion should replace
  this proxy before `LongLived` triples ship — see References note),
  then §4.1/§4.2 applied with `a_bin → a_ter`, `M* → M* + m_ter`.
  A tertiary that fails the proxy rejects the whole attempt; do not
  demote a triple to a binary silently.

## 5. Generation pipeline

Deterministic, pure, staged. Input: `(seed, generator_version)`.
Output: a `PhysicsWorld` initial state, or rejection with a reason.
No wall-clock, no global RNG.

1. **Attempt sub-seed.** Candidate `k` (k = 0, 1, 2, …) uses
   `subseed = seed ^ (k · 0x9E3779B97F4A7C15)` through the same
   xorshift64* as `system.rs` (seed 0 remapped as there). The first
   candidate passing §4 and §5.1 is *the* system for this seed.
   Acceptance is therefore a pure function of the seed.
2. **Stars.** Draw architecture, masses, `P_bin`, `e_bin`; derive
   `a_bin`; place the relative Keplerian orbit about the barycentre,
   split by mass ratio (zero total momentum by construction).
3. **Inner edge.** Compute §4.1 gates. Reject attempt if even the
   minimum planet `a` (Hill floor from §4.2 with a nominal rocky
   mass) violates the margin.
4. **Planets, sequentially.** Type template (§3.1); for each,
   `a` from Hill floor × period-ratio draw, `e`, `i`, phase (phases
   de-conflicted: ≥ 0.5 rad from every earlier planet at `t = 0`);
   check §4.2 against the previous planet. A failed planet ends the
   chain (not the attempt) if ≥ 4 planets placed.
5. **Moons.** Per planet, count by type (0–4, gas giant ≥ 3); draw
   `a` in `[3.5 R_p, min(8 R_p, cap·R_H)]`, phase, inclination
   (±5°); enforce moon–moon rules.
6. **Belt, dwarfs, comets** per §4.3, in that order (belts first —
   they claim the widest gap before dwarfs scatter into it).
7. **Ship.** Parking orbit at 6.0 R_p about the innermost planet
   (the value `system.rs` actually uses; `docs/demo-system.md` says
   2.5 — the code value wins until the spec is corrected).
8. **De-overlap & recentre.** Existing `deoverlap` (rotate
   asteroid/dwarf/comet about z, preserving `a, e`) then COM
   recentring and the momentum assertion from `system.rs`.
9. **Analytic audit.** Re-run every §4 gate from the *built* world
   (recover `a, e` by vis-viva, as the current tests do) — catches
   de-overlap/recentring regressions. Reject on any failure.
10. **Short soak** (§5.1). Accept or reject; on reject, next attempt.

Budgets: `max_attempts = 32` for `Pocket`, 256 for `LongLived`.
Exhaustion falls back in this order only: widen `Δa` floor 4.0 → 5.0
→ 6.0; halve `e` caps; drop triples to binaries. Never relax
escape/overlap/energy gates, the inner-edge margin, or the
gravitating floor. If still exhausted, report failure — a caller
gets no system rather than a bad one.

### 5.1 Validation rule (rejection sampling)

> **Accept the first candidate that passes all §4 analytic gates and
> a short integration with the real kernel; otherwise try the next
> attempt sub-seed.**

Short soak (pre-screen): 3600 s at `dt = 5.0 s` (720 steps, half a
binary period), checked every 60 steps with the `assert_state_sane`
invariants (finite, no escape > 2e9 m, no overlap, counts intact)
and softened-energy drift < 1e-3. Full acceptance: 7200 s at
`dt = 5.0 s` (1440 steps, one binary period) with the same
invariants and drift < 1e-3 — i.e. exactly `stability_2h`, promoted
from a test to a generator gate. A candidate passing the pre-screen
but failing the full soak is rejected, not repaired.

Cost control: analytic gates reject most bad candidates for free;
the pre-screen kills the rest at half price. N ≈ 250 bodies makes
the full soak O(N²) per force evaluation — generation is offline /
build-time only, and accepted seeds are cached (seed + generator
version + kernel version → initial state). If the kernel changes,
the cache invalidates: acceptance is defined *relative to the
kernel that will run the system*.

Caveat, stated plainly: passing a 7200 s soak proves 2-hour
survival, nothing more. Secular and chaotic diffusion act on
`10³–10⁵+` binary periods; a `Pocket` system that looks perfect at
2 h can be HW-unstable in the long run. That is the documented
trade of §2, and why `LongLived` exists.

## 6. Provenance

Every generated system records: `seed`, `attempt`, `generator_version`,
`kernel_version`, `tier`, `HW factor`, minimum `Δa/R_H,mut`, minimum
moon `a/R_H`, belt location, soak max energy drift. This makes a
"bad seed" report reproducible and lets tuning be A/B'd by version
instead of by anecdote.

## 7. The hand-authored system as one seed

`build_pocket_system` (seed 42) becomes the `Veyra` archetype:

- **Stars:** the archetype fixes `P_bin = 7200 s`, `e_bin = 0.15`,
  `q = 0.25`, masses 1.2e29 / 3.0e28 kg. In archetype mode these
  are anchors with ±10% mass jitter (period, eccentricity, and
  ratio fixed); in free `Procedural` mode they are drawn per §3.
- **Planets:** the six `PlanetSpec` rows become the archetype type
  sequence and `a` anchors (3.0, 3.8, 4.8, 6.0, 7.4, 9.0e8 m) with
  ±2% `a` jitter, `e`/`i` re-drawn inside the §3 caps, phases from
  the attempt RNG. Moon counts `[1, 0, 4, 2, 2, 3]` are archetype
  anchors, not draws.
- **Belt/dwarfs/comets:** ranges become archetype intervals;
  placement rules (§4.3) are already what `system.rs` encodes
  (belt between planets 2–3, perihelion/aphelion construction).
- **Verification:** seed 42, attempt 0 must pass every `Pocket`
  gate by construction — checked numerically in §8 — and the
  existing `system.rs` tests (counts, periapsis clearance, moon
  radii, belt containment, 10-minute drift, `stability_2h`) become
  the regression suite for the archetype path. If the generator
  refactor changes seed 42's accepted initial state, that is a
  visible, testable event, not a silent drift.

## 8. Calibration check (seed 42 against §4)

Computed from the shipped constants (`M* = 1.5e29 kg`,
`a_bin = 2.36e8 m`, `μ = 0.20`, `e_bin = 0.15`):

| Gate | Seed 42 | Threshold | Pass |
|---|---|---|---|
| Inner edge `a_inner/a_bin` | 1.27 | ≥ 1.15 | ✓ |
| Inner periapsis − binary apastron | 2.72e7 m | ≥ 2.5e7 m | ✓ |
| Min adjacent `Δa/R_H,mut` | 4.1 | ≥ 4.0 | ✓ |
| Min peri/apo gap `R_H,mut` | 2.8 | ≥ 2.0 | ✓ |
| Max moon `a/R_H` (prograde) | 0.53 | ≤ 0.55 | ✓ |
| Moon min `a/R_p` | 3.6 | ≥ 3.5 | ✓ |
| HW factor (advisory) | 0.45 | ≥ 1.1 `LongLived` only | — |

Planet periods 2.87–14.89 h and belt containment (peri ≥ 4.18e8 m,
apo ≤ 4.69e8 m, between Ondine apastron 3.99e8 m and Corvina
periapsis 4.70e8 m) also hold, as the current tests assert.

## References

- Holman, M. J. & Wiegert, P. (1999). Long-term stability of planets
  in binary systems. *The Astronomical Journal*, 117, 621–628.
  doi:10.1086/300695. (Critical `a_c(e, μ)`; p-type circumbinary.)
- Gladman, B. (1993). Dynamics of systems of two close planets.
  *Icarus*, 106, 331–346. doi:10.1006/icar.1993.1169. (Hill
  stability, `2√3 R_H,mut`.)
- Chambers, J. E., Wetherill, G. W. & Boss, A. P. (1996). The
  stability of multi-planet systems. *Icarus*, 119, 61–78.
  doi:10.1006/icar.1996.0019. (Multi-planet spacing beyond the
  two-planet threshold.)
- Kratter, K. M., et al. (2013). Planet packing in circumbinary
  systems. *MNRAS*, 437, 3727–3735. doi:10.1093/mnras/1010425.
- Marzari, F. (2014). Dynamical behaviour of multiplanet systems
  close to their stability limit. *MNRAS*, 442, 1110–1116.
  doi:10.1093/mnras/stu929.
- Domingos, R. C., Winter, O. C. & Yokoyama, T. (2006). Stable
  satellites around extrasolar giant planets. *MNRAS*, 373,
  1227–1234. doi:10.1111/j.1365-2966.2006.11104.x. (Prograde
  0.4895 / retrograde 0.9309 Hill-radius edges.)
- Barnes, J. W. & O'Brien, D. P. (2002). Stability of satellites
  around close-in extrasolar giant planets. *Icarus*, 157, 56–63.
  (Hill-radius scaling of satellite stability.)
- Hamilton, D. P. & Burns, J. A. (1991). *The Solar System*,
  CUP. (Hill sphere scaling.)
- Mardling, R. A. & Aarseth, S. J. (2001). Tidal interactions in
  star cluster simulations. *MNRAS*, 321, 399–407.
  doi:10.1046/j.1365-8711.2001.03974.x. (Hierarchical-triple
  stability; §4.5 currently uses a conservative proxy pending
  implementation of the published criterion.)
- Eggleton, P. P. (1983). Roche lobe overflow in binary stars.
  *MNRAS*, 204, 661–667. (Roche-lobe radius.)
- Yoshida, H. (1990). Construction of higher order symplectic
  integrators. *Phys. Lett. A*, 150, 263–268. (Kernel used by the
  validation soak; see `docs/research/integrator.md`.)
- Internal: `docs/demo-system.md`; `crates/stellar-demo/src/system.rs`
  (seed-42 builder, `stability_2h` soak, `recommended_softening`);
  `docs/research/integrator.md`.
