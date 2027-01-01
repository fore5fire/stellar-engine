# Visual Verification #5 - docs/screenshot-5.png

Reviewer: verification advisor (vision). Scope: replacement of the ship's
procedural octahedron marker by the real `common_resolve.glb` model, attached
as a child of the ship `BodyVisual` at child scale 0.0245 under the
`radius * 0.25` parent scale (~30 m ship, forward +Z).
Compared against the previous verified-good frame `docs/screenshot-4.png`
(same resolution 1092 x 1404, --screenshot capture path).
Reference read: `docs/verification-4.md`, `docs/assets.md`,
`crates/stellar-demo/src/main.rs` (`SHIP_MODEL_CHILD_SCALE`,
`attach_ship_model`, `hide_ship_helper_nodes`, `is_helper_node`,
`update_camera`, `sync_ship_orientation`, camera bundle `Msaa::Off`),
`crates/stellar-engine/src/render/lighting.rs` (dominant-star
`DirectionalLight` + `GlobalAmbientLight` 250 cd/m2 cool blue), and the GLB
itself (310 nodes / 152 meshes / 22 materials, no texture on hull materials).

Verdict: **SHIPPABLE WITH A LIGHTING ADJUSTMENT (conditional GO).** The
octahedron is gone and a real, correctly scaled, correctly oriented,
centred ship model is rendered in its place; nothing else in the frame
changed (pixel-identical planet, sky, starfield, HUD). The one material
issue is **legibility**: at this spawn attitude the hull is almost entirely
unlit, so the ship reads as a black silhouette with a few grey/white
specular patches. Structure is clearly ship-like in a brightened crop, but
at normal viewing it is closer to a dark lump than an immediately readable
starship. Recommend a cheap ship-local fill/rim light (or a small ambient
bump on the hull) before calling the presentation done; this is a polish
item, not a correctness bug.

## 1. Recognisable starship instead of the octahedron? (check 1)

**Model present: yes. Octahedron removed: yes. Reads as a ship: partially.**

- No orange diamond, no residual octahedron faces and no leftover warm glow
  anywhere in the frame; the diff against screenshot-4 is confined to the
  ship region (see §3).
- Diff bbox of the changed region: x 435-683, y 608-802 = **249 x 195 px**
  (~22.8% of frame width, 13.9% of height; silhouette itself ~212 x 150 px,
  ~1.6% of frame area). In the same units the old octahedron core was
  179 x 174 px, so the footprint is comparable, slightly wider and shorter.
- Structure visible on inspection (gamma/brightness-boosted crop rendered for
  this review only; the saved PNG is untouched):
  - a ribbed cylindrical core/spine with a **circular end-cap ring** facing
    the camera at the lower-right (stern / engine-nacelle end), with
    repeating segment bands and bronze/amber tick pixels;
  - a smooth **curved hull fairing/blade** running diagonally upper-right
    with a proper shading gradient and a self-shadow edge, plus a rising fin
    tip at its upper end;
  - a row of 4-5 evenly spaced **flat greeble bars** (handrail/access-plate
    scale, ~1.6 m long, ~0.4 m pitch at 30 m ship size) attached to the left
    of the spine;
  - dark-blue `Armor shade`/`Deep blue` panels in the hull interior.
- **Asymmetry present** (spine offset from centreline, single swept fairing,
  dorsal bars only on one side) - it does not read as a symmetrical blob.
- **But it is dark.** Inside the silhouette bbox: median pixel luminance is
  **0** and only **9.0%** of bbox pixels exceed sumRGB 24 (~8/255 average),
  **5.5%** exceed 96, **3.6%** exceed 150, and just **1.1%** exceed 300
  (highlight-level). For comparison the old octahedron bbox had mean
  luminance 156 with 28.6% of pixels above 300. Mean RGB of the model's
  non-black pixels is (7.5, 8.4, 10.4) - essentially a black cut-out with
  thin rim highlights and two specular patches. At 100% zoom the ship is
  discriminated from the background mainly by its grey fairing arc and the
  bright stern ring.
- Cause is physical, not a load failure: the dominant star is near
  edge-on to the ecliptic (Veyra's terminator sits on the left/lower-left
  limb, the lit crescent faces camera-left/below), the camera is 90 m
  behind and 25 m above the ship, and the hull's flat armour faces are
  therefore lit at grazing angles. Hull materials are grey albedo
  0.33-0.60 with metallic 0.30-0.35 and roughness ~0.45, no emissive, and
  the GLB carries no base-colour textures.
- Emissive model features are **not** readable at this size: 0 strong red
  pixels (port light), 0 strong green (starboard light), ~0 orange
  (engine light, material `Engine light` emissive (1.0, 0.30, 0.05)); the
  bright pixels are white / warm-white (peak ~(246, 242, 233), consistent
  with the emissive-white `Stern light` ring) and a few blue-white
  (`Field light`-class) dots. The ship reads as unpowered/dark.

## 2. Scale, orientation, offset, clipping (check 2)

**Scale: sane.** Pixel scale at the chase camera is ~18.2 px/m
(focal 1695 px at FOV 45° vertical, ~93 m range), so the model's claimed
12.7 m width maps to ~231 px - measured silhouette width ~212 px, bbox
249 px including the rim highlights. The projected vertical extent at
15.5° camera elevation (2.6 m height + 30 m length * sin 15.5°) predicts
~197 px; measured bbox height 195 px. That is a quantitative match to
30 x 12.7 x 2.7 m and to the documented `SHIP_MODEL_CHILD_SCALE` 0.0245
under the 5 m parent. 30 m against a ~310 px-radius planet and a 1404 px
frame is coherent: sizes the ship as a small vessel in a pocket system,
not planet-sized and not pixel-sized.

**Orientation: correct bow/stern direction, upright, no roll.** The camera
sits 90 m behind along -forward with a +25 m up / +10 m right offset, so
the near end of the ship projects lower-right and the far end upper-left
toward Veyra. The render shows the circular end-cap ring at the near
(lower-right) end and the hull receding away up-left, i.e. the stern with
its engine/nozzle end faces the camera and the **bow points up-left toward
the parking planet**, matching the opening-view intent and the model's
+Z-forward convention; no extra rotation appears to have been applied
wrongly (an inverted figure would have shown the nozzle at the far end).
The silhouette's aspect (212 wide x ~150 tall) is consistent with the
22-native-unit-high hull lying upright under a 15.5° depression; a 90° roll
would have roughly doubled the vertical extent. Port/starboard nav lights
are not visible, so lateral (left/right) handedness cannot be confirmed
from the image - only that the model is not visibly rolled or flipped.

**Centring / offset: clean.** Silhouette bbox centre is (559, 705) against
frame centre (546, 702): +13 px right, +3 px down (1.2% / 0.2% of the
frame). That is inside the hull's own asymmetry (the spine is offset and
the fairing adds mass to one side) and the native AABB centre offset
(~3.4 native units up, i.e. 0.4 m). No floating offset, no sinking into
the origin, no separation from the look-at point.

**Clipping: none.** The entire silhouette lies well inside the frame
(margins 435 px left, 409 px right, 608 px top, 602 px bottom). It does not
touch the planet disc (planet's lowest lit pixel ~y 540, ship top y 608),
does not overlap the HUD text block, and `near`/`far` are irrelevant at
93 m.

**Helper geometry:** no `Collision_*` / `Trigger_*` / `*_Light_Unsafe`
meshes are obviously rendered: no large `Armor pearl` boxes sticking out
past the hull outline, and no oversized collision slabs (the 101.6-wide
`Collision_Mid`/`Collision_Shoulder_*` volumes sit inside the hull envelope,
so a wholly un-hidden set would not be distinguishable by silhouette alone,
but the visible detail is all hull-class geometry: fairing, ribbed nacelle,
handrails, panels). No box-artefact or duplicate-shell outline appears in
the darkened region.

## 3. Rest of the frame unchanged? (check 3)

Quantitative diff of screenshot-5 vs screenshot-4 (RGB, sum of abs
channels):

- HUD region (rows 0-179): **0 pixels differ by >10**, max diff 3 (text is
  identical; both wrapped 5-line portrait HUDs, same numbers: 254 bodies,
  warp 1x, Veyra I-relative 4557 m/s, barycentric 181255 m/s, 0.0006 c,
  sim t 2 s, same control hints including `O: orbit lines on/off`).
- Planet region (rows 150-559, x 0-559): **0 pixels differ by >20** - the
  green mid-tone shading gradient, the smooth terminator from camera-left
  bright to black on the right, and the disc's top-edge crop behind the HUD
  are bit-identical to the verified-good frame.
- Rows >= 850 (lower starfield): **0 pixels differ by >10**.
- All 26,491 changed pixels (diff >15) lie inside x 435-683, y 608-802 -
  exactly the ship's region. Sky remains pure black, starfield dots
  unchanged, no new bloom or wash, no HUD or planet regression.

## 4. New defects / concerns (check 4)

1. **Ship is nearly black at spawn (main issue).** 91% of the silhouette
   bbox is below ~8/255; only ~3.6% of pixels carry highlight-level
   brightness. The model is technically loaded, placed and lit correctly,
   but the opening composition gives grazing/back light on flat armour, so
   the player's ship has far less presence than the old self-lit orange
   marker and recognition depends on the grey fairing arc and stern ring.
   Fix options (cheap, non-invasive): a dim camera-side fill `DirectionalLight`
   or a ship-local light that only affects the ship visual; or a small
   emissive/ambient lift on the hull materials in the demo; or nudge the
   spawn attitude/light geometry slightly. Do not raise global ambient to
   fix this - it would lift the sky and de-contrast Veyra.
2. **Emissive model features unreadable at 30 m / 93 m:** engine glow
   (orange), port (red) and starboard (green) running lights contribute 0-3
   strongly coloured pixels. The ship reads as powered-down, and nav-light
   handedness cannot be used to verify left/right orientation. If the
   engine/nav lights are meant to be visible in the opening frame, their
   emissive intensity or size needs a look (same EV15 exposure issue noted
   for the old marker in verification-4 §3), otherwise document that the
   ship is throttled-down at spawn.
3. **Aliasing sparkle on thin geometry (minor).** MSAA is `Msaa::Off` in
   the demo camera and the model brings thin rails/edges: the hull outline
   and the handrail/edge highlights render as 1 px dots and dashed trails
   (e.g. the dotted arc across the upper-right of the silhouette, the
   blue single-pixel speckle on the ribbed spine). Visible on zoom; reads
   as sparkle noise at normal size. Either re-enable MSAA for beauty shots
   or accept as capture-only.
4. **No dark detail roll-off.** Because the hull interior is at literal 0,
   the model's panel detail is lost to black: on a bright monitor/with
   gamma boost it looks like a detailed ship, at default it is a silhouette.
   A rim/fill fix in item 1 recovers this without touching geometry.
5. **Inherited, not new:** Veyra still clipped at the top edge and behind
   the HUD lines; planet tint green vs the spec example's brown;
   predicted-orbit lines default ON but draw nothing at spawn; brightest
   stars still resolve as soft texel blocks (all unchanged from
   verification-4 §5).

## 5. Summary of measurements

| Item | Value |
| --- | --- |
| Octahedron removed | yes; no diamond, no residual warm glow |
| Ship silhouette bbox | x 435-683, y 608-802 (249 x 195 px incl. rim) |
| Silhouette size | ~212 x 150 px = 1.6% of frame area |
| Bbox centre vs frame centre | (559, 705) vs (546, 702): +13 / +3 px |
| Camera scale | ~18.2 px/m at ~93 m, FOV 45° vertical |
| Expected 30 m ship footprint | ~231 px wide, ~197 px tall (measured 212 / 195) |
| Clipping | none; 27-40% of frame margin on all sides |
| Brightness inside bbox | median lum 0; 9.0% > sumRGB 24; 3.6% > 150; 1.1% > 300 |
| Old octahedron bbox | 179 x 174 px core, mean lum 156, 28.6% > 300 |
| Emissive colours seen | white/warm-white and blue-white only; 0 red, 0 green, ~0 orange |
| Frame diff vs screenshot-4 | only x 435-683, y 608-802; HUD/planet/starfield pixel-identical |

## 6. What could not be determined from this image

- Whether the model's lateral handedness (port/starboard) is correct - nav
  lights are not visible, so only upright + bow-away orientation is proven.
- Night-side / twisted-attitude appearance of the ship (only the single
  spawn attitude is captured).
- Whether `Collision_*` helpers are hidden in general: their volumes lie
  inside the hull envelope, so this frame cannot prove the filter ran (the
  visible detail is consistent with them being hidden, and the code path
  exists; a debug capture with the helper meshes brightened would settle
  it).
- Landscape 1280 x 720 framing of the 30 m ship (capture is portrait
  1092 x 1404; ship will occupy ~7.7% of width at 720p).
