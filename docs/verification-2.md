# Visual Verification #2 - docs/screenshot-2.png

Reviewer: verification advisor (vision). Date: 2027-01-01.
Specs read: `docs/demo-system.md`, `docs/verification-1.md`, and the render
sources (`crates/stellar-engine/src/render/{body_render,starfield,lighting}.rs`,
`crates/stellar-demo/src/{main,system}.rs`).
Image read successfully (PNG, 1092 x 1404 RGB, **portrait** aspect ~0.78:1 -
treated as a niri/compositor tiling artifact per the task note, not counted
as a build defect). Screenshot mtime 04:15:42 is after the render sources'
last modification (04:10), so it reflects the claimed fixes. (A concurrent
commit `b87d63c` 3-crate split landed during verification; unrelated.)

Verdict: **PARTIALLY USABLE.** The screenshot-1 blocker (flat beige quad
occluding 71 % of the frame) is gone; the ship marker is visible,
identifiable and centered; the HUD is correct and physically self-consistent;
the background is near-black. But the frame still does not read as a solar
system: no star, planet or moon is in view (the spawn camera faces out of
the ecliptic), the starfield still shows a conspicuous radial-streak fan at
the sphere's pole plus oversized fuzzy blobs, and the glowing orange ship
marker occupies ~12 % of the frame with a bloom halo that tints the entire
background warm brown.

Note: two follow-up bash analysis calls (pixel crops / source-line reads) were
blocked by pi-automode (classifier request timeout, fail-closed) and did not
run; the report relies on the direct full-resolution image read, the one
successful pixel-measurement call, and source inspection that completed.

## 1. Beige-quad occlusion / ship visibility

- **Occlusion gone.** No flat beige surface anywhere. The frame is now open
  sky plus one centered object.
- **Ship visible and identifiable as a marker.** A flat-shaded **octahedron**
  at screen center (center ~ (545, 700); it spans ~ x 325..755, y 480..910,
  i.e. ~430 x 430 px, ~12 % of frame area). Three triangular facets are
  visible, flat-shaded with distinct intensities (upper-left facet muted
  orange, lower-left blown out to near-white, right facet mid peach) and a
  soft orange **bloom halo**. It is unmistakably the emissive ship marker
  from `body_render.rs` (`Kind::Ship`, `emissive (4.0, 1.2, 0.15)`), not
  hull geometry.
- **But it reads as a glowing gem, not a ship**, and it dominates the frame.
  Verified quantitatively: ship collision radius 20 m, visual scale 0.6x =
  12 m half-extent (24 m span); camera at `ship + (right 10, up 25, back 90)`
  = 94 m away (`main.rs update_camera`); Bevy default vertical FOV 45 deg;
  portrait aspect 0.778 -> horizontal FOV 35.8 deg. Predicted apparent width
  of a 24 m octahedron at 94 m: 14.5 deg = 0.40 of 1092 px = **~440 px**,
  matching the observed ~430 px almost exactly. The source comment ("frames
  it at ~7 visual radii instead of filling the frame") is true but optimistic:
  2 radii apparent diameter at 8 radii is still 40 % of the portrait frame
  width. In landscape (16:9, hFOV ~72 deg) it would be ~20 % of width -
  still prominent.

## 2. Celestial bodies (stars, planets, moons, belts)

**None visible in this frame**, and the source geometry explains why, so this
is framing rather than proven-missing rendering:

- All orbits are built in the **X-Y plane** (`system.rs keplerian_to_state`
  returns `(pos_x, pos_y cos i, pos_y sin i)` with |i| <= 5 deg), i.e. the
  ecliptic is X-Y with Z ~ 0.
- The ship attitude is `Quat::IDENTITY`, so the chase camera sits at
  `ship + (10, 25, -90)` and looks along **+Z** (`main.rs update_camera`) -
  straight out of the ecliptic, 90 deg off the planet/star plane. The
  vertical half-FOV is 22.5 deg, horizontal ~17.9 deg, so every body in the
  X-Y plane is far outside the frustum. A ~90 deg yaw is needed to see any of
  them.
- What *would* be in view if aimed there (to size the future shot):
  - **Veyra** (parking planet): ship at 2.5 x R = 6.0e5 m from a 2.4e5 m
    radius planet -> angular radius atan(2.4e5/6.0e5) = **21.8 deg**; its
    43.6 deg diameter would *nearly fill* the 45 deg vertical FOV. It would
    be a huge shaded sphere with a terminator - a good sphere test, but too
    close for a composed shot.
  - **Binary stars**: period 7200 s gives a_bin 2.36e8 m; at t=0 they are at
    periapsis (separation 2.0e8 m), Astraea ~4e7 m and Vesper ~1.6e8 m from
    the barycentre. From the ship (~3e8 m out) angular radii are ~1.15 deg
    and ~0.61 deg -> ~70 px and ~38 px emissive discs with bloom, clearly
    visible when faced.

So: **plausibly just off-screen** (indeed necessarily off-screen from this
spawn attitude). However, verification-1's request for "a frame with the
binary and the parking-orbit planet in view" is still **not satisfied**, and
the first frame of the demo still shows zero solar-system structure. Ship
spawn attitude/camera aim is therefore a top defect: the demo's opening shot
does not contain the demo.

## 3. Starfield: still not clean round dots

- The old "spindle primitives from a vanishing point" look is partly changed:
  there are now hundreds of visible stars with **magnitude variation**
  (small dim specks through larger bright ones) and three tints
  (blue-white, white, warm) - matching `generate_starfield_data` (8000 stars,
  3x3/5x5 px discs, `powf(3.0)` brightness distribution). Count in frame
  (~300-500) matches 8000 over 4*pi sr sampled by this ~35.8 x 45 deg frame.
- **But the radial streak fan is still there, and I can now pin the cause.**
  In the upper-left of the frame (convergence at ~ (355, 235)) dozens of thin
  needle-shaped streaks fan radially outward; the top third of the image
  reads as a starburst "speed tunnel", not a sky. Bevy's UV sphere
  (`Sphere::mesh().uv(128, 64)`) puts its texture poles on **+/-Z**
  (`bevy_mesh/src/primitives/dim3/sphere.rs`: `xy = r*cos(stack_angle);
  z = r*sin(stack_angle)`), and the spawn camera looks along **+Z**, so it
  looks *directly at the +Z pole of the starfield sphere*. Projecting the
  world +Z direction through the camera at `ship + (10, 25, -90)` aiming at
  the ship predicts the pole at screen ~ (352, 235) - the observed fan center
  (~355, 235). Near that pole the equirectangular longitude collapses, so
  square texture discs become radial slivers pointing at the pole. This is
  the same class of defect verification-1 flagged; the `STARFIELD_RADIUS`
  1e8 change and the disc drawing didn't remove it, and the module docstring
  already admits "poles are pinched by the equirectangular mapping".
- **Stars are also far too large and fuzzy everywhere else.** 1 texel of the
  2048x1024 equirect texture = 0.176 deg; at 45 deg over 1404 px (31.2 px/deg)
  that is 5.5 px/texel, so a 3x3-5x5 px disc renders as a **16-28 px blob**.
  Away from the pole the stars look like soft lozenges/snowflakes that are
  often tilted/elongated, not crisp round points; there is no crisp core +
  glare structure. (The worker's report said "1024x512"; the code default is
  2048x1024 - either way the discs are oversized for the FOV.)

## 4. HUD

- **Readable, crisp white monospace, top-left**, no overlap/clipping, no tofu
  box. The missing-glyph `□` from verification-1 is fixed (ASCII hyphen).
  Text wraps to 5 lines because the portrait window is narrow; it should be
  the designed 3 lines at 1280x720 landscape (compositor artifact, not
  counted).
- Contents observed:
  - `Stellar pocket system - bodies: 254  warp: 1x`
  - `speed rel. to Veyra: 9433 m/s (barycentric 181196 m/s,`
  - `0.0006 c)  sim t: 2 s`
  - `Click: capture mouse   W/S/A/D/R/F: thrust   Shift: boost`
  - `1-4: warp   P: pause`
- **Shows relative + barycentric speed**: yes, labelled unambiguously.
- **Physics check passes.** Relative speed 9433 m/s equals the circular
  parking-orbit speed around Veyra: sqrt(G * 8.0e23 / (2.5 * 2.4e5 m)) =
  sqrt(6.674e-11 * 8.0e23 / 6.0e5) = **9433 m/s** to four digits. Barycentric
  181196 m/s is Veyra's own orbital speed about the binary
  (sqrt(G*1.5e29/3e8) ~ 182.7 km/s, slightly less at phase 2.6) - the old
  ~280 km/s "orbital speed" confusion is resolved. `0.0006 c` is consistent
  (181196 / 2.998e8 = 6.04e-4). Bodies 254 matches spec counts.

## 5. Lighting / bloom / background

- **Bloom is active** (soft orange halo around the ship marker plus a broad
  warm glow filling the frame); the octahedron's lower-left facet is clipped
  to near-white, consistent with HDR emissive + ACES (`Bloom::NATURAL`,
  `Tonemapping::AcesFitted`, `Exposure::from_physical_camera` in
  `lighting.rs`).
- **Terminator / shaded surface: cannot be verified** - the only object in
  frame is the flat-shaded emissive marker. No planet sphere is in view.
  Bloom on star discs likewise cannot be verified from this frame.
- **Background is near-black but not neutral.** Measured clear patches:
  bottom corners RGB ~ (17.5, 4.9, 1.2) and (16.0, 4.8, 1.5); mid-field
  ~ (30, 12, 5); sigma 0.5-1.0 in clean corners. That is much darker than
  verification-1's (43, 38, 27), so the muddy brown "space" is improved, but
  it is **strongly red/warm-tinted** rather than the configured near-black
  blue clear colour `srgb(0.002, 0.004, 0.012)`. The warm cast scales with
  distance from the ship marker (glow spreading across the whole frame), i.e.
  the ship's bloom halo is lifting and tinting the whole sky.
- Nothing else lit/shadowed in frame; no planets/moons/asteroids/comets.

## 6. Defects observed (ordered by severity)

1. **Spawn framing shows none of the solar system.** Camera looks along +Z,
   perpendicular to the ecliptic (X-Y); Veyra (21.8 deg angular radius) and
   the binary stars (1.15 / 0.61 deg discs) are all ~90 deg off-axis. The
   opening shot - and the requested re-verification shot - contains zero
   bodies. Body rendering is *unverified*, not shown working.
2. **Starfield pole starburst persists.** The camera stares at the UV sphere's
   +Z pole (predicted screen (352, 235), observed fan ~(355, 235)); star discs
   pinch into radial needles there, reproducing the verification-1
   "streaks converging on a point" defect in the upper-left quadrant.
3. **Stars are 16-28 px soft blobs instead of small round dots.** 3x3/5x5
   texel discs on a 2048x1024 equirect texture are ~5.5 screen px per texel
   at this FOV. Magnitude variation and tint are present and read well, but
   the scale is snow/sprinkle, not stars.
4. **Ship marker dominates the frame and floods it with warm bloom.** 24 m
   octahedron at 94 m = 14.5 deg = ~40 % of the portrait width, ~12 % of the
   frame area; its halo lifts the background from near-black to dark brown
   (17, 5, 1) at the corners and (30, 12, 5) mid-field.
5. **Octahedron reads as a glowing gem, not a spacecraft.** Acceptable as an
   interim "you are here" marker for a vertical slice; not a ship silhouette.
   (Note: ship is visually huge *and* has no orientation cue - the camera's
   roll/up gives no heading reference in the frame; a forward marker or a
   narrower chase offset would help.)
6. Portrait aspect 1092x1404 despite `WindowResolution::new(1280, 720)` -
   compositor artifact per task note; **not counted**, but it narrows hFOV to
   35.8 deg and worsens the ship-marker dominance and HUD wrapping.
7. HUD top line slightly overlaps the starfield fan region behind it; still
   fully legible. Cosmetic only.

## 7. What could not be determined from this image

- Whether planets/moons/stars actually render with shaded terminators and
  emissive discs + bloom: none are in frame, and the framing math shows the
  spawn shot can never contain them. Needs a re-shoot with the camera aimed
  at the ecliptic (or the ship spawn attitude changed).
- Whether the background without the ship halo is black-blue as configured:
  the glow from the marker covers essentially the whole frame (measured
  corners are still red-dominant), so the underlying clear colour is masked.

## Top 3 remaining fixes

1. **Fix the opening composition so the system is actually in shot.**
   Orient the ship's spawn attitude (or add an initial camera orbit offset)
   so the view contains the binary and Veyra, and move the spawn/parking
   orbit outward (e.g. 6-10 R_Veyra = 1.4-2.4e6 m instead of 2.5 R) so Veyra
   reads as a shaded sphere with a terminator instead of a 44-deg wall.
   Shrink the ship visual further (e.g. 0.25x radius) and/or pull the chase
   camera back ~2-3x so the marker sits small in the lower part of the frame.
   Re-shoot and confirm: two emissive star discs with bloom, one shaded
   planet with terminator, moon(s) as discs, marker small and unambiguous.
2. **Starfield: eliminate the equirectangular pole and the oversized blobs.**
   Minimum: rotate the starfield sphere so its +/-Z poles are never near the
   default view (e.g. put poles on +/-Y), and increase texture resolution or
   reduce disc size so stars land at ~1-2 screen px cores (let bloom make the
   glow). Proper: replace the equirect texture with a cubemap or a shader /
   instanced-point star field so there is no pinch singularity and stars are
   crisp round points with magnitude-dependent brightness. Verify by a frame
   with no radial convergence artifact anywhere.
3. **Tame the ship-marker bloom / restore a black sky.** Reduce the marker's
   HDR emissive (4.0, 1.2, 0.15) and/or set a bloom threshold so its halo
   stays local; target background corners at the configured clear colour
   (~(2,4,12) +/- few) with no global warm cast. Keep star/planet bloom as
   the only glow in frame.

## Re-verification checklist for shot #3

- Landscape capture (or at least a shot not dominated by portrait FOV).
- Binary stars + Veyra visible: emissive discs, bloom halo, planet terminator.
- Starfield: no radial fan anywhere; round dots, varied magnitude, crisp
  cores; sky reads black not brown.
- Ship marker small (< ~10 % frame width), not flooding the scene.
- HUD 3 lines, no tofu, relative + barycentric speed (9433 m/s at Veyra).
