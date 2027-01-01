# Research brief: high-precision n-body gravity integration

Status: decision-grade recommendation, pre-implementation. No engine code yet.
Audience: implementer of `crates/stellar-engine` physics kernel (M1).
Units throughout: SI (m, kg, s), state in `f64`. `G = 6.67430e-11` m^3 kg^-1 s^-2
(CODATA 2018).

## 0. Requirements recap (from `MASTER_PROMPT.md` / `PLAN.md`)

- ~250 gravitational bodies (mass >= 1e9 kg): 2 stars, 6 planets, moons,
  25 dwarf planets, ~200 large asteroids. O(N^2) pairwise is acceptable on CPU
  now; force computation must be separable so it can move to a GPU kernel later.
- Third- or fourth-order, high precision, f64 state. Energy and angular
  momentum conserved well over hours of simulated time.
- Fixed-step substeps with time-warp. The ship is an n-body participant:
  6-DoF Newtonian thrust, no speed limit, relativistic speeds possible later.
- Softening to avoid singularities; close encounters (moons, future Roche-limit
  events) must not blow up.
- Later: 1PN relativistic precession corrections; GPU force evaluation when
  available.

## 1. Recommendation

**Use a 4th-order Yoshida composition of the leapfrog (kick-drift-kick, KDK),
f64, fixed step `h`, global (all bodies share `h`), direct O(N^2) pairwise
forces with Plummer softening.** This is the scheme already sketched in
`PLAN.md`; this brief fixes the exact coefficients, timestep rules, and the
boundaries where it must not be used.

Why, and what was rejected:

| Candidate | Verdict | Reason |
|---|---|---|
| **Yoshida 4th-order (recommended)** | Adopt | Symplectic: conserves a shadow Hamiltonian, so energy error is bounded/oscillatory, not secular, over arbitrarily many orbits (Hairer, Lubich & Wanner 2006; Tuckerman 2010). Only 3 force evaluations per step. Simple, reversible, exact angular-momentum behaviour for central forces. |
| Leapfrog / velocity Verlet (2nd order) | Fallback only | Same cost per step (1 force eval amortised), but error ~ `h^2`; needs ~10x smaller `h` than Yoshida-4 for the same accuracy. Keep as fallback / debugging reference. |
| Wisdom-Holman / WHFast | Reject for this system | Splits the Hamiltonian into "Kepler motion about a dominant central body" + small planet-planet perturbations, solved exactly in Jacobi coordinates (Wisdom & Holman 1991; Rein & Tamayo 2015). Our system has **two comparable stars**, moons, and ~200 asteroids whose interactions are not small perturbations of a single central Kepler problem. The splitting does not apply; a direct symplectic scheme treats all pairs symmetrically. |
| RK4 | Reject | 4 force evals/step (more than Yoshida's 3) but non-symplectic: energy drifts secularly (roughly linearly in time), phase error accumulates quadratically. Fine for short diagnostic integrations, unacceptable as the hours-long default. |
| RK45 / adaptive RK | Reject | Adaptive stepping destroys symplecticity (Skeel & Gear 1992; Hairer 1997: with variable steps the map is not symplectic and favourable long-time properties are lost). Also no conservation guarantees. |
| Hermite predictor-corrector (block timesteps) | Future option only | Excellent for star-cluster work (Quinn et al. 1997), but non-symplectic and complexity is unjustified at N~250. Reconsider only if individual timesteps become necessary. |

Key structural property to preserve in the implementation: the integrator must
see the force as a function of **positions only** (separable Hamiltonian
`H = T(p) + V(q)`). Any future velocity-dependent term (1PN) must be handled as
a separate perturbation kick, not folded into the drift/kick splitting (see §7).

## 2. Exact coefficients (verified)

### 2.1 2nd-order fallback: KDK leapfrog

```
v += a(x) * h/2        # kick
x += v * h             # drift
v += a(x_new) * h/2    # kick (reuses next step's first kick)
```

One new force evaluation per step when the trailing kick is cached.

### 2.2 4th-order Yoshida composition (triple jump)

Compose three leapfrogs with step fractions `w1, w0, w1` (Yoshida 1990;
Forest & Ruth 1990; Ruth 1983). The order conditions require

```
w1 = 1 / (2 - 2^(1/3))                 =  1.3512071919596578
w0 = -2^(1/3) / (2 - 2^(1/3))          = -1.7024143839193153
     (= 1 - 2*w1, so w1 + w0 + w1 = 1)
```

Merging the adjacent half-kicks of the three leapfrogs gives the production
form — 4 kicks, 3 drifts, **3 new force evaluations** per step, using the
cached acceleration from the previous step's final kick:

```
kick   (w1/2)          =  0.6756035959798289     v += a(x) * 0.6756035959798289 * h
drift  (w1)            =  1.3512071919596578     x += v * 1.3512071919596578 * h
kick   ((w1+w0)/2)     = -0.1756035959798289     v += a(x) * -0.1756035959798289 * h
drift  (w0)            = -1.7024143839193153     x += v * -1.7024143839193153 * h   # backwards: intentional
kick   ((w1+w0)/2)     = -0.1756035959798289     v += a(x) * -0.1756035959798289 * h
drift  (w1)            =  1.3512071919596578     x += v *  1.3512071919596578 * h
kick   (w1/2)          =  0.6756035959798289     v += a(x) *  0.6756035959798289 * h
```

Verification (do this in a unit test, §6): kick fractions sum to
`2*(w1/2) + 2*((w1+w0)/2) = 2*w1 + w0 = 1.0`; drift fractions sum to
`w1 + w0 + w1 = 1.0`. The negative middle drift (stepping backwards in time
for `w0 * h`) is a genuine feature of every composition of this kind — do not
"fix" it. Compute the constants from `2f64.powf(1.0/3.0)` at startup or embed
the decimal literals above; do **not** hard-code rounded values like 0.6756.

This expanded form is equivalent to the `c_i, d_i` parameterisations in
Yoshida (1990) eq. (4.6) / Forest & Ruth (1990); the triple-jump derivation
above is unambiguous and should be the one cited in code comments.

## 3. Force law and softening

Plummer-softened pair force (GPU Gems 3, ch. 31; Barnes 2012):

```
Phi_ij   = -G * m_j / sqrt(r^2 + eps^2)
a_i     += G * m_j * r_ij / (r^2 + eps^2)^(3/2)      # r_ij = x_j - x_i
```

Energy diagnostics must use the **softened** potential above; using `-Gm/r`
in the diagnostic will show spurious "drift" that is really softening error.

Softening choice (decision):

- **One global `eps` for v1**, set at system initialisation to
  `eps = 0.5 * R_min`, where `R_min` is the radius of the smallest
  gravitational body in the system definition. Rationale: force is capped at
  `a_max ~ G*m / (2^(3/2) * eps^2)`, and the integrator is only required to
  resolve scales >= `eps`; bodies closer than ~`eps` are inside each other's
  softening spheres and the point-mass model is unphysical anyway (real
  collision handling uses true radii, see `docs/research/collision.md`).
- Do not use per-body `eps_i` in v1. A symmetric per-pair form
  `eps_ij^2 = eps_i^2 + eps_j^2` is acceptable later if moons need tighter
  resolution than asteroids, but it complicates the GPU kernel and the energy
  bookkeeping; revisit only if close-encounter tests fail.
- Softening is a physics resolution limit, not a bug fix: if a test wants
  unsoftened behaviour, set `eps = 0` (guard the division) and accept that
  `h` must then resolve the closest approach. The figure-8 test (§6) uses
  `eps = 0` with a small enough `h`.

## 4. Timestep strategy

### 4.1 Fixed step, chosen once, never varied with warp

Symplecticity — and with it the bounded energy error — requires a **constant**
step for the whole run. Changing `h` mid-run (adaptive control, warp-dependent
`h`) breaks the property (Skeel & Gear 1992; Hairer 1997). Therefore:

- **Time-warp changes only the number of fixed steps per wall-clock frame,
  never `h`.** Warp factors: 1, 2, 5, 10, 20, 50, 100, 200, 500, 1000.
- `h` is computed at system initialisation from the initial conditions and
  then frozen:

  ```
  T_min = min over bound pairs of  2*pi*sqrt(a^3 / (G*(m_i + m_j)))
          (use periapsis dynamical time sqrt(r_peri^3 / (G*(m_i+m_j)))
           for eccentric pairs, which is the stricter bound)
  h     = clamp(T_min / 100, 0.1, 1.0)   # seconds; default 1.0 s
  ```

  With the pocket binary period of ~7200 s, `h = 1.0` s gives **7200 steps
  per binary orbit** and 3 force evaluations per step — far more than the
  ~100 steps/orbit a 4th-order method needs for 1e-6-class phase accuracy on
  the binary, while still resolving a shortest moon orbit of ~100 s with
  100 steps. If `T_min / 100 < 0.1` s, clamp at 0.1 s and emit a warning:
  the system has an orbit too tight for the global step, and softening
  (not smaller `h`) is the intended mitigation in v1.
- The rule `h <= T_min/100` is deliberately conservative (4th-order error
  scales as `(h/T)^4` per orbit, so 100 steps/orbit is ~1e-8 local phase
  error). Revisit only with test data (§6) showing headroom.

### 4.2 Substepping / frame accumulation

- Accumulate wall-clock time in a remainder accumulator; each rendered frame
  advances `round(warp * frame_dt / h)` whole steps, carrying the fractional
  remainder to the next frame. Never take a partial step.
- Cap steps per frame (e.g. 2000). At warp 1000, `h = 1` s, 60 fps this is
  ~17 steps/frame — the cap is a safety valve against death spirals, not an
  expected path. If the cap trips, drop the excess simulated time and log it;
  do not silently change `h`.

### 4.3 Cost check (N = 250, 31,125 pairs)

| Warp | Pair evaluations / sim-second (3 evals/step) |
|---|---|
| 1 | ~93,000 |
| 10 | ~0.93 M |
| 100 | ~9.3 M |
| 1000 | ~93 M |

A single modern CPU core sustains tens to hundreds of millions of simple
pair evaluations per second. CPU is therefore comfortably sufficient through
warp ~1000 at N=250. GPU work (§5) is not justified at this size.

### 4.4 Error control: diagnostics, not adaptation

No adaptive error control in the integrator. Instead, sample total energy
(softened potential) and total angular momentum once per rendered frame
(O(N) + O(N^2) if recomputed from scratch — use the force-evaluation pass
where possible, else sample at 1 Hz wall-clock). Alert (log, don't
auto-correct) if `|E - E0| / |E0| > 1e-6` sustained over a window. The only
remedy is halving `h` from the next step boundary — a rare, deliberate
operator action, accepting the small symplecticity break.

## 5. Force accumulation precision

- **f64 everywhere in the force path.** No f32 in state, forces, or
  accumulators. Use `1.0 / (r2 + eps2).sqrt()` rather than a reciprocal-square-root
  approximation; FMA is fine, `fast-math` is not.
- **Pair loop, i < j, applied symmetrically.** Compute the pair once; apply
  `+a` to `i` and `-a` to `j` (equivalently `F` and `-F`, then divide by the
  respective masses). This halves the work and makes total momentum conserved
  to rounding (each pair's momentum kick cancels exactly in exact arithmetic).
- **Accumulation order:** iterate `j` in fixed index order per body on the
  CPU. At N=250 the naive sequential error is O(N * eps_machine) ~ 1e-13
  relative — far below truncation error — so plain sequential f64 accumulation
  is the v1 decision. It is also deterministic and bitwise reproducible.
- **Kahan / Neumaier compensated summation** (Kahan 1965) is available but
  **not** required at this N; it is sequential (bad for GPU reductions) and
  costs ~4x the adds. Revisit only if energy-drift tests show accumulation
  noise dominating. If ever used, use it per-body per-component in registers.
  Pairwise (tree) summation has O(log N * eps) error and is the natural form
  for GPU split-row reductions (§5/GPU), but the CPU pair loop is not a
  reduction — it is a stream of independent increments, so tree summation does
  not apply directly there.
- **Barycentric handling:** integrate in an inertial frame centred on the
  system barycentre. Initialise with total momentum exactly zero (subtract
  `P_total / M_total` from every velocity, using Kahan summation for the
  totals). The pair-symmetric loop keeps `P` at rounding level thereafter.
  Positions are kept relative to the barycentre in the physics state; the
  rendering frame origin (double-single, per `PLAN.md`) is a presentation
  offset only and must never feed back into the physics state. If rounding
  drift moves the barycentre by > 1e-6 m, recenter (subtract COM position
  and velocity) at a step boundary and record the offset in the frame-origin
  accumulator — a Galilean transform, dynamics-invariant.
- Angular momentum is conserved to rounding by construction: every kick is a
  central force applied symmetrically to the pair.

## 6. The ship

- The ship is a normal body in the force loop (source and target), with its
  own mass. Its gravity on others is negligible but including it costs
  nothing and keeps momentum bookkeeping exact.
- **Thrust is an external, non-conservative force.** Apply it as an
  additional kick at each Yoshida stage, scaled by the same stage fraction
  as the gravity kick (`w1/2`, `(w1+w0)/2`, ...), using the control input
  sampled once per substep and held constant across the step. Then
  `delta_v = a_thrust * h` exactly over the step, and energy diagnostics
  must account for thrust work (track `W_thrust = integral F . v dt` if
  energy monitoring is to be meaningful while thrusting; otherwise exclude
  thrusting intervals from drift alerts).
- **No special substepping for the ship in v1.** It shares the global `h`
  with all bodies; kicks and drifts happen at the same stages. Splitting the
  ship onto a finer step would break the single global symplectic map.
  Individual (block) timesteps are a documented future option (Quinn et al.
  1997) only for non-gravitational ship dynamics, never for its gravity.
- No speed limit, as required. At relativistic speeds the Newtonian force
  law itself is wrong (not just the integrator): flag `|v| > 0.1 c` in
  diagnostics and treat the 1PN/relativistic model (§7) as a blocker for
  relativistic flight, not something the integrator can paper over.

## 7. GPU force kernel sketch (when, and how)

**When to switch.** Only when CPU cost is actually the bottleneck:
`warp * N^2 * 3` sustained above ~2e8 pair-evaluations/s (warp >= ~1000 at
N=250, or N >= ~2000 at warp 100), or when profiling shows the force loop
dominating frame time. At N=250 the kernel-launch overhead alone (3
dispatches per step) would make a GPU slower than the CPU. **First check
f64 support:** Bevy/Vulkan compute needs `VK_KHR_shader_float64`; many
consumer RDNA3 parts expose no FP64 in practice — verify on the target
hardware before designing around it. If FP64 is unavailable, the GPU path
needs double-single emulation and is a research project of its own; the CPU
path remains the fallback and must stay first-class.

**Kernel design** (adapted from Nyland, Harris & Prins, GPU Gems 3 ch. 31;
Belleman et al. 2007, who found GPU direct N-body beats Barnes-Hut at
N > 512 and only needs to beat the CPU, not GRAPE):

- **Data layout:** SoA `f64` buffers: `px, py, pz, mass` (separate arrays for
  coalesced loads; one interleaved `double4` per body is the acceptable
  alternative). Double-buffer positions and accelerations; positions are
  read-only during a force evaluation, accelerations written once.
- **Mapping:** one thread per body; thread blocks of `p = 128` or `256`
  threads. Each block loads a tile of `p` bodies into shared memory
  (`sh_x[p], sh_y[p], sh_z[p], sh_m[p]`), `__syncthreads()`, every thread
  accumulates its own `(ax, ay, az)` over the tile, then the block advances
  to the next tile. Grid = `N / p` blocks. This is exactly the tile
  structure of GPU Gems 3 Listing 31-3, ported from `float4` to f64 SoA.
- **Accumulation:** sequential within a thread (registers, Kahan optional);
  if rows are split across threads for small N, combine with a shared-memory
  tree reduction (pairwise summation), never atomic adds (non-deterministic).
- **Determinism:** fixed tile order => bitwise-reproducible forces, matching
  the CPU contract. The CPU and GPU paths must agree to ~1e-12 relative on
  the same state (unit test); bitwise equality is not required across paths.
- **Integration stays on the CPU** (kicks/drifts are O(N)); only the force
  evaluation moves. Three dispatches per Yoshida step.
- Do **not** build Barnes-Hut / FMM: at N <= ~2000 direct is faster and exact.
  Tree methods buy nothing until N is orders of magnitude larger, and they
  introduce force-approximation error that would pollute the conservation
  tests. Revisit only at N >= ~50,000.

## 8. 1PN relativistic corrections (later, flagged)

1PN terms (precession, periastron advance) are velocity-dependent, so they
break the separable `T(p) + V(q)` splitting the Yoshida composition relies
on. Do not fold them into the drift/kick. Options to evaluate later, in
order of preference: (a) a separate velocity-dependent kick evaluated at the
stage velocity, applied with the same stage fractions (non-symplectic in
strictness, but first-order in the small PN parameter); (b) a Boris-style
rotation step for the velocity-dependent part. Either way, PN must be
validated against known periastron precession rates (e.g. Mercury-class
orbit) before it is enabled by default. This is an open design item, not a
drop-in extension.

## 9. Test plan (tests first, per `PLAN.md`)

All tests in `crates/stellar-engine` physics module, f64, deterministic.
Default test step: `h = T / 500` unless stated.

1. **Two-body circular orbit, period.** a = 1e9 m, M = 1e30 kg (period
   ~2.0e5 s). After 10 orbits, mean anomaly vs Kepler prediction
   `2*pi*sqrt(a^3 / (G*M))`: relative period error < 1e-6.
2. **Energy / angular momentum, 1000 orbits.** Same orbit, `eps = 0`.
   Max `|E - E0| / |E0| < 1e-8` with **no secular trend** (linear fit of E
   vs t slope consistent with zero at the 1e-10/orbit level);
   `|L - L0| / |L0| < 1e-12` throughout. This is the test RK4 fails.
3. **Eccentric orbit.** e = 0.9, 100 orbits. Periapsis distance preserved
   to < 1e-4 relative; energy bound as in (2) (looser: 1e-6). Exercises the
   `T_min` rule at periapsis.
4. **Three-body figure-8.** Equal masses, standard Chenciner-Montgomery
   initial conditions, period 6.325913... (in units G = m = 1), `eps = 0`.
   State returns to initial within 1e-6 relative after one period; energy
   and momentum conserved as in (2). Catches sign/order errors in the
   pair loop that two-body tests miss.
5. **Momentum conservation.** Random 50-body cluster, 1000 steps:
   `|P_total| < 1e-12 * sum(m_i * |v_i|)`.
6. **Softening.** Two bodies at r = 0.1 * eps: force finite, equals analytic
   softened value, and acceleration peaks at r = eps with value
   `G*m / (2^(3/2) * eps^2)`. Softened-potential energy conserved as in (2).
7. **Time reversibility.** Integrate N steps, negate velocities, integrate N
   steps, negate velocities: return to initial state within 1e-10 relative.
   Proves the composition is correctly symmetric.
8. **Ship thrust.** Gravity off: constant thrust gives
   `delta_v = a * t` to rounding. Gravity on: thrust adds exactly the
   expected impulse on top of the gravity-only solution.
9. **Coefficient sanity.** Kick fractions sum to 1, drift fractions sum to 1
   (see §2.2). Cheap, catches transcription errors.
10. **Determinism.** Same initial state, run twice: bitwise-identical final
    state. CPU vs GPU force evaluation on identical state: relative
    difference < 1e-12 (when GPU path exists).
11. **Warp invariance.** Run a system at warp 1 and warp 10 for the same
    simulated time: identical state (same fixed `h`, more steps). Proves
    warp changes only step count.

## 10. Open questions / risks

1. **Shortest orbit in the real pocket system.** The `h` rule depends on
   `T_min`; if the demo places a moon on a < 10 s orbit, the 0.1 s floor
   degrades accuracy. System-design constraint, not an integrator problem —
   confirm actual moon periapses when the system definition lands.
2. **GPU f64 availability** on the target AMD (RDNA3) hardware and in Bevy's
   compute path. If absent, GPU force evaluation is blocked pending a
   double-single design. CPU path must not be written as if GPU is coming.
3. **Close encounters / Roche events.** Global fixed step + softening is a
   blunt instrument at very close approach. The planned mitigation is
   softening + energy monitoring; true regularisation (KS, algorithmic
   regularisation) is out of scope until a test case actually fails.
4. **1PN integration scheme** (§8) is undesigned; velocity-dependent forces
   do not drop into this splitting.
5. **Relativistic ship speeds** change the physics model (Lorentz factor,
   aberration), not just the integrator. Flagged, not solved.
6. **Chaos.** 250-body systems are chaotic on long timescales; "conserved
   energy" does not mean "same trajectory as a perfect integrator". The
   demo's 2-hour stability requirement is a system-design (initial
   conditions) matter; this brief only guarantees the integrator adds no
   secular drift of its own.

## Sources

- Yoshida, H. (1990). "Construction of higher order symplectic
  integrators." *Physics Letters A* 150(5–7):262–268.
  https://doi.org/10.1016/0375-9601(90)90092-3
- Forest, E. & Ruth, R. D. (1990). "Fourth-order symplectic integration."
  *Physica D* 43:105–117. https://doi.org/10.1016/0167-2789(90)90019-L
- Ruth, R. D. (1983). "A canonical integration technique." *IEEE Trans.
  Nuclear Science* NS-30(4):2669–2671.
  https://doi.org/10.1109/TNS.1983.4332919
- Hairer, E., Lubich, C. & Wanner, G. (2006). *Geometric Numerical
  Integration: Structure-Preserving Algorithms for Ordinary Differential
  Equations*. Springer. (Shadow Hamiltonian / long-time energy behaviour.)
- Leimkuhler, B. & Reich, S. (2005). *Simulating Hamiltonian Dynamics*.
  Cambridge University Press.
- Tuckerman, M. E. (2010). *Statistical Mechanics: Theory and Molecular
  Simulation*. Oxford University Press, pp. 121–124.
- Skeel, R. D. & Gear, C. W. (1992). "Does variable step size ruin a
  symplectic integrator?" *Physica D* 60:311–313.
  https://collaborate.princeton.edu/en/publications/does-variable-step-size-ruin-a-symplectic-integrator/
- Hairer, E. (1997). "Variable time step integration with symplectic
  methods." *Applied Numerical Mathematics* 25(2–3):219–227.
  https://archive-ouverte.unige.ch/unige:12434
- Wisdom, J. & Holman, M. (1991). "Symplectic integrators for the N-body
  problem." *AJ* 102:1528–1533; Rein, H. & Tamayo, D. (2015). "whfast: a
  fast and unbiased implementation of a symplectic Wisdom–Holman
  integrator." *MNRAS* 452:376–387.
  https://academic.oup.com/mnras/article/452/1/376/1748797
- Rein, H. et al. (2019). "High-order symplectic integrators for planetary
  dynamics and their implementation in rebound." *MNRAS* 489:4632–4644.
  https://academic.oup.com/mnras/article/489/4/4632/5565063
- Quinn, T. et al. (1999). "A class of symplectic integrators with adaptive
  timestep for separable Hamiltonian systems." *AJ* 118:2532–2541.
  https://arxiv.org/abs/astro-ph/9906322
- Barnes, J. E. (2012). "Gravitational softening as a smoothing operation."
  *MNRAS* 425:1104–1120.
  https://academic.oup.com/mnras/article/425/2/1104/1188012
- Dehnen, W. (2001). "Towards optimal softening in 3D N-body codes: I.
  Minimizing the force error." *MNRAS* 324:273.
- Nyland, L., Harris, M. & Prins, J. (2008). "Chapter 31: Fast N-body
  simulation with CUDA." *GPU Gems 3*. NVIDIA.
  https://developer.nvidia.com/gpugems/gpugems3/part-v-physics-simulation/chapter-31-fast-n-body-simulation-cuda
  (Plummer softening, shared-memory tiling, direct vs. Barnes-Hut.)
- Belleman, R. G., Bédorf, J. & Portegies Zwart, S. (2008). "High
  performance direct gravitational N-body simulations on graphics
  processing units II." *New Astronomy* 13:103–112.
  https://arxiv.org/abs/0707.0438
- Kahan, W. (1965). "Pracniques: Further remarks on reducing truncation
  errors." *Communications of the ACM* 8(1):23.
  https://en.wikipedia.org/wiki/Kahan_summation_algorithm
- Symplectic integrator / leapfrog integration (coefficient tables, triple
  jump): https://en.wikipedia.org/wiki/Symplectic_integrator and
  https://en.wikipedia.org/wiki/Leapfrog_integration
