# Visual Verification #6 - docs/screenshot-6.png

Reviewer: verification advisor (vision). Scope: ship-local fill light
(`PointLight`, 500,000 lm, range 200 m, warm white `srgb(1.0, 0.9, 0.78)`,
shadows disabled) spawned as a child of the ship `BodyVisual` at local
`(0, 2, 2)` in `crates/stellar-demo/src/main.rs` (`attach_ship_model`),
intended to lift the dark hull from verification-5. Compared against
`docs/screenshot-5.png` (same 1092 x 1404 capture) and
`docs/verification-5.md`.

Verdict: **NOT RESOLVED / FILL LIGHT EFFECTIVELY INERT - the hull still
reads as a dark silhouette, not a lit starship.** The light is present and
rendering (a faint warm tint appears on a few hundred hull pixels), but its
contribution is invisible at normal viewing: max per-channel change is
10/255 on 4 pixels, and 0 pixels differ by more than sumRGB 15. This is
**far too dim**, not too strong. No washout, no hotspot, and no planet/sky
regression. Acceptable as a safe (inert) increment, but **not final** for
the ship visual - the lighting adjustment from verification-5 is still
outstanding.

## 1. Hull readability (check 1)

**Unchanged - still a near-black silhouette.**

- Pixel-identical to screenshot-5 across the whole frame except 438 hull
  pixels with tiny differences (see §2).
- Brightness inside the verification-5 ship bbox (x 435-683, y 608-802):
  median luminance **0** (both), pixels above sumRGB 24: **9.1% vs 9.0%**,
  above 96: **5.5% vs 5.5%**, above 150: **3.6% vs 3.6%**, above 300:
  **1.1% vs 1.1%**, mean sumRGB **15.1 vs 15.0** (+0.1, <1% lift).
- Visually, the boosted crop (4x gain, review-only) is indistinguishable
  from screenshot-5: same grey curved fairing arc, bright stern ring, flat
  handrail bars, and two specular patches on black. The hull interior is
  still literal RGB 0; structure is not readable at 100% zoom. The ship
  still reads as a dark, unpowered silhouette rather than a starship.

## 2. Fill-light strength (check 2)

**Too dim - effectively invisible, not too strong.**

Quantitative frame diff vs screenshot-5 (sum of abs RGB channels):

| Threshold | Pixels changed |
| --- | --- |
| > 0 | 438 (all inside x 437-667, y 641-782, hull only) |
| > 1 | 134 |
| > 5 | 11 |
| > 10 | 4 |
| > 15 | 0 |

- Max per-channel change: **10** (one pixel goes from (0,0,0) to (10,4,1));
  the next largest are ~(8,4,1), i.e. ~4/255 per channel. The warm tint
  `R > G > B` matches `srgb(1.0, 0.9, 0.78)`, confirming the fill light is
  the source - so the code path ran and the light rendered, it is just
  ~10-30x too weak at EV15 / `Exposure::SUNLIGHT`.
- Why: Bevy divides `PointLight.intensity` (lumens) by 4*pi -> ~39,800 cd.
  The light sits 10 m up + 10 m forward of ship centre (parent scale 5 m x
  local 2.0), i.e. ~14 m from hull centre and 10-30 m from hull surfaces,
  giving ~30-400 lux vs the dominant-star directional light (~10^5 lux at
  this range). At EV100 15 the resulting hull radiance maps to only
  ~2-8/255 before tonemapping. This is consistent with the measured 4-10
  per-pixel lift.
- **Not too strong:** no blown-out pixels, no washed-out hull faces, no
  visible hotspot or falloff disc, no new banding. The only changed pixels
  are dark-to-nearly-dark; nothing clips or blooms.
- **Placement issue as well as intensity:** local `z = +2` is *forward*
  (toward the bow, +Z is model-forward), while the chase camera sits ~90 m
  *behind* the stern (-Z) and 25 m above. The fill is therefore on the far
  side of the hull from the camera: it lights forward/upper faces, not the
  camera-facing aft/stern surfaces that dominate the silhouette. Even with
  higher intensity this offset would underlight the visible side.
- Suggested direction for the next iteration: move the fill to the camera
  side (negative local Z, e.g. parent-space `(0, 2.0, -2.5)` = ~10 m above
  and ~12.5 m aft) and raise intensity ~10-30x (rough estimate ~5-15
  million lm at that distance; tune by capture), or move it much closer to
  the hull. Keep no shadows. Verify it does not leak onto the planet.

## 3. Planet / sky (check 3)

**No effect - clean.** Zero pixels differ by >0 outside the ship bounding
region (x 437-667, y 641-782). Planet disc, terminator gradient, HUD text
block, and entire starfield are bit-identical to screenshot-5. Consistent
with range 200 m and the planet/sky being well beyond that. No new bloom,
wash, or ambient lift.

## 4. Other regressions (check 4)

**None observed.** No HUD/planet/starfield change, no new artefacts, no
clipping or silhouette change. Inherited, not new: the ship is still
almost black (main issue), emissive engine/nav lights still unreadable,
and thin-edge MSAA sparkle / `Msaa::Off` remains (see verification-5 §4).
The only new-code observation is that the light's child transform inherits
the parent's 5 m scale (offset becomes 10 m, not 2 m) while `range` is in
world metres - intentional or not, the offset should be chosen with the
5x parent scale in mind.

## 5. Summary

| Check | Result |
| --- | --- |
| Hull reads as starship | **No** - unchanged dark silhouette; mean lift +0.1/765 sumRGB |
| Fill light strength | **Too dim** - max per-channel diff 10/255, 0 pixels > sumRGB 15; not too strong, no hotspot/washout |
| Light actually rendered | Yes - 438 warm-tinted pixels changed on hull (`R>G>B`) |
| Planet/sky affected | **No** - 0 pixels changed outside hull region |
| Other regressions | None |
| Final for ship visual | **No** - lighting adjustment still needed |

## 6. What could not be determined from this image

- Whether the light also illuminates the ship from other attitudes (only
  the single spawn frame is captured; a bow-on view would see the current
  forward-placed light directly, but at these levels it would still be
  near-invisible).
- The exact intensity needed to reach a readable hull (requires a
  parameter sweep / capture); the 5-15 M lm estimate is physical
  ballpark only.
- Whether `range = 200` m would reach the planet if the light were
  intensified (planet is far beyond 200 m in this frame; safe here).
