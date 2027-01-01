# Asteroid Belts — Distribution Model & Visual/Physical Split

Status: research/spec only. No engine code is changed by this document.
Baseline: `crates/stellar-demo/src/system.rs` (`build_pocket_system`,
seed 42), `docs/demo-system.md`, `docs/research/system-generation.md`
(§3, §4.3, §5), `docs/research/lod.md` §3 (visual debris contract).

## 1. Problem and current state

The shipped belt is 200 gravitating asteroids between Ondine
(apastron 3.99e8 m) and Corvina (periapsis 4.704e8 m), drawn as:

```rust
a = range(4.20e8, 4.60e8);   e = range(0.005, 0.02);
incl = range(-4.0, 4.0) deg;  phase = range(0, 2π);
radius = range(1.5e3, 6.0e3); mass = range_log(1e9, 1e12);
```

It passes the containment tests, but it is not a distribution model:

1. **Uniform in everything.** Real belts are peaked in `a`, Rayleigh
   in `e` and `i`, and a power law in size (§2–§4). Uniform draws
   put as many bodies at the sharp inner/outer edges as at the
   centre, and as many at `e = 0.02` as at `e = 0`.
2. **Mass and radius are independent.** A 6 km body can be assigned
   1e9 kg and a 1.5 km body 1e12 kg — implied densities from
   ~1 to ~10^5 kg/m³. `mass_from_radius` (density 1200–2000 kg/m³)
   exists for moons/dwarfs/comets but is not used here.
3. **No node.** `keplerian_to_state` has no argument of the node
   (`Ω`); every orbit shares the x-axis node line. The belt is a
   single tilted ring plane, not a torus.
4. **No visual belt yet.** `docs/demo-system.md` promises ~2,000
   visual-only rocks; `lod.md` §3 specifies their contract but the
   distribution there (uniform annulus, log-uniform size) is
   decoupled from the gravitating belt, so the two populations
   would look like different belts.

This document specifies one model used by both populations, split
only by the physicality threshold of §6.

## 2. Radial density profile

### 2.1 What the real belts do

The main asteroid belt is not a uniform annulus: its number density
rises outward from the inner edge, peaks around 2.5 AU, and falls
beyond ~3.2 AU (Bottke et al. 2005; Bottke et al. 2015). Proto-belt
surface density is commonly modelled as `Σ ∝ r^-γ` (MMSN-like,
Deienno et al. 2024), but the *observed* peak is a product of
formation plus depletion, not of the initial profile alone.
The Kuiper belt is the opposite case: a narrow cold classical belt
at 42.4–47.7 AU with low inclinations, plus a hot, scattered
population at larger `a` (van Laerhoven et al. 2019; Gladman &
Volk 2021). Pocket systems have both analogues: a narrow main-belt
analogue between two planets, and a Kuiper-like dwarf belt
(5.5–8.0e8 m, `e ≤ 0.08`) plus scattered dwarfs (`e` 0.25–0.45)
already in `system.rs`. This spec covers the main-belt analogue;
the dwarf belt keeps its §4.3 ranges with the Rayleigh draws of §4.

### 2.2 Pocket model

Over a band only 9% wide, a power law and a Gaussian are
indistinguishable in practice (density ratio ~1.1–1.2 across the
band either way), so use the peaked form — it generalises to wider
bands when the generator widens one (§4.3 of system-generation.md):

```
p(a) da ∝ exp( -(a - a_peak)^2 / (2 σ_a^2) ) da,   a ∈ [a_min, a_max]
```

| Parameter | Pocket value |
|---|---|
| `a_min`, `a_max` | 4.20e8, 4.60e8 m (current band) |
| `a_peak` | 4.42e8 m (slightly outer of mid-band, cf. §2.1) |
| `σ_a` | 1.2e7 m (FWHM ≈ 2.8e7 m, ~64% of band width) |
| Gaps/resonances | none by default — no resonant planet is modelled; do not invent Kirkwood gaps |

Sample by rejection from a uniform proposal on `[a_min, a_max]`
(acceptance ≥ `exp(-(0.18e8)^2 / 2σ_a^2)` ≈ 0.32 — cheap and
unbiased) or by inverse-CDF from the truncated-normal CDF. The
visual population (§6) samples from the **same** `p(a)`, so the
rendered density tracks the gravitating density radially.

**Containment is a rejection, not a clip.** Draw `a` and `e`, then
reject (redraw `e`, then `a` if needed) unless

```
a(1 - e) >= a_in(1 + e_in)  + 0.5 R_H,mut   (= 4.10e8 m for seed 42)
a(1 + e) <= a_out(1 - e_out) - 0.5 R_H,mut  (= 4.69e8 m for seed 42)
```

and `e ≤ 0.03`. Clipping `e` to fit would pile bodies at the
boundary — exactly the artefact the current uniform draw already
has. The existing tests (`periapsis > 4.1e8`, `apastron < 4.7e8`,
`e ≤ 0.04`) are the acceptance check on the built world.

## 3. Size–frequency distribution (SFD)

### 3.1 Physics

A self-similar collisional cascade reaches a steady power law
(Dohnanyi 1969): differential number `dN/dr ∝ r^-q` with
`q ≈ 3.5`, i.e. cumulative `N(>r) ∝ r^-(q-1) = r^-2.5`. Real belts
deviate: a wavy SFD from the strength maximum near ~200 m radius
and a bump at ~2–3 km (Bottke et al. 2015; Benz et al. 2003 for
size-dependent strength). The pocket belt cannot resolve the wave
(200 bodies), so: **single `q = 3.5` within the physical band**,
and a separate shallow segment for the visual band (§3.2) — the
break between bands *is* the model's strength break, placed at the
physicality threshold rather than at a physical size.

Sampling (inverse CDF on `[r_min, r_max]`, `q ≠ 1`):

```
u ~ U[0,1)
r = [ r_min^(1-q) + u ( r_max^(1-q) - r_min^(1-q) ) ]^(1/(1-q))
```

### 3.2 Pocket parameters

| Band | Count | `r` range | `q` | Note |
|---|---|---|---|---|
| Physical (`Kind::Asteroid`) | 200 | 1.5e3 – 6.0e3 m | 3.5 | current band, now power-law |
| Visual (no `Body`) | 2,000 | 20 – 300 m | 2.0 (log-uniform) | `lod.md` §3.2 |

Counts are **quotas**, not integrals of one extrapolated power law:
extrapolating `q = 3.5` from 1.5 km down to 20 m predicts
`N(>20 m)/N(>1.5 km) ≈ (1500/20)^2.5 ≈ 5×10^4`, i.e. ~10^7 rocks
for 200 physical ones. No one renders that. The visual band is
therefore a *separate, shallower* segment (log-uniform =
`dN/dr ∝ 1/r`, `q = 2`) representing sub-resolution ground
debris, normalised to its own quota. Any future band must state
its own `q` and quota; never "continue the power law".

`q = 3.5` also makes the physical mass budget top-heavy in
principle, but with `r ≤ 6 km` and 200 draws the largest body
carries only a few % of belt mass — acceptable, and checked by a
test (§8). If `r_max` is ever raised, re-check: mass scales as
`r^(4-q) = r^0.5` per decade, so the largest decade dominates.

## 4. Inclination and eccentricity

### 4.1 Form

Both are Rayleigh-distributed (the equilibrium form for a
randomised, stirred population):

```
p(x) dx = (x / σ^2) exp(-x^2 / (2σ^2)) dx,   x ∈ {e, i}   (i in radians)
```

Draw via `x = σ sqrt(-2 ln u)`, `u ~ U(0,1)`. Inclination is
unsigned (`i ≥ 0`); the plane orientation is a separate uniform
node `Ω ~ U[0, 2π)`. A signed uniform `i` (current code) is
wrong twice over: it concentrates mass at the extremes and
collapses the node.

### 4.2 Pocket values

| Parameter | Pocket belt | Real analogue (for scale only) |
|---|---|---|
| `σ_e` | 0.011 (mean `e` ≈ 0.014) | main belt mean `e` ~0.15 |
| `σ_i` | 1.6° (mean `i` ≈ 2.0°) | cold classical Kuiper ~1–2.5°; main belt ~5–10° |
| Hard caps | `e ≤ 0.03`, `i ≤ 6°` | — |

Real values **must not** be copied: at `e ~ 0.15` in a 4e7 m band
every orbit crosses a planet. The pocket belt is a *cold*
belt — the analogue of the cold classical Kuiper belt
(van Laerhoven et al. 2019), not of the stirred main belt.
`σ_e`/`σ_i` are the pocket's "stirring" knobs; raising either
requires re-running the containment rejection, which will
silently shrink the effective band if the caps are hit often
(monitor rejection rate in tests; >25% means the parameters,
not the sampler, are wrong).

Phase: mean anomaly uniform on `[0, 2π)`, as now. Optional later:
correlate phase with `a` (resonant clumps) — out of scope.

## 5. Collisional grinding: model as initial condition, not simulation

### 5.1 What grinding does

Collisions cascade mass downward: large bodies fragment, mass
moves to ever-smaller sizes, and the belt's total mass declines
(Bottke et al. 2005, 2015). The present-day belt retains only a
small fraction of its proto-belt mass, and its SFD is the
*ground* shape — broken power law, wavy near the strength
maximum (§3.1). Grinding also stirs `e`/`i` over time, which is
why the Rayleigh widths of §4 are present-day, not initial,
values.

### 5.2 Pocket treatment

The horizon is 2 hours of simulation. Even scaled by the pocket
period factor (~31.6, `docs/demo-system.md`), collisional
lifetimes in a real belt are Myr–Gyr. **Grinding is therefore
not simulated at runtime** — no fragmentation, no mass loss,
no `t_coll` evolution. It is baked into the initial state in
three places, and nowhere else:

1. **Low belt mass.** Physical masses come from `mass_from_radius`
   (§6) at density 1200–2000 kg/m³: 1.7e13 – 1.8e15 kg per body,
   ~2e16 kg total — ~10^-13 of the stellar mass. The belt is a
   *depleted* belt by construction.
2. **The SFD break** (§3.2): steep `q = 3.5` above 1.5 km,
   shallow `q = 2` debris below 300 m, empty gap between.
3. **Present-day excitation:** `σ_e`, `σ_i` of §4 are the
   stirred values; do not start cold and "let grinding stir".

If runtime collisions arrive (ADR-0004), they change counts and
masses discretely and must remain seeded/deterministic; a
continuous grinding ODE applied to individual bodies would break
the `stability_2h` energy invariants for no visual gain. Yarkovsky
drift and YORP spin-up are likewise out of scope at pocket scale.

## 6. Visual vs physical split

Physicality is decided by **band + explicit flag**, never by
computing a mass for a visual rock and thresholding it. (The
density threshold `m ≥ 1e9 kg` at ρ = 1200 kg/m³ is
`r ≈ 58 m` — inside the visual 20–300 m band. A visual rock of
200 m would be "gravitating" if mass were derived, which is the
trap: size alone cannot be the criterion once the bands overlap
the threshold. The bands here are disjoint — 300 m vs 1.5 km —
so keep them disjoint and the flag is redundant but harmless.)

| Property | Physical (~200) | Visual (~2,000) |
|---|---|---|
| Representation | `Body`, `Kind::Asteroid`, `BodyId` in `PhysicsWorld` | f64 anchor `(position, rotation, radius)` only — no `Body`, no `BodyId` |
| Mass | `mass_from_radius(r, ρ)`, ρ ~ U[1200, 2000] kg/m³, floored at `MIN_GRAVITATING_MASS` | none (no gravity, no collision, no momentum contribution) |
| Motion | integrated by the kernel; Keplerian initial state from §2–§4 | static inertial anchor; per-frame `Transform` recomputed from the f64 anchor via `FrameOrigin` (`lod.md` §3.4) |
| Rendering | normal `BodyVisual` LOD tiers | one shared `ico(1)` mesh × 4 materials, ≤4 instanced draws, `NotShadowCaster` always |
| Snapshot / perf | snapshot state, `PerfStats.n_bodies` | neither |
| Placement | rejection-sampled containment (§2.2) + `deoverlap` | same `p(a)`, Rayleigh `i` (§2.2, §4); keep-out: ≥ 5 planetary radii from any planet/moon spawn, ≥ 3e6 m from the spawn corridor; rejection-resample, never shift (`lod.md` §3.3) |

Consequences to keep honest:

- **Static visual rocks drift relative to the belt.** Planets
  orbit; anchors do not. Over a 2 h soak the belt's visual
  texture stays put while its 200 physical members move. This
  is accepted (`lod.md` §3.3): flybys through rocks are visual
  events. The upgrade path, if it becomes visible, is analytic
  Kepler propagation of each anchor as a pure function of sim
  time (no integrator state) — not adding them to the kernel.
- **The gap 300 m – 1.5 km is empty by design.** No body of
  either kind lives there. Do not "fill" it casually: it is
  what makes the split auditable.
- **Physical masses change vs today** (density-derived, §5.2).
  The `≥ 1e9 kg` test still passes trivially; the belt's total
  mass rises from ≤2e14 kg (independent log-uniform) to ~2e16 kg.
  Still negligible against planets (1e23+ kg) and stars, so the
  momentum assertion in `system.rs` is unaffected — but verify
  in the soak, do not assume.

## 7. Determinism

Generation is a pure function of `(seed, attempt, generator_version)`.

- **Streams, fixed draw order.** Physical belt: the existing
  `xorshift64*` `Rng` in `system.rs`, seed 42, draws in the
  order `a, e, i, Ω, phase, radius, ρ` per body. Visual belt:
  SplitMix64 (as `starfield.rs` / `lod.md` §3.2) on a distinct
  derived seed, e.g. `42 ^ 0xDEC0_5`. Sub-seeds for future
  attempts: `seed ^ (k · 0x9E3779B97F4A7C15)` (system-generation
  §5). Never share one stream across populations: inserting a
  visual rock must not change a physical orbit.
- **No ambient randomness.** No `thread_rng`, no `HashMap`
  iteration order, no wall clock. Rejection sampling draws from
  the same stream; a rejected draw consumes stream state exactly
  as an accepted one does — that is fine, it is still a pure
  function of the seed.
- **f64 throughout generation**, including visual anchors.
  `ln`/`exp` in the samplers make results libm-dependent at the
  last bit; pin `seed + spec version` in provenance (ADR-0007,
  `docs/research/determinism.md` §5) and test same-binary
  bitwise equality, as `composition_counts` already does.
- **Post-processing preserves determinism:** `deoverlap`
  rotates position+velocity together about z (preserves `a, e`;
  rotates `Ω`) with a fixed angle, bounded passes — keep it
  exactly as-is for physical bodies; visual anchors are exempt
  (keep-out is a generation-time check only).
- Rebuilding from the same seed must reproduce every position
  and velocity bitwise; changing any distribution parameter
  changes the accepted state visibly (it is a version bump, not
  silent drift — system-generation §7).

## 8. Acceptance tests (to add with implementation)

1. **Containment** (existing, keep): `a` in band, `peri > 4.1e8`,
   `apo < 4.7e8`, `e ≤ 0.04`, `mass ≥ 1e9 kg` — now also
   `mass == mass_from_radius(radius, ρ)` within rounding for
   every asteroid.
2. **Counts:** 200 physical, 2,000 visual anchors, zero visual
   anchors present as `Body`/`BodyId`.
3. **Distribution shape (deterministic, seed 42):** sample means
   within tolerance of model means — `mean(e) ≈ 0.014 ± 0.003`,
   `mean(i) ≈ 2.0° ± 0.4°`, median `r` from the `q = 3.5`
   inverse CDF; radial histogram peaks in the central bin.
   Use fixed tolerances, not KS against a live RNG.
4. **Bands disjoint:** `max(visual r) < min(physical r)`;
   no body in (300 m, 1.5 km).
5. **Determinism:** rebuild twice, bitwise-equal positions,
   velocities, and visual anchors.
6. **Soak:** `stability_2h` unchanged (200 extra physical bodies
   already exist; this only re-checks after the mass change).

## References

- Dohnanyi, J. (1969). Collisional model of asteroids and their
  debris. *J. Geophys. Res.*, 74, 2531–2544. (Steady-state
  cascade, `q = 3.5` differential.)
- Bottke, W. F., Jr., Durda, D. D., Nesvorný, D., et al. (2005).
  Linking the collisional history of the main asteroid belt to
  its dynamical excitation and depletion. *Icarus*, 174,
  63–103. doi:10.1016/j.icarus.2004.10.023. (Density profile,
  depletion, SFD waves.)
- Bottke, W. F., Jr., Brož, M., O'Brien, D. P., et al. (2015).
  The collisional evolution of the main asteroid belt.
  *Asteroids IV*, 701–724. doi:10.2307/j.ctv1v84q6n.28.
  (Present-day SFD, strength maximum, grinding.)
- Benz, W., Asphaug, E., Gerver, R., et al. (2003). Steady-state
  size distributions for collisional populations: analytical
  solution with size-dependent strength. *Icarus*, 165, 135–145.
  doi:10.1016/S0019-1035(03)00145-3. (Size-dependent strength →
  SFD break.)
- Deienno, R., Nesvorný, D., Clement, M. S., Bottke, W. F., Jr.,
  Izidoro, A., & Walsh, K. J. (2024). Accretion and uneven
  depletion of the main asteroid belt. *PSJ*, 5, 110.
  doi:10.3847/PSJ/ad3a68. (Proto-belt `Σ ∝ r^-γ` modelling.)
- Van Laerhoven, C., Gladman, B., Volk, K., et al. (2019). OSSOS
  XIV. The plane of the Kuiper Belt. *AJ*, 157, 199.
  doi:10.3847/1538-3881/ab24e1. (Cold classical belt, low `i`.)
- Gladman, B. & Volk, K. (2021). Transneptunian space.
  *Annu. Rev. Astron. Astrophys.*, 59, 516–555.
  doi:10.1146/annurev-astro-120920-010005. (Kuiper populations.)
- Internal: `crates/stellar-demo/src/system.rs` (seed-42 belt,
  `deoverlap`, `mass_from_radius`, `MIN_GRAVITATING_MASS`);
  `docs/demo-system.md` (composition, pocket scaling);
  `docs/research/system-generation.md` (§4.3 belt gates, §5
  staged deterministic pipeline, §7 archetype);
  `docs/research/lod.md` §3 (visual debris contract, keep-out,
  rendering); `docs/research/determinism.md` (seed/version
  pinning); ADR-0004 (collisions), ADR-0007 (snapshot schema),
  ADR-0008 (perf budget / non-physical debris).
