# Visual Verification #8 - docs/screenshot-8.png

Reviewer: verification advisor (vision). Image read successfully (1092 x 1404,
same capture setup as screenshots 5-7). Scope: ship-local fill light raised
`10,000,000.0` -> `60,000,000.0` lm and moved `(-1.5, -1.0, -3.0)` ->
`(-1.0, -0.7, -2.0)` local. Confirmed in `crates/stellar-demo/src/main.rs`
(`attach_ship_model`): `PointLight` with `color: srgb(1.0, 0.9, 0.78)`,
`intensity: 60_000_000.0`, `range: 200.0`, `shadow_maps_enabled: false`, child
of the ship `BodyVisual` (5 m parent scale -> offset ~(-5.0, -3.5, -10.0) m,
~11.8 m from hull centre, vs ~17.8 m before). Physical check:
`6e7 / (4*pi*11.8^2) ~= 34,000 lux`, matching the ~35,000 lux target under
EV15. Compared pixel-for-pixel against `docs/screenshot-7.png` and
`docs/verification-7.md`.

Verdict: **HULL NOW LEGIBLE as a starship, and fill strength is GOOD (at
target).** The hull has visible warm shading and structure at native 1x; the
lit surfaces are broadly graded without washout or a hotspot. **Final for the
ship visual: yes.** Minor watch item: a few isolated specular pixels on the
stern ring and handrail bar ends are now at/near clipping (3 px at channel
255), so do not raise intensity much further without repositioning.

## 1. Hull readability (check 1)

**Yes - the ship now reads as a structured, shaded starship at 100% zoom.**
Compared side by side at native resolution, screenshot-7 is a black silhouette
with grey/blue edges; screenshot-8 shows the curved fairing arc, the rows of
handrail bars (now warm-lit with distinct faces), the central spine, the stern
ring, and the blue emissive dots, plus warm falloff on the inner port fairing
and aft-facing panels.

Pixel statistics inside the verification-5/6/7 ship bbox (x 435-683, y
608-802; includes some empty background, hence the median):

| Metric | screenshot-7 | screenshot-8 |
| --- | --- | --- |
| Mean sumRGB (max 765) | 16.2 | 22.0 (+5.8, +36%) |
| Median sumRGB | 0 | 0 |
| % pixels > sumRGB 24 | 10.6% | 12.4% |
| % pixels > sumRGB 96 | 5.9% | 8.0% |
| % pixels > sumRGB 150 | 3.6% | 5.5% |
| % pixels > sumRGB 300 | 1.1% | 1.7% |
| Pixels with any channel >= 128 | 373 | 612 |
| Max channel | 246 | 255 |

- The median of the *rectangular* bbox is still 0 because a large share of the
  bbox is empty black space; the change is in the lit structure: pixels with
  any channel >= 128 rose from 373 to 612 (+64%), and the >150 / >300 bright
  fractions both moved up for the first time in this series.
- Lit structure now holds up at 1x: the inner port fairing shows a smooth warm
  gradient (region mean sumRGB ~109), the handrail bars read as continuous
  lit slats (region mean ~83), and the central spine reads as a shaded column
  (region mean ~99). A 3x gain is no longer required to understand the shape
  (it only helps the still-dark outer starboard hull).
- Remaining dark area: the outer/exterior starboard hull and top deck are
  still largely black, so shading is asymmetric - the fill reads as strong
  lighting on the camera-side port/inner surfaces rather than an even wrap.
  Acceptable and clearly ship-like; not a silhouette.

## 2. Fill-light strength (check 2)

**Good - at the ~35,000 lux target; no washout, no broad hotspot, only
isolated specular clipping.** Definitely not too dim and not broadly too
strong.

Frame diff vs screenshot-7 (sum of abs RGB channels):

| Threshold | Pixels changed |
| --- | --- |
| > 0 | 4,400 (hull region x 438-687, y 641-877) |
| > 15 | 2,597 |
| > 45 | 1,842 |
| > 60 | 1,609 |
| > 150 | 678 |
| > 300 | 192 |

- All substantive changes are on the hull; only 5 pixels outside the old hull
  bbox changed, and each by exactly 1/255 (rounding jitter, max diff 1).
- Mean per-channel change on changed pixels: **+24.5 / +21.7 / +18.3**
  (`R > G > B`, consistent with `srgb(1.0, 0.9, 0.78)`); mean sumRGB on
  changed pixels rose **53.1 -> 117.5** (~2.2x brighter). The newly lit
  surfaces are graded, not flat.
- **No washout / no large hotspot:** no pixel reaches full white sumRGB 765
  in any changed area; 62 newly lit pixels exceed sumRGB 500, spread as small
  clusters on the inner fairing bend (~580,730), spine ribs (~540-600,700-740),
  and stern ring rim (~580-590,780) - each is a small specular/rim patch a few
  pixels wide, not a blown-out face or falloff disc. The brightest *broad*
  surface is the inner port fairing, region mean sumRGB ~109 (~14% of full
  white).
- **Minor clipping:** 3 pixels in the hull bbox hit channel 255
  (`(629,727)` [251,237,212] from [7,3,1] on a handrail bar end; `(581,784)`
  [255,252,248] and `(582,784)` [255,253,250] on the stern ring rim from
  near-black), and 5 pixels are >= 245 (1 pixel was >= 245 in screenshot-7).
  15 pixels newly crossed channel >= 240. These are isolated glints on thin
  edges, not clipping of lit panel area. Screenshot-7 max channel was 246; now
  255.
- Asymmetry/placement: the light is still 3.5 m *below* hull centre at 5 m
  scale, but raising it to -0.7 local (from -1.0) and halving distance helped
  put light on the camera-facing inner fairing. The warm hot side is the port
  inner arc; the starboard/outer hull remains in shadow. That reads as
  plausible single-light shading. If further hull coverage is ever wanted,
  raise Y toward the chase camera side (e.g. -0.2..+0.2) before increasing
  intensity, since the inner fairing edge and bar ends are already near clip.

## 3. Planet / sky (check 3)

**Unaffected - clean.** Zero pixels changed in the planet disc, terminator,
HUD text and speed readout (x < 400, y < 560: max diff 0; also no diff
anywhere above y 640). Starfield is unchanged except the 5 one-level rounding
pixels noted in §2. No ambient lift, no bloom bleed, no light reaching the
planet (range 200 m still bounded to the ship).

## 4. Other regressions (check 4)

**No new regressions.** HUD, planet, starfield, body count (254) and warp
readout are identical to screenshot-7. No banding or gradient steps in the
warm fairing falloff; color cast is the intended warm `srgb(1.0, 0.9, 0.78)`.
Inherited, not new: the pre-existing thin-edge MSAA aliasing/sparkle dots
around the hull rim and blue emissive dots remain. There is no new bloom
halo, no silhouette change, and no syntax/render failure.

Watch item for future tuning (not a regression in this frame): 15 newly bright
(>=240) isolated edge pixels demonstrate that the thin-edge specular/aliasing
sparkle identified in verification-7 grows with intensity. Any further
increase should address sampling/AA separately.

## 5. Summary

| Check | Result |
| --- | --- |
| Hull reads as starship | **Yes** - visible fairing arc, handrail bars, spine, stern ring, warm shading at native 1x; mean bbox sumRGB 16.2 -> 22.0; lit pixels >=128 channel 373 -> 612 |
| Fill light strength | **Good (at target)** - ~34,000 lux at 11.8 m; changed-pixel mean sumRGB 53 -> 118; no washout or broad hotspot; 3 isolated pixels clip at 255 on thin specular edges |
| Light actually rendered | Yes - warm `R > G > B` shift confined to hull |
| Planet/sky affected | **No** - 0 pixels changed in planet/HUD region; only 1/255 rounding jitter elsewhere |
| Other regressions | None new; inherited MSAA edge sparkle; minor specular clipping noted |
| Final for ship visual | **Yes** - legible and well exposed; do not raise intensity further without moving the light higher toward camera side |

## 6. What could not be determined from this image

- How the fill reads from other attitudes (only the single chase-cam spawn
  frame is captured); a bow-on view would show the aft/port light behind the
  hull and likely a darker ship.
- Whether the 3 clipped pixels are stable frame-to-frame or a transient MSAA
  sample peak.
- Whether the outer starboard hull's remaining darkness is acceptable for the
  intended art direction; if not, repositioning the light toward the camera
  side is the next lever rather than more intensity.
