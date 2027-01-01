# Planet Biomes (v0.4+): Scan-Gated Classification, Materials, and the Pre-Landing Reveal

**Status:** Research brief / specification. No engine code.
**Scope:** What grows, where, and what it looks like on a landing patch —
biome classification from temperature, pressure, and water availability;
material mapping (grass / rock / ice / water and their intermediates);
flora/fauna placeholders; and how orbital scan data predicts biomes
*before* landing, with handheld scans confirming them on the ground.
Biomes are a presentation/scan layer over the terrain bake, never a
physics input.
**Inputs read:** `docs/research/terrain.md` (§2 baked grid, §6 biome
mapping, §7 determinism, §9 sequencing), `docs/research/scanning.md`
(§2 stages, §3 range/power/dwell, §4 `ScanProfile`/`ScanRecord`,
§4.3 habitability, §6 determinism, §8 content tables),
`docs/research/atmosphere.md` (§2 atmosphere profiles per body),
`docs/research/determinism.md`, `docs/adr/0011-eva-nested-frames.md`
(§3 `SurfaceProbe`, §4 sequencing), `docs/adr/0008-perf-budget-and-lod.md`,
`docs/demo-system.md` (Veyra, Ondine, Kestrel, Sirocco, Corvina,
Thalia), `docs/PLAN-v0.4.md` (§3 terrain, §4 deferred mining/scanning).

## 0. Recommendation (TL;DR)

1. **Biomes are a pure function, exactly as terrain.md §6 specifies —
   this doc fills in the tables that function consults.** 
   `biome_at(body, x, y)` takes the body's `ScanProfile` (global gates:
   temperature, pressure, atmosphere, volatiles), the baked terrain
   fields (`h`, slope), and the moisture field (local selectors), and
   returns exactly one biome. The mesh builder, the orbital prediction,
   and the handheld scan all call the same function, so visual, scan,
   and prediction can never disagree about *rules* — only about
   *knowledge* (predicted vs. measured, §5).
2. **Two-tier classification: body gates first, local fields second.**
   Temperature and pressure decide what *can* exist anywhere on the
   body (habitability bands, §2). Elevation, slope, and moisture then
   decide what *does* exist at `(x, y)` (§3). No atmosphere ⇒ no
   vegetation at any moisture; pressure below water's triple point
   (611 Pa) ⇒ no liquid water at any temperature. Local fields never
   override a failed body gate.
3. **Material is a lookup from biome, not a second classifier.**
   Each biome row names one primary material — grass, rock, ice,
   water, regolith/sand, or scree — plus a tint range and slope-
   darkening rule (§4). v0.4 renders it as per-vertex tint only
   (terrain.md §3.3); textures are v0.4.1 and must reuse the same
   table, so a visual upgrade cannot change a scan result.
4. **Flora and fauna are data placeholders, not systems.** Flora
   templates exist as deterministic, instanced-static prop
   placeholders from v0.4.1; fauna templates exist only as scan
   records (habitat suitability / signs) until a behaviour system
   exists (§6). Neither affects physics, AI, or economy in v0.4.
5. **Scanning reveals biomes in three steps of decreasing uncertainty:
   Survey (tier only) → Detailed orbital (predicted biome set and
   dominant class, with error bars) → handheld Detailed (measured
   ground truth at `(x, y)`) (§5).** Orbital stages predict; only the
   ground instrument measures. A player can therefore choose *where
   to land* on a predicted biome distribution, and verify it on
   arrival — but prediction is never presented as measurement.
6. **Terrain ships first, biomes second — strictly.** v0.4 steps 1–3
   (bake, probe, chunked rendering) ship with a single regolith tint.
   Biome tint and the scan-agreement test are step 4 of terrain.md §9.
   Biomes add no new physics backend, no new frame, and no per-frame
   cost; if the budget gate fails, biome detail degrades first (§8).

## 1. Where biomes sit (and what they must not touch)

```
stellar-physics   SurfaceProbe (sphere / Heightfield) — unchanged.
                  biome_at is NOT a probe backend; h, slope come
                  from the baked grid read-only.
stellar-engine    biome_at(body, x, y) -> (Biome, Material, tint)
                  moisture field, chunk-mesh vertex tint
stellar-demo      biomes.toml / habitability.toml / flora & fauna
                  tables; ScanProfile content; HUD prediction UI
```

Rules inherited, not re-decided:

- **Biomes never feed physics.** Material does not change traction,
  friction, or grounding in v0.4 — slope already gates traction
  (terrain.md §5.1, `max_walk_slope_cos`). A grass patch on a steep
  slope is still a slide; a flat ice patch is still walkable until
  a slip model is separately specified and tested. Material is
  scan/presentation data.
- **Biomes never feed terrain generation.** Erosion and fBm run
  before any biome is consulted. A biome cannot carve a channel or
  raise a ridge; moisture is an *input* field (own sub-seed,
  terrain.md §7), not a result of vegetation.
- **One classification, three consumers.** Mesh tint, orbital
  prediction, and handheld measurement share `biome_at`. The
  difference between consumers is only *which inputs are known*
  (§5.2): orbital prediction substitutes banded/estimated global
  inputs and a coarse moisture sample; the ground scan uses the
  baked grid and the full profile. There is no second, "visual"
  biome rule.
- **Gas and ice giants have no biomes.** Corvina and Thalia have no
  `TerrainProfile` and no patch (terrain.md §1); `biome_at` is
  unreachable for them. Their scan Detailed reports composition and
  atmosphere only (scanning.md §4.1).

## 2. Habitability bands: temperature × pressure × water

Body-level gates come from `ScanProfile` (scanning.md §4.1): 
`surface_temp_k`, `atmosphere.pressure_bar` and gas mix, albedo,
volatile (water-bearing) fraction in `composition`, and the host-star
flux used for `T_eq` (scanning.md §4.3). Terrain.md §6 already
decides that pocket-planet relief (120–360 m) changes temperature by
only ~1–2 K, so temperature is a *body* property, not a function of
`h`. Pressure and water are likewise body properties. Bands below are
the *defaults*; per-body overrides live in `habitability.toml`
(scanning.md §8) and authored `ScanProfile` rows beat generated ones.

### 2.1 Temperature bands

Bands are on mean surface temperature in kelvin. They are named for
the scan readout, not for Earth analogues — a "temperate" pocket
planet is one whose band permits liquid water and vegetation *given
its pressure*, not one that resembles Earth.

| Band | `surface_temp_k` | Meaning for classification |
|---|---|---|
| Cryogenic | < 120 | Ice is the only water phase; vegetation impossible |
| Frozen | 120 – 250 | Water frozen if present; no vegetation |
| Cold | 250 – 273 | Below 273.16 K at 1 atm: frozen, but near the liquid boundary — pressure can matter (§2.2) |
| Temperate | 273 – 310 | Liquid water possible (pressure permitting); vegetation band |
| Warm | 310 – 340 | Liquid water possible; vegetation marginal at the hot end (heat stress) |
| Hot | 340 – 450 | Liquid water only under high pressure; vegetation impossible |
| Extreme | > 450 | No liquid water, no vegetation; rock/regolith only |

The 273–310 K temperate band is deliberately narrower than the
Kopparapu habitable zone in *flux* terms (conservative inner/outer
edges 1.06 / 0.36 of Earth's flux [9][10] in scanning.md §4.3):
flux bands decide whether a body *can* be temperate given its host
and albedo; the temperature band decides what the scan *measured*.
Both feed the same sub-score, but the readout must say which one is
being shown.

### 2.2 Pressure bands and the liquid-water window

Liquid water exists only between its triple point (611.657 Pa,
273.16 K) and its critical point (22.06 MPa, 647.096 K) [11]. This
is not a cosmetic detail: it is the cheapest hard gate in the
system, and it is what makes pressure a classification input rather
than a flavour number.

| Pressure band | `pressure_bar` | Consequence |
|---|---|---|
| Vacuum | < 0.00611 | Below the triple point: water is ice or vapour, never liquid. No water/wetland biome, no vegetation. |
| Thin | 0.00611 – 0.1 | Liquid possible in principle (near-triple-point temperatures only) but atmosphere too thin for vegetation in v0.4 defaults; ice/shore only. |
| Low | 0.1 – 0.5 | Liquid possible across the temperate band; vegetation only if a vegetation-suitable gas mix is present. |
| Earth-like | 0.5 – 2.0 | Full liquid window; all temperate biomes available. |
| High | > 2.0 | Liquid window widens upward in temperature; vegetation gate unchanged (gas mix decides). Above ~22 MPa, no liquid phase at any temperature — no named body is expected here; the table must still reject it rather than clamp. |

Pressure also feeds the *freezing/melting* boundary only weakly at
these pressures (depression is ~0.0074 K per 100 bar — negligible
at pocket scales), so v0.4 uses the fixed 273.16 K threshold and
does not model pressure-dependent melting. The pressure gate that
matters is the *existence* gate (triple point, critical point), not
a shifted freezing point. If a future body is authored above
2 MPa, revisit — do not silently extrapolate.

### 2.3 Water availability (third gate)

Temperature and pressure say whether liquid water *could* exist;
composition says whether the body *has* any. The third gate is the
volatile fraction of `ScanProfile.composition` (water, ammonia, and
other volatiles; scanning.md §4.1):

| Volatile fraction | Gate |
|---|---|
| < 0.01 | Dry body: no water, wetland, or ice-from-water biomes. Ice biomes only if the composition class is `Icy` (CO₂/NH₃ ice is a different material row, §4). |
| 0.01 – 0.10 | Water is localised: shore/wetland only where `h` is low and moisture high (§3); no widespread water material. |
| > 0.10 | Water is abundant: shore/wetland available at low `h`; water material may appear as pooled water in depressions (§4). |

The local moisture field (§3) then *distributes* this water within
the patch; it never creates water on a dry body. This ordering —
global gates, then local distribution — is what keeps a single
moisture noise field from accidentally making Kestrel (desert)
greener than Veyra.

### 2.4 Combined body habitability verdict

The three gates combine into the sub-scores scanning.md §4.3 already
defines (temperature, atmosphere, water, gravity, radiation), and
the tier is a threshold over them, not a separate roll:

| Tier | Rule (defaults) |
|---|---|
| Uninhabitable | Any hard gate fails: vacuum pressure, extreme temperature, toxic gas mix, or volatile fraction < 0.01 with no atmosphere. |
| Marginal | Liquid water possible but one sub-score is marginal (e.g. thin atmosphere, cold band, low gravity). Vegetation possible only in sheltered local conditions (§3). |
| Habitable | Temperate band, Earth-like or low pressure, non-toxic atmosphere, volatile fraction > 0.01. Vegetation band open. |
| Exceptional | Habitable plus volatile fraction > 0.10 and pressure in 0.8–1.5 bar. (No demo body is expected to reach this; the tier exists so authored content can, and so the table is total.) |

Tier is reported by Survey ("potentially habitable" teaser) and in
full by Detailed (scanning.md §4.2). **Tier is a property of the
body, not of a patch.** A Habitable body still has rock scree on
steep slopes and ice in cold moisture pockets — the tier gates
*possibility*, §3 selects *actuality*.

## 3. Local classification: `biome_at(body, x, y)`

### 3.1 Inputs and order

```
biome_at(body, x, y) -> (Biome, Material, tint)
  inputs: ScanProfile(body)      — gates of §2 (temp, pressure,
                                    gases, volatile fraction)
          h(x, y), slope(x, y)   — baked grid (terrain.md §2.4, §5.1)
          moisture(x, y)         — independent fBm field, own
                                    sub-seed (terrain.md §2.4, §7)
          host_flux(body)        — host table (scanning.md §4.3)
  output: exactly one Biome; material + tint from §4 table
```

Classification is first-match-wins in a fixed order, so every
`(x, y)` on a patched body has exactly one biome and the function is
total. The order below extends terrain.md §6 (rows 1–6) with the
pressure/water gates of §2 and an explicit water row; thresholds
are defaults in `biomes.toml`, overridable per `TerrainProfile`:

| # | Condition (all gates evaluated in order) | Biome |
|---|---|---|
| 1 | slope > 0.55 (~30°) | **Rock scree** — material: rock (composition tint). Slope outranks everything: a steep vegetated hillside is scree, not grass. |
| 2 | slope > 0.35 and `h` > 0.7 × amplitude | **Exposed rock** — material: rock. High, steep, or both. |
| 3 | Liquid water possible (§2.2) **and** `h` < 0.12 × amplitude **and** moisture > 0.6 **and** volatile fraction > 0.01 | **Water / shore** — material: water (pooled) or shore (beach regolith), split at moisture > 0.75. Requires all three gates; low `h` alone is just regolith. |
| 4 | `h` < 0.12 × amplitude **and** moisture > 0.6 **and** atmosphere present **and** liquid water possible | **Wetland** — material: grass (wet, dark tint) or regolith. The frozen/thin-atmosphere analogue of row 3: wet ground, no standing water. |
| 5 | moisture > 0.65 **and** temperature in vegetation band (temperate, or warm below 325 K) **and** atmosphere present **and** non-toxic gas mix | **Vegetation** — material: grass. Subtype by temperature: temperate grassland (273–310 K) / arid scrub (310–325 K, moisture > 0.65 only). |
| 6 | temperature < 273 K (or frozen/cryogenic band) **and** moisture > 0.4 **and** volatile fraction ≥ 0.01 | **Ice / snow** — material: ice. On an `Icy` body with volatile fraction < 0.01, ice from CO₂/NH₃ uses the same row with the dry-body tint (§2.3). |
| 7 | else | **Regolith / sand** — material: sand/regolith (composition tint). The default; also the *only* biome on vacuum, extreme, or toxic bodies. |

Notes that are load-bearing:

- **Rows 3–6 all require a §2 gate.** A cold, dry body never gets
  row 6 from moisture alone; a vacuum body never gets rows 3–5.
  The gate checks are cheap boolean tests on the `ScanProfile`
  cached per body — they are not re-derived per vertex.
- **Row order is the semantics.** Slope first (terrain beats
  climate), then water, then vegetation, then ice, then default.
  Reordering rows changes biome areas without changing any
  threshold — so row order is part of `biomes.toml` versioning and
  a `content_spec_version` bump (§5.4), not a code tweak.
- **Moisture is a distribution field, not precipitation.** It is
  the fBm field terrain.md §2.4 reserves for this purpose, with its
  own sub-seed (`terrain_seed + 1`, terrain.md §7). It must not be
  rescaled per body to "look greener" — per-body control is the
  volatile/temperature/pressure gates, which the scan can see and
  report. A moisture field the scan cannot explain is a lie the
  player can catch on landing.
- **No latitude/day-night term in v0.4.** Temperature is a body
  mean; day/night and latitudinal bands are deferred with
  `day-night.md` and atmosphere entry. Adding a latitudinal
  temperature modulation later means adding one input to this
  function, not rewriting the table — the order stays valid.

### 3.2 Worked examples (authored targets, not canonical values)

These illustrate how the gates play out; the actual `ScanProfile`
numbers for named bodies are authored content and must be confirmed
in the v0.3/v0.4 content spec (scanning.md §9 open question 1).
Do not treat the temperatures below as decided.

| Body | Illustrative gates | Expected patch biomes |
|---|---|---|
| Veyra | Temperate, Earth-like pressure, non-toxic atmosphere, volatile > 0.01 | Grassland in moist low/mid ground, wetland at low `h`, rock/scree on steep slopes, regolith elsewhere. The v0.4 first patch. |
| Ondine | Volatile-rich (> 0.10), temperate, atmosphere present | Water/shore and wetland dominate low `h`; grassland only where moisture and slope allow. The water-biome test case. |
| Kestrel | Hot/warm band, thin or low pressure, volatile < 0.01 | Regolith/sand and rock only. No vegetation, no water, regardless of moisture noise. The dry-body gate test. |
| Sirocco | Frozen/cryogenic band, low volatile | Ice/snow where moisture > 0.4, regolith elsewhere, rock on slopes. The cold-body test. |
| Corvina, Thalia | No `TerrainProfile` | No `biome_at`. Scan Detailed reports composition/atmosphere only. |

## 4. Material mapping

### 4.1 Biome → material table

Material is the renderable/scanable surface class. It is a pure
lookup keyed by biome — there is no independent material
classification, and no material may appear that its biome row does
not name.

| Biome | Primary material | Tint (defaults) | Notes |
|---|---|---|---|
| Vegetation (temperate) | **Grass** | Green range, moisture-darkened at high moisture | v0.4: vertex tint only. Flora props (v0.4.1) sit *on* this material, §6. |
| Vegetation (arid scrub) | **Grass** (dry) | Ochre-green range | Same material class, different tint row — scans report "arid vegetation", not a new material. |
| Wetland | **Grass** (wet) / regolith | Dark green-brown | Split by moisture > 0.75; the tint, not the class, carries the wetness. |
| Water / shore | **Water** / shore regolith | Blue-grey pooled water; pale shore | Water is a *surface tint in depressions*, not a simulated liquid (§4.2). |
| Ice / snow | **Ice** | Near-white, high albedo tint | Dry-body ice (CO₂/NH₃) uses a paler, duller tint row; scan still reports material `ice`. |
| Exposed rock / scree | **Rock** | Composition tint (rocky/metallic/icy per `composition_class`) | Slope darkening applied on top (§4.3). |
| Regolith / sand | **Sand / regolith** | Composition tint | The default material; also what every ungated body shows. |

### 4.2 What "water" means in v0.4 — and what it does not

There is no water simulation in v0.4: no sea level, no fluid
height, no swim/float, no erosion-by-water at runtime. Row 3 of
§3.1 marks *pooled water in depressions* by tinting low-`h`,
high-moisture cells as water material. The suit still collides
with the heightfield datum (`h ≥ 0`, terrain.md §2.1) — stepping
into a "water" cell is stepping onto wet ground, not entering a
liquid. This matches the terrain model, where valleys are relative
depressions at `h ≈ 0`, never below datum.

Consequences, stated so nobody builds on a misunderstanding:

- Handheld scan reports material `water` as a *surface class*
  ("standing water, depth < 0.5 m (estimated)" — the depth figure
  is a display convention from `h` relative to the cell's local
  neighbourhood, not a measured fluid depth).
- Water material does not change the probe, the swept test, or
  traction (§1). A future water-simulation feature needs its own
  spec and its own probe backend; it must not be bolted onto the
  water tint row.
- Ondine's "ocean world" character (atmosphere.md §2) is therefore
  expressed in v0.4 as *abundance* of water/wetland biomes at low
  `h`, not as a global ocean. A true sea level is a v0.5+ trigger
  (terrain.md §9 deferrals: "water simulation").

### 4.3 Tint rules

- Per-vertex tint is computed at chunk-mesh build time from
  `biome_at` at the vertex (terrain.md §3.3) — never re-evaluated
  per frame, never cached separately from the mesh.
- Slope darkening: multiply tint by `1 − 0.35 × min(slope, 1.0)`
  for rock/regolith; vegetation and ice use a gentler `0.15` factor
  so grass does not read as rock on a 25° slope. This is the v0.4
  stand-in for baked AO (terrain.md §8); the texture atlas in
  v0.4.1 must preserve the same darkening function.
- Tint is `f32` albedo only. No normal maps, roughness maps, or
  specular variation in v0.4. Ice/water read as bright/dark, not
  as reflective — a `StandardMaterial` vertex-colour limit, stated
  plainly so the v0.4.1 atlas spec knows what it is fixing.
- **Acceptance invariant (terrain.md §9 test 7, restated for
  biomes):** for any sampled `(x, y)`, mesh vertex tint, handheld
  Detailed scan, and orbital prediction computed from the same
  inputs must name the same biome and material. A texture upgrade
  that changes tint values but not the biome/material mapping is
  fine; one that reclassifies is a bug.

## 5. The scan → biome reveal flow

### 5.1 Stage gates for biome knowledge

Scanning.md §2 already orders Detect → Survey → Detailed, and
§4.2 gates fields by stage. Biomes slot into that table as
follows — the biome column is *added* to the existing record, not
a parallel system:

| Knowledge | Detect | Survey | Detailed (orbital) | Handheld Survey | Handheld Detailed |
|---|---|---|---|---|---|
| Biome exists on body | — | Tier only ("potentially habitable") | Predicted biome set + dominant class | Coarse class at cell | Measured biome + material at `(x, y)` |
| Temperature / pressure | — | Temp band (±25 K); atmosphere presence | Value (±2 K); gases + pressure | — | Local confirmation only |
| Water availability | — | Composition class only | Volatile fraction + liquid-water verdict | — | Material + moisture band |
| Flora / fauna presence | — | — | Habitat suitability (predicted) | Feature class | Measured feature, sampleable |
| Uncertainty | — | High (banded) | Error bars on fractions | Moderate | None — ground truth |

Three rules govern the flow:

1. **Prediction is labelled prediction.** Orbital Detailed shows
   "PREDICTED: grassland dominant (60–75%)" — never "grassland".
   Handheld Detailed shows "MEASURED: grassland" (scanning.md
   §3.3's estimated-vs-measured distinction). The UI must make the
   difference visible at a glance (colour + text, scanning.md
   §7.3).
2. **Ground truth can contradict prediction, and that is a
   feature.** Prediction uses banded estimates of temperature and
   a coarse moisture sample (§5.2); the ground scan uses the
   baked grid. A cell predicted as grassland that measures as
   regolith is not a bug — it is the game teaching that Survey is
   inference. The *rules* still agree (§1); the *inputs* differ in
   precision. Acceptance tests assert rule agreement, not that
   every prediction is confirmed.
3. **No skipping.** Handheld scanning requires landing, which
   requires the `Surface` frame (ADR-0011), which requires the
   patch bake. Orbital Detailed is the last pre-landing step and
   the prerequisite for landing-pod / settlement gating
   (scanning.md §5.3). A quest that asks for a ground sample
   therefore forces the full orbital → ground chain (§5.3).

### 5.2 How orbital prediction is computed

Orbital Detailed does not have the patch grid (it is not baked
until descent, terrain.md §4), so prediction is deliberately
coarser than `biome_at`:

1. From the `ScanProfile` (Detailed: exact values ± error bars),
   evaluate the §2 gates to get the *eligible biome set* — e.g.
   temperate + Earth-like + volatile > 0.01 ⇒ {grassland, wetland,
   water/shore, exposed rock, scree, regolith}; ice excluded by
   temperature.
2. Estimate biome *fractions* by applying §3.1's order to a coarse
   moisture sample (the same fBm field, evaluated at 256 m
   resolution over the patch extent from the seed, before erosion)
   and a slope proxy (fBm gradient, not the baked grid). Fractions
   are reported as ranges, never point values, because both the
   moisture sample and the slope proxy are approximations.
3. Dominant class = the largest fraction. If the top two fractions
   are within 10 percentage points, report a tie ("grassland /
   regolith") rather than forcing a winner the data cannot support.
4. Habitat suitability for flora/fauna (§6) is computed from the
   eligible set + tier only — no per-cell fauna prediction from
   orbit.

This keeps prediction honest: it is `biome_at`'s *gates* evaluated
exactly and its *local selectors* evaluated coarsely. When the
patch bakes on descent, the same function with exact inputs
supersedes the prediction — the player watches the estimate
resolve into a map as they land and walk, which is the intended
exploration reward (scanning.md §5.1's discovery loop).

### 5.3 Landing-site selection

The prediction gives the player a decision, not just a readout:

- **Choose a biome, choose a patch.** The `SurfaceAnchor` for a
  landing (terrain.md §2.1) can be selected on the prediction:
  a low-`h`, high-moisture anchor biases toward wetland/grassland;
  a high-`h` anchor toward rock. The anchor is part of the save
  (terrain.md §7: `(body_id, terrain_spec_version, patch_anchor)`).
- **Quest hook (scanning.md §5.2 predicate style):** "Land on a
  grassland biome and collect a flora sample" is satisfiable only
  by Detailed orbital (prediction) → landing → handheld Detailed
  (measurement) → sample. Quests read `ScanRecord`s only.
- **EVA safety warning:** landing on a Marginal/Uninhabitable
  body is permitted (the game is not a survival sim by default)
  but the HUD warns from the Detailed record (pressure,
  temperature, toxicity). The warning is presentation of scan
  knowledge; it does not block movement.

### 5.4 Determinism of reveal

Everything in §5 is a pure function of `(content_spec_version,
system_seed, body_id, terrain_spec_version, sensor_profile_id,
stage, power_setting, x, y)` — the scanning.md §6.1 rule, extended
with the terrain version and coordinates. No RNG at scan time; no
wall clock; the save stores only `(target, stage, coverage,
first_seen_step, content_version)` plus the chosen anchor. On load,
profiles and biome predictions are re-derived; a stale record
re-derives on next scan after a version bump (scanning.md §6.1).
Feature placement for flora/fauna uses the spatial hash of
scanning.md §6.3 keyed by `(body_id, 32 m cell)` — a scanned
feature is always present, in the biome its cell measures as.

## 6. Flora and fauna placeholders

v0.4 has no vegetation meshes and no creatures. This section
specifies what exists *instead*, so the tables and scan hooks do
not have to be invented later under time pressure.

### 6.1 Flora: templates, then static instanced props

A `FloraTemplate` is a content row, not an entity:

```toml
[flora.tundra_tuft]            # illustrative
biomes        = ["vegetation", "wetland"]
min_moisture  = 0.55
max_slope     = 0.35            # never on scree, whatever the noise says
density       = 0.02             # expected instances per 32 m cell
scale_m       = [0.3, 1.2]
tint          = "grass"          # references the material tint row (§4.1)
render_level  = 1                # 0 = tint only, 1 = instanced static prop
sample_value  = 120              # discovery/sample payout (payouts.toml)
```

Rules:

- **Eligibility is biome-gated.** A flora template may only spawn
  where `biome_at` returns one of its `biomes` *and* slope/moisture
  pass its own bounds. Placement is a pure function of the cell
  hash (scanning.md §6.3); density is a probability over the hash,
  not a spawn roll.
- **v0.4: `render_level = 0`.** Flora is visible only as grass
  tint (§4). The templates exist, scans can already find
  "flora signature" features, but nothing is drawn. This is
  deliberate: tint first, props after the budget gate (terrain.md
  §9 step 5).
- **v0.4.1: `render_level = 1`.** Simple instanced static geometry
  (cross-quads or low-poly tufts, ≤ 6 tris each) placed by the
  same hash, batched per chunk, `NotShadowCaster`. No growth, no
  sway animation, no interaction. Instance count is a budget knob
  (§8), capped per chunk.
- **No behaviour ever in this system.** Flora does not move, eat,
  reproduce, or respond to the player. Anything more is a new
  system with its own spec.

### 6.2 Fauna: scan records only

Fauna has no rendering and no simulation in this version at all.
A `FaunaTemplate` row describes a *habitat*, not a creature:

```toml
[fauna.shore_wader]             # illustrative
biomes        = ["wetland", "water_shore"]
min_temp_k    = 273.0
max_temp_k    = 315.0
signs         = ["tracks", "droppings"]   # what a ground scan can find
rarity        = "uncommon"
render_level  = 0               # 0 = scan-only, forever until a fauna spec
```

- Orbital Detailed reports **habitat suitability** ("fauna
  habitat: likely — wetland present, temperature in range") from
  the eligible biome set (§5.2). It never reports a specific
  animal, count, or location.
- Handheld Survey may detect "fauna signs" in an eligible cell;
  handheld Detailed confirms the template and grants a sample
  (quest/economy hook, scanning.md §5.2). Signs are placed by the
  same cell hash as flora, gated by biome + temperature.
- **No entity is ever spawned.** There is no AI, no pathfinding,
  no collision, no player interaction. A future fauna system is a
  separate research doc with its own sequencing; this placeholder
  exists so quests and the economy can already reference fauna
  without spawning anything that would need to be un-spawned.

### 6.3 Why placeholders and not stubs

Both placeholder kinds are *complete data* with a render level of
0. The failure mode they prevent is the common one: a biome
system that renders grass tufts with a hardcoded species list and
then cannot add a fauna quest without engine changes. With the
tables above, adding a new flora/fauna row is content work
(scanning.md §8's "no engineering to add content" requirement),
and promoting `render_level` is a one-row change per template —
gated by the budget, not by a rewrite.

## 7. Data-driven tables

All biome data lives in content tables (RON/TOML/JSON — format
chosen in the v0.3 content spec, separation is the requirement,
scanning.md §8). No biome threshold, tint, or template is a code
constant.

| Table | Contents |
|---|---|
| `biomes.toml` | Biome rows: id, priority order (§3.1), condition thresholds, material mapping (§4.1), tint range, slope-darkening factor, display name |
| `habitability.toml` | Temperature bands (§2.1), pressure bands (§2.2), volatile thresholds (§2.3), sub-score bands, tier thresholds (§2.4), HZ flux edges (scanning.md §4.3) |
| `terrain_profiles.toml` (existing, terrain.md §7) | Per-body overrides: biome threshold deltas, moisture sub-seed offset, amplitude — authored rows beat generated ones |
| `flora.toml` / `fauna.toml` | Templates of §6.1 / §6.2 |
| `features.toml` (existing, scanning.md §8) | Ground feature templates per biome, including flora/fauna templates; rarity weights, abundance, payout |
| `sensors.toml` (existing) | Unchanged; biome knowledge is stage-gated by the same sensor profiles |

Example (illustrative — values are the §3.1 defaults, not decided
content):

```toml
[biomes.grassland]
priority   = 5
material   = "grass"
tint       = [0x5a7d2e, 0x7a9a3a]      # range; moisture interpolates
slope_darkening = 0.15
conditions = { min_moisture = 0.65, temp_k = [273.0, 325.0],
               requires_atmosphere = true, requires_non_toxic = true }
requires_liquid_water = true            # §2.2 gate
```

Validation at load (fail loudly, never silently clamp — scanning.md
§8): biome priorities are a permutation of 1..N with no gaps or
duplicates; every material referenced exists; every condition
range is non-empty and ordered; every flora/fauna template's
biomes exist; `render_level` is 0 or 1 (fauna must be 0);
pressure band boundaries are strictly increasing and include the
triple point. A table that fails validation blocks startup, as
with compositions.

## 8. Performance and budget

Biomes are designed to be free at runtime:

- `biome_at` is evaluated **once per chunk-mesh vertex at build
  time** (terrain.md §3.3) and **once per handheld query**. It is
  never called per frame, never per physics step. The global
  gates are cached per body; the local fields are grid lookups
  (terrain.md §5.1) plus one moisture fBm evaluation.
- Orbital prediction runs once per Detailed completion, over a
  coarse 256 m sample of the patch extent — order 10⁴ evaluations,
  not 10⁷. It is not on the frame path.
- Flora instancing (v0.4.1) is capped per chunk (default 256
  instances) and batched; if Scene D (terrain.md §9, ADR-0008
  protocol) exceeds p95 16.6 ms at Medium, the order of retreat
  is: (1) flora `render_level` back to 0, (2) texture atlas
  deferred, (3) coarser terrain LOD bands (terrain.md §8). Biome
  *classification* never degrades — a chunk may render coarsely,
  but a scan must still report the right biome.
- No new GPU resources in v0.4: vertex colours already exist for
  the terrain chunk material. The 16.8 MB height grid and 64-entry
  chunk cache (terrain.md §8) are unchanged.

## 9. Sequencing (terrain first, biomes second)

Governing order, extending terrain.md §9 — each step leaves the
demo flyable, and steps 1–3 must complete before any biome code
exists:

1. **Headless generation** (terrain.md §9 step 1): fBm + erosion
   bake. Biomes: nothing. The moisture field is baked alongside
   the height grid (its sub-seed is reserved now, terrain.md §7),
   but no classification runs yet.
2. **Physics backend** (step 2): `SurfaceProbe::Heightfield`.
   Biomes: nothing — the probe returns height/normal only.
3. **Chunked rendering** (step 3): LOD + skirts, one patch on
   Veyra, with a **single regolith tint** for every vertex.
   Screenshot gate: relief, horizon walk, slope slide, patch-edge
   taper. A patch that renders correctly with one tint is the
   proof the biome layer is not load-bearing for geometry.
4. **Biomes from scan data** (step 4): `biomes.toml` +
   `habitability.toml`, `biome_at`, per-vertex tint, orbital
   prediction on Detailed, handheld ground-truth scan, and the
   `biome_matches_scan` acceptance test. This is the first biome
   code in the project.
5. **Budget gate** (step 5): Scene D against ADR-0008; retreat
   order of §8 if Medium breaks.
6. **v0.4.1:** texture atlas (same classification), flora
   `render_level = 1` instanced props, slope/AO darkening upgrade.
   Fauna remains scan-only.
7. **v0.5+ (deferred, trigger-gated):** multiple patches per body
   / tile streaming; true water simulation and sea level;
   latitudinal temperature bands with day/night; fauna behaviour
   (its own spec); dynamic terrain. None of these may leak into
   the v0.4 `biome_at` signature as special cases — they add
   inputs or new functions, not branches on existing ones.

## 10. Acceptance tests (headless, pure functions)

Extends terrain.md §9 tests 1–9; biome tests run only after step 4:

1. `biome_classification_is_total`: for every sampled `(x, y)` on
   a patched body, `biome_at` returns exactly one biome; priorities
   in `biomes.toml` are a permutation of 1..N.
2. `biome_gates_outrank_local_fields`: no atmosphere ⇒ no
   vegetation/wetland at any moisture; pressure < 611 Pa ⇒ no
   water/wetland at any temperature; volatile fraction < 0.01 ⇒
   no water/vegetation; extreme band ⇒ rock/regolith only.
3. `biome_order_is_slope_first`: a steep, moist, temperate cell is
   scree, not grassland; a high steep cell is exposed rock.
4. `biome_is_deterministic`: same `(system_seed, body_id,
   terrain_spec_version, content_spec_version, x, y)` ⇒ identical
   biome, material, and tint, twice and after re-derivation.
5. `biome_matches_scan`: mesh vertex tint and handheld Detailed
   scan agree on biome + material at sampled points; orbital
   prediction's eligible set contains the measured biome (the
   *set* must be right even when the fraction estimate is off).
6. `prediction_is_labelled_and_coarse`: orbital Detailed reports
   ranges and a possible tie, never point fractions; Survey
   reports tier only.
7. `material_mapping_is_total`: every biome row names a material
   in §4.1; no material appears without a biome row.
8. `flora_placement_is_hash_deterministic`: same cell hash ⇒ same
   flora instances; flora never spawns outside its biome list or
   above its slope bound; fauna never spawns an entity (no
   render_level > 0 accepted by validation).
9. `biomes_do_not_change_physics`: 100 macro steps bitwise
   identical with biome tinting enabled vs. disabled (probe is
   read-only; classification never writes to `PhysicsWorld`).
10. Visual (740M, ADR-0008 §1.3 protocol): Veyra patch shows
    grassland/wetland/rock/regolith distribution matching the
    Detailed prediction's dominant class; Kestrel patch shows no
    green tint anywhere; ice tint appears only on Sirocco-class
    cold bodies.

## 11. Open questions

1. **Named-body `ScanProfile` values.** Veyra/Ondine/Kestrel/
   Sirocco temperatures, pressures, and volatile fractions are
   authored targets (§3.2), not decided content. Blocking for
   authored (non-generated) biome distributions; generated bodies
   use the seed-draw path of scanning.md §6.2 until then.
2. **Host-star luminosity table.** Prediction's temperature
   sub-score needs `L_host` (scanning.md §4.3, §9 open question
   1). Until it exists, prediction uses the authored
   `surface_temp_k` directly and the HZ flux check is display-only.
3. **Moisture field parameters.** fBm octaves/frequency for
   moisture (terrain.md §2.2 defaults are for height) need one
   tuning pass against Veyra screenshots. Changing them is a
   `terrain_spec_version` bump, not a biome change.
4. **Water depth display.** The "< 0.5 m (estimated)" convention
   (§4.2) is a placeholder display rule; a future water spec may
   replace it with a real depth field. Keep the scan field named
   `water_depth_estimate` so the change is a rename, not a schema
   break.
5. **Fauna scope.** Whether fauna ever becomes simulated is a
   v0.5+ decision (its own research doc). This brief's position:
   scan-only placeholders now, no behaviour, no promises.

## References

1. terrain.md §6 — the six-row `biome_at` default table, scan
   gating, and the `biome_matches_scan` acceptance property that
   this brief extends; §2.4/§7 moisture sub-seed and determinism.
2. scanning.md §4.1–§4.3 — `ScanProfile`, stage-gated
   `ScanRecord`, habitability sub-scores; §6 determinism and
   spatial-hash feature placement; §8 content tables.
3. Whittaker, R. H. (1975). *Communities and Ecosystems.*
   Biome classification by temperature × precipitation — the
   shape of the §2/§3 table, with pocket-planet relief
   substituted for elevation (terrain.md §6).
   https://academic.marietta.edu/departments/biology/biomes/biome_main.htm
4. Kopparapu et al. (2013), *Habitable Zones Around Main-Sequence
   Stars*, ApJ 765:131 — conservative HZ flux edges 1.06 / 0.36
   (runaway-greenhouse / maximum-greenhouse).
   https://arxiv.org/html/1301.6674v2
5. Kasting et al. (2013), *Remote life-detection criteria…*, PNAS —
   optimistic edges (recent Venus 1.78, early Mars 0.32).
   https://www.pnas.org/doi/10.1073/pnas.1309107110
6. *Elite Dangerous* — Detailed Surface Scanner / exobiology:
   surface mapping before ground signals are findable, and the
   prediction-vs-measurement split.
   https://edfieldmanual.com/wiki/Detailed_Surface_Scanner
7. *No Man's Sky* — Analysis Visor / Survey Device: staged element
   revelation and hotspot hunting.
   https://nomanssky.fandom.com/wiki/Analysis_Visor
8. Project contracts: `docs/research/atmosphere.md` (§2 body
   profiles), `docs/research/determinism.md` (§0 same-binary
   contract, §6 integer-only generation), `docs/adr/0011-eva-
   nested-frames.md` (§3 `SurfaceProbe`, §4 sequencing),
   `docs/adr/0008-perf-budget-and-lod.md`, `docs/PLAN-v0.4.md`,
   `docs/demo-system.md`.
9. Water triple point (611.657 Pa, 273.16 K) and critical point
   (22.06 MPa, 647.096 K): standard steam-table values; the
   pressure bands of §2.2 are derived from them, not fitted.
