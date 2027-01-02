# Wave 2 visual verification — docs/screenshot-wave2.png

Reviewer: verification advisor (vision). Image read successfully (portrait
frame, same capture setup as screenshots 1–8: 1092 x 1404). Compared
side-by-side against `docs/screenshot-8.png` and `docs/verification-8.md`.
Scope: Wave 2 — procedural station orbiting the innermost planet, docking
capture gates, save slots, input remap tables, comet tails, atmosphere LUT
shells skeleton, LOD, planet axial rotation, starfield Milky Way band, real
GLB ship model.

Method note: a `bash` call intended to measure pixels/crop the PNG was blocked
by pi-automode (classifier timeout, fails closed) and was not retried.
Findings below come from direct visual reading of the frame plus source
checks, so no numeric pixel statistics are quoted. Also note the working tree
was being edited concurrently during this review (`starfield.rs` constants
changed, `docs/verification-wave2.md` was rewritten by another session), so
the committed screenshot may not correspond to the latest uncommitted source.

## Verdict

**FAIL — the ship is completely absent from the frame, and the station is not
visible in it.** The pre-existing planet/sky read is intact (green planet with
terminator, black sky, starfield dots), but the player ship that was clearly
lit at frame centre in screenshot-8 is gone, and the one new object the frame
was supposed to demonstrate — the procedural station — cannot be seen at all.
Worst defect: **missing ship (critical regression)**. The station problem is
placement/scale rather than absent content (see §2).

## 1. Scene baseline (check 1)

| Item | Expected (screenshot-8) | Observed in screenshot-wave2 | Result |
| --- | --- | --- | --- |
| Space background | Black | Black, no lifted cast/banding | Pass |
| Planet + terminator | Green planet upper-left, lit limb fading to dark | Green planet upper-left, terminator/gradient still present; roughly the upper half of the disc is now covered by the larger HUD block | Pass (terminator partly occluded) |
| Starfield dots | Point dots, varied magnitude | Point dots still render, no streaks | Pass |
| Ship visible and lit | Legible GLB hull at centre (x 435–683, y 608–802), warm shading, blue emissive dots | **NOT VISIBLE.** That entire region is black background with faint stars showing through. No hull, fairing, handrails, spine, stern ring, emissive dots, and no orange octahedron fallback marker | **FAIL (critical)** |

The planet's screen position/orientation is essentially unchanged from
screenshot-8, so the chase camera is still set up correctly (the camera still
looks at the ship position from ~90 m behind). The ship should therefore be
dead centre; instead stars are visible where its opaque hull used to be, which
means the ship geometry is not being drawn at all (not merely dark).

## 2. Station (check 2)

**Not visible anywhere in the frame; cannot be recognized as a station**
(no ring, hub, spokes, solar panels, port markers, or running lights — every
non-planet object in the image is a 1–3 px star sprite).

Evidence the station does exist in physics:

- HUD body count rose 254 -> 255 (the +1 is the station).
- HUD nearest-body speed reference changed from "Veyra I" (4557 m/s) to
  **"Station Veyra" (1885 m/s)**, and the result matches the orbital velocity
  difference at the two radii (see geometry below).
- HUD advertises "Backspace: undock", so docking/station state is wired.

Why it cannot be seen at spawn (source geometry check):

- `system.rs`: ship parks at `SHIP_ORBIT_RADII = 6.0` Veyra radii
  (1.44e6 m), mean anomaly 0.9.
- `station.rs`: default station orbit is `3.5` Veyra radii (0.84e6 m), mean
  anomaly 0.9, inclination 0; `build_station_orbit` uses the same Kepler
  helper as the ship.
- Both therefore sit at the same orbital phase from Veyra: the station is
  **600,000 m from the ship**, directly toward the planet. At its 120 m
  collision radius its angular diameter is ~4e-4 rad, i.e. **under one pixel**
  (~0.7 px at the default 45° vertical FOV / 1404 px frame), and the port
  markers are smaller still. Even if its visual attached and is lit correctly,
  it cannot produce a recognisable silhouette at that separation.
- This is a placement/observability failure, not proof the station mesh is
  broken. The single spawn frame cannot confirm ring/hub/panels rendering;
  camera/placement must change (or the station be much closer in frame) to
  verify it.

Side effect of the station being nearer than the planet: `update_hud` and
`hud_nav::nearest_target` / `update_predicted_orbit` now select "Station
Veyra" (mass 2e11 kg, above the gravitating threshold) as the ship's nearest
massive body instead of Veyra I. The predicted-orbit relative velocity
(~1885 m/s at 6e5 m) is wildly hyperbolic for a 2e11 kg station (escape speed
~0.2 m/s), so `predicted_orbit_points` returns `None` and its 64 orbit
markers are despawned — the default-on O orbit-line overlay is effectively
missing at spawn too.

## 3. New visual regressions (check 3)

1. **Ship vanished (worst defect).** Critical regression against
   screenshot-8. Both the GLB hull and the procedural octahedron fallback
   marker are absent, and there is no warm fill-light glow anywhere near
   centre. This points to a `BodyVisual`-level failure (visual entity
   hidden/despawned, GLB scene root not instantiated, mesh/material stripped,
   or transform invalid) rather than a simple async GLB load delay. Source
   touched in Wave 2 that is relevant: `sync_body_transforms` now writes
   attitude rotation and swaps `Mesh3d` by LOD, and `attach_ship_model` still
   removes the ship parent's `Mesh3d`/`MeshMaterial3d` once the scene asset is
   resident.
2. **Station absent from the frame** (see §2). Not visible/recognisable at
   all; cannot verify station visuals from this capture.
3. **HUD right-edge overflow and mid-token wrapping.** HUD grew from 5 lines
   to 8. Line 2 is cut mid-token at the right edge: `...barycentric 181255 m/`
   then `s, 0.0006 c) sim t: 2 s` on the next line. Line 4 ends `...physics`
   (colon clipped at the frame edge) and `0.00 ms (p95 0.00)` wraps to line 5.
   `F5: quicksave` and `Alt+1-9: load slot` end flush at the right frame edge.
   In screenshot-8 the HUD wrapped cleanly with a right margin.
4. **HUD now covers much more of the planet/terminator.** The 8-line block
   extends down to roughly y 345, overlapping the planet disc (which spans
   roughly x 24–500, y 0–545); the planet's lit/shadowed gradient is still
   visible but partly hidden by text.
5. **Starfield tonality changed: dimmer and warmer/muddier.** The new field
   is dominated by small warm tan/brown specks with only a few pale blue/white
   stars (e.g. one brighter blue-white star near (935, 612)), whereas
   screenshot-8's field read brighter and whiter/bluer. A denser warm
   scattering is present in the upper-right, but it reads as a loose noisy
   cluster rather than a coherent Milky Way band/lane. Watch item/regression;
   the starfield generator (`starfield.rs`) was mid-edit during this review.
6. **Relative-nav/predicted-orbit target changed to the station** (see §2).
   HUD now reports speed relative to "Station Veyra" (1885 m/s) instead of the
   parking planet "Veyra I" (4557 m/s), and the O orbit overlay (nearest massive
   body) is unbound about the station and disappears.

No other regressions observed: no bloom washout, gradient banding, debug
quads, shader errors, or missing-glyph boxes; the frame-time readout is
healthy (FPS 60.0, frame 17.41 ms, p95 17.68; physics 0.00 ms).

## 4. What could not be determined from this frame

- Station recognisability (ring/hub/spokes/panels/port markers) — sub-pixel at
  ~600 km; needs a re-shot with the station in frame at a readable scale.
- Comet tails — no comet in view; note `CometTailPlugin` is not registered in
  `main.rs` (skeleton only).
- Atmosphere LUT shells — `atmosphere` module is not registered in the demo
  (`main.rs` adds only BodyRender, Starfield, Lighting, Dock, Scripting), so
  no shell can be expected in this frame.
- Planet axial rotation — a still cannot show it; also
  `seed_planet_attitudes` is not called from the demo (source check), so it
  is not wired in the captured build.
- LOD — no distant round body is at a size where LOD changes are visible; the
  ship is absent.
- Docking interaction, save slots, input remapping — HUD lists them, behaviour
  is not observable from a still.
- Whether the missing ship and invisible station share one cause (for example
  a `BodyVisual` transform/scale regression or scene-spawn regression).

## 5. Required before Wave 2 can pass

1. Restore a visible, lit ship at chase-cam centre and confirm the real GLB
   (not the octahedron) is attached; verify fill light still reads on the
   hull.
2. Re-capture with the station in frame at a recognisable scale (e.g. place
   the ship close to the station or offset the station's orbital phase from
   the ship so it is not a sub-pixel collinear speck) and confirm ring/hub/
   panels/port markers render.
3. Fix the HUD layout: fit/wrap the expanded status + key-hint lines inside
   the right margin (no mid-token clipping) and reduce occlusion of the planet
   terminator.
4. Tune the starfield: confirm the Milky Way band reads as a band and the
   field's colour/brightness mix (currently dim warm/brown) is intended.
5. Keep ship navigation/orbit prediction anchored to the parking planet (or
   ignore tiny stations for the HUD reference and predicted-orbit target) so
   adding the station does not blank the O orbit overlay and change the HUD
   speed reference.

## 6. Files touched by this review

Only `docs/verification-wave2.md`. No other files modified; no commits made.
A bash pixel-analysis command was blocked by pi-automode (classifier timeout)
and not worked around.
