# Verification — wave2-fix2 screenshot

Frame inspected: `docs/screenshot-wave2-fix2.png` (1092x1404), compared against
`docs/screenshot-wave2.png` and `docs/screenshot-wave2-fix.png`.

## Headline: the fix2 frame is not a new render

Pixel diff of `fix.png` vs `fix2.png`:

- changed pixels (>10 total RGB delta): **1223**
- changed bounding box: **y 134..189, x 73..916 — HUD text rows only**
- changed pixels below the HUD (y > 330): **0**

The only deltas are the HUD frame-time readouts (`frame: 17.50 ms (p95 17.81)` vs
`16.98 ms (p95 17.66)`, `physics 0.00 ms` vs `0.02 ms`). The scene — ship mesh,
station, planet, every star pixel — is **byte-identical** to the previous fix frame.

Consequence: none of the three claimed fixes can be confirmed. Either the screenshot
was captured before the changes were built/loaded, or the changes have no effect on the
rendered frame. Re-capture is required before this wave can pass.

For reference, `wave2.png` -> `fix.png` did change 6478 px below the HUD, all inside
bbox y 641..793, x 435..686: that is the single mesh that appeared at screen centre.
Nothing else in the scene has changed across the whole wave.

## (1) Is the lit ship visible in the chase-cam frame?

Partially, at best. One mesh sits dead centre (bbox ~250x152 px, centred on the
1092x1404 frame). It reads as a dark silhouette with a truss/ladder spine, a torus
(nozzle/ring) at the lower right and a large faint circular halo. Luminance in the
centre crop (y 600..820, x 380..700) averages **4.9/255** — essentially unlit.
Only thin rim highlights and specular slivers separate it from space; the hull mass
disappears into black. Edge pixels show aliasing/speckle noise (blue and white
single-pixel fragments along the truss).

So: the GLB mesh is now synced and present (fix (1) visibly did something between
`wave2` and `fix`), but it is not convincingly *lit*. It does not read as a lit ship.

## (2) Is the station visible and recognisable nearby?

No. Only **one** object is rendered in the scene below the HUD. There is no second
structure anywhere nearby — no station 200 m off the bow, no distinct silhouette,
no lit structure at any scale in the frame. With both a ship and a station supposed to
be co-located in a 6-radius parking orbit, one of the two is missing from the render,
or the single object is the station and the ship is missing, or vice versa — either
way the requirement fails.

Given the pixel-identical scene, fix (2) (station moved to park 200 m ahead in phase)
did not take effect in this frame.

## (3) Is the starfield back to crisp points rather than brown speckle?

No change at all: the star field is pixel-identical between `fix` and `fix2`, so the
"neutralised tints / reduced Milky Way band" fix is not present in this image.

Measured on the current frame (lower half, y 900..1400, 1647 bright pixels):
mean RGB **57.1 / 50.4 / 45.8** — still red-dominant. Split by tint:
891 warm (R > B+15), 175 cool (B > R+10), 581 neutral. That is a warm brown/amber
speckle field, not a neutral white star field. The points are individually crisp
(1-3 px, no bloom), so the defect is chroma, not sharpness.

To the eye the upper-right quadrant also still carries the denser band of stars;
band reduction is not observable.

## (4) Other regressions / defects

- **HUD clipping (pre-existing, still present).** Text overflows the right edge and
  wraps mid-token: `(barycentric 181255 m/` / `s, 0.0006 c)` and
  `... p95 17.81) physics` / `0.00 ms (p95 0.00)`. Also the status line is drawn
  white over the bright green planet, hurting contrast.
- **Centre mesh artefacts.** Aliased single-pixel noise along the truss and ring
  edges; the large circular halo silhouette is much larger than the tight geometry
  and reads as an unlit shell rather than structure.
- **Planet.** Large, flat, untextured dark-green disc occupying the upper-left
  quadrant with a hard edge and no visible terminator shading. Present since
  `wave2.png`, so pre-existing, but it dominates the frame.
- **Performance readouts look healthy:** FPS 60.0 (rolling 60), frame 17.50 ms
  (p95 17.81), physics 0.00 ms (p95 0.00) — no regression there.
- `git status` could not be run: pi-automode's classifier timed out and failed closed.
  No repository state was inspected; no source edits were made.

## Verdict

**FAIL.** The fix2 screenshot does not demonstrate any of the three claimed fixes —
it is a re-run of the previous build, differing only in HUD timing numbers. The
underlying scene still has one barely-lit mesh at centre, no recognisable station,
and a warm brown starfield.

**Worst remaining defect:** the verification frame is stale with respect to the code
changes (scene pixel-identical to `wave2-fix`), so the wave cannot be verified at all;
the most visible rendering defect in it is that the ship is unlit (mean luminance
~5/255) and the station is absent.
