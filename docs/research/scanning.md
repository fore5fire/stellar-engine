# Scanning: celestial bodies and world features with a science tool

- **Status:** Research / specification (no code changes). Planning deliverable
  for a post-v0.2 feature; `requirements.md` lines 20–21
  ("Exploration (scanning celestial bodies…)", "…scanning things on worlds
  … with science tool") are both unticked.
- **Date:** 2027-01-02 (written against `main` at Wave 1; re-verify file
  references before implementing).
- **Inputs read:** `requirements.md`, `docs/PLAN-v0.2.md` (§0, §1, §5),
  `docs/research/{determinism,atmosphere,star-photometry,lod}.md`,
  `docs/adr/{0006,0007,0009}.md`, `crates/stellar-physics/src/body.rs`,
  `crates/stellar-demo/src/system.rs` (seed-42 xorshift64\* builder),
  `docs/assets.md` (handheld `fieldglass.glb`, 1 clip: `Scan`).
- **Question:** What does scanning *reveal*, how is it gated by range and
  power, and how is it kept deterministic, data-driven, and useful to
  quests and the economy — without touching the physics kernel?

## 0. Verdict (read this first)

**Scanning is an epistemic layer, not a simulation layer.** The physics
kernel already knows every `Body`'s true mass, radius, position and
velocity (`body.rs`); the player does not. A scan never changes a body.
It converts *hidden truth* (a deterministic `ScanProfile` derived from the
body's seed) into *player knowledge* (a `ScanRecord` of estimates with
error bars). That separation is what makes the feature cheap to build
correctly and impossible to desync:

1. **Three stages, strictly ordered:** `Detect` → `Survey` → `Detailed`.
   Detect is a cheap existence/classification ping. Survey is a medium
   dwell that reveals coarse properties. Detailed is a long, close,
   power-hungry dwell that reveals the full profile and unlocks
   economy/quest value. No stage can be skipped; no scan ever *creates*
   content — features and profiles exist before the player looks.
2. **Range and power are one trade-off curve, not two dials.** Active
   sensing falls off as `1/R⁴` (radar equation) and passive sensing as
   `1/R²`; doubling range therefore costs 16× (active) or 4× (passive)
   power for the same signal quality, or a proportionally longer dwell.
   Sensor profiles express this as `(max_range, cone, dwell, power_draw,
   falloff_exponent)` and the scan quality is a pure function of range,
   dwell accumulated, and power setting — never of a roll.
3. **Two instruments, one pipeline.** A ship-mounted orbital scanner
   (ranges in body radii, kilometres) and a handheld Science Tool
   (ranges in metres, metres) share the stage machine, record model and
   determinism rule, but differ in what "detailed" means: orbital
   detailed is *remote inference* (estimates with error bars); ground
   detailed is *in-situ measurement* (ground truth, sampleable).
4. **The determinism rule is absolute:** scan results are a pure function
   of `(content_spec_version, system_seed, target_id, sensor_profile_id,
   stage, power_setting)`. No RNG call, no wall clock, no iteration
   order may influence what a completed scan reveals. The save stores
   only `(target, stage reached, coverage, completion step)`; values are
   re-derived on load. A player who scans a body twice, reloads mid-scan,
   or replays a save must see identical numbers, every time.
5. **Scanning does not exist in v0.2.** `PLAN-v0.2.md` defers day/night,
   surface frames, terrain and first-person work to v0.3+. Orbital
   Detect/Survey can land in v0.3 as soon as the snapshot system exists;
   Detailed bodies need a host-star luminosity source (§4.3) and ground
   scanning needs the surface frame and on-foot movement. Do not bolt
   scanning onto `Body` — `PLAN` §5.3 freezes `Body`/`PhysicsWorld`
   fields; scan truth lives in a separate, game-side layer keyed by
   `BodyId`.

## 1. Where scanning sits in the architecture

```
stellar-physics  Body { id, kind, mass, radius, position, velocity, … }   (authoritative truth, f64)
        │  read-only
stellar-engine   ScanProfile / SensorProfile / ScanRecord types (serde, no Bevy in physics)
        │  demo/game content
stellar-demo     content tables (RON/TOML/JSON), HUD, quest/economy hooks
```

- **Physics is untouched.** The scanner reads `PhysicsWorld` state to
  compute range, line of sight and closing speed. It never writes a
  `Transform`, never mutates a `Body`, and never feeds back into
  integration — the same presentation-only discipline as LOD
  (`docs/research/lod.md`) and `FrameOrigin`. Range must be computed in
  f64 from barycentric state *before* any f32 cast: at system scale the
  f32 ulp near `1e9 m` is 64 m, which would make range gates flicker
  exactly where they matter.
- **Truth vs. knowledge.** `ScanProfile` (truth) is generated from the
  seed at content-build time (§6). `ScanRecord` (knowledge) is per-save
  state: which stages are complete, coverage, first-seen step, and the
  *derived* estimates the player was shown. Quests and economy read only
  `ScanRecord`s; debug/cheat tooling may read profiles. This mirrors the
  wire-snapshot vs. save-snapshot split in ADR-0009.
- **No new physics fields.** Mass and radius estimates must not be
  stored back on `Body`. The player-facing "known mass" is a record
  field. (If a future author wants a body whose *true* mass differs from
  its content table, that is a content change, not a scan change.)

## 2. Scan stages: detect → survey → detailed

### 2.1 The stage machine

| Stage | What it is | Typical dwell* | Range gate | Power | Reveals |
|---|---|---|---|---|---|
| **Detect** | Passive/active ping; "something is there, roughly this kind of thing." | 0–1 s (near-instant) | Widest: `max_range` of the sensor, generous cone or omnidirectional for the ship | Lowest | Existence, coarse class (`Kind`), approximate range/bearing, "unresolved contact" flag |
| **Survey** | Coarse remote characterisation. | 5–20 s | `survey_range` ≈ 0.3–0.5 × `max_range` | Medium | Refined mass/radius **estimates with error bars**, composition *class* (rocky / volatile-rich / metallic …), atmosphere *presence* (yes/no), surface temperature band, orbital period class |
| **Detailed** | Full profile. The expensive, close-range pass that pays. | 30–120 s, often in passes | `detailed_range` ≈ 0.05–0.15 × `max_range` (a few body radii) | Highest | Full composition fractions, atmosphere gases/pressure, habitability breakdown (§4.2), resource/anomaly flags, exact (error-free) mass/radius confirmation |

\* Dwell is scaled by the quality factors in §3; the table gives
nominal values at the reference range and full power. Stages are
**monotonic and irreversible within a save**: a completed Survey cannot
be "un-seen", and Detailed requires Survey on the same target.

Rules:

- **Partial progress is kept, not reset.** Leaving range or switching
  targets pauses the current stage's progress; returning resumes it.
  This matters for a game where the player is also flying a 6-DoF ship
  in a gravity field — a stage that evaporates when the target drifts
  out of the cone would punish exactly the skill the game asks for.
  Progress is stored as `f32` 0..1 in the record (presentation state,
  not physics); the *result* on completion is derived, not rolled (§7).
- **One active scan at a time per instrument.** A ship scanner and a
  handheld tool are independent; two ship scans running concurrently
  would hide the power trade-off the design exists to teach.
- **Aborts are free but useless.** Cancelling keeps progress, grants
  nothing, and is the only way to break a lock-on.
- **Re-scanning** a completed stage is allowed (re-centres the readout,
  refreshes the display) but grants no new payout or quest credit.
  Re-scanning *after* a content-version bump (§8) is how a player
  re-derives a record against new tables.

### 2.2 Why three stages, and why these names

Precedent supports the tiering rather than a single "scan everything"
button: *Elite Dangerous* separates a system discovery scan, a
Fast/Slow Scan, and a Detailed Surface Scanner that maps the planet
before ground signals become findable [1][2]; *No Man's Sky*'s Analysis
Visor reveals a primary element on a quick scan and a secondary element
only with upgrades, and its Survey Device separately hunts hotspots [3][4].
The three-stage split also gives the economy three price points
(§5) and gives quests three verbs ("detect", "survey", "fully analyse")
instead of one. Finer stages (e.g. a fourth "sample" stage) belong to
the ground instrument (§3.3) where sampling is physically distinct,
not to the orbital machine.

## 3. Range, power, and dwell — the trade-off model

### 3.1 The physics the model borrows (and the part it fudges)

For an active radar, received power is

```
Pr = Pt · Gt² · λ² · σ / ((4π)³ · R⁴)
```

— the radar range equation [5][6]. The `1/R⁴` comes from spreading
loss on the way out (`1/R²`) and again on the way back (`1/R²`).
Passive optical/IR sensing is one-way: signal falls as `1/R²`. A game
that models both faithfully is modelling antennas and wavelengths; a
game that models neither lets players scan the galaxy from spawn. The
middle path used here: **each sensor profile declares a falloff
exponent** (`4.0` for active radar/lidar stages, `2.0` for passive
Survey/Detailed optics), and *quality* is computed from how far the
target is inside the stage's reference range and how long the sensor
integrates:

```
quality  = clamp( (R_ref / R)^exponent · (dwell_accumulated / dwell_nominal)
                  · (power_setting / power_max) , 0, 1 )
```

- **Doubling range costs 16× power (active) or 4× (passive)** for the
  same quality — the single most important number the player should
  feel. It is why Detailed scans are done from a few body radii, not
  from a convenient orbit.
- **Dwell is the substitute for power.** Half power, double dwell, same
  quality — but dwell is exposed to manoeuvring, occlusion and other
  bodies, so it is the riskier currency. This is the intended loop:
  park close and scan fast, or stay safe and scan slow.
- **Power is a budget, not a binary.** The ship has a power allocation
  (reactor/battery); the handheld has a charge that drains with draw
  and recharges when stowed. A scan that would exceed the budget is
  *refused with a reason* ("INSUFFICIENT POWER"), not silently degraded
  — silent degradation hides the trade-off. (This is presentation of
  an abstract resource; no engine power system exists yet, so the
  budget is a content-tuned number per ship/tool until one does.)

### 3.2 Geometry gates (all computed in f64, from physics state)

1. **Range** — barycentric distance scanner → target centre, compared
   against the stage gate. For large bodies, Detailed may be gated on
   *surface* range (distance to the near limb, `d − R`) rather than
   centre range, so a planet can be surveyed from orbit but detailed
   only from low orbit.
2. **Cone / alignment** — target must be within the sensor's cone
   (ship: forward cone or 360° for Detect only; handheld: reticle).
   Angular rate above a threshold smears the integration and extends
   required dwell by `1 + (ω/ω_max)²` — a fast flyby is a Survey, not
   a Detailed.
3. **Line of sight** — a scan through another body (or through the
   target's own atmosphere, for ground-adjacent passes) is blocked or
   attenuated. Reuse the existing `CollisionGrid`/raycast infrastructure
   conceptually; do not invent a second occlusion system. Atmosphere
   attenuation: Detailed through a thick atmosphere degrades quality
   by a table factor (§4.1), which is the honest reason to land.
4. **Relative motion for ground scans** — the handheld requires the
   player to be roughly stationary (walking speed below a threshold)
   for Detailed; Survey tolerates walking. This mirrors the real
   constraint that in-situ instruments need a stable platform.

### 3.3 Two instruments, one pipeline

| | Orbital scanner (ship) | Science Tool (handheld) |
|---|---|---|
| Targets | `Body`s (stars, planets, moons, dwarfs, asteroids, comets) | Ground features: mineral deposits, geological sites, flora/fauna, anomalies/artifacts |
| Range scale | Body radii / 10³–10⁶ m (pocket scale: tune in `R` units, §3.4) | 1–60 m |
| Detect | Omnidirectional ping; marks contacts on HUD | Sweep mode; hotspots appear within sweep range |
| Survey | Coarse body profile (§4) | Feature class + approximate composition/abundance band |
| Detailed | Full remote profile; estimates with error bars; **cannot sample** | In-situ measurement: ground-truth composition, **can collect a sample** (quest/economy hook) |
| Power | Ship power allocation | Battery charge |
| Occlusion | Bodies, atmosphere | Terrain (LOS), other features |

The key conceptual difference to preserve in writing and in UI: an
orbital Detailed scan *infers* (spectroscopy, radar altimetry) and
therefore shows error bars; a ground Detailed scan *measures* (XRF/LIBS-
style elemental analysis, mass spec) and shows ground truth [7][8].
Players should be able to tell the two apart from the readout alone
("ESTIMATED ±4%" vs. "MEASURED"). Ground features do not exist in the
physics world — they are deterministic surface placements (§6.3),
revealed by scanning, never created by it.

### 3.4 Scale discipline (pocket system)

The demo system is 1/100 body radii and 1/1000 distances from reality
(`docs/demo-system.md`). Sensor ranges stored as **multiples of the
target's radius** (e.g. `detailed_range = 3.0 × R`) plus an absolute
cap in metres therefore port between the pocket system and a future
real-scale system unchanged. Absolute-only ranges would need a second
tuning pass at every rescale. The same applies to ground features:
placement and scan range are in metres on the surface, which is
already real scale locally.

## 4. The data model: what a scan reveals

### 4.1 `ScanProfile` — the hidden truth (content-derived, §6)

One profile per `BodyId` (bodies) or `FeatureId` (ground). Fields:

```text
BodyProfile {
    composition_class: Rocky | VolatileRich | Metallic | Icy | Gaseous | Asteroidal | Cometary
    composition:       [ (element_or_compound, fraction) … ]   // sums to 1.0; validated at load
    atmosphere:        None | Atmosphere { gases: [ (Gas, fraction) … ], pressure_bar: f64,
                                           temp_k_range: (f64, f64), breathable: bool, toxic: bool }
    surface_temp_k:    f64          // derived from host flux + albedo (§4.3), not rolled
    albedo:            f64          // 0.05–0.7, table-bounded
    resources:         [ ResourceFlag { kind, abundance: 0..1, depth_m } … ]
    anomalies:         [ AnomalyFlag … ]   // rare; drives quests
}
```

Ground features use a parallel, smaller profile:

```text
FeatureProfile {
    feature_kind: Mineral | Geological | Flora | Fauna | Anomaly
    template_id:  String             // key into content tables (e.g. "crystal_cassiterite")
    composition:  [ (element, fraction) … ]   // measured ground-truth values
    abundance:    0..1               // mining / sampling yield driver
    rarity:       Common | Uncommon | Rare | Unique
}
```

Truth is **never serialised**. It is a pure function of seed + tables
(§6–§7), regenerated whenever needed. What is serialised is only the
record (§4.2).

### 4.2 `ScanRecord` — what the player knows (per-save state)

```text
ScanRecord {
    target:        BodyId | FeatureId
    stage:         Detect | Survey | Detailed
    coverage:      f32               // Detailed progress 0..1 (paused, not reset)
    estimates:     DerivedEstimates  // recomputed from profile + stage; see §4.3
    first_seen:    step_count        // integer sim clock, not wall clock
    first_discovery: bool            // this save's first Detailed (payout gate, §5)
    content_version: u32             // tables version the record was derived under
}
```

Estimates are **stage-gated fields**, not a single blob:

| Field | Detect | Survey | Detailed |
|---|---|---|---|
| Existence / class | ✓ | ✓ | ✓ |
| Range, bearing | ✓ (live) | ✓ (live) | ✓ (live) |
| Mass, radius | — | Estimate ± error bar | Confirmed (error-free) |
| Composition class | — | ✓ | ✓ + fractions |
| Atmosphere presence | — | ✓ | Gases + pressure + breathability |
| Surface temperature | — | Band (±25 K) | Value (±2 K) |
| Habitability (§4.3) | — | Tier only ("potentially habitable") | Full sub-score breakdown |
| Resources / anomalies | — | Flag: "resource signature detected" | Kind + abundance + depth |
| Ground truth / sample | — | Class only | Measured values; sample collectable |

Error bars shrink deterministically with stage and quality: Survey
mass error is a function of `(target_hash, stage)` in the 2–10% band,
Detailed is exact. The error is *derived*, so two players scanning the
same body get the same "wrong" Survey mass — a shared, checkable
fiction, not per-player noise.

### 4.3 Habitability: a breakdown, not a roll

Habitability is computed, never assigned by a coin flip:

```
T_eq  = ( L_host / (16πσ d²) · (1 − albedo) )^(1/4)        // equilibrium temperature
g     = G · M / R²                                          // from true mass/radius
subscores:  temperature (T_eq vs. liquid-water window)
            atmosphere  (pressure, O2/CO2/N2 mix, toxicity)
            water       (volatile fraction + T_eq band)
            gravity     (0.3–2.0 g band)
            radiation   (host spectral class / flare flag from tables)
tier:       Uninhabitable | Marginal | Habitable | Exceptional
```

The temperature sub-score uses the habitable-zone concept from
Kopparapu et al. (2013): effective stellar flux at the conservative
inner/outer edges of `1.06` / `0.36` (runaway-greenhouse / maximum-
greenhouse) and optimistic edges of `1.78` / `0.32` (recent Venus /
early Mars) for a Sun-like host [9][10]. The game simplifies: it needs
only a host flux (star luminosity / distance²) and an albedo, then
bands the result. **Gap to close before Detailed bodies ship:** `Body`
has no temperature/luminosity field, and `StarLightProfile`
(`lighting.rs`, Astraea 8500 K / Vesper 4200 K) is presentation data.
Habitability therefore needs a content-side host table
(`star_id → { luminosity_w, temperature_k }`) keyed by `BodyId`, or a
`StarProfile` content type — decide in the v0.3 content spec; do not
infer luminosity from the lighting intensity (`I_v` in candela is a
photometric presentation value, not a bolometric one — see
`docs/research/star-photometry.md` §5).

## 5. How scan results feed quests and the economy

### 5.1 Discovery payouts (the primary loop)

- **First Detailed scan of a target in a save** pays a discovery bonus
  scaled by `rarity × stage value × kind multiplier`, from a content
  table. Detect/Survey pay a small fraction; re-scans pay nothing.
  This is the *Elite Dangerous* Vista-Genomics / *No Man's Sky*
  discovery-value pattern [1][3]: exploration itself is the income
  source, independent of mining or combat.
- **Data is sellable, not just scannable.** A completed Detailed record
  can be "transmitted" to a station (docked, §2.2 of PLAN-v0.2) for a
  one-time sale price; after sale the record stays (knowledge is
  permanent) but the payout is consumed. This gives docking a second
  purpose and gives the economy a pure-information commodity that
  needs no cargo space.
- **Co-op / server note (ADR-0009):** "first discovery" must be
  server-authoritative in multiplayer — the first *client* to complete
  Detailed gets the bonus; others still get their own record. Do not
  let two clients farm the same first-discovery flag.

### 5.2 Quest hooks

Quests never ask for raw numbers; they ask for **predicates over
records**, authored as data (§8):

- *"Survey three moons of Veyra."* — `stage ≥ Survey` on any 3 bodies
  of `Kind::Moon` whose host is Veyra.
- *"Find a world with a breathable atmosphere and bring back a sample."*
  — Detailed record with `atmosphere.breathable` **plus** a ground
  sample from that body. Forces the orbital → ground chain.
- *"Chart a habitable candidate."* — Detailed with habitability tier
  `Habitable` or better. Rewards a survey contract.
- *"Locate the anomaly signature."* — Detailed flag `anomalies`
  non-empty (rare, seeded — §6.3).

Because predicates read `ScanRecord`s only, a quest author can write
them before any scan UI exists, and a completed scan can satisfy
multiple quests at once. Quest progress is a derived view, not stored
per-quest scan state.

### 5.3 Mining and settlement gating

- **Mining:** Survey reveals a resource *flag*; Detailed reveals
  abundance and depth. Mine yield is a function of the Detailed
  abundance (unknown abundance = survey-grade yield estimate with
  error bars). This makes Detailed scanning the difference between
  "there's something here" and a profitable claim.
- **Settlement / landing suitability:** a Detailed record with
  habitability + atmosphere data is the prerequisite for landing
  pods, habitat placement, and EVA safety warnings. Until v0.3's
  surface systems exist, Detailed is the gate that *unlocks* them.

## 6. Determinism and content generation

### 6.1 The rule

> **A completed scan is a pure function of
> `(content_spec_version, system_seed, target_id, sensor_profile_id,
> stage, power_setting)`.** No RNG call at scan time, no wall clock,
> no `HashMap` iteration order, no frame-rate dependence. The same
> inputs produce bit-identical estimates, error bars, and habitability
> sub-scores on every run, every reload, and every client.

Consequences that are easy to violate and must be designed out:

- **Do not roll at completion.** The natural implementation — "when
  the scan finishes, draw from a RNG" — is forbidden. Instead, the
  profile is derived from the seed *before* the scan starts (§6.2),
  and the estimate function is a pure mapping `(profile, stage,
  quality) → estimates`. The dwell timer only decides *when* the
  player sees a pre-existing answer.
- **Do not store derived floats in the save.** Store only
  `(target, stage, coverage, first_seen_step, content_version)`. On
  load, re-derive the profile and re-apply the stage gate. This
  avoids the `serde_json` `float_roundtrip` problem entirely for scan
  data (ADR-0007 §5) and means a content-table fix never leaves a
  save with stale, contradictory estimates.
- **Integer-only derivation.** Use a splitmix64 / xorshift substream
  seeded by `hash(system_seed, target_id, content_version)` — integer
  ops only, no `ln`/`exp`. `system.rs`'s `range_log` already shows
  the libm portability caveat (`docs/research/determinism.md` §6);
  scan truth must not inherit it. Fractions are produced by integer
  weights normalised at table-build time, never by transcendental
  jitter.
- **Stable target identity.** Key derivation by `BodyId` (stable
  across save/load, ADR-0007) and by *name* as a fallback for
  pre-snapshot saves — never by `Vec` index, which merge/remove can
  shift. Ground features key by `(body_id, surface_cell_id)` where
  the cell id is a spatial hash of position, so feature identity is
  a function of place, not of spawn order.

### 6.2 Body profiles from the seed

For each body: seed a substream from `(system_seed, body_id)`, draw a
composition template weighted by `Kind` (e.g. `Planet` draws from
rocky/volatile/gaseous templates; `Asteroid` from metallic/rocky/icy;
`Star` gets no atmosphere/composition profile — stars reveal spectral
class and luminosity class only, from the host table §4.3), then draw
bounded jitter values from the template's ranges using integer
mappings. The result is cached in memory as a `ScanProfile` and
recomputed identically on every load. Named/authored bodies (Veyra,
Astraea…) override the draw with explicit table entries — authoring
beats generation, generation beats absence.

### 6.3 Ground features from a surface hash

Ground features are placed by a deterministic spatial hash over
surface cells: `feature_at(body_id, cell_id) → Option<FeatureProfile>`
is a pure function of the body seed and cell coordinates. Scanning
*reveals* a feature that was always there; a scan that finds nothing
is a true negative (the cell is empty), not a failed roll. Density
and rarity come from per-biome tables (§8). This is what makes
"survey then land" a meaningful decision: the player can survey a
region from orbit (coarse feature density), then land where the
density function is high — and the ground truth will match the
orbital inference, because both derive from the same seed.

## 7. UI / HUD implications

### 7.1 Ship HUD (orbital scanner)

- **Target bracket + stage pips.** The targeted body gets a bracket
  with three stage pips (Detect / Survey / Detailed); completed pips
  are filled, the active one pulses. This is the single most
  important affordance — the player must always know *what stage
  they are on and what is next*.
- **Progress ring + live gates.** While scanning: a ring filling with
  progress, plus a one-line reason when gated — `OUT OF RANGE`,
  `BEHIND HULL` (cone), `INSUFFICIENT POWER`, `TARGET TOO FAST`,
  `BLOCKED BY VEYRA`. A progress bar with no reason for stalling is
  the classic scanning frustration; the reason line is mandatory.
- **Power readout.** Current draw vs. allocation, in the same units
  the player set the power slider with. The power slider is the
  primary control: raise it for speed, lower it to stay inside the
  budget.
- **Readout panel (progressive disclosure).** A side panel that shows
  `UNKNOWN` for ungated fields and reveals them stage by stage
  (§4.2 table). Survey shows `MASS ≈ 1.42e24 kg ±6%`; Detailed shows
  `MASS 1.4231e24 kg` and the full breakdown. Habitability shows as
  sub-score bars (temperature / atmosphere / water / gravity /
  radiation) with the tier only after Detailed — a Survey-level
  "potentially habitable" tag is a teaser, not a verdict.
- **Contact list.** Detected-but-unsurveyed bodies appear in the
  nav/contact list as unresolved contacts (the *Elite* "honk then
  scan" flow [2]). Detecting is free and fast; the list is the
  incentive to keep flying past things.

### 7.2 Handheld Science Tool (on foot)

- **Reticle + sweep.** The `fieldglass.glb` `Scan` clip plays on
  activation; the reticle is the cone. Sweep mode (Detect) paints
  hotspot markers only within sweep range and only for the current
  stage — no wallhack: a Rare deposit outside sweep range is
  invisible, and Survey-level markers do not reveal abundance.
- **Proximity prompt.** At Detailed range, a single contextual
  prompt ("Hold to analyse") — controller-native, no hover or
  precision aiming beyond the reticle (gamepad support is deferred
  to v0.3 in PLAN-v0.2 §1; design the prompt for it now).
- **Sample feedback.** A completed ground Detailed scan offers
  "Collect sample" as a distinct action from scanning. Scanning
  measures; sampling takes. The distinction is the quest hook (§5.2).

### 7.3 HUD rules inherited from the project

- Range and angular quantities computed in f64 from physics state,
  formatted for display only at the last step (same rule as LOD
  tier selection, `docs/research/lod.md` §2).
- Colour is never the only channel: stage pips, text labels and
  icons carry state (breathable/toxic, habitable tier) as well as
  colour.
- Scan state must survive pause, save, and warp without corrupting
  the record: coverage is a saved value, and the completion step is
  the integer `step_count`, never `Time::delta_secs()` accumulation.

## 8. Content authoring (data-driven scan tables)

Authors add bodies, features and sensor types by editing tables —
no engine code (satisfying `requirements.md` "Ability to add game
content without needing engineering"). Tables are plain data
(RON/TOML/JSON; pick one in the v0.3 content spec — the format is a
choice, the *separation* is the requirement), loaded and validated at
startup:

| Table | Contents |
|---|---|
| `sensors.toml` | Sensor profiles: `max_range`, stage gates (as `×R` multipliers), cone, dwell, power draw, falloff exponent, per-instrument |
| `compositions.toml` | Composition templates per `Kind`: weighted template list, element sets, fraction ranges, atmosphere gas sets and pressure ranges |
| `habitability.toml` | HZ flux edges (conservative/optimistic), sub-score bands (temperature, gravity, pressure), tier thresholds |
| `features.toml` | Ground feature templates per biome: kind, rarity weights, abundance ranges, composition, payout |
| `payouts.toml` | Discovery / data-sale prices by stage, kind, rarity; first-discovery multiplier |
| `quests` (predicate DSL) | Quest criteria over `ScanRecord` fields (§5.2) — no code per quest |

Validation at load (fail loudly, never silently clamp): composition
fractions sum to 1.0 ± 1e-6; stage gates are strictly decreasing in
range and strictly increasing in dwell and power; every template's
`Kind` exists; every `template_id` referenced by a feature exists;
payouts are non-negative. A bump of `content_spec_version` marks
existing records stale (they re-derive on next scan, §6.1) and is
the documented way to retune the game without breaking saves.

Example (illustrative, not an implementation):

```toml
[sensors.orbital]
detect_range_x_r   = 400.0
survey_range_x_r   = 120.0
detailed_range_x_r = 3.0
survey_dwell_s     = 12.0
detailed_dwell_s   = 60.0
survey_power       = 0.4
detailed_power     = 1.0
falloff_exponent   = 4.0   # active radar; passive stages override to 2.0
```

## 9. Sequencing and open questions

**Sequencing.** v0.2: nothing (deferred with terrain/surface frames,
PLAN-v0.2 §1). v0.3, in order: (1) content tables + `ScanProfile`
derivation + orbital Detect/Survey (needs only the snapshot system
and existing `Body` state); (2) orbital Detailed once the host-star
luminosity table (§4.3) is authored; (3) ground scanning after the
surface frame (`FrameId`, additive per PLAN-v0.2 §0/§5.4) and
first-person movement exist. Each step is headless-testable: profile
derivation and estimate gating are pure functions; only the HUD and
dwell timers need a window.

**Acceptance tests (headless, pure functions):**
`scan_profile_is_pure` (same seed+id → identical profile, twice, and
after a serialise round-trip of the *record* only); `estimates_are_
stage_gated` (Survey never exposes Detailed fields); `error_bars_
shrink_by_stage` (Survey mass error > Detailed = 0); `quality_follows_
falloff` (doubling range at fixed power reduces quality by the
declared exponent factor); `habitability_uses_host_flux` (same body,
brighter host → higher temperature sub-score); `scan_does_not_mutate_
physics` (100 scans leave `PhysicsWorld` bitwise identical).

**Open questions for the v0.3 spec:**
1. Host-star luminosity: new content table vs. a `StarProfile` type
   on the demo side (§4.3). Blocking for Detailed habitability.
2. Ship power allocation: a real (if abstract) power system, or a
   per-sensor fixed budget until one exists? (§3.1)
3. Multiplayer first-discovery: server flag per target, or per-player
   records with a shared "already charted" marker? (ADR-0009; §5.1)
4. Should Detect be able to reveal *other ships* (contacts), or is
   scanning bodies/features only in v0.3? The stage machine supports
   it; the data model does not yet.

## Sources

- [1] *Elite Dangerous* — Detailed Surface Scanner / exobiology
  (surface mapping, signal heatmaps, Vista Genomics sale):
  https://edfieldmanual.com/wiki/Detailed_Surface_Scanner ;
  https://edfieldmanual.com/wiki/Exobiology
- [2] *Elite Dangerous* FSS/DSS discovery flow (Honk → FSS → surface
  scan): https://www.steamcommunity.com/app/359320/discussions/0/4414173228272285014/
- [3] *No Man's Sky* Analysis Visor (primary/secondary element reveal,
  upgrades): https://nomanssky.fandom.com/wiki/Analysis_Visor
- [4] *No Man's Sky* Survey Device / Surveying Mode (hotspot hunting,
  proximity-gated detailed info):
  https://nomanssky.fandom.com/wiki/Survey_Device
- [5] Radar range equation, `Pr ∝ Pt·Gt²·λ²·σ / R⁴`:
  https://en.wikipedia.org/wiki/Radar_equation ;
  https://www.radartutorial.eu/01.basics/pubs/Understanding_Radar_Equation.pdf
- [6] Radar range equation derivation (two `1/R²` spreading losses):
  https://usafa-ece.github.io/ece-495-ew/block01/L03_RadarRangeEquation_Reading.html
- [7] Handheld XRF / LIBS for in-situ elemental analysis (ground-truth
  composition vs. remote inference): general prospecting practice;
  see e.g. the LIBS/XRF literature — game design uses the distinction,
  not instrument specifics.
- [8] Remote sensing vs. in-situ measurement distinction (spectroscopy
  / radar altimetry as inference with error bars): standard planetary
  remote-sensing practice (e.g. Mars Reconnaissance Orbiter SHARAD/
  CRISM vs. rover ChemCam). No single citation is load-bearing.
- [9] Kopparapu et al. (2013), *Habitable Zones Around Main-Sequence
  Stars: New Estimates*, ApJ 765:131 — HZ flux edges (inner 0.99 AU /
  1.06 S_eff runaway, outer 1.70 AU / 0.36 S_eff maximum greenhouse):
  https://arxiv.org/html/1301.6674v2
- [10] Kasting et al. (2013), *Remote life-detection criteria…*,
  PNAS — optimistic edges (recent Venus 1.78, early Mars 0.32):
  https://www.pnas.org/doi/10.1073/pnas.1309107110
- Project contracts: `requirements.md` (exploration items);
  `docs/PLAN-v0.2.md` §0, §1 (deferrals), §5 (frozen `Body` fields,
  presentation-only `FrameOrigin`); `docs/adr/0007-snapshot-schema.md`
  (versioned sections, `float_roundtrip`, seed in header);
  `docs/adr/0009-networking.md` (server-authoritative);
  `docs/research/determinism.md` §6 (integer-only generation, libm
  caveat); `docs/research/star-photometry.md` §5 (photometric vs.
  bolometric luminosity); `docs/research/lod.md` §2 (f64-before-f32
  range rule); `crates/stellar-demo/src/system.rs` (seed-42
  xorshift64\* builder).
