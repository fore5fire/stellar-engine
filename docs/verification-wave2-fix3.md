# Verification — wave2-fix3 screenshot

Frame inspected: `docs/screenshot-wave2-fix3.png` (1092x1404), compared against
`docs/screenshot-wave2-fix2.png`, `screenshot-wave2-fix.png`, `screenshot-wave2.png`.
All measurements are pixel analyses of the PNGs; no source code was modified.

## Headline: this frame **is** a new render (unlike fix2)

Pixel diff `fix2.png` -> `fix3.png`:

- changed pixels (>10 total RGB delta): **29004**, of which **12744 below the HUD** (y > 330)
- changes are distributed over the whole frame as ~220 small (20-60 px) clusters plus two
  large structures:
  - **starfield recolour** — 220 of 257 clusters are star-sized; star centroids are
    preserved (369 of 447 stars match a fix2 centroid within 2 px, median offset 0.0 px),
    so the change is chroma, not re-layout
  - **ship region** (y 600..830, x 370..710): 482 px changed — small brightness/edge delta only

No third structure appeared. So at least one claimed change (starfield tints) genuinely
landed; the ship and station claims did not change the scene in any large way.

## (1) Is the lit ship visible in the chase-cam frame?

**Present and readable as structure, but still under-lit — rim/specular only.**

- The mesh occupies y 632..802, x 426..693 (core truss component 4170 px, centroid ~x540
  y712). At 3x nearest-neighbour zoom the truss spine, ladder rungs, the lower-right torus
  nozzle and a large ring silhouette are clearly recognisable, with warm-beige lit faces
  (specular) and blue-white rim highlights; highlight mean RGB is **97.5 / 97.9 / 109.0**
  (cool white, 2195 px).
- But the hull mass is essentially black: inside the silhouette (r < 115 px of centre),
  mean luminance **8.1/255**, **86.6 % of silhouette pixels below 10/255**, only 7.2 % above
  40/255. Overall ship-bbox mean luminance 4.59/255 (fix2: 4.45 — effectively unchanged).
  There is no key/fill light on the broad surfaces; the outer ring/annulus is a black disc.
- Edge quality regressed nowhere but is not clean: **455 isolated single-pixel sparkle
  pixels** inside the silhouette and 1897 px with gradient > 40 along the truss/ring edges —
  classic aliasing salt (blue and white 1-px fragments), unchanged from fix2.

## (2) Is the station visible and recognisable nearby?

**No. Not in the frame at all.**

- Connected-component scan at luminance > 18 (HUD excluded) finds 449 components; the only
  non-star structures are the **planet** (63168 px, y 331..542, x 38..497) and the **ship**
  (4170 px + fragments). A 21x21 box-blur scan for faint/dim extended objects finds only the
  planet (blur peak 134), the ship (80.7) and low-level (peak 6..18) star-density clumps —
  no second solid body at any brightness threshold.
- There is no star-occlusion hole either: star counts on a 150x156 px grid show no empty cell
  that would betray an unlit black station blocking background stars.
- Star-depletion rings around the ship centre confirm the black disc at r 110..160 is the
  ship's own ring (star density drops to 0.48 % vs 1.13 % at r 160..220), not a second body.
- HUD state did change (`speed rel. to Station Veyra: 61 m/s`, was 1885 m/s), so the station
  body's transform/velocity is being tracked — but a 200 m-radius station at a 6-planet-radius
  (1.44e6 m) orbit, with 61 m/s relative speed (~0.01 rad phase offset, ~14 km chord), should
  subtend ~1.6 deg (~30 px at this framing). Nothing of that size exists in the image.
  Either it is outside the chase-cam frustum or it is rendered so dark it is
  indistinguishable from space. Either way requirement (2) fails on this frame.
- Note the code comment claims "a few kilometres away and clearly visible" for
  `orbit_radius_radii: 6.0, mean_anomaly: 0.91`; the 61 m/s relative speed implies ~14 km
  separation, not "a few kilometres", so the framing intent is also not met numerically.

## (3) Is the starfield crisp rather than brown speckle?

**Yes on colour — a real, large improvement. Sharpness is unchanged and still soft.**

- Lower-half starfield (y 900..1400), bright pixels (>25 lum), fix2 -> fix3:
  - mean RGB **54.2 / 47.8 / 43.2** -> **52.3 / 48.6 / 45.6**
  - warm pixels (R > B+15): **931 (49.9 %)** -> **141 (5.5 %)**
  - cool (B > R+10): **177** -> **99**; neutral: **758** -> **2346**
  - bright count **1866** -> **2586** (more neutral stars crossing the threshold)
- So the brown/amber speckle is gone: the field now reads as neutral grey-white points with a
  faint residual warm bias (R-B = 6.7, down from 11.0).
- Sharpness unchanged: radial profile of isolated stars gives **FWHM ~ 4 px** in both fix2 and
  fix3 (peak 67.8 -> 74.5). Individual points are still small soft dots rather than 1-px
  crisp stars; only 31 % of a star's energy sits in the central 3x3 px. Not a regression, but
  "crisp" overstates it — "clean but soft".
- Milky Way band: only mildly reduced. Star counts per grid cell (150x156 px) are essentially
  unchanged across the band (e.g. fix2 61/67 vs fix3 63/68 in the two densest centre cells);
  only the upper-right corner dropped (19 -> 13, 16 -> 10, 14 -> 11). The dense band still
  dominates the centre/upper-right of the frame.
- Background is clean black (median 0.0, mean 0.28) — no fog or wash.

## (4) Other regressions / remaining defects

- **HUD right-edge clipping (pre-existing, unchanged).** Lines run off the 1092 px edge and
  wrap mid-token: `(barycentric 181255 m/s,` / `0.0006 c)`, `... p95 17.61) physics` /
  `0.01 ms (p95 0.00)`. Also white HUD text is drawn over the bright green planet
  (`Stellar pocket system`, `speed rel. to Station Veyra`) — poor contrast.
- **Planet unchanged.** Mean RGB **37.9 / 69.0 / 35.8** identical to fix2; flat untextured
  green disc, hard edge, no visible terminator shading, occupying the upper-left quadrant and
  clipped by the frame edge.
- **Ship aliasing.** 455 single-pixel sparkle artefacts inside the silhouette; truss and ring
  edges break into blue/white pixel noise at 3x zoom.
- **Ship still unlit.** 86.6 % of silhouette pixels < 10/255 — the hull is a black
  silhouette held together by rim speculars.
- **Station absent from frame** (see (2)) — highest-impact open item.
- **Performance healthy:** FPS 60.0 (rolling 60), frame 17.28 ms (p95 17.61), physics
  0.01 ms (p95 0.00); bodies 255, warp 1x, sim t = 2 s.
- Capture note: the frame is again portrait 1092x1404 despite the 1280x720 window request
  (known compositor artifact, documented in `main.rs`); it does not affect these findings
  other than making the right-edge HUD clipping worse.
- Process note: one tool call (reading a /tmp zoom crop of the starfield) was blocked by
  pi-automode (classifier timeout, fail-closed). It was not retried; the starfield results
  above come from equivalent numerical analysis of the same region.

## Verdict

**PARTIAL PASS.** The starfield tint fix is real and effective (warm speckle 49.9 % -> 5.5 %,
mean RGB near neutral) and the ship mesh is confirmed present and structurally readable in
the chase-cam frame. The station is still **not visible anywhere in the frame**, the ship
remains essentially unlit (86.6 % of its silhouette below 10/255) with aliasing salt, the
Milky Way band is only marginally reduced, and the HUD still clips off the right edge.

**Worst remaining defect:** the station is absent from the rendered frame — no second
structure exists at any brightness threshold, so the headline "station nearby in the parking
orbit" claim is still unverified visually while the HUD reports 61 m/s relative speed
(implying ~14 km separation, not the intended "few kilometres").
