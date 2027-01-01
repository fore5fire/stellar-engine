# Visual Verification #1 — docs/screenshot-1.png

Reviewer: verification advisor (vision). Date: 2026-01-01.
Specs read: `docs/demo-system.md`, `PLAN.md`. Image read successfully (PNG, 1092 x 1404
RGB, **portrait** aspect ~0.78:1, not a 16:9 window capture).

Verdict: **NOT USABLE.** The frame is dominated by a single flat beige surface; no
star, planet, moon, ship, or solar-system structure is identifiable.

## 1. What is actually visible

- **HUD text**: three/four crisp monospace white lines, top-left, legible, no overlap,
  no clipping on the right. Contents:
  - `Stellar pocket system □ bodies: 254  warp: 1x`  (the `□` is a missing-glyph
    tofu box — one character in the title is not in the font, almost certainly a
    separator such as an em dash or bullet).
  - `Ship speed: 280871 m/s  (0.0009 c)  sim t: 2 s`
  - `Click: capture mouse  W/S/A/D/R/F: thrust  Shift: boost`
  - `1-4: warp  P: pause`
- **One giant flat surface**: a single quadrilateral (straight, slightly perspective-
  skewed edges — top edge ~y=260, bottom edge ~y=1300, spanning ~x=20..1090 at mid
  height) fills **~71 % of the image** (measured: 70.6 % of sampled pixels match the
  slab colour within ±12/255). Colour is a uniform cream/beige, RGB ≈ (231, 219, 194);
  measured standard deviation across the whole interior is **R 0.5, G 0.4, B 0.3**, i.e.
  **completely unshaded** — no terminator, no limb darkening, no gradient, no texture,
  no specular, no marker, no rim. Straight edges mean a **quad / box face**, *not* the
  projected limb of a nearby sphere (which would be curved).
- **Stars / starfield**: present only in the dark margin around the slab. They are
  **not points** — they are elongated spindle/streak sprites arranged in a **radial fan
  converging on a single screen point at roughly (540, 190)**: bright streaks fan out
  horizontally near the top, vertical spindles appear in the bottom strip (y>1300),
  and all orientations point back to that common vanishing point. Count in the visible
  margin: dozens, not thousands. Colours are white/pale blue, no magnitude variation,
  no Milky Way/nebula structure.
- **Lighting / shadows**: none observable. No shaded surface anywhere, no cast shadows,
  no light falloff, no star glare.
- **Bloom / HDR / tone mapping**: no visible bloom halo around the slab edges or any
  bright object; nothing glows. Background is not black but a uniform dark brown
  ≈ (43, 38, 27) — a lifted, brownish "space".
- **Ship**: not identifiable. If the beige quad is ship hull geometry, the camera is on
  or inside it; if it is debug/world geometry (or a planet face), the ship is hidden
  behind it. Either way, **no ship silhouette, cockpit frame, or orientation cue is
  visible.**
- **Planets / moons / dwarf planets / comets / asteroid belt**: **none visible.**
  Zero discs, zero spheres, zero belt grains.
- **Binary stars (Astraea / Vesper)**: **not visible** — no emissive discs, no point
  light sources, no glare, despite being specified as the two primary light sources.

## 2. Defects (observed, ordered by severity)

1. **A flat beige quad occludes ~71 % of the frame and is completely unshaded.**
   Uniform RGB within ±1/255 across ~1000x900 px. Reads as "camera is inside/against
   a large unlit or blown-out plane or box face". This alone destroys the scene.
2. **No celestial bodies are rendered/visible at all** — no stars, planets, moons,
   belts, or ship. The spec calls for 2 stars, 6 planets, ~12 moons, 25 dwarfs,
   ~200 asteroids, 8 comets (254 gravity bodies). The HUD confirms 254 bodies exist in
   the physics world, so this is a **rendering/presentation** failure, not a content
   failure — or the bodies are all hidden behind/inside the quad.
3. **Starfield is drawn as radial streaks from a single point instead of dots.**
   Streaks fan out from ~(540, 190) in all directions, including vertical spindles in
   the bottom margin. This is not motion blur: real motion blur would align roughly
   parallel with the travel direction, not radially symmetric about a fixed screen
   point. Reads as broken starfield geometry (hypothesis: line/strip primitives or
   shared-origin vertices/instances, or a sprite stretched toward a common origin).
4. **Background is lifted brown (43,38,27), not black/space-blue**, with no nebula or
   density variation — likely exposure/tone-mapping/ambient in a HDR pipeline, or an
   intended space colour that reads muddy.
5. **Ship speed is incompatible with the spec'd parking orbit at spawn** (see §4) —
   at 280,871 m/s the ship cannot be in a stable orbit around any planet in the spec's
   mass range.
6. **Portrait aspect ratio (1092 x 1404).** Either the window was captured in portrait
   or the screenshot is mis-sized; a 16:9 desktop window is expected. HUD layout is
   tuned for landscape and currently leaves the lower ~90 % of the frame empty of UI.
7. **Missing-glyph tofu `□` in the HUD title line** (cosmetic; one character).
8. **No camera framing cue**: if the quad is the ship hull, the camera is inside/too
   close to geometry; if it is a planet, the camera is at or below the surface. Both
   are consistent with the frame but neither is confirmable from this image alone.

## 3. Does the scene read as a pocket solar system?

**No — not at all.** As a first impression it reads as "a beige card in front of a
brown wall with radial sparkles". There is nothing that says binary star, planets,
orbit, or spaceship. A viewer given the image cold would not guess "solar system".

### Top 5 fixes, ordered by impact

1. **Remove/relocate the occluding beige quad.** Identify the object filling the frame
   (ship hull? planet surface? debug quad?) and either fix its mesh/scale transform or
   pull the camera back / move the spawn out of the geometry. Nothing else can be
   judged until space is visible.
2. **Make the stars and planets actually render and be distinguishable.** Verify the
   binary stars produce emissive discs (and point/directional lights that affect
   surfaces), planets render as shaded spheres with visible terminators at the spec'd
   sizes, and something is visible at spawn for each body class (especially the
   parking-orbit planet and the binary). If the quad is hiding them, fixing (1) may
   reveal them; verify explicitly with a body-visible checklist.
3. **Fix the starfield** so stars are small round points of varied magnitude spread
   over the whole sky, not radial spindle streaks from a vanishing point. (Hypothesis:
   wrong primitive topology / shared origin vertex / stretched billboard scale.)
4. **Fix lighting + shading + exposure**: at minimum one surface must show a
   light/dark terminator and ambient fill; nothing is currently shaded. Check the
   star lights are actually attached/visible to PBR and that HDR exposure/tonemapping
   is not clipping lit surfaces to flat beige (RGB ~231,219,194 is close to clipped
   cream). Confirm bloom is active on the emissive stars.
5. **Fix spawn velocity and the HUD**: ship speed at t=2 s is 280,871 m/s
   (0.0009c), which is not a parking-orbit speed for any spec'd planet (see §4).
   Also resolve the spec's own inconsistency between "crossing in ~10 min" and
   "~1.5 km/s sustained" (9.0e8 m / 600 s = 1.5e6 m/s, i.e. **1500 km/s**, not
   1.5 km/s — the spec text is off by 1000x), fix the `□` glyph, and capture at a
   landscape window size.

## 4. Numeric clues from the HUD

| Field | HUD value | Spec expectation | Assessment |
|---|---|---|---|
| Bodies | **254** | 2 stars + 6 planets + ~12 moons + 25 dwarfs + ~200 asteroids + 8 comets + 1 ship = **254** | **Exact match.** Content counts are correct; only presentation is broken. |
| Warp | **1x** | 1x at spawn | OK. |
| Sim time | **2 s** | fresh spawn | Plausible for a screenshot 2 s after start, but see ship-speed note: at 280.9 km/s, 2 s means the ship has already travelled ~562 km from its spawn point, so any parking-orbit setup is gone within the first frame. |
| Ship speed | **280,871 m/s** (0.0009c; internally consistent: 280871/2.998e8 = 9.37e-4) | near 0 relative to the parking-orbit planet; spec cruising target ~1.5 km/s (or ~1500 km/s by the 10-min/9e8 m arithmetic) | **Wrong for a parking orbit by ~2 orders of magnitude.** Estimate: for the spec's innermost rocky planet (M=1e23 kg, R=2e5 m, orbit at 3R=6e5 m), circular speed √(GM/r) ≈ **3.3 km/s** and escape speed ≈ **4.7 km/s**. 280.9 km/s is ~84x circular and ~60x escape. Even around the gas giant (M=5e25 kg, R=8e5 m, orbit at 4R=3.2e6 m), circular speed ≈ 32 km/s — still ~9x too fast. So the ship is on a hyperbolic/flyby trajectory relative to every spec'd planet, not in a parking orbit. (Hypothesis only: spawn velocity computed from the wrong mass/radius, a unit mismatch, or residual barycentric/system drift left in the ship's velocity — cannot confirm from the image.) |
| Speed vs. spec crossing time | 280.9 km/s | 9.0e8 m in ~600 s → 1500 km/s; spec prose says 1.5 km/s | Spec contradicts itself by 1000x; HUD speed is 187x the prose number and ~5x below the distance/time number. Needs a single decision in `docs/demo-system.md`. |
| Aspect | 1092 x 1404 | landscape ~16:9 | Wrong/odd capture size; portrait. |

## 5. What could not be determined from this image

- Whether the beige quad is ship hull, planet surface, or debug geometry (all are
  consistent with a straight-edged unshaded quad at close range).
- Whether stars/planets exist in the render graph but are off-screen, inside the quad,
  or simply not spawned visually — the 254 body count only proves the physics world is
  populated.
- Whether bloom, ACES tonemapping, and multi-star lighting are configured at all, since
  no lit surface and no emissive object are visible.

Re-verification needs, at minimum: (a) one frame after removing/fixing the quad,
(b) a second frame with the binary stars and the parking-orbit planet in view, and
(c) confirmation that the ship speed at spawn t=0 is ~the planet's circular orbit speed
in the chosen parking orbit.
