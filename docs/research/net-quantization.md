# Snapshot quantization for network sync — 254-body f64 n-body system

- **Status:** Research / specification. No implementation. Feeds ADR-0009 D4/D6
  item 1 (snapshot-budget + quantization spike) and PLAN-v0.3 Wave 1.2
  (`stellar-net`: `quant`, `StateFrame`, pessimistic 254-body budget test).
- **Inputs read:** `docs/adr/0009-networking.md`, `docs/PLAN-v0.3.md`,
  `docs/research/networking.md`, `docs/adr/0002-units-and-frames.md`,
  `crates/stellar-physics/src/body.rs`,
  `crates/stellar-demo/src/system.rs` (pocket-system scales).
- **Target:** server-authoritative, interpolation-only clients (ADR-0009 D3/D4);
  **< 64 kbps** of snapshot traffic at **10 Hz**, one datagram per snapshot,
  never fragmented (RFC 9221 §4: DATAGRAM frames cannot be fragmented).

## 0. Decision summary

1. **Encoding: tiered, focus-relative, fixed-point delta snapshots** — not
   float16, not absolute fixed-point. Quantize *relative to the per-client
   focus body* (the `FrameOrigin` anchor the renderer already uses,
   ADR-0002 §2), in three distance tiers with different resolutions and
   update rates. Positions and velocities are sent as **deltas against the
   client's acked baseline, after constant-velocity prediction**; absolute
   values appear only in periodic keyframes.
2. **Keyframe vs delta: both.** Delta datagrams at 10 Hz (far tier at 5 Hz),
   keyframes over the reliable stream every 50 snapshots (5 s) and on demand.
   Delta baseline is the last snapshot the client *acknowledged* (piggybacked
   in `InputFrame`); without an ack baseline a loss permanently desyncs the
   delta chain.
3. **Interpolation:** fixed render delay behind the newest snapshot
   (100 ms at 10 Hz, +50 ms jitter allowance), slew ±5 %, linear in
   position between bracketing snapshots, velocity used only for short
   extrapolation on loss — never to integrate.
4. **Budget:** ≈ **567 B payload / 617 B on the wire per snapshot ≈ 49 kbps**,
   plus ≈ 6 kbps amortized keyframes → **≈ 55 kbps**, inside the 64 kbps
   target with ~14 % headroom. Raw f64 would be 975 kbps; float16 absolute
   would be 244 kbps *and* visibly wrong (see §2, §6).
5. **Divergence trap (the load-bearing rule):** quantization error is
   render-only, forever. A wire snapshot must never be written back into
   `PhysicsWorld`, a save, or a prediction. If it were, a 1 m/s velocity
   quantum on a ship moving at 30 m/s is a 6.7 % semi-major-axis error and
   a float16 velocity quantum (128 m/s at orbital speeds) destroys orbits
   in tens of periods — and N-body chaos amplifies *any* injected error
   exponentially (see §6). The server never quantizes its own state.

## 1. The actual scales (why generic netcode answers fail here)

All numbers below are from the demo system definition, not assumptions:

| Quantity | Value | Source |
|---|---|---|
| Bodies | 254 (2 stars, 6 planets, 25 dwarf planets, 12 moons, 8 comets, 200 belt asteroids, 1 ship) | `system.rs:662-677` |
| State per body (authoritative) | `position` + `velocity`, `f64` SI barycentric, mass/radius static | `body.rs:34-46` |
| Barycentric span | ≈ ±5×10⁹ m | ADR-0002 §Context; belt `a` up to 4.69×10⁸ m, outer planets beyond |
| Orbital speeds | 45,000–206,000 m/s (μ = G·1.5×10²⁹ kg) | `system.rs:10-19` (2 h binary period, a ≈ 2.36×10⁸ m) |
| Displacement per 0.1 s snapshot | 4,500–20,600 m | v × Δt |
| Acceleration at 2.36×10⁸ m | ≈ 174 m/s² | μ/r² |
| Prediction residual after 0.1 s (constant-velocity) | ≈ 0.87 m at 2.36×10⁸ m; 0.26 m at 4.4×10⁸ m; 501 m at 10⁷ m; 50,100 m at 10⁶ m | ½·a·Δt² |
| Raw f64 snapshot | 48 B/body → 12,192 B → **975 kbps @ 10 Hz** | arithmetic |
| f32 snapshot | 24 B/body → **488 kbps @ 10 Hz** | arithmetic |

Two consequences drive everything:

- **Absolute quantization at system scale is useless.** Float16 has 10
  mantissa bits (relative spacing 2⁻¹¹ ≈ 4.9×10⁻⁴): at 10⁹ m its step is
  524,288 m — larger than a planet's own angular size (49 arcsec vs the
  quantum's 108 arcsec). At 5×10⁹ m the step is 4.2×10⁶ m. Float16
  *velocity* at 206,000 m/s steps by 128 m/s. Fixed-point absolute over
  ±5×10⁹ m needs ≥ 24 bits/axis for a 596 m step, i.e. 72 bits for position
  alone — worse than float16 and still not ship-local precision.
- **Prediction, not quantization, is what compresses this system.**
  Distant bodies are almost perfectly linear over 0.1 s (residual < 1 m),
  so the wire should carry the *residual* (few bits) and let the client
  extrapolate `p + v·Δt`. Only bodies close to the focus have large
  residuals — and there are few of them. This is Gaffer's delta-encoding
  result [1]: after prediction, most of the state costs bits, not bytes.

## 2. Position/velocity encoding candidates

| Scheme | Bits/body (pos+vel, absolute) | Size @10 Hz | Verdict |
|---|---|---|---|
| f64 (raw) | 384 | 975 kbps | Rejected: 15× over budget |
| f32 | 192 | 488 kbps | Rejected: 8× over budget |
| float16 | 96 | 244 kbps | Rejected: 4× over budget **and** 5×10⁵ m steps at 10⁹ m (visible jitter), 128 m/s velocity steps |
| Fixed-point absolute, 24-bit/axis | 144 | 366 kbps | Rejected: range/resolution tradeoff cannot serve ship-local and system-wide bodies at once |
| Fixed-point absolute, 16-bit/axis (focus-relative ±2²¹ m) | 96 | 244 kbps | Rejected: covers only a 4.2×10⁶ m neighbourhood; far bodies overflow |
| **Tiered fixed-point delta (recommended)** | ~22 avg | **≈ 49 kbps** | Focus-relative, prediction-residual deltas, multi-rate (§3) |

Notes:

- **Float16 is the seductive wrong answer.** It is compact and relative
  (so it *looks* scale-free), but its relative error is constant at
  4.9×10⁻⁴ — exactly the regime where a 10⁹ m coordinate has a half-planet
  error and a ship's 30 m/s velocity has a 0.015 m/s step (fine) while a
  planet's 206,000 m/s has a 128 m/s step (orbit-destroying if ever fed
  back, §6). Focus-relative fixed-point gives *absolute* error control,
  which is what rendering needs: the camera cares about metres, not
  relative precision.
- **Fixed-point must be focus-relative, not barycentre-relative.** ADR-0009
  D4 allows "barycentre or the ship's focus"; the spike must pick the ship's
  focus (per-client). Cost: the ADR-0009 D2 "serialize the shared body once,
  vary only `applied_seq`" trick does not survive per-client focus — the
  server encodes per client. That is acceptable: quantization/encoding is
  O(N) integer arithmetic (~microseconds for 254 bodies) against an O(N²)
  Yoshida step, and it buys ship-local precision. This is a deliberate
  deviation to record in the ADR follow-up, not an accident.
- **Static data never enters the firehose:** `BodyId`, kind, mass, radius,
  name go once in `StartSession` over the reliable stream (ADR-0009 D2).
  Snapshots carry only dynamic state (position/velocity deltas) plus, in
  keyframes, absolute position/velocity.

## 3. Recommended scheme: tiered delta snapshots + reliable keyframes

### 3.1 Tiers (by distance `d` from the per-client focus body)

Residual bound used for range sizing: `½·μ/d²·Δt²` (worst case at tier
inner edge), with an escape code for overflow (rare; costs one absolute
entry, amortized negligible).

| Tier | Range | Rate | Position | Velocity | Bits/body |
|---|---|---|---|---|---|
| **Near** | d < 2²¹ m (≈ 2.1×10⁶ m) | 10 Hz | Absolute, 24 bits/axis, ±2²¹ m, step 0.5 m | Absolute, 20 bits/axis, ±262,144 m/s, step 0.5 m/s | 132 |
| **Mid** | 2²¹ ≤ d < 2²⁷ m | 10 Hz | Residual vs prediction, 12 bits/axis, ±1024 m, step 0.5 m | Delta vs baseline, 14 bits/axis, ±8192 m/s, step 1 m/s | 78 |
| **Far** | d ≥ 2²⁷ m (≈ 1.34×10⁸ m) | 5 Hz | Residual vs prediction, 6 bits/axis, ±16 m, step 0.5 m | Delta vs baseline, 10 bits/axis, ±256 m/s, step 1 m/s, every 10th snapshot (1 Hz) | 21 (avg 18 + vel amortized 3) |

Design notes:

- **Near bodies are absolute every snapshot.** They include the ship and
  close moons, where thrust makes prediction poor and where the camera
  lives. Absolute encoding makes near-tier loss self-healing (no chain).
  Count assumed ≈ 6 (ship, focus body, close moons); the spike must
  measure the real distribution — if it exceeds ~12, re-tier.
- **Far bodies are the bulk (233 of 254: belt + outer system).** Their
  residual over 0.1 s is ≤ 2.8 m and their velocity changes ≤ 17.4 m/s per
  snapshot, so 6-bit residuals + 1 Hz velocity deltas suffice. Velocity
  staleness of up to 1 s costs ≤ 87 m of prediction error at 2.36×10⁸ m
  (3.6×10⁻⁷ rad — sub-pixel); the client interpolates between the two
  bracketing velocity updates.
- **Mid tier** covers planets/moons at planetary-system distance from the
  focus. Residual bound at 10⁷ m is 501 m, hence 12-bit ±1024 m.
- **Thrusting ships in the far tier:** a ship is normally the focus or in
  the near tier of its own client. For *other* clients, a thrusting ship at
  far range still has its residual bounded by its thrust acceleration
  (½·a_thrust·Δt² ≪ 16 m for any plausible thrust), so the residual range
  holds; if it ever overflows, the escape code fires. Ships must be
  promoted to near tier on their owner's client regardless of distance.
- **Delta basis:** deltas are against the **last acknowledged** snapshot
  (server tracks per-client ack, §3.2), not the last sent. Gap growth is
  quadratic in Δt (residual ∝ Δt²), so a 3-snapshot gap multiplies far
  residuals by 9 (2.8 m → 25 m > ±16 m range) — the encoder must widen
  residual ranges (or emit escapes) as the ack gap grows, and force a
  keyframe if the gap exceeds 10 snapshots.

### 3.2 Keyframe vs delta

- **Delta datagrams** (unreliable, unordered, superseded): the steady
  state. Header: tag (1 B) + `server_step` (u32) + `applied_seq` (u32) +
  focus `BodyId` (u32) + base `server_step` (u32) + flags/counts (1 B)
  ≈ 17 B. Client drops any datagram whose `base` ≠ last applied step.
- **Keyframes** (reliable stream, ADR-0007 save envelope is *not* used —
  this is a wire type, not a save): absolute tiered fixed-point state
  (near 24+20, mid 22+19, far 21+19 bits/axis) ≈ **3,825 B** for 254
  bodies. Sent on join, every 50 snapshots (5 s), and on client request
  after > 10-snapshot ack gap. Amortized at 5 s: **6.1 kbps**. A keyframe
  that must fit one datagram would need 233 far bodies at ≤ 35 bits each —
  impossible at usable resolution — so keyframes ride the reliable stream
  by design. (Alternative considered: split keyframe across 4 datagrams
  with part indices — rejected: one lost part kills the whole keyframe,
  worse than a reliable stream.)
- **Ack piggyback:** `InputFrame` gains `last_applied_step` (u32). It is
  already flowing client→server at input rate; this is the Gaffer ack
  baseline [1] adapted to datagrams. Without it, delta chains cannot be
  made loss-tolerant and periodic keyframes alone would need to be ~1 Hz
  to hide losses, blowing the budget.

## 4. Client interpolation

- **Render clock:** fixed delay behind the newest *applied* snapshot —
  100 ms minimum at 10 Hz (one snapshot interval) + 50 ms jitter
  allowance = **150 ms nominal**, slew ±5 % to track arrival jitter,
  snap only past a threshold (ADR-0009 D3/D4, mirroring tanks' 30 Hz
  interpolation [1]). Packet loss is absorbed by the delay; a lost
  snapshot simply widens the interpolation interval (extrapolation with
  the bracketing velocity for ≤ 2 intervals, then hold).
- **Interpolation:** linear in position between the two bracketing
  snapshots, computed in **f64, focus-relative, with one origin for both
  endpoints** (ADR-0002 §4). Do not lerp `f32` `Transform`s computed
  against different origins. Velocity is used for extrapolation on loss
  only — never to integrate the body forward.
- **Lag/warp:** keyed to `server_step`, never wall clock (ADR-0009 D2).
  Warp changes how many steps a wall-clock frame grants; the interpolation
  delay is in *sim steps* (1.5 snapshots), so a client at warp ×100
  interpolates identically in sim-time.
- **Interpolation error:** sagitta of a circular orbit over interval Δt
  is `a·(ωΔt)²/8`: 0.23 m for the 2 h binary at 10 Hz, 0.38 m at T = 1 h,
  0.14 m for a 600 s moon orbit. At 5 Hz (far tier) it quadruples to
  ≈ 0.9 m at 2.36×10⁸ m — invisible. Linear interpolation is not the
  accuracy bottleneck; quantization and delay are.
- **Desync:** client-vs-server skew is staleness, not divergence
  (ADR-0009 D3). Drop stale/out-of-order snapshots; resync from a server
  full f64 save transfer (reliable stream) only on sustained severe lag.

## 5. Bandwidth budget (254 bodies, 10 Hz, target < 64 kbps)

64 kbps ÷ 10 Hz ÷ 8 = **800 B/snapshot on the wire**, ≈ 750 B payload
after ~50 B QUIC/UDP/IP overhead (RFC 9221 datagrams are payload-bounded
by `max_datagram_frame_size` and path MTU; pre-MTUD budget ≈ 1150 B, ADR-0009 D4).

| Component | B/snapshot (avg) |
|---|---|
| Header | 17 |
| Near: 6 bodies × 132 bits @ 10 Hz | 99 |
| Mid: 15 bodies × 78 bits @ 10 Hz | 146 |
| Far: 233 bodies × 21 bits @ 5 Hz (vel delta amortized) | 306 |
| **Payload total** | **567** |
| Wire total (+ ~50 B transport overhead) | **≈ 617** |
| **Datagram rate** | **≈ 49 kbps** |
| Keyframes amortized (3,825 B / 5 s, reliable stream) | ≈ 6 kbps |
| **Total** | **≈ 55 kbps** ✓ (14 % headroom) |

Sensitivity: each additional near-tier body costs 16.5 B/snap (1.3 kbps);
each mid body 9.75 B (0.78 kbps). If the spike finds > 12 near-tier bodies
or > 25 mid-tier bodies, the far tier must drop to 4 Hz or the velocity
delta interval to 12 snapshots — both still invisible (see §4). If the
spike finds the tier counts are *better* than assumed (e.g. focus is
usually a planet, so most belt bodies are far), headroom grows; do not
spend it on finer far-tier quantization — spend it on a 2 s keyframe
interval or 20 Hz near-tier updates for the ship's owner.

## 6. Quantization error vs physics tolerance — when does it matter?

**The governing fact: this error never enters physics.** The server
integrates unquantized f64; the client renders quantized state. There is
therefore no "physics tolerance" to meet — only a *rendering* tolerance:
quantization must not be visible (sub-pixel angular error at the camera,
sub-metre near-field error) and must not jitter frame-to-frame. The
scheme above meets it by construction: 0.5 m steps near the focus,
≤ 596 m absolute steps (keyframe) / ≤ 0.5 m residuals (delta) far away.

The trap is the one place that invariant could break. If quantized state
ever fed back — client prediction, save, replay, or a future
"client-side gravity estimate" — the same quanta become *initial
conditions*, and N-body error growth is exponential:

- **Velocity quanta → orbital error.** A velocity error δv changes
  semi-major axis by δa/a ≈ 2δv/v and period by δT/T ≈ 3δv/v. Float16's
  128 m/s step at 206,000 m/s is δa/a ≈ 1.2×10⁻³ — phase drift of
  degrees within ~100 orbits. A 1 m/s step on a ship at 30 m/s is
  δa/a ≈ 6.7 % — its parking orbit is destroyed in one revolution.
  Even the recommended 0.5 m/s near-tier step (1.7 % at 30 m/s) is
  fatal if fed back. **Never re-integrate from wire state.**
- **Chaotic amplification.** In self-gravitating N-body systems,
  perturbations grow exponentially on a timescale of order the crossing
  time [2][3][4]; numerical orbits are at best "shadowed" by true orbits
  for a few crossing times [5]. Stellar's own determinism audit reaches
  the same conclusion for 1-ulp f64 differences [6] — quantization error
  is ~10¹³ ulps, so the margin for error is not "small", it is "zero".
- **What is safe:** render-only interpolation/extrapolation (error bounded
  by the interpolation interval, §4), and phase-2 ship prediction *only*
  if it predicts the ship against frozen gravity and reconciles against
  `applied_seq` (ADR-0009 D4) — and even then, prediction error is a
  visual offset, never a state write.
- **Test that guards the trap:** a `stellar-net` test asserting that
  decoding a `StateFrame` and re-encoding it is idempotent and that no
  code path in `stellar-net`/`stellar-client` writes decoded state into
  `PhysicsWorld` (type-level: `StateFrame` and save snapshots are
  distinct types sharing only the replication registry, ADR-0009 D2).

## 7. The authoritative-server snapshot-budget spike (PLAN-v0.3 Wave 1.2)

Per ADR-0009 D6.1 and PLAN-v0.3 §2.1/§4 Wave 1.2, the first implementation
task is headless, no networking:

1. **Focus frame:** measure tier population for the real demo system
   (254 bodies) as the focus moves ship → innermost planet → outer planet.
   Record counts per tier; confirm near ≤ 12, mid ≤ 25 (else re-tier per §5).
2. **Quantizer:** implement `quant` (focus-relative fixed-point, residual
   prediction, escape codes) as pure functions in `stellar-net`.
3. **Budget test:** pessimistic 254-body delta snapshot (all bodies at
   their tier worst case, ack gap = 3 snapshots) must fit **one datagram**
   and the 64 kbps / 10 Hz budget; keyframe must fit one reliable-stream
   frame. Record pass/fail and whether ADR-0009 D4 fallback (a) distance
   culling is required (expected answer: **no** — multi-rate (b) already
   absorbs the far tier; culling is not needed at 254 bodies).
4. **Error test:** worst-case residual per tier ≤ range bound with margin
   over a 10k-step authoritative run; no escape-code storm.
5. **Divergence-trap test:** §6 type-level guard.

Decision gate: if the budget test fails with the tier counts above, the
fallback order in ADR-0009 D4 applies — (a) distance cull, (b) multi-rate
(already in this design; push rates down), (c) reliable-stream snapshots
with larger interpolation delay. Do not fragment datagrams, do not
quantize the server's state, do not drop below 10 Hz near-tier rate.

## 8. Open questions for the spike / ADR follow-up

1. Per-client focus vs shared-body encoding (§2) — this spec assumes
   per-client; ADR-0009 D2's shared-body trick needs an explicit
   follow-up note.
2. Ack piggyback field in `InputFrame` — confirm it does not disturb
   `last_seq`/`applied_seq` semantics (ADR-0009 D2).
3. Keyframe interval: 5 s chosen; measure actual loss rates in soak
   before locking. 2 s costs 15.3 kbps amortized — only if needed.
4. Attitude/orientation: ships have attitudes (ADR-0011); snapshot
   orientation encoding (smallest-three quaternion, Gaffer-style 29 bits)
   is out of scope here and must be budgeted separately when ships are
   replicated — it does not fit in the current headroom for all 254
   bodies, only for ships (≤ a handful).

## References

1. Gaffer On Games, *Snapshot Compression* (delta encoding, ack baselines,
   quantization, 10 Hz → 100 ms minimum interpolation delay):
   https://gafferongames.com/post/snapshot_compression/
2. Goodman, J. J. & Heggie, D. C., *On the Exponential Instability of
   N-Body Systems*, ApJ 173196 (1993). https://doi.org/10.1086/173196
3. Portegies Zwart, S. F. et al., *Chaos in self-gravitating many-body
   systems — Lyapunov time dependence of N*, A&A 41789-21 (2022).
   https://www.aanda.org/articles/aa/full_html/2022/03/aa41789-21/aa41789-21.html
4. Hut, P. & Heggie, D. C., *Orbital Divergence and Relaxation in the
   Gravitational N-Body Problem*, astro-ph/0111015 (2001).
5. Quinlan, G. D. & Tremaine, S., *On the exponential instability of
   N-body systems* / shadowing, MNRAS 259, 505 (1992).
6. `docs/research/determinism.md` §0, §8 (same-binary/same-target
   determinism only; 1-ulp amplification in N-body chaos).
7. RFC 9221, *An Unreliable Datagram Extension to QUIC* (datagrams
   cannot be fragmented; `max_datagram_frame_size`).
   https://quicwg.org/datagram/rfc9221.html
8. `docs/adr/0009-networking.md` (D2 packet classes, D3 authority,
   D4 interest/prediction policy, D6 sequencing), `docs/PLAN-v0.3.md`
   §2.1/§4 Wave 1.2 (snapshot-budget spike acceptance), `docs/adr/0002-
   units-and-frames.md` (f64 physics, presentation-only `FrameOrigin`).
