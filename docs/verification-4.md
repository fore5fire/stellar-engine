# Visual Verification #4 - docs/screenshot-4.png

Reviewer: verification advisor (vision). Date: 2027-01-01.
Specs read: `docs/verification-3.md`, `docs/lighting-spec.md` (§2.7-§2.9, §7.1),
`MASTER_PROMPT.md`, `requirements.md`, `docs/releases.md`.
Code checked: `HEAD = df0df5c` "Fix exposure under DefaultPlugins (EV15 +
AcesFitted on camera)" (working tree clean); `crates/stellar-demo/src/main.rs`,
`crates/stellar-engine/src/render/lighting.rs`,
`crates/stellar-engine/src/render/body_render.rs`,
`crates/stellar-demo/src/system.rs`.
Image read successfully: `docs/screenshot-4.png`, PNG, 1092 x 1404, RGB,
**portrait** aspect ~0.78:1 (the same compositor tiling artifact as shots #2/#3;
not counted as a build defect, but it crops the frame top and wraps the HUD).
File mtime 06:01 is consistent with the 06:02 commit that added it.
Engine lighting tests re-run: `cargo test -p stellar-engine lighting::` ->
**12 passed, 0 failed** (including the new
`headless_camera_post_settings_corrects_bevy_defaults`).

Verdict: **RELEASABLE as v0.1.0 — GO.** The exposure blocker is **fixed**:
the frame is rendered at the specified EV100 15.0 / ACES look, nothing clips,
Veyra has a smooth shaded terminator from mid-tone green to black, the sky is
pure black with no olive/green wash, stars are individually visible dots, and
the ship marker no longer floods the frame. Every MASTER_PROMPT v0.1.0
criterion (end-to-end controllable ship + n-body system meaningfully rendered)
is visibly satisfied. The remaining defects are cosmetic/spec-conformance
items (Veyra still clipped by the top edge and behind the HUD; ship marker
material still out of spec §2.8; planet tint green vs spec example; predicted
orbit lines default ON but draw nothing at spawn). None of them blocks the
first release; recommend them for a v0.1.1 polish patch.

## 1. Overexposure gone? Planet terminator, background (checklist #1)

**Yes — the EV9.7/TonyMcMapface overexposure is gone.** Evidence that the
camera is genuinely at EV100 15.0 (not 9.7) in the real `DefaultPlugins` app:

- Verified-3 measured the app at EV9.7 = **39.4x** above spec, Veyra clipping
  to near-white with a green bloom wash. Now the planet's brightest pixels are
  in the **mid-tones**, matching the spec's EV15 prediction almost exactly:
  - verification-3's EV15 diffuse model predicted peak sRGB ~(62, 117, 57).
  - measured lit-planet pixels (green mask, excluding HUD overlay): peak
    (69, 119, 67); 95th percentile (64, 113, 63); 99th percentile
    (72, 122, 69); median (33, 68, 32).
- **Zero clipped pixels**: below the HUD text rows, the entire image has **0
  pixels with any channel >= 250** (previous shot: 37% of the disc with all
  channels > 200).
- Exposure math check: if the camera were still at Bevy's EV9.7 the disc would
  be ~39x brighter (all channels >= 255 across the lit hemisphere, as in shot
  #3); it is not. The committed `ensure_camera_post_settings` correction window
  (EV100 9.0..=10.5) and the explicit camera bundle both landed — empirically
  confirmed by the image (the explicit bundle alone is enough under
  `DefaultPlugins`; the correction is the belt-and-braces path).

**Planet shading / terminator:**

- Lit planet is a smooth Lambertian gradient from the left limb (~(69, 119,
  67), luminance 85/255) down to black over ~400 px on the right — a clear,
  soft, correctly-shaped terminator; the night side is black
  (5th percentile luminance 12.7, 28.3% of the disc mask below 30; no disc
  pixel is lifted by bloom).
- Sphere silhouette is a clean circle: least-squares fit to the limb gives
  centre (338.8, 229.7) px, **R = 310.5 px**, residual mean 0.93 px / max
  2.83 px (no polygon faceting; `Sphere::ico(4)` reads round).
- **No planet bloom halo**: annulus 5..40 px outside the fitted limb has mean
  RGB (0.98, 1.01, 1.05) and 95th percentile (0, 0, 0) — the only non-black
  pixels there are stars. Spec §7.1 #5/#6 satisfied for Veyra.

**Background:**

- Pure black, no cast. Most common colour in the frame is **(0, 0, 0)**
  (1,255,884 of 1,533,168 pixels, 82%); corner patches mean 0.0-0.09 per
  channel; remaining faint non-zero background pixels are the starfield and a
  very local warm fringe next to the ship marker (see §3).
- The old dark olive/green wash is completely gone. The configured clear
  `srgb(0.002, 0.004, 0.012)` quantizes to (0, 0, 0) after EV15 + ACES, which
  matches the checklist's "black/blue-ish, not olive/green".

## 2. Starfield (checklist #2)

- **Pole fan: absent.** 0 elongated clusters (aspect > 3) after dilating the
  star mask; no radial convergence or needle streaks anywhere in the frame.
- **Stars are now individually visible on black** (previous shot hid the
  upper/left field under green wash). 272 blobs detected outside the HUD strip:
  - median blob 48 px^2, median bbox **10 x 7 px** (portrait; ~5 x 3.6 px at
    720p landscape), 90th percentile 89 px^2, largest **17 x 17 px**;
  - median peak luminance 129.5/255, 90th percentile 184.6, max 204 (no star
    clips; starfield stays below bloom threshold 1.5 as intended);
  - colour variety present: 104 warm, 92 neutral, 76 cool blobs (blue-white /
    white / amber);
  - roundness: fill ratio median 0.77, bbox aspect median 1.43, 90th
    percentile 2.18 — **dim stars read as small round dots; the brightest few
    still resolve as soft square texel blocks ~10-17 px** (the 2048x1024
    equirect texels, bilinear-filtered). Much improved over shot #3 (where the
    wash obscured them), but not yet ideal "round point sources" for the
    brightest stars. Non-blocking; a point/starburst shader or higher-res
    cubemap is a nice-to-have for v0.1.1.

## 3. Ship marker (checklist #3)

- **Global warm/green wash: gone.** Background rings around the marker:
  200-300 px radius mean (3.7, 6.4, 3.5) is starfield/planet spill; the warm
  halo is local: 95-110 px ring mean (7.8, 1.5, 0.4), 110-140 mean
  (3.8, 0.9, 0.8), 140-200 mean neutral (1.5, 1.0, 0.9). Equivalent to a faint
  warm fringe ~<= 18/255 right at the silhouette edge, decaying to background
  within ~30 px. Effectively **no visible bloom halo**.
- **Size:** solid octahedron core is 179 x 174 px, centre (545, 700.5) —
  bounding box **16.4% of frame width / 12.4% height** in this portrait
  capture, but **diamond area ~15,600 px^2 = 1.0% of the frame** (spec §7.1 #8
  limit is not occluding > 15% of the frame, which passes easily). At the
  1280x720 landscape target the same geometry is ~7.6% of frame width. The
  wider portrait bounding box vs shot #3 (10.3%) is the corner-on orientation
  from the `sync_ship_orientation` change plus portrait FOV, not a scale change
  (`visual_scale` still 0.25x radius at ~94 m chase distance).
- **Colour:** still **pale peach**, not saturated orange: median (235, 177, 94),
  p95 (245, 193, 112), max (245, 194, 137), no clipping. HSV saturation ~60%
  vs the spec's saturated orange identity (`srgb(1.0, 0.45, 0.05)` under
  ~100k lux should read ~(240, 118, 20)); the wash to (235, 177, 94) comes from
  the material's `metallic: 0.3, perceptual_roughness: 0.4` adding a white
  specular on top of the orange diffuse (`body_render.rs`).
- **Shape reads flat:** a horizontal scan through the centre (y=700) is
  almost constant (233-237, 174-179, 89-96) across the full 179 px; only one
  faint facet edge is visible in the lower-left. With the star nearly behind
  the camera the 4 visible octahedron faces get almost identical illumination,
  so it looks like a flat 2D diamond decal rather than a 3D 3D marker.
- **Code-level spec deviation NOT fixed in this round** (verification-3 §7.4):
  the ship emissive is still `LinearRgba::rgb(1.5, 0.5, 0.1)` in
  `material_for_kind`, not the spec §2.8/§8 value `(3.0e4, 9.0e3, 1.2e3)`; at
  EV15 it is ~3.8e-5 exposed (invisible). The marker is visible here only
  because it is *lit* by starlight — on the night side it will fall back to
  ambient only (~dim (6, 2, 1) sRGB) and nearly vanish. The unit test still
  only asserts `> 1.0` and `< 1.5`, not the spec's visibility bound. This is
  the highest-priority material follow-up, but it does not stop the release.

## 4. HUD (checklist #5)

- **Clean, crisp white monospace; no tofu/missing glyphs.** Observed (5 lines
  in portrait; the intended 3-line layout wraps):
  1. `Stellar pocket system - bodies: 254  warp: 1x`
  2. `speed rel. to Veyra I: 4557 m/s (barycentric 181255 m/s,`
  3. `0.0006 c)  sim t: 2 s`
  4. `Click: capture mouse   W/S/A/D/R/F: thrust   Shift: boost`
  5. `1-4: warp   P: pause   O: orbit lines on/off`
- Numbers unchanged and consistent with shot #3: 254 bodies, warp 1x, sim t 2 s,
  Veyra I-relative 4557 m/s, barycentric 181255 m/s, 0.0006 c.
- **Minor:** the new orbit-lines hint extends the controls line to ~109
  characters; at 1280x720 (~88 chars/line at the default font) it will wrap to
  a 4th line rather than the designed 3 (portrait shows 5). The `O` key glyph
  is visually indistinguishable from `0` in the default font (source binds
  `KeyCode::KeyO`; the hint text is correct, just ambiguous-looking). The HUD
  now overlaps the planet's lit upper-left limb; white text on mid-green
  remains legible.
- **Binary stars: not in frame** (Astraea ~93 deg off the view axis, Vesper
  behind the camera; the ship faces Veyra). This is expected from the spawn
  attitude and is not required for this check, but the emissive discs, 5:1
  colour/size inequality, star bloom, and dominant-star shadows remain
  **unverified visually**.

## 5. New defects / residuals (ordered by severity)

1. **Veyra still clipped by the top edge and overlaid by the HUD.** Fitted
   disc top is y = **-80.8 px** in this portrait capture (~41 px cropped at
   720p; verification-3 predicted ~31 px, now slightly worse because the
   planet's apparent centre sits ~15.6 deg above the 45-deg vertical view
   axis against a ~10.4 deg angular radius). The upper-left limb passes behind
   HUD lines 1-5. This is the worst *visible* defect: the checklist's "Veyra
   fully in frame" is still not met. Fix direction: lower the framing / widen
   vertical FOV slightly, or shift the HUD or pull the parking orbit out a
   little.
2. **Ship marker material still out of spec §2.8/§8** (emissive unscaled at
   EV15, test bound mismatch, pale-peach specular wash, flat-looking facets;
   details in §3). Highest-priority code follow-up.
3. **Planet tint is green, not the spec example's brown** (unchanged: Veyra
   `palette_index` 3 -> `srgb(0.45, 0.65, 0.35)`). The planet now renders as a
   clean mid-dark green sphere; palette is distinguishable; documentation/spec
   mismatch (`lighting-spec.md` acceptance example says "Veyra brown") should
   be resolved by authoring Veyra's tint by name or updating the spec example.
4. **Predicted-orbit lines default ON, but nothing is drawn at spawn.**
   `update_predicted_orbit` picks the nearest massive body = the moon
   **Veyra I** (972 km away, ~10 m/s escape speed); the ship's 4557 m/s
   relative speed makes the relative orbit hyperbolic, so
   `predicted_orbit_points` returns `None` and the system despawns all markers.
   No cyan unlit markers are visible in the frame. The HUD advertises the
   feature (and its hint consumes HUD width) while showing nothing in the
   opening state; consider selecting the parking planet / most massive nearby
   body, or defaulting the toggle off until bound.
5. **Starfield brightest stars remain square texel blocks** (~17 px in this
   portrait capture, ~9 px at 720p), median stars are round enough.
6. **Minor HUD wrapping** (4 lines at 1280x720 instead of the designed 3);
   `O`/`0` glyph ambiguity; stale "parking-orbit planet at spawn" comment above
   the nearest-body HUD logic (HUD truthfully reports Veyra I).

## 6. What is demonstrably working now

- Camera actually at EV100 15.0 / ACES in the full `DefaultPlugins` app:
  measured planet peak (69, 119, 67) matches the EV15 analytical prediction
  (62, 117, 57) to ~10%, versus the 39.4x overexposure of shot #3.
- Zero clipped pixels below the HUD; no bloom on the planet or its limb; sky
  pure (0, 0, 0) with no green/olive wash; background corners black.
- Veyra renders as a smooth, correctly-round shaded sphere with a clean
  Lambertian terminator and a black night side.
- Starfield: no pole fan, 272 individually visible stars with warm/neutral/cool
  variation and no clipping; small round-ish dots for dim stars.
- Ship marker: small in area (1.0% of frame), no global wash, no visible bloom
  halo; orange identity preserved (pale).
- HUD crisp and legible with correct body count, warp, relative + barycentric
  speed, sim time; 0 tofu.
- Engine lighting test suite (12 tests) green, including the regression test
  reproducing `Exposure::BLENDER` 9.7 / `TonyMcMapface` / `Msaa::Sample4`.
- Working tree clean at df0df5c; screenshot consistent with that commit.

## 7. What could not be determined from this image

- Emissive binary star discs + bloom, 5:1 colour/size inequality, dominant-star
  shadow cascade (no star in frame; expected with the ship facing Veyra).
  16:9 1280x720 confirmation of the exact crop/HUD line count (portrait
  compositor artifact persists).
- Whether MSAA is actually Off (no obvious jaggies, but sub-pixel AA state is
  not reliably inferable from the image; the headless test covers it).
- Starfield pinch when looking toward the +-Y equirect poles (not this view).
- Behaviour of the ship marker on the night side (predicted dim, see §3).

## 8. v0.1.0 release recommendation

**GO** against the MASTER_PROMPT first-release bar ("end-to-end controllable
ships and n body physics meaningfully rendered on screen"): the scene renders
a physically-lit n-body pocket system (254 bodies simulated, Veyra shaded at
spec EV15 with a visible terminator, black sky, starfield, HUD with live
relative/barycentric speed and warp), and the previous blocker (39x
overexposure from Bevy's required-component defaults) is empirically fixed.

Recommended (non-blocking) v0.1.1 polish list, in order:
1. Re-frame the opening shot so Veyra's full disc is inside the frame and not
   behind the HUD.
2. Fix the ship marker material (spec emissive `(3.0e4, 9.0e3, 1.2e3)`, lower
   metallic/specular wash, update the visibility test to assert the lower
   bound) and verify night-side visibility.
3. Resolve Veyra's green-vs-brown tint mismatch (author by name or update spec).
4. Make predicted orbit lines draw in the opening state (pick the parking
   planet, or default off) and keep the HUD to 3 lines in landscape.
5. Add a framing screenshot aimed at the binary stars to close the unverified
   star-disc/bloom/shadow checklist items.
