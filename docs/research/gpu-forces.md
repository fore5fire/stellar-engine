# Research brief: GPU force evaluation (future)

Status: decision-grade design brief, **no engine code**. Do not build this
for v0.1. CPU f64 remains authoritative.
Audience: implementer of a future `ForceBackend` in
`crates/stellar-engine` (kernel) and its Bevy adapter (render layer).
Units: SI (m, kg, s), state f64. `G = 6.67430e-11` (CODATA 2018).

Companion briefs: `integrator.md` (Yoshida-4, softening, §5 precision,
§7 GPU sketch, §9 test plan), `collision.md`. This brief supersedes
`integrator.md` §7 where they differ: §7 assumed a future native-f64
kernel; §1 below shows that assumption does not hold on the baseline
WebGPU/WGSL stack this project ships.

> **Numbers flagged "estimate" are derived in this document from stated
> assumptions (flop counts, unit round-offs, measured peak throughputs
> cited), not benchmarked on Stellar hardware. Re-measure on the target
> device before acting on any crossover.** All error bounds are worst-case
> or RMS bounds in the standard `u`-based sense, relative to the sum of
> absolute pair contributions `S = Σ_j |a_ij|`, *not* relative to the net
> acceleration `|a_net|`. The amplification factor
> `κ = S / |a_net| ≥ 1` (typically 10–1000 for a weak body embedded in a
> dominant star + many small bodies) multiplies every bound below. Any
> parity claim that ignores κ is meaningless.

## 0. Recommendation in one paragraph

Ship CPU f64 only through v0.2, including the `webgl2` web target.
Do not add a GPU force path until a *measured* trigger fires (§5):
sustained force-loop time > 25% of frame budget at a warp the user
actually requests, or sustained pair-evaluation rate > 2×10⁸/s, or
`N ≥ 5000`. When triggered, prototype a **direct, double-single (df64)
tiled kernel on native Vulkan/wgpu only** — never plain f32, never
WebGL2 — behind the `compute_accelerations` seam in §4, with CPU f64
as the automatic fallback. Barnes-Hut/FMM is a separate, later decision
that requires explicitly relaxing the exactness contract (§2.3); it is
not a stepping stone to df64 direct.

## 1. Precision reality

### 1.1 API reality: there is no portable f64 shader type

| Target | Compute shaders? | f64 in shader language? | Consequence |
|---|---|---|---|
| WebGPU / WGSL (baseline) | Yes (`@compute`) | **No.** WGSL's concrete floating-point scalars are `f32` and `f16` (the latter behind `shader-f16`); the fetched WGSL spec contains no `f64` at all. An f64 proposal (gpuweb #2805) is open with no concrete plan since 2022. | Any web GPU force kernel is f32 or software-emulated precision. |
| WebGL2 (`webgl2` context) | **No.** WebGL2 = OpenGL ES 3.0: vertex/fragment/transform-feedback only. A separate "WebGL 2.0 Compute" spec derived from ES 3.1 exists in the Khronos registry, but it is not the `webgl2` context shipped by browsers. | No (GLSL ES 3.0 has no `double`; `EXT` double extensions are desktop-GL only). | Web target has no compute path at all for v0.1–v0.2. Do not design a WebGL2 force shader. |
| Native Vulkan | Yes | `VK_KHR_shader_float64` — opt-in, per-device. | Portable only after a runtime capability probe. |
| Native via wgpu (Bevy 0.20) | Yes, when a compute-capable backend is enabled | No stable WGSL f64 in Bevy 0.20.1 as shipped; `wgpu_f64`-style enables are experimental/non-standard. | Treat native f64 as *maybe, on some devices*, not a design premise. |

Hardware f64, where it exists, is also degraded. On RDNA 3, FP64
throughput was halved relative to RDNA 2 — 4 FP64 ops per WGP per cycle
against 128 FP32 lanes, i.e. ~1:32 — while FP32/FP16 reached 62.9
TFLOP/s on a 7900 XTX [1]. Consumer NVIDIA parts are similarly 1:32–1:64
for FP64 (flagged: vendor-published ratios, not measured here). A
native-f64 kernel on the project's AMD target is therefore a
~1–2 TFLOP/s device, not a 30 TFLOP/s device. That single fact kills
the naive "just use GPU f64" plan.

**The current workspace pins Bevy 0.20.1 with the `webgl2` feature and
no compute/GPU-force seam** (`Cargo.toml`). A GPU force path is new
backend + feature work, not a kernel swap.

### 1.2 Error quantification: f32 vs df64 vs f64

Unit round-offs: f32 `u₃₂ = 2⁻²⁴ ≈ 6.0×10⁻⁸`; df64 (two f32, 48-bit
significand) `u_ds ≈ 2⁻⁴⁸ ≈ 3.6×10⁻¹⁵`; f64 `u₆₄ = 2⁻⁵³ ≈ 1.1×10⁻¹⁶`
[2, 3]. Sequential accumulation of N terms: worst case `N·u·S`, RMS
`√N·u·S` (random rounding). A fixed-order pairwise/tree reduction
improves the worst case to `O(log₂N·u·S)` [4]. Per-pair term error
(the `r`, `r²+ε²`, `1/(r²+ε²)^{3/2}`, `s·r` chain) is a few `u` and is
*not* fixed by any summation scheme.

| Accumulator | N=250: worst / RMS (×κ) | N=100 000: worst / RMS (×κ) | N=100 000, tree reduction |
|---|---|---|---|
| f32 plain | 1.5×10⁻⁵ / 4.7×10⁻⁶ | 6.0×10⁻³ / 1.9×10⁻⁵ | 1.0×10⁻⁶ |
| df64 (48-bit) | 9.0×10⁻¹³ / 5.7×10⁻¹⁴ | 3.6×10⁻¹⁰ / 1.1×10⁻¹² | 6.1×10⁻¹⁴ |
| f64 (CPU / native f64 GPU) | 2.8×10⁻¹⁴ / 1.7×10⁻¹⁵ | 1.1×10⁻¹¹ / 3.5×10⁻¹⁴ | 1.9×10⁻¹⁵ |

Against the CPU parity target in `integrator.md` §9.10 (relative force
agreement ~10⁻¹²), plain f32 misses by **four to six orders of
magnitude** at both N, before κ. df64 at N=250 is within reach of the
target *if* the pair term itself is computed in df64; at N=100 000 it
needs the tree/pairwise reduction (not sequential accumulation) and a
measured κ on the actual system. f64 GPU, where available, is
accumulation-equivalent to CPU modulo summation order.

Three traps that dominate these bounds in practice:

1. **Absolute positions in f32.** Barycentric positions ~10⁹–10¹¹ m
   have f32 ulp 64 m (at 10⁹) to 8 192 m (at 10¹¹). Subtracting two
   such f32 positions for a 10⁶ m separation destroys ~17 bits:
   relative error in `r` of 10⁻² or worse. *Never* store or subtract
   barycentric positions in f32. Store positions as df64 (hi/lo split
   of the f64 value, conversion error ~1 df64 ulp) and subtract in
   df64. This is the same frame-origin lesson as the renderer, applied
   to physics.
2. **Approximate `rsqrt`.** GPU `rsqrt`/`sqrt` intrinsics are good to
   ~1 f32 ulp (2⁻²³ relative) — a per-pair floor of ~10⁻⁷ that no
   accumulator fixes. A df64 kernel must refine the inverse cube root
   with 2 Newton iterations in df64 seeded from the f32 intrinsic, and
   must use the exact softened denominator `r² + ε²` in df64, not
   `r² + f32(ε²)` with an early f32 `r²`. The CPU path uses
   `1.0 / (dist2 * dist2.sqrt())` in f64 (`force.rs`); the GPU must
   match the *formula*, not just the result on easy cases.
3. **df64 exponent range.** df64 keeps the f32 exponent range
   (±3.4×10³⁸). Masses ≤10³¹ kg and `G·m` ≤10²⁰ fit, but unguarded
   `r³` overflows above `r ≈ 7×10¹² m`. Compute `invDistSq` then
   `invDistCube = invDistSq * rsqrt(invDistSq)` (bounded), never
   `1/sqrt(r⁶)`. Assert the bound in the kernel's unit tests at the
   pocket system's maximum separation with margin.

### 1.3 The real options

**a) Double-single (df64) two-f32 arithmetic — the only viable web /
portable option.** Dekker–Knuth two-sum/two-product error-free
transforms give 48 bits [2, 3]. Cost estimate: ~6–10 f32 ops per df64
add, ~10–15 per df64 multiply, 20–40 per df64 sqrt/division with
Newton refinement — i.e. **10–20× the flop count of the f32 kernel**
[2]. It is *not* a correctness drop-in: every intermediate (including
`ε²`, `G`, and the Newton seed) must be df64, and the compiler must
not contract/fuse the error-free transforms (WGSL has no FMA-contraction
freedom to worry about in the same way as C, but do not rely on it —
verify generated behaviour in the parity tests). A three-component
"triple-single" (72 bits, ~3× df64 cost) exists if df64 proves
insufficient at N=100 000; do not plan for it.

**b) f32 with error correction (Kahan / Neumaier / Ozaki).** Kahan
summation fixes *only the accumulation* error; the per-pair term
error (~10⁻⁷) and the position-cancellation trap (1) remain. It is
the right fix for the CPU's barycentre totals (already used there),
the wrong fix for a GPU force kernel. **The Ozaki scheme is a GEMM
technique**: split operands into slices, compute error-free slice
products on tensor cores / integer units, sum — cost O(d²) GEMMs for
d slices, and the gravity kernel is not a GEMM (it has `sqrt`, `1/r³`,
and per-pair dynamic range). Cite Ozaki only as evidence that
error-free transformation works; do not design around it [5].

**c) Native f64 (Vulkan `shader_float64` / experimental wgpu f64).**
Exact arithmetic parity class with CPU, but §1.1: not baseline
WebGPU, degraded ~1:32–1:64 hardware, and Bevy 0.20.1 exposes no
such path. Gate behind a runtime probe; never the default.

**d) CPU offload thresholds.** Keep the force loop on CPU below the
§5 triggers. This is not a defeat: at N=250 the CPU symmetric loop
does half the pair work of a one-thread-per-body GPU kernel and runs
at full FP64 SIMD speed (§2.1). Parallelising the CPU loop across
cores (each thread owns a set of `i`, no symmetry, deterministic
per-body order) is a cheaper first optimisation than any GPU work
and raises every GPU crossover in §2.

## 2. When does the GPU actually win?

### 2.1 Compute: direct O(N²), the honest comparison

20 flops per pair interaction (GPU Gems 3, ch. 31 count) [6]. The
CPU path is *symmetric* (`i<j`, one evaluation, both bodies updated —
`force.rs`), so it does N(N−1)/2 evaluations; a tiled GPU kernel with
one thread per body does N² (each thread sums over all j; using
symmetry on GPU needs a split-row + reduction and is rarely done).
Directed-vs-symmetric must be stated in every comparison below.

| | Pair-evals / step (3 evals) | CPU f64, 20–100M pair/s [6] | GPU direct, f32 (0.5–1.5G pair/s) | GPU direct, df64 (25–50M pair/s, est.) | GPU direct, native FP64 RDNA3 (20–50M pair/s, est.) |
|---|---|---|---|---|---|
| N = 250 | 93 375 sym / 187 500 dir | 0.9–4.7 ms | 0.13–0.38 ms | 3.8–7.5 ms | 3.8–9.4 ms |
| N = 100 000 | 1.5×10¹⁰ sym / 3.0×10¹⁰ dir | 150–750 s | 20–60 s | 600–1200 s | 600–1500 s |

GPU figures are peak-throughput estimates (FP32 ~10–30 TFLOP/s ÷
20 flops; df64 at 10–20× cost; RDNA 3 FP64 ~2 TFLOP/s [1]) before
occupancy, sqrt/div throughput, and tiling losses — real kernels run
at a fraction of these. **Conclusion: a precision-preserving GPU
direct kernel does not beat the CPU at N=250 and is at best ~2–4×
better at N=100 000 on good hardware.** The GPU's historic ~50–100×
advantage [6, 7] was f32 vs f64 CPU and is not available under the
accuracy contract. Anyone proposing a GPU force path on "GPUs are
faster" without this table is repeating the 2008 argument with the
precision constraint removed.

Memory bandwidth is *not* the bottleneck for tiled direct: with tile
width `p`, global traffic is N²/p body records per evaluation
(Nyland et al. [6]); at p=256, N=100 000 that is ~1.25 GB/eval
(~2.5 ms at 500 GB/s) against seconds of compute. Tiling exists to
feed the ALU and hide latency, not to save DRAM. At N=250 traffic
is ~8 KB of positions per upload — transfer *time* is microseconds;
**sync latency (§2.2) is the whole cost**.

### 2.2 Sync latency: the Yoshida stage dependency

Yoshida-4 is a chain of kick → drift → force evaluations; each force
evaluation needs the *current* positions and its result is needed
before the next kick. With a force-only GPU backend (§4), every
evaluation is a synchronous round trip: upload positions (writeBuffer /
copy), dispatch, fence/map accelerations, copy back. Submission
itself is ~3–10 µs (estimate; measure), but a *synchronising* readback
through a staging buffer typically costs **20–100 µs** per evaluation
(driver fence + pipeline drain; the MDN WebGPU compute example uses
exactly this storage→staging→map pattern [8]). Three evaluations per
step → **60–300 µs of pure latency per step**, before kernel time.

- **60 Hz, warp 1:** 1 step/frame. Latency 3.6–18 ms/s — acceptable,
  but kernel+CPU time at N=250 already exceeds it, so the GPU buys
  nothing.
- **Warp 100:** ~100 steps/s ≈ 5.1 dispatches/frame → 0.3–1.5 ms/frame
  of latency. Borderline; CPU is still simpler.
- **Warp 1000:** 1000 steps/s ≈ 51 dispatches/frame → 3–15 ms/frame
  of latency alone — a full frame budget, before any physics. A
  force-only GPU backend is *latency-bound and loses* at exactly the
  warp where the CPU starts to hurt.

The only escape is a **resident-state** design: positions, velocities
and the Yoshida stage loop live on the GPU, the CPU uploads positions
once per frame (or on spawn/teleport) and downloads only the rendered
state. Then per-step cost is dispatch submission only and kernels
pipeline. That design breaks the current seam (§4: integration stays
CPU, `AccelCache` is an f64 `Vec<Vec3d>`, thrust is applied per kick
from CPU-side `external_accel`), and is a separate major project.
Do not promise it as a follow-on to a force-only backend; decide
between them up front if a trigger ever fires.

Rule of thumb: a force-only GPU backend only wins when kernel time per
evaluation ≫ 100 µs, i.e. directed interactions ≳ 10⁷ at ~10⁸/s —
**N ≳ 3 000–10 000**, before precision costs. Below that, CPU.

### 2.3 Direct vs Barnes-Hut / FMM: the crossover that actually matters

Barnes-Hut replaces far-field bodies with multipole (monopole for
the simplest form) expansions accepted when `s/r < θ` (cell size /
distance), giving O(N log N) interactions: N × I(θ), where I(θ) is
typically a few hundred to ~10³ per body for θ ∈ [0.5, 1.0] and
depends strongly on distribution and multipole order [9, 10].
FMM is O(N) with a much larger constant (expansion order p=8–12,
particle-to-particle near field dominates) [11]. Two facts drive
the decision:

1. **GPU direct beats tree methods far longer than CPU direct does.**
   Nyland et al. showed the tiled direct kernel reaching >10 G
   interactions/s [6]; Belleman et al. found GPU direct beating
   GRAPE-6Af for N > 512 and the host CPU by ~100× at N ≈ 10⁵ (in f32,
   with softening) [7]. Yokota & Barba's GPU treecode/FMM only pays
   off once direct is genuinely compute-bound [11]. For *this*
   workload, with df64/f64 precision, direct remains the right GPU
   algorithm until tree traversal, irregular memory access, and
   tree-build (O(N log N) per step, itself a parallelisation problem)
   stop being hidden by parallelism — estimate **N ≈ 20 000–50 000**
   for a crossover, and only if force error of order 10⁻³–10⁻²
   relative (θ-dependent, distribution-dependent, *to be measured*)
   is acceptable. A tree breaks the exact pair symmetry that keeps
   total momentum at rounding level (integrator.md §5): near-field
   pairs remain symmetric, far-field multipole terms do not, so
   momentum conservation becomes θ-dependent. That alone disqualifies
   BH for v0.1–v0.3's conservation tests.
2. **BH is an accuracy decision, not a performance decision.** The
   pocket system's energy/angular-momentum gates (§3.4) are written
   for exact forces. Adopting BH means rewriting those gates around
   a θ error budget, validating on the real (clustered, binary-star)
   distribution, and accepting that two runs with different θ are
   different physics. FMM with high p can reach near-direct accuracy
   but is a research-grade implementation; not a v0.3 candidate.

Practical crossover summary (estimates, §2.1 constants): CPU direct
wins to N ≈ 2 000–5 000 at warp ≤ 100; GPU df64 direct wins on
compute (not latency) above N ≈ 10⁴; BH/FMM only above N ≈ 2×10⁴
and only with an explicit, measured accuracy budget. Between
N = 5 000 and 20 000 the honest answer is "parallel CPU + GPU df64
direct, whichever the benchmark on *this* hardware says" — measure,
don't extrapolate from 8800 GTX papers.

## 3. Kernel design sketch (direct, df64, tiled)

Adapted from GPU Gems 3 ch. 31 [6] — the tiling structure is sound;
the precision and determinism sections are new.

### 3.1 Data layout

- **Structure-of-Arrays, df64:** `px_hi, px_lo, py_hi, py_lo, pz_hi,
  pz_lo, mass_hi, mass_lo` — eight `f32` arrays (32 B/body), plus
  acceleration output `ax_hi, ax_lo, …` (24 B/body). SoA so a
  workgroup's tile load is coalesced per component. (An interleaved
  `array<vec2<f32>>` per component is the acceptable alternative if
  the backend's indexing is awkward; do not use a single `vec4`
  with a mass in `.w` — that is the f32 original, and df64 needs
  two components per scalar.)
- **Double-buffer positions and accelerations** (dispatch `t` reads
  positions[t], writes accel[t]; integration reads accel[t]). One
  set of uniforms: `N`, `eps2` (df64), `G` (df64).
- **Conversion on the CPU seam only:** f64 `Body.position/mass` →
  df64 split (one `twoSum` per component, O(N)); df64 acceleration
  → f64 on download. The physics kernel never sees f32 state.

### 3.2 Tiling and workgroup structure

- One invocation per body (initially); workgroup `p = 128` or `256`
  invocations. Each invocation loads one body record into
  workgroup memory (`var<workgroup>`), `workgroupBarrier()`, then
  iterates tiles: every invocation accumulates its own
  `(ax, ay, az)` (df64) over the tile's `p` bodies from workgroup
  memory, second `workgroupBarrier()` before overwriting the tile
  for the next load. Grid = `ceil(N / p)` workgroups, each sweeping
  all `ceil(N / p)` tiles — exactly Listing 31-3 ported from
  `float4` to df64 SoA [6].
- **Row splitting for small N:** split each body's j-range across
  `q` invocations (p·q ≤ 256), combine with a workgroup tree
  reduction in fixed order (§3.3). GPU Gems found this helps below
  N ≈ 4096 [6]; with df64 the register pressure (8 df64 accumulators
  = 16 f32 registers) argues for keeping q small (2) and p = 128.
- **Softening:** global `ε²` uniform, same Plummer formula as
  `force.rs`; per-pair `eps_ij²` is explicitly out of scope
  (integrator.md §3). The `j == i` term is naturally zero
  (`r = 0`, denominator `ε²`); do not branch it out — branching
  desynchronises the tile loop.
- **Pair kernel (per j):** df64 `r = xj − xi`; df64 `r2 = dot(r,r)
  + eps2`; f32 seed `inv ≈ rsqrt(f32(r2))`; two Newton iterations
  in df64 for `invDistCube = inv / r2`; `s = mass_j * invDistCube`;
  df64 accumulate `a += r * s`. No `atomicAdd` anywhere.

### 3.3 Deterministic reduction order

Floating-point addition is not associative; reproducibility
(online co-op, replay, the `cached_step_matches_uncached_bitwise`
test philosophy in `integrator.rs`) requires a fixed order:

- Tile order is fixed (ascending j-tile, ascending j within tile).
  Each invocation's accumulation order is therefore a pure function
  of (body, tile) — deterministic across runs on the same device.
- Row-split partials combine by a fixed binary tree over q
  (q = power of two, pairwise, then one final reduction). Never
  atomics: atomic order is scheduler-dependent and would make
  forces non-reproducible run-to-run even on one machine.
- The CPU and GPU paths will **not** be bitwise equal (different
  summation order, df64 vs f64 rounding) — the contract is the
  §3.4 tolerance, not bitwise equality. If bitwise CPU↔GPU parity
  is ever required, the CPU path would need the same tile order
  and df64 arithmetic, i.e. the CPU path becomes the slow path.

### 3.4 Feature flags, capability detection, parity tests

**Detection (runtime, not compile-time):** a backend probe at startup
returns a ladder — `NativeF64` (shader_float64 / wgpu f64 enable
present *and* a test dispatch returns correct results), else `Df64`
(WebGPU/Vulkan compute present), else `Cpu`. The probe dispatches a
known 3-body case and compares against the CPU; a backend that
compiles but computes wrong (non-IEEE f32 intrinsics, FMA
contraction of error-free transforms) is rejected here, not in
production. Cache the result; re-probe only on device loss. The
`PhysicsWorld`/demo selects the backend; the physics kernel only
ever sees a trait (§4).

**Parity test plan** (all against `force::compute_accelerations`,
same state, same ε):

| Test | State | Gate (relative, per-component, max) |
|---|---|---|
| Single evaluation, ε = 0 and ε = 0.5·R_min | Two-body circular; figure-8; random 250-body cluster (fixed seed); random 5 000-body cluster | ≤ 1×10⁻¹² (df64 target); report p50/p99/max and κ |
| Dynamic-range stress | Masses 1 kg – 2×10³⁰ kg, separations 10³–10¹¹ m in one cluster | ≤ 1×10⁻¹¹; catches exponent-range and cancellation bugs (§1.2) |
| One Yoshida step | Two-body, figure-8 | Position/velocity agreement ≤ 1×10⁻¹¹ relative |
| Long run (non-chaotic only) | Two-body 1000 orbits; figure-8 1 period | Energy drift within CPU's §9 bounds (1×10⁻⁸); no secular trend |
| Determinism | Same state, 20 runs, same device/driver | Bitwise-identical accelerations. Cross-device: tolerance, not bitwise |
| Fallback | Force backend failure injected (probe fail, dispatch error) | Automatic CPU fallback, cache invalidated, exactly one log line, no state corruption |
| Performance gate | Benchmark harness, N = 250 / 2 000 / 20 000 × warp 1 / 100 / 1000 | GPU must beat CPU by ≥ 2× *including* sync, or backend is disabled for that (N, warp) |

Long-run tests must use non-chaotic systems: a 250-body cluster is
chaotic, so GPU/CPU trajectories diverge exponentially regardless of
force accuracy — parity is measured per-evaluation and over one
step, never over long chaotic runs. This is the single most common
way GPU-physics parity tests are written wrong.

## 4. Integration seam in the current engine

The good news: **every production force evaluation already funnels
through one function.** `force::compute_accelerations(bodies: &[Body],
eps: f64) -> Vec<Vec3d>` is called from exactly four sites in
`integrator.rs`: `AccelCache::ensure` (cold cache) and the three
Yoshida-4 / one Leapfrog-2 stages in `yoshida4_cached` /
`leapfrog_cached`. `PhysicsWorld::step` → `step_yoshida4_cached`
owns the `AccelCache`. Nothing else computes gravity
(`potential_energy` is diagnostics-only and stays CPU).

Proposed seam — keep the signature, parameterise the backend:

```rust
// physics/force.rs (future)
pub trait ForceBackend {
    /// Fill `out` (len == bodies.len()) with accelerations at `eps`.
    /// Must be deterministic for a given (state, eps, backend).
    fn accelerations(&self, bodies: &[Body], eps: f64, out: &mut [Vec3d]);
}
pub struct CpuForce; // wraps today's compute_accelerations
```

Then:

- `step_yoshida4_cached(bodies, dt, config, cache, backend: &dyn ForceBackend)`
  — the four call sites become `backend.accelerations(bodies, eps, &mut buf)`.
  Kick/drift/`consume_external` are untouched: integration stays CPU,
  state stays f64 `Body`, thrust is never cached (unchanged invariant).
- `StepConfig` gains, all defaulting to today's behaviour:
  `force: ForcePreference` (enum `Auto | Cpu | Gpu`, default `Auto`),
  `gpu_min_bodies: usize` (default 5000), `gpu_min_pair_rate: f64`
  (default 2×10⁸ pair-evals/s, from integrator.md §7). `Auto` = GPU
  only when capability probe passed *and* N / measured rate cross
  the thresholds. The stateless `step_yoshida4` keeps a `CpuForce`.
- `PhysicsWorld` holds `backend: Box<dyn ForceBackend>` (set by the
  Bevy/demo layer at startup, `#[serde(skip)]` like `accel_cache`)
  and passes it through; `PhysicsWorld::step` signature unchanged
  except it now uses the stored backend.
- **`AccelCache` validity must gain a backend stamp.** Today validity
  is (positions bitwise equal, ε equal, len equal). A backend switch
  (probe failure, threshold crossing, device loss) must invalidate
  the cache even if positions are unchanged — the cached accelerations
  were computed with different rounding. Add `backend_id: u64` to the
  stamp; `ensure` re-evaluates on mismatch. Fallback is automatic:
  any backend error → sticky switch to `CpuForce`, invalidate cache,
  log once. The CPU path is never removed or made "fallback-only"
  in code structure; it is the default constructor.
- The GPU adapter lives *outside* `physics/` (Bevy-free kernel rule,
  `physics/mod.rs`): a `render/` or new `gpu/` module owns buffers,
  dispatch, and the probe, and exposes only `Box<dyn ForceBackend>`.
  The physics kernel must not depend on wgpu/Bevy.
- Extraction cost: `Body` is AoS; building SoA buffers is O(N) per
  evaluation (~microseconds at N=250). At N=250 that already argues
  against GPU (§2.2); at the N≥5000 trigger it is negligible vs
  O(N²). Keep the extraction in the adapter, not in `force.rs`.

What does *not* change: Yoshida coefficients, `AccelCache` semantics
(other than the stamp), `potential_energy`, collision, rendering,
`StepConfig.integrator` / `softening`. A resident-state GPU design
(§2.2) would invalidate all of this and is explicitly not proposed
here.

## 5. Recommendation for v0.1–v0.3

- **v0.1: CPU only.** GPU already "utilized" by rendering/post.
  Force kernel, cache, and parity tests as shipped. No feature flag.
- **v0.2: still CPU only**, but add the *measurement* infrastructure:
  a force-loop timing harness (pair-evals/s, ms/step at the demo's
  N and warps) and the `ForceBackend` trait + `CpuForce` (a
  zero-behaviour-change refactor, testable by the existing suite).
  Optionally parallelise the CPU loop (deterministic per-body
  partitioning) — measure first; this may remove the trigger entirely.
- **v0.3 (only if triggered): GPU df64 direct prototype**, native
  Vulkan/wgpu only, behind `StepConfig.force = Auto` with the §4
  thresholds, gated by the §3.4 parity plan. **Trigger (any one,
  measured, sustained 10 s):** force time > 25% of frame budget at a
  requested warp; pair-evaluation rate > 2×10⁸/s; or N ≥ 5000.
  If the trigger fires only at warp 1000 with N = 250, the correct
  response is to raise the warp cap / accept CPU cost — a
  force-only GPU backend loses on latency there (§2.2).
- **Web target:** CPU (WASM) forces until WGSL f64 ships in browsers
  *or* a df64 WGSL kernel passes the §3.4 plan on the actual web
  backend. WebGL2 is out of scope for forces permanently.
- **Barnes-Hut/FMM:** not before N ≥ 20 000 *and* an explicit
  accuracy-budget decision with measured θ error on the pocket
  distribution. Revisit then; do not build tree infrastructure
  speculatively.

The trap to avoid, in one line: **shipping an f32 GPU force kernel
because it is 50× faster — it is 50× faster at answering a different,
wrong question** (10⁻⁷ per-pair error, position cancellation at
10¹¹ m scale, non-conserving momentum if symmetric updates are
dropped). Precision is the design constraint; throughput is what
is left over.

## 6. Open questions / risks

1. Bevy 0.20.1's compute story on the target stack (which backend,
   whether `webgl2` vs Vulkan, whether any f64 enable exists) —
   verify against the pinned registry before any prototype.
2. df64 performance on RDNA 3 in WGSL/Vulkan is unmeasured; the
   10–20× cost estimate (§1.3) could be 2× worse with sqrt/div
   throughput. The §5 trigger must be re-evaluated with a real
   benchmark, not this estimate.
3. κ (cancellation amplification) on the actual pocket system is
   unmeasured; it decides whether df64 at N=100 000 meets 10⁻¹².
   Measure it in the parity harness (§3.4) before promising it.
4. Resident-state GPU integration (the only way to win at warp 1000)
   would require rethinking `AccelCache`, thrust, serialisation, and
   the Bevy-free kernel boundary. Parked; revisit only if v0.3 shows
   warp-1000 performance is a product requirement.
5. Multi-GPU / online co-op reproducibility needs a *single*
   canonical summation order across devices (§3.3) — df64 tile order
   satisfies this only if every device implements the same kernel;
   native-f64 and df64 backends are different physics at 10⁻¹⁴
   level and must not be mixed between peers.

## Sources

1. Chips & Cheese, "Microbenchmarking AMD's RDNA 3 Graphics
   Architecture" (7900 XTX: 62.9 TFLOP/s FP32/FP16; FP64 halved vs
   RDNA 2, 4 ops/WGP/cycle). https://chipsandcheese.com/p/microbenchmarking-amds-rdna-3-graphics-architecture
2. Thall, A., "Extended-Precision Floating-Point Numbers for GPU
   Computation", ACM SIGGRAPH 2006 (df64 = pair of f32, 48 bits,
   Dekker two-sum/two-product; GPU arithmetic cost). https://andrewthall.org/papers/sigg06_df64_mkIV.pdf
3. Hida, Li & Bailey (2001), "Quad-Double Arithmetic"; double-double
   106-bit (two f64) background. https://en.wikipedia.org/wiki/Quadruple-precision_floating-point_format
   (double-double section; Dekker 1971, Knuth TAOCP 4.2.3).
4. Kahan, W. (1965), "Further remarks on reducing truncation
   errors" (compensated summation); pairwise/tree summation bounds
   standard in Higham, *Accuracy and Stability of Numerical
   Algorithms*. https://en.wikipedia.org/wiki/Kahan_summation_algorithm
5. Ozaki et al., DGEMM on tensor cores via the Ozaki scheme
   (error-free slice transformation; O(d²) GEMMs; GEMM-specific).
   https://pmc.ncbi.nlm.nih.gov/articles/PMC7295351/
6. Nyland, Harris & Prins (2008), GPU Gems 3 ch. 31, "Fast N-body
   simulation with CUDA" (20 flops/pair, tiling p, shared memory,
   >10 G interactions/s at N=16 384, CPU 20M–100M interactions/s,
   row splitting below N≈4096). https://developer.nvidia.com/gpugems/gpugems3/part-v-physics-simulation/chapter-31-fast-n-body-simulation-cuda
7. Belleman, Bédorf & Portegies Zwart (2008), "High performance
   direct gravitational N-body simulations on graphics processing
   units II", *New Astronomy* 13:103–112 (GPU direct beats GRAPE-6Af
   for N>512, ~100× host CPU at N≈10⁵, f32). https://arxiv.org/abs/0707.0438
8. MDN, "WebGPU API" (compute pipelines; storage → staging buffer →
   map readback pattern). https://developer.mozilla.org/en-US/docs/Web/API/WebGPU_API
9. Barnes & Hut (1986), "A hierarchical O(n log n) force calculation
   algorithm", *Nature* 324. https://doi.org/10.1038/324255a0
10. Barnes & Hut (1989), "Error analysis of a tree code",
    *ApJ* 342, 1 Jun 1989 — θ-dependent force error analysis.
    https://doi.org/10.1086/191343
11. Yokota & Barba (2010), "Treecode and fast multipole method for
    N-body simulation with CUDA", GPU Gems 4 (GPU tree/FMM payoffs
    vs direct). https://arxiv.org/abs/1010.1482
12. WGSL specification (concrete scalar types: i32, u32, f32, f16;
    no f64). https://gpuweb.github.io/gpuweb/wgsl/
13. gpuweb/gpuweb issue #2805, "Double precision floats
    (IEEE-754 binary64)" — open proposal, no concrete plan.
    https://github.com/gpuweb/gpuweb/issues/2805
14. Khronos, "WebGL 2.0 Compute" spec (ES 3.1-derived; separate
    `webgl2Compute` context, not shipped `webgl2`).
    https://www.khronos.org/registry/webgl/specs/latest/2.0-compute/
15. Local: `PLAN.md`, `docs/research/integrator.md` (§5, §7, §9.10),
    `crates/stellar-engine/src/physics/force.rs`,
    `crates/stellar-engine/src/physics/integrator.rs`,
    `crates/stellar-engine/src/physics/world.rs`,
    `Cargo.toml` (Bevy 0.20.1, `webgl2` feature).
