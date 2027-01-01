# Visual Verification #7 - docs/screenshot-7.png

Reviewer: verification advisor (vision). Scope: ship-local fill light moved from
forward `(0, 2, 2)` to aft/down `(-1.5, -1.0, -3.0)`, intensity raised
500,000 lm -> 10,000,000 lm, range 200 m. Confirmed in
`crates/stellar-demo/src/main.rs` (`attach_ship_model`): `PointLight` with
`color: srgb(1.0, 0.9, 0.78)`, `intensity: 10_000_000.0`, `range: 200.0`,
`shadow_maps_enabled: false`, spawned as a child of the ship `BodyVisual`
(5 m parent scale, so the local offset is ~(-7.5, -5, -15) m, ~17.8 m from
hull centre). Compared pixel-for-pixel against `docs/screenshot-6.png` (same
1092 x 1404 capture) and `docs/verification-6.md`.

Verdict: **IMPROVED BUT STILL TOO DIM - the fill light is no longer inert, yet
the hull still reads as a dark silhouette at 100% zoom, not as a lit
starship.** The light now shifts 3,455 hull pixels with a warm tint, but the
total lift in the ship bbox is only +1.1 of 765 sumRGB (+0.14%), the median
hull pixel is still RGB 0, and the bright-pixel fractions above sumRGB 96/150/
300 are unchanged. **Not too strong** - zero clipping, no hotspot, no washout.
No planet/sky/HUD change. **Not final** for the ship visual.

## 1. Hull readability (check 1)

**Still a predominantly black silhouette; marginal improvement.**

Pixel statistics inside the verification-5/6 ship bbox (x 435-683, y 608-802):

| Metric | screenshot-6 | screenshot-7 |
| --- | --- | --- |
| Mean sumRGB (max 765) | 15.1 | 16.2 (+1.1) |
| Median sumRGB | 0 | 0 |
| % pixels > sumRGB 24 | 9.1% | 10.6% |
| % pixels > sumRGB 96 | 5.5% | 5.9% |
| % pixels > sumRGB 150 | 3.6% | 3.6% |
| % pixels > sumRGB 300 | 1.1% | 1.1% |
| Pixels with any channel >= 128 | 373 | 373 |
| Pixels with mean luminance > 80 | 936 | 933 |

- The hull interior is still literal RGB 0 across almost all of the
  silhouette. What is visible at 1x is the same set of pre-existing lit
  strips as screenshot-6: grey curved fairing arc, stern ring, flat handrail
  bars, and the blue emissive dots. The only new contribution is a faint warm
  lift on some of those strips and on a few aft/lower panels (see §2).
- In a 3x gain review-only crop, structure is clearly legible (curved
  fairing, rows of handrail bars, central spine, stern ring, warm highlights
  on aft-facing panel faces), but that structure does not read at 100% zoom:
  the ship is still a dark shape with thin grey/blue edges, not an obviously
  shaded starship. Mean bbox brightness remains ~2% of full white.

## 2. Fill-light strength (check 2)

**Still too dim - roughly an order of magnitude short - but no longer inert.
Definitely not too strong.**

Frame diff vs screenshot-6 (sum of abs RGB channels):

| Threshold | Pixels changed |
| --- | --- |
| > 0 | 3,455 (hull only, x 437-687, y 641-793) |
| > 15 | 1,078 |
| > 45 | 366 |
| > 60 | 221 |
| > 150 | 1 (edge sparkle at 683,767) |
| > 300 | 0 |

- All 3,455 changed pixels lie in the hull region (0 pixels in planet/HUD/sky
  regions; 3 pixels sit just outside the old hull bbox at x 684-687 on the
  hull edge - see §4).
- Mean per-channel change on changed pixels: **+6.4 / +5.2 / +4.0** (`R > G > B`,
  matching `srgb(1.0, 0.9, 0.78)`), raising mean sumRGB from 44.6 to 60.1 on
  those pixels. Bright pixel fractions above 200/240 are unchanged (236 / 52
  both frames - those are pre-existing bright star specks and emissive dots),
  and max hull channel is 246 in both frames: **no new clipping, no blown-out
  faces, no washout, no visible hotspot or falloff disc, no new banding.**
- Brightest newly lit hull pixels are small patches, not large surfaces:
  e.g. (591, 659) goes `(0,0,0)` -> `(83,47,20)` (warm orange) and
  (588-590, 658-659) ~`(79,45,19)`; several handrail-bar faces around
  (668-672, 716-719) go from ~`(18,18,21)` to ~`(52,47,44)`; warm rim patches
  near (494,757) and (591-593,732). Sustained visible shading is limited to
  ~366 pixels of the ~48,555-pixel hull bbox (<1%).
- Why still too dim: the 20x intensity increase was partly offset by moving
  the emitter further from the hull (old offset ~14.1 m, new ~17.8 m, ~1.6x
  dimmer by inverse square), giving roughly ~12x effective irradiance. Even
  with that, the median hull pixel is still RGB 0. To move from "warm accent on
  bars/edges" to a shaded hull, expect another **~5-15x** (ballpark 50-150
  million lm at this ~18 m distance) and/or moving the light significantly
  closer (e.g. ~2-4 m from the hull surface), or switching to a
  directional/spot fill aimed at the camera-facing aft/top.
- In addition to intensity, placement is still working against the camera:
  local `(-1.5, -1.0, -3.0)` at 5 m parent scale is ~7.5 m left, **5 m below**
  and 15 m aft of hull centre. The chase camera sits 90 m behind and 25 m
  above the ship, so most of the visible silhouette is the **upper/aft** hull.
  The new changes do land on aft-facing bars and the fairing's camera-side
  edge (changed-pixel centroid ~(581, 740), lower-right of the hull bbox), but
  a light 5 m below the hull mostly grazes the underside and rims. Raising Y
  (e.g. `(-0.5, +0.5, -2.0)`) alongside the intensity increase would put the
  light on the same side as the camera and on the visible upper/aft faces.
- **Not too strong:** no oil-bright face, no white patch, no silhouette
  blowout. If anything a runaway increase from here would still take a large
  multiplier before clipping.

## 3. Planet / sky (check 3)

**Unaffected - clean.** Zero pixels changed in the planet disc, terminator
gradient, and HUD text region (x < 400, y < 560): max diff 0. Outside the hull
region the frame is bit-identical to screenshot-6 except the 3 hull-edge
pixels noted in §4. Starfield, planet shading, HUD text and warp/speed readout
are all unchanged. No ambient lift, no bloom bleed, no light leaking onto the
planet; range 200 m still does not reach the planet.

## 4. Other regressions (check 4)

**No new regressions.** No HUD/planet/starfield change, no clipping, no
silhouette change, no banding. Inherited, not new: the pre-existing thin-edge
MSAA sparkle / dotted aliasing around the hull and blue emissive dots remain,
and the hull still has almost no filled shading.

One new code effect to note: a single hull-edge pixel at (683, 767) rises from
`(21,26,35)` -> `(117,112,107)` (sumRGB 82 -> 336) and 2-3 adjacent pixels at
x 684-687 change by small amounts. It is a 1-pixel specular/edge highlight (or
thin-edge aliasing) newly catching the fill; no halo, no bloom, no cluster.
Harmless, but it confirms the hull is nearing a threshold where MSAA sparkle
amplifies. Worth keeping an eye on if the fill is pushed 5-15x stronger -
those thin edges will sparkle more; sampling/AA, not the light, should address
that separately.

## 5. Summary

| Check | Result |
| --- | --- |
| Hull reads as starship | **No (marginal improvement)** - median still RGB 0; mean sumRGB +1.1/765; >150 and >300 pixel fractions unchanged; structure legible only under 3x gain |
| Fill light strength | **Too dim** - 3,455 hull pixels shifted, mean +6.4/+5.2/+4.0 per channel, brightest sustained patch ~(83,47,20); no clipping/washout/hotspot; roughly 5-15x more needed |
| Light actually rendered | Yes - warm `R > G > B` shift only inside hull region |
| Placement | Better (aft/down hits camera-side bars/edges), but Y = -1.0 local (-5 m) puts it below the hull; raise Y toward camera side |
| Planet/sky affected | **No** - 0 pixels changed in planet/HUD region; 3 pixels on hull edge |
| Other regressions | None new; one 1-pixel edge specular/aliasing sparkle at (683,767); inherited MSAA sparkle unchanged |
| Final for ship visual | **No** - still too dark; increase fill ~5-15x and/or move closer/higher |

## 6. What could not be determined from this image

- Whether another ~5-15x intensity causes clipping on the already-lit grey
  fairing strip (those pixels are ~100-150 now; a 10x local gain on that strip
  could clip) - needs a parameter sweep / recapture.
- How the fill reads from other attitudes (only the single chase-cam spawn
  frame is captured); a bow-on view would show the aft light behind the hull.
- Whether the ship's material albedo is itself dark (if so, even a correctly
  exposed fill may stay subtle and the material/ambient may also need work).
- The exact intensity/position combination needed for a readable hull; the
  5-15x range is a physical ballpark from the measured +6/channel lift.
