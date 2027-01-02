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
