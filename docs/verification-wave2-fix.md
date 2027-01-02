# Wave 2 fix verification — docs/screenshot-wave2-fix.png

Reviewer: verification advisor (vision-enabled). Image read successfully with the
`read` tool (PNG, 1092 x 1404 portrait). Baselines read in the same session:
`docs/screenshot-wave2.png` (previous failing frame) and `docs/screenshot-8.png`
(earlier good frame). Read-only pixel measurements (PIL/numpy/scipy) were taken in
`/tmp` only; the only repo file written is this report. No commits.

Scope: verify the applied fix — `sync_body_transforms` now queries
`Option<&mut Mesh3d>` so the GLB ship's `Transform` keeps syncing after
`attach_ship_model` removes the procedural marker and its `Mesh3d`.

> Note on the file: an earlier review of the same frame was already at this path
> (`docs/verification-wave2-fix.md`, 17:47). It is preserved verbatim as an appendix
> below; this report is an independent second review and supersedes it on two
> measured points (ship lighting, starfield identity). `docs/verification-wave2-fix2.md`
> (separate file, fix2 frame) was not modified.

## Verdict

**PASS on the fix itself; PARTIAL on the frame.** The ship-transform fix is
confirmed working — the lit GLB ship is back at chase-cam centre and is
pixel-for-pixel the same object, position and shading as in the accepted
`screenshot-8.png` frame. Two of the three remaining checks fail in this frame,
but both failures are **stale-build artefacts, not the transform fix**:
the station is still absent (this capture was taken with the *old* 3.5-radius
station placement, proven from the HUD numbers below), and the starfield is
**pixel-identical to the failing `screenshot-wave2.png`** (the starfield tune
landed after this capture).

**Worst remaining defect: the procedural station is still invisible in every
capture up to and including the newest frame (`screenshot-wave2-fix3.png`), even
after the framing change that puts it 14.4 km ahead of the ship. Wave 2's headline
deliverable therefore still cannot be verified visually.**

## 1. Checks

| # | Check | Result | Evidence |
| --- | --- | --- | --- |
| 1 | Lit GLB ship visible in chase cam | **PASS** | Ship occupies x 516–641, y 677–786 (3290 px component, the same bbox family as frame 8). Crop (y 600–820, x 380–700): 3006 px > 40 lum, mean 4.91/255, p99 104.7, max 255. Frame 8 on the identical crop: 3417 px > 40, mean 5.49, p99 111.0. Failing frame `wave2.png`: 81 px, mean 0.15 (empty). Lit-pixel mean RGB (75.4, 75.3, 83.5) vs frame 8's (75.9, 77.6, 84.4); mean L1 difference over the ship bbox 0.64/255. Side-by-side 3x crop confirms identical geometry: truss/ladder spine, stern torus, ring, blue emissive strips, warm-white handrail highlights. |
| 2 | Procedural station visible (ring/hub/panels) | **FAIL** | No station geometry anywhere. Connected components > 150 px below the HUD: exactly two — the planet disc (56593 px, x 51–484, y 345–541) and the ship (3290 px). No spokes, ring, panels, port markers or running lights. A 12x-amplified copy of the whole frame shows pure-black sky (0,0,0) with no hidden silhouette. |
| 3 | Starfield crisp points vs dim brown speckle | **FAIL (unchanged)** | **Pixel-identical to `screenshot-wave2.png`**: 5699 star pixels (> 25 lum) in the sky-only regions (y 830–1404 full width; y 340–600, x 700–1092), mean 42.8, p95 86, mean RGB (49.9, 42.5, 35.9) — R−B = +14, warm/brown. Frame 8 baseline: 8638 px, mean 76.9, p95 160, mean RGB (77.2, 77.3, 76.2) — neutral white. So the field is 34% sparser, 44% dimmer and still warm-biased relative to the good frame. Individual points are crisp 1–3 px, so the defect is chroma and count, not sharpness. |
| 4 | Other regressions | **None new** | `wave2.png` → `wave2-fix.png` differs in 8892 px total: 7756 px inside the ship box, 1136 px in HUD numeric text (FPS/frame/physics/speed readouts). Sky outside those regions: 0 changed pixels. Planet disc, terminator, black background unchanged from frame 8. Perf healthy: FPS 60.0 (rolling 60), frame 16.98 ms (p95 17.66), physics 0.02 ms. |

## 2. Why checks 2 and 3 fail without indicting the fix

The HUD is a timestamp of what was built:

- **Station absent is stale config, provably.** HUD line 2 reads
  `speed rel. to Station Veyra: 1885 m/s`. The ship's parking orbit is
  `6 * 2.4e5 m = 1.44e6 m` about Veyra (`G*M = 5.339e13`), giving
  v_ship = 6089 m/s. A station on the *default* `StationSpec` (3.5 radii,
  mean anomaly 0.9, i.e. radially inside the ship) has v = 7972 m/s, so the
  relative speed is 7972 − 6089 = **1883 m/s** — matching the 1885 m/s on
  screen (the ~2 m/s difference is 2 s of integration). Separation would be
  2.5 radii = **600 km**, where a 200 m station subtends 0.038° — sub-pixel.
  With the current committed spec (`main.rs`: `orbit_radius_radii: 6.0`,
  `mean_anomaly: 0.91` vs the ship's 0.9) the numbers are instead
  **rel speed 60.9 m/s**, separation 14.4 km, and angular diameter 1.59° ≈ 40 px
  — i.e. plainly visible. So this frame predates the "station in ship parking
  orbit" change and could not have shown a station.
- **Starfield tune is not in this build.** The whitened spectral RGBs and the
  reduced Milky Way band (in `crates/stellar-engine/src/render/starfield.rs`,
  working-tree diff at review time) landed after this capture: the sky here is
  bit-identical to `screenshot-wave2.png`.

Out-of-scope spot-check of the newer captures (not part of this assignment, from
the same vision session): `screenshot-wave2-fix3.png` (17:55:59, later than the
framing change) shows `speed rel. to Station Veyra: 61 m/s` — the current spec —
and its starfield is partially neutralised (5426 star px, mean 46.9, RGB
50.8/46.8/43.2, R−B +7.6). **The station is still not visible in fix3 either**,
even though it should now subtend ~1.6° / ~40 px at 14.4 km. That points the
remaining station defect at camera heading/frustum (the camera looks at the
parking planet, the station sits on the orbital tangent) or at the station
visual never being attached — worth checking `attach_station_visual`'s
`info!` log line and the station's screen-space projection, not the transform
sync.

## 3. Defects still open

1. **Station never rendered (worst).** Open in wave2, wave2-fix, fix2 and fix3.
   Two candidate causes remain undistinguished: station off-frustum / too small
   in the chase-cam framing, or the procedural station children never attached.
2. **Starfield warm-biased and sparse** relative to frame 8 (+14 R−B, 44% dimmer,
   34% fewer detectable stars in this frame; only partly improved in fix3).
   No coherent Milky Way band visible in any capture to date.
3. **HUD overflow (inherited).** 8 lines; line 2 clips mid-token at the right
   edge (`... barycentric 181255 m/` with the `s` cut off), line 4 clips
   `physics:` so `0.01 ms (p95 0.00)` wraps to its own line, `F5: quicksave` and
   `Alt+1-9: load slot` reach the frame edge; the block covers roughly the upper
   half of the planet disc and its white text overlaps the bright green disc,
   costing contrast.
4. **Stale doc comment.** `attach_station_visual` in
   `crates/stellar-demo/src/main.rs` still says the station's `Mesh3d` "is kept,
   as `sync_body_transforms` requires it" — no longer true after this fix; and
   the fact that the station keeps an orphan `Mesh3d` with its material removed
   is now a live question, since a `Mesh3d` with no `MeshMaterial3d` participates
   in rendering.

## 4. Not determinable from a still frame

Docking/undock interaction, save slots and thumbnails, input remapping, comet
tails, atmosphere shells, planet axial rotation, LOD transitions, audio, and the
Rhai hot-reload path. Station recognisability and scale cannot be judged until a
capture actually contains the station.

## 5. Recommendation

Accept the `sync_body_transforms` `Option<&mut Mesh3d>` change as correct and
sufficient for the missing-ship regression (measured equivalence with
`screenshot-8.png`). Do not sign off Wave 2 visuals yet: re-capture with the
build that prints `speed rel. to Station Veyra: 61 m/s`, and if the station is
still missing, debug station visibility (attach log + screen-space projection)
rather than transforms.

## 6. Method notes

- One auxiliary `grep` call (`system.rs` ship-placement lookup) was blocked by
  pi-automode (classifier timeout, fails closed). It was not retried; the same
  facts were obtained by reading the files directly. No work depended on it.
- Measurements used `read` for images and `bash` with PIL/numpy for pixel
  statistics; amplified/comparison images were written only to `/tmp`.

---

## Appendix — earlier review of this same frame (preserved verbatim)

# Wave 2 fix verification — docs/screenshot-wave2-fix.png

Reviewer: verification advisor (vision). Image read successfully (both
`screenshot-wave2-fix.png` and previous `screenshot-wave2.png`, 1092 x 1404).
Compared side-by-side and with read-only pixel measurements (PIL/numpy).
Scope: confirm the fix that syncs the GLB ship transform after its procedural
marker is removed. No files modified except this report; no commits.

## Verdict

**PARTIAL PASS — the fix works, but the ship is barely lit and one Wave 2
deliverable is still invisible.** The GLB ship now draws at chase-cam centre
(restoring the missing-ship regression), the planet and HUD baseline are
unchanged, but the hull reads as a near-black silhouette rather than the
"warm-shaded lit ship" of screenshot-8, and the station still does not appear
anywhere in the frame. Worst remaining defect: **the station is completely
absent from the frame** (still sub-pixel at spawn; check 2 fails).

## 1. Checks

| Check | Result | Evidence |
| --- | --- | --- |
| (1) Lit ship visible | **Pass with defect (visible, poorly lit)** | Object occupies x 405–686, y 598–789 — matching the expected GLB bbox (x 435–683, y 608–802). Clearly the real GLB mesh (ring, truss/spine, blue emissive strips), not the removed octahedron marker. A pixel diff shows the only scene change vs wave2.png is this object (plus FPS/frame text); outside HUD/object regions the diff is 0 pixels. However: 2,502 lit pixels (>60) in a 290x200 region, mean lit RGB (93, 93, 103) — slightly *blue* biased, not warm; 717 warm vs 1,135 blue pixels. Large hull surfaces facing the camera are pure black with only rim/specular and emissive detail; no warm fill/diffuse shading. |
| (2) Station visible | **FAIL** | No ring, hub, spokes, panels, or port markers anywhere in the frame. Only non-planet, non-ship objects are 1–5 px star sprites. Placement is unchanged from wave2.png (station ~600 km from ship at 0.7 px angular size), so this fix could not have made it visible. |
| (3) Starfield crisp points | **FAIL / unchanged** | Starfield is pixel-identical to wave2.png (0 diff pixels outside HUD and ship regions). Stars remain soft warm-brown blobs (patch mean 0.31, max 108, p99 = 4, ~4 px fuzzy sprites); a few near the upper right read slightly elongated. Not crisp points, not restored by this fix. |
| (4) Other regressions | None new | Planet disc, terminator, black background, HUD text layout, and frame timings are unchanged. Frame time healthy (FPS 60.0, 16.98 ms, p95 17.66; physics 0.02 ms). |

## 2. Remaining defects carried over / observed

1. **Station invisible (worst).** Still cannot verify Wave 2's station visuals
   at all; needs a re-capture with the station offset from the ship's orbital
   phase or a much closer framing.
2. **Ship underexposed.** Transform sync restored geometry, but the chase-cam
   facing side receives little or no key/fill light; it is legible as a dark
   silhouette with blue emissive strips, not the warm-shaded hull seen in
   screenshot-8. Check the fill/key light contribution and any normals
   orientation after the mesh swap.
3. **Starfield quality unchanged.** Warm/muddy soft blobs, no crisp points, no
   coherent Milky Way band.
4. **HUD overflow unchanged.** Line 2 clips mid-token (`...181255 m/` then
   `s, 0.0006 c)`), line 4 clips `physics` colon, `F5: quicksave` touches the
   right edge, and the 8-line block still occludes the upper planet disc.
5. **Nav target still the station.** HUD reports speed relative to
   "Station Veyra"; the O orbit overlay remains unbound/disappeared per the
   prior report.

## 3. Not determinable from this frame

Station recognisability, docking interaction, save slots, comet tails,
atmosphere shells, planet rotation, and LOD remain unobservable. Ship
animation/attitude correctness cannot be judged from a single still.

## 4. Recommendation

Accept the ship-transform fix as functionally correct (GLB attached, synced,
and rendered at the expected screen location). Do not sign off Wave 2 visual
acceptance until: (a) ship diffuse lighting is fixed so the hull reads lit and
warm as before, (b) the station is captured in frame at a readable scale, and
(c) the starfield and HUD layout issues from `verification-wave2.md` are
addressed.

## 5. Files touched by this review

Only `docs/verification-wave2-fix.md`. No other files modified; no commits.
