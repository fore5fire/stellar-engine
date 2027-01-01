# Visual Verification #3 - docs/screenshot-3.png

Reviewer: verification advisor (vision). Date: 2027-01-01.
Specs read: `docs/verification-2.md`, `docs/lighting-spec.md`, and the
committed render/demo sources at `8d46acd` (`lighting.rs`, `body_render.rs`,
`starfield.rs`, `system.rs`, `main.rs`).
Image read successfully: `docs/screenshot-3.png`, PNG, 1092 x 1404, RGB,
**portrait** aspect ~0.78:1 (same compositor tiling artifact as shot #2; not
counted as a build defect, but it narrows hFOV and wraps the HUD). File mtime
05:09:20 is after the last render source edit (05:08:06) and after the debug
binary used for capture (05:09:05), so it reflects the committed fix round.
Note: `crates/stellar-demo/src/main.rs` has an uncommitted working-tree change
(mtime 05:13:41, predicted-orbit lines, +277 lines) that post-dates the
screenshot and is **not** reflected in this image; it is outside this review.

Verdict: **PARTIALLY USABLE — not releasable; one more fix round is required
before cutting v0.1.0.** Several requested fixes are demonstrably working in
the image (Veyra is in the opening frame, the starfield pole fan is gone, the
ship marker is much smaller, HUD is clean). However the lighting exposure
fix did not take effect in the real app: the frame is ~5 stops overexposed,
Veyra clips to near-white and floods the entire sky with a green bloom wash,
the background is dark green/olive instead of black-blue, and the binary
stars are still not in view. A concrete code-level root cause was found (see
§6): Bevy auto-inserts default `Exposure`/`Tonemapping`/`Msaa` required
components on `Camera3d` under `DefaultPlugins`, and `ensure_camera_post_settings`
refuses to overwrite existing components, so the intended EV15 + `AcesFitted`
never reaches the camera.

## 1. Opening composition (checklist #1)

- **Veyra is now in view** (the main composition win). It is in the
  upper-left/upper-centre, predicted screen centre ~(351, 234), apparent
  angular diameter ~18.9 deg (~590 px vertical), matching the observed disc of
  ~620 px. The spawn attitude (ship +Z aimed at Veyra) and 6R parking orbit
  worked as designed; the ship is centred at ~(546, 702) with Veyra beyond it.
- **Veyra is cropped by the top edge.** Predicted disc top is y ~ -61 px
  (angular radius 9.46 deg; centre is 15 deg above the view axis vs 22.5 deg
  vertical half-FOV), so the top limb is cut off. This is true in 16:9 too
  (vertical FOV is unchanged; expected ~31 px crop at 720p). Composition
  therefore shows a partial planet, not a clean framed disc.
- **Neither binary star is in view.** Projecting the actual spawn geometry
  through the chase camera: Astraea is ~93 deg off the view axis (screen
  ~(-37000, +32000)) and Vesper is behind the camera. So the checklist's
  **emissive discs with bloom cannot be verified from this shot** — no star is
  present. The only bloom visible is unintended bloom from the overexposed
  planet and ship.
- **Terminator:** a day/night boundary is visible as a curved lit/dark split
  (bright lower-left, darker upper-right). But it is not an acceptable shaded
  disc: the lit hemisphere is grossly overexposed (lit patch mean RGB
  ~(204, 230, 192); 36.5% of the disc has all channels > 200; disc 95th
  percentile luminance 245.9/255; max 255) and the "night" side is lifted to
  ~(61-72, 90-100, 59-70) by bloom/exposure — no disc pixel has luminance
  below 30 (disc minimum 5th percentile 78.9). It reads as a glowing green
  ball with a soft white core, not a crisp lit planet with a dark night side.
- **No shadows verifiable** (no moon shadow in frame, no star discs).

## 2. Starfield (checklist #2)

- **Pole fan / radial starburst is gone in this frame.** The starfield is
  rotated so its equirect poles are on ±Y, and this view's axis is ~65 deg
  from ±Y, so the poles are outside the frustum. No radial convergence or
  needle streaks are visible anywhere; this fixes the visible shot-2 defect.
  Caveat: the code still has an equirectangular pinch at ±Y (documented); a
  view toward the zenith/nadir would still need checking.
- **Magnitude and tint variation are present**: hundreds of stars, blue-white/
  white/warm, dim to bright, consistent with the 8000-star generator.
- **Stars still read as small square/diamond texel blocks, not round dots.**
  1 texel of the 2048x1024 equirect = 0.176 deg -> ~5.4 px at this portrait
  resolution/FOV; a 1-px core magnifies to ~5-7 px and the brightest 2x2
  blocks to ~10-12 px. Measured in the lower-right region (51 detected blobs):
  median blob area ~61 px, typical bounding boxes 10x7 px, max 16x12 px.
  They are much smaller and crisper than shot #2's 16-28 px blobs (a clear
  improvement), and at 16:9/720p they would be ~2-3 px, but they are not yet
  the "crisp round points" of the checklist. The green bloom wash also
  obscures stars in the upper/left half of the frame.

## 3. Ship marker (checklist #3)

- **Size:** solid octahedron facets span ~113 x 139 px = **10.3% of frame
  width** and 9.9% of height (portrait; ~0.25x radius = 5 m at 94 m chase
  distance, consistent). That is right at the checklist's "<~10% width"
  limit; in a 16:9 720p frame it would be ~7% width. Far better than shot #2's
  430 px / 12% area monster.
- **Colour/bloom:** it reads as a flat two-facet peach/orange diamond, not a
  saturated orange marker; facets are washed pale (sample ~(252, 204, 153)).
  It still has a visible orange **bloom halo** (orange-ish halo bbox ~234 x
  236 px, ~21% of frame width, though most of that is diffuse glow). The local
  background below it is warm-lifted (sample (546, 1000) ~(36, 38, 19) vs
  bottom-right corner (9, 8, 3)). It no longer floods the whole sky by
  itself, but it **still blooms**, violating "not glowing with bloom".
  Note the dimmed emissive (`LinearRgba::rgb(1.5, 0.5, 0.1)`) is essentially
  invisible at EV15; the visible glow here is its lit orange base color
  blown out by the wrong exposure, not the emissive.

## 4. Background (checklist #4)

**Fails: not black/blue, and not merely the ship's old warm cast — it is a
dark olive/green wash across the frame** (the configured clear colour is
`srgb(0.002, 0.004, 0.012)`, blue-dominant; observed is the opposite):

| Patch | Mean RGB | Dominant cast |
|---|---|---|
| top-right (930..1080, 20..140) | (33.1, 44.3, 28.2) | green |
| bottom-right (930..1092, 1250..1400) | (9.0, 7.9, 3.2) | near-neutral dark warm |
| bottom-left (0..160, 1260..1400) | (16.6, 23.0, 10.7) | green |
| mid-right (980..1092, 650..800) | (23.7, 27.3, 13.0) | green/olive |
| mid-left (0..100, 650..800) | (65.1, 93.1, 57.3) | strong green (planet bloom) |

The cast is a huge bloom/glow halo around the overexposed green Veyra lifting
the whole sky. This fails spec §7.1 #7 and the checklist's "black/blue-ish,
not brown" (here it is green rather than brown, but equally not the dark
neutral/blue sky).

## 5. HUD (checklist #5)

- **Legible, crisp white monospace, top-left; no tofu/missing glyphs.**
  Wraps to 5 lines in portrait (title; 2-line speed; 2-line controls) — the
  designed 3 lines at 1280x720 landscape, so the wrap is the accepted
  portrait compositor artifact.
- Observed text:
  - `Stellar pocket system - bodies: 254  warp: 1x`
  - `speed rel. to Veyra I: 4557 m/s (barycentric 181255 m/s,`
  - `0.0006 c)  sim t: 2 s`
  - `Click: capture mouse   W/S/A/D/R/F: thrust   Shift: boost`
  - `1-4: warp   P: pause`
- **Relative + barycentric speed present and numerically consistent.**
  The "I" is the Roman numeral of the moon **Veyra I**, not a stray glyph:
  the HUD picks the nearest body, and at the new 6R orbit the moon Veyra I
  (972,873 m from ship at t=0) is closer than Veyra (1,440,000 m). Relative
  speed to Veyra I computed from the system is 4569.7 m/s at t=0, matching the
  displayed 4557 m/s at sim t=2 s; barycentric 181255 m/s matches the ship's
  ~181198 m/s orbital velocity; `0.0006 c` is consistent.
- **Minor semantic deviation:** the code comment still says the nearest body
  "is the parking-orbit planet at spawn" — no longer true. Expected
  planet-relative circular speed at 6R is sqrt(G*8e23/1.44e6) ~= **6089 m/s**,
  not the 4557 m/s moon-relative value shown. The label is truthful
  (Veyra I) but if the acceptance intent is "relative to Veyra", select the
  parking planet or label/verify both. The verification-2 "9433 m/s at Veyra"
  value is obsolete with the 6R orbit (it was the 2.5R circular speed).

## 6. Critical root cause: camera post-settings never applied under DefaultPlugins

The HUD and geometry show the scene is uniformly ~39x brighter than the
specified EV15 model (planet and ship are both blown out and blooming, even
though the planet diffuse estimate at EV15 is only peak sRGB ~(62, 117, 57)
and the ship should be a saturated non-blooming orange ~(200, 81, 9)).

Root cause in the committed code:

1. With `DefaultPlugins`, Bevy registers **required components** on
   `Camera3d` before any camera is spawned:
   - `bevy_render-0.20.1/src/camera.rs` `CameraPlugin::build`:
     `.register_required_components::<Camera3d, Exposure>()` and
     `ColorGrading`; `Camera` requires `Msaa`.
   - `bevy_core_pipeline-0.20.1/src/core_3d/mod.rs`:
     `.register_required_components::<Camera3d, Tonemapping>()`.
2. Therefore the camera spawned in the demo's Startup `setup` already carries
   `Exposure::default()` = **`Exposure::BLENDER`, EV100 9.7**, and
   `Tonemapping::default()` = **`TonyMcMapface`** (and `Msaa::Sample4`), before
   `ensure_camera_post_settings` ever runs.
3. `lighting.rs::ensure_camera_post_settings` only inserts a component if it
   is `None`:
   `if exposure.is_none() { insert(Exposure { ev100: 15.0 }) }`, likewise
   `Tonemapping::AcesFitted`, `Msaa::Off`. In the real app all three are
   `Some(bevy default)`, so they are skipped. Only `Bloom` and `Hdr` (not
   required components of `Camera3d`) are actually inserted.
4. Effective result: exposure is EV100 9.7, not 15.0 — a factor
   `2^(15.0 - 9.7) = 2^5.3 ≈ 39.4x` overexposure; tonemapping is
   TonyMcMapface instead of AcesFitted; Medium keeps `Msaa::Sample4` instead
   of `Off`. At EV9.7, Veyra's linear green radiance is ~10 (vs ~0.26 at
   EV15), far above bloom threshold 1.5, so the whole lit hemisphere clips
   and blooms across the sky — exactly what the screenshot shows.
5. The headless test `lighting.rs::headless_camera_post_defaults_applied`
   uses `MinimalPlugins + LightingPlugin` only; `CameraPlugin`/`Core3dPlugin`
   never run, so required components are not registered, `Exposure`/`Tonemapping`
   are absent, the system inserts EV15/AcesFitted, and the test passes
   **falsely**. It does not reproduce the real `DefaultPlugins` app.

This is the same class as verification-2's exposure blocker, and it means the
v0.1 lighting acceptance criteria (no clipped surfaces, bloom only on stars,
dark sky, EV15/AcesFitted) are still not met despite the spec-compliant math
and unit tests.

**Fix direction for the worker:** make the post-settings override effective
with Bevy's required components — e.g., overwrite `Exposure`/`Tonemapping`
(and `Msaa`) when absent **or equal to Bevy's defaults**, or have the demo
`setup` insert explicit `Exposure { ev100: 15.0 }`, `Tonemapping::AcesFitted`,
`Msaa::Off` on the camera (and expose an explicit opt-out marker for games
that really want to override). Add a headless test that registers the
required components (or spawns the camera with `Exposure::default()` /
`Tonemapping::default()` present) and asserts after one update that the camera
has EV15, AcesFitted, and Msaa::Off.

## 7. Other defects / observations (ordered by severity)

1. **Overexposure / clipped Veyra + global green bloom wash** (critical; root
   cause above). Measured disc stats: mean luminance 172.4, std 66.6; 37.0% of
   disc pixels all-channel >200, 12.7% >230, 3.2% >=240; 95th percentile
   channels R/G/B = 239/249/235; no dark night-side pixels (<30 luminance
   fraction = 0). Violates lighting-spec §7.1 #1 (terminator/shading),
   #5 (bloom only on stars), #6 (no clipped surfaces, 95th percentile below
   ~0.90), #7 (dark background).
2. **Binary stars absent from the opening shot** (Astraea 93 deg off-axis,
   Vesper behind camera). Emissive discs, 5:1 colour/size inequality, star
   bloom, and the dominant-star shadow cascade remain **unverified**.
3. **Composition crops Veyra at the top edge** (~61 px portrait / ~31 px at
   720p). Veyra is 42% of frame height and fills the upper-left; the ship and
   Veyra do not both fit cleanly. Aim slightly lower or widen the vertical
   FOV / pull the orbit further out (or use a deliberate wide establishing
   framing).
4. **Ship marker still blooms and desaturates to pale peach**; solid width
   10.3% (borderline vs <~10%) and halo bbox ~21% width. Emissive itself is
   `(1.5, 0.5, 0.1)` — four orders below the lighting spec §2.8/§8 value
   `(3.0e4, 9.0e3, 1.2e3)` and invisible at EV15; its unit test only checks
   the `< 1.5` upper bound, not the spec's `> 0.2` visibility lower bound.
   Once EV15 is actually applied, re-verify the marker is still visible
   (currently it relies on lit orange base; check backlit/shadow cases).
5. **Veyra renders green** (body id 3 -> `palette_index` slot 3 ->
   `planet_tints()[3] = srgb(0.45, 0.65, 0.35)`), whereas the lighting spec's
   acceptance example says "Veyra brown" and the ship material comment refers
   to "the warm-brown planet tint". Palette remains distinguishable and
   non-beige, so this is a spec/documentation consistency issue, but the green
   tint is what makes the overexposure wash look green; consider authoring
   Veyra's tint by name/design rather than BodyId hash.
6. **HUD relative reference is the moon Veyra I** rather than the parking
   planet (see §5); stale comment; if planet-relative is intended, expected
   value at 6R is ~6.1 km/s.
7. **Stars remain square texel blocks** (~5-12 px in this portrait capture)
   rather than round point sources; could be improved with a higher-resolution
   texture, cubemap, or point/starburst shader (bloom can supply the glow once
   exposure is correct).
8. **HUD line over the bright planet**: still fully legible; cosmetic only.

## 8. What is demonstrably working

- Spawn attitude faces Veyra and Veyra is rendered as a lit sphere in the
  opening frame; the 6R parking orbit gives the intended ~19 deg angular size
  (not a screen-filling wall).
- Veyra shows a visible lit/dark terminator split (once exposure is fixed this
  should read properly; currently clipped).
- Starfield no longer shows the radial pole fan in the opening view;
  magnitude/tint variation is present; star footprints are dramatically
  smaller than shot #2.
- Ship marker is identifiable, centred, and much smaller (~10% width solid
  facets, vs ~40% width in shot #2).
- HUD is crisp, no tofu, shows 254 bodies, warp, relative + barycentric speed,
  sim time; numbers are physically consistent (moon-relative 4557 m/s,
  barycentric 181255 m/s, 0.0006 c).
- Bloom / HDR / additive bloom pipeline is active and has a 1.5 threshold; it
  is simply being overwhelmed by the EV9.7 exposure.

## 9. What could not be determined from this image

- Emissive star discs + bloom, blue-white vs warm-orange colour, ~1.9x
  diameter inequality, "two unequal stars read as unequal": no star in frame.
- Dominant-star shadow cast: no shadowed geometry in frame.
- Whether the starfield stays pinch-free when looking toward ±Y poles.
- Absolute EV15 / AcesFitted rendering: impossible from the shot because the
  app is actually at EV9.7 / TonyMcMapface (see §6).
- The new uncommitted predicted-orbit feature in `main.rs` (post-dates the
  screenshot; not assessed; note it defaults on and may silently draw nothing
  if nearest massive body is the moon Veyra I and the ship is hyperbolic
  relative to it — verify in the next shot).

## Re-verification checklist for shot #4

1. Fix the required-component override in `ensure_camera_post_settings` (or
   insert explicit camera post components in the demo) and add a test that
   reproduces `DefaultPlugins` required components; assert camera actually has
   `Exposure { ev100: 15.0 }`, `Tonemapping::AcesFitted`, `Msaa::Off` (Medium),
   `Bloom` threshold 1.5, and `Hdr` after one frame.
2. Landscape 16:9 capture (1280x720 or 1920x1080) at spawn. Confirm Veyra is
   fully in frame (not cropped), with a clearly dark night side and mid-tone
   lit side: lit-surface 95th-percentile sRGB < ~0.90, no clipping, no bloom
   halo on the planet limb.
3. Confirm background corners are at the configured near-black blue clear
   colour (roughly (2, 4, 12) after output) with no green/brown global cast;
   bloom halo only on stars.
4. Add a second framing shot aimed at the binary: both star discs round,
   blue-white Astraea visibly larger/brighter than orange Vesper (~1.9x
   diameter), both blooming while planets do not.
5. Confirm ship marker still identifiable orange, small (<~10% width in
   landscape), **not** blooming; fix its emissive scale/test per spec §2.8/§8.
6. Verify starfield round dots at 16:9 (or note residual square texels), and
   check a view toward ±Y to confirm no pole pinch.
7. HUD: verify 3 lines in landscape, no tofu, relative reference (planet vs
   nearest moon) chosen deliberately; update the stale nearest-body comment.
   Verify Veyra's authored tint vs spec example (brown vs green).
