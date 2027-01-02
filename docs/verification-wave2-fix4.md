# Verification — wave2-fix4 screenshot

Frame inspected: `docs/screenshot-wave2-fix4.png` (1092x1404), compared against
`docs/screenshot-wave2-fix3.png` and `docs/screenshot-8.png`.
All measurements are pixel analyses of the PNGs; no source code was modified.

## Headline: the station is finally in frame, and the ship is lit

Pixel diff `fix3.png` -> `fix4.png` (sum-RGB delta > 15):

- **17345 px changed below y = 260** — all inside the ship box (x 420..700, y 630..792),
  i.e. the fill-light change.
- **141 px changed inside x 330..390, y 200..260** — a new object at (342..375, 215..247):
  the **station**. Nothing else in that band changed (0 px of HUD text diff there), and the
  HUD speed line only moved `61 m/s` -> `51 m/s`.
- Everywhere else the two frames are **pixel-identical** (starfield, planet, HUD layout).

Note for future diffs: the station now lands *inside* the HUD text band, so a
"count changes below the HUD" heuristic (as used in the fix3 note) silently misses it.

## (1) Is the ship well lit (not a black silhouette)? — **Yes, a real improvement**

Same bounding box (y 630..810, x 420..700), luminance thresholds, fix3 -> fix4:

| metric | fix3 | fix4 |
|---|---|---|
| mean luminance | 6.71 / 255 | **14.34 / 255** (2.1x) |
| > 10 | 11.0 % | **30.7 %** |
| > 20 | 9.5 % | **22.0 %** |
| > 40 | 5.9 % | **14.0 %** |
| > 60 | 4.3 % | **9.0 %** |
| > 120 | 1.0 % | 0.5 % |

- At 3x zoom the hull now reads as geometry: lit grey-beige saucer panels, the dark
  curved trim band, blue rim trim, the central warm-lit coil/spine, the lower-right torus
  nozzle, and the ring/ladder spokes. It is no longer a black silhouette held together by
  rim speculars.
- No blow-out: pixels > 120 actually *dropped* (1.0 % -> 0.5 %), so the doubled intensity
  and the up/behind placement filled the broad faces without clipping the highlights.
- Still imperfect: the saucer's upper-left quadrant and the whole underside stay near-black
  (visible as a hard lit/shadow boundary across the hull), and the bright rim sparkle
  trail (bright-pixel singletons > 90 lum: 54, from 75 in fix3; one large 432-px highlight
  cluster) is unchanged in character — sub-pixel specular aliasing along the chamfer edge,
  pre-existing, not made worse.

## (2) Is the station visible and recognisable near the planet? — **Present, but faint**

Confirmed by measurement, not by eye at 1:1:

- Station footprint **x 342..375, y 215..247** — about **36 px** across (ring outer
  diameter), consistent with a 300 m radius body ~24 km away under this framing (the
  commit comment's "~45 px" is optimistic by ~20 %).
- Structure found by zooming + 3.5x brightening: a thin circular **ring outline** (1 px
  arc, dark blue-grey), a **hub with spokes** and a couple of bright glints
  (max lum 199), plus the single **orange dock-port marker** at ~(344, 241)
  (RGB ~orange, lum 162). At 1:1 it is a faint dark circle, not an immediately readable
  station.
- Brightness inside the 36-px disc (HUD pixels excluded): **mean luminance 13.6/255**,
  p90 = 53. Only 137 px of the disc carry colour at all. So it is a *dark* object: its
  ring arcs sit at 40..70/255, i.e. barely above the surrounding empty space, and there is
  no visible sun-lit side.
- **Placement issues:**
  - The station projects almost exactly on the planet's disc centre. Fitted planet limb:
    centre ≈ (336, 236), radius ≈ 304 px; station centre ≈ (359, 229) → 23 px from the
    planet centre, i.e. dead on the **terminator/dark limb** region of the planet. It is
    therefore silhouetted against near-black in *both* directions (black space and the
    planet's unlit hemisphere), which is why it reads so dim.
  - **HUD overlap:** the white glyphs of the line `Click: capture mouse` cover the station's
    upper-right quadrant — **168 of the 1009 px in the station disc (16.7 %)** are HUD-white.
    The ring's top-right arc is literally behind the "e" of "mouse". This is the main reason
    the object is not recognisable at 1:1.
- The port marker sits ~18 px from the station centre while the ring radius is ~18 px, so it
  renders on the inner edge of the ring rather than on the outer hull. Could be view
  foreshortening of the +X offset (350 m), or a `visual_scale` mismatch — unresolved from
  the image alone.
- The claimed geometry is otherwise consistent: the HUD relative speed dropped to 51 m/s
  (was 61 m/s) as expected for a 0.1-radii radial separation on the same phase.

## (3) Is the starfield crisp? — **Unchanged from fix3; clean but soft**

The two frames are pixel-identical below the ship, so nothing about the starfield changed:

- Lower half (y 900..1400): 2586 bright (>25 lum) px, mean RGB 52.3 / 48.6 / 45.6,
  warm 141 (5.5 %), cool 99, neutral 2346, background median 0.0 — identical numbers to
  fix3 in this frame.
- Sharpness: mean 9x9 radial profile of 68 isolated stars peaks at 1.00 with neighbours
  0.88 / 0.71 / 0.51 / 0.30 — **FWHM ≈ 6 px**, only **36 %** of the energy in the central
  3x3 px. So points are soft Gaussian sprites, not 1-px crisp stars, and there are a few
  larger smudges (a notable ~12x6 px blue-white blob sits right below the ship at
  (571, 811), pre-existing in fix3 and visually distracting against the hull highlight).
- No jaggedness, no brown/amber speckle, no fog: black background is clean.

## (4) Other regressions / remaining defects

- **New, from this change:** the station is composed against the two worst backgrounds in
  the frame at once — the planet's dark terminator and the dense HUD text block — and it is
  itself unlit. 16.7 % of its disc is occluded by HUD glyphs.
- **Nothing else regressed.** Planet (flat green disc, hard limb, no terrain, unchanged),
  HUD right-edge clipping (`(barycentric 181255 m/s,` / `... physics` cut off mid-token,
  pre-existing in fix3), ship rim specular aliasing, and the oversized star blob under the
  ship are all carried over unchanged.
- **Performance healthy:** FPS 60.0 (rolling 60), frame 17.42 ms (p95 17.87), physics
  0.01 ms (p95 0.00); bodies 255, warp 1x, sim t = 2 s. Frame time is +0.14 ms vs fix3
  (17.28 ms) — inside noise for one capture.
- Capture is still portrait 1092x1404 despite the 1280x720 request (known compositor
  artifact) — which is what pushes the planet centre up under the HUD text.

## Verdict

**PASS on the two headline claims, with a legibility caveat.** The fill light works:
ship-region mean luminance 6.71 -> 14.34, 30.7 % of the box above 10/255 (was 11.0 %), no
highlight clipping, hull panels/trim/coils clearly readable at zoom. The station is now
genuinely in the frame at (342..375, 215..247), ~36 px across, with ring, hub/spokes,
glints and an orange port marker — verified by diff and zoom. The starfield is unchanged
(clean, soft ~6 px FWHM points).

**Worst remaining defect:** the station is too dark and badly composed to read at 1:1 — it
is lit at mean 13.6/255 with no sun-lit side, sits on the planet's dark terminator
(23 px from the fitted planet centre), and 16.7 % of its disc is covered by the white
`Click: capture mouse` HUD glyphs. Next step should be lighting the station (or its
materials) and shifting the opening framing so the station falls in open space below the
HUD block; after that, the ship's remaining unlit underside and the rim specular aliasing.
