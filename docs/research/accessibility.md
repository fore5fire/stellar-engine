# Accessibility Requirements

**Status:** Research specification; no implementation is claimed by this document.  
**Scope:** The Stellar demo client and its native/browser user interfaces. Accessibility preferences are presentation-only client state: they must not change authoritative physics, snapshots, replay records, or simulation determinism.

## 1. Cross-cutting requirements

1. **Input parity:** Every action available through the normal interface must have a usable keyboard and gamepad path. Menus, dialogs, remapping, and accessibility settings must support focus navigation, visible focus, confirm, cancel, and focus restoration without a keyboard trap.
2. **Redundant cues:** Colour, sound, position, or motion must never be the only way to identify a status, warning, selection, or action. Use text, icons, shapes, patterns, or labels in addition to the primary cue.
3. **Persistent preferences:** Bindings, HUD scale, palette, and subtitle settings must survive restart. They must be validated on load and stored separately from authoritative simulation state.
4. **Presentation boundary:** UI changes apply at a frame boundary and never inject input, alter physics, or become part of replay/state hashes.

## 2. Input remapping

Use the action-based binding model and capture flow in `docs/research/remapping.md`; do not create a second hard-coded input path.

- Remap every action in the binding table where the device supports the required binding kind, including flight, warp, pause/HUD/orbit, menu navigation, confirm/cancel, and accessibility toggles. Provide keyboard and gamepad profiles with device-appropriate analog/digital handling.
- Capture must consume the selected input before gameplay producers, suppress gameplay intent for that frame, and never synthesise input. Cancel must leave the previous binding unchanged.
- The remap UI must show the action and current binding, explain conflicts, support cancel/reset, and never silently steal another action's binding. Unbound is allowed only where the binding specification permits it.
- Persist stable binding names and validate unknown, malformed, wrong-kind, and conflicting entries deterministically. Provide mouse sensitivity and optional look inversion; expose gamepad deadzone/inversion controls where available.
- All remap dialogs must be operable without a mouse and must restore focus to the invoking control on close.

### Required remapping tests

- `accessibility_remap_device_parity`: each supported action can be performed with keyboard and gamepad; capture does not leak gameplay intent.
- `accessibility_remap_conflicts_reset_and_cancel`: duplicates, wrong binding kinds, reserved inputs, reset, and cancel have deterministic, non-destructive behaviour.
- `accessibility_remap_persistence_and_replay`: preferences and snapshots round-trip safely; changing bindings does not change replay or authoritative state.
- Native and browser UI smoke tests: keyboard/gamepad navigation, visible focus, Escape cancel, confirm, and focus restoration.

## 3. HUD and interface scaling

Provide a persisted HUD/UI scale setting, defaulting to 100%, with a supported range of 75–200% in 25% steps. Subtitle text must also scale, with an optional caption-specific size override.

- Scale text, icons, panel padding, spacing, and focus indicators together. Reflow or reduce columns when necessary instead of clipping content.
- Anchor panels to screen edges and safe areas; do not scale the world camera, physics, input sensitivity, or authoritative values.
- At every scale, keep simultaneous warnings readable and prevent overlap between the ship HUD, suit HUD, dialogs, focus indicators, and subtitles. Preserve explicit warning labels and fixed rows.
- Test the minimum supported viewport as well as 1280x720 and 1920x1080. A setting must never make essential text or controls inaccessible.

### Required scaling tests

- `accessibility_hud_scale_layout`: 75%, 100%, 150%, and 200% pass at the supported resolutions without clipping, overlap, truncation, or lost warnings.
- `accessibility_hud_scale_persistence`: scale changes survive restart and apply consistently to HUD, dialogs, and captions.
- `accessibility_hud_scale_presentation_only`: identical authoritative states and replay results are produced at every scale.

## 4. Colour-blind-safe palettes

Provide at least Default, High Contrast, and Colorblind-safe palette presets. A colour-blind-safe preset must be evaluated for deuteranopia, protanopia, and tritanopia; separate presets are required if one palette cannot satisfy all three.

- Define semantic roles for nominal/low/critical, friendly/enemy, selection/focus, and valid/error. Every essential role must also have a non-colour cue, such as `LOW`, `CRITICAL`, an icon, shape, or pattern.
- Normal text must have at least 4.5:1 contrast against its actual composited background; large text and essential UI/focus boundaries must have at least 3:1. Transparent HUD backgrounds must be included in the measurement.
- Do not approve palette values solely by hue name. Verify them under colour-vision-deficiency simulations and in grayscale, and retain readable labels when colour is removed.

### Required palette tests

- `accessibility_palette_contrast`: automated contrast checks cover every text/background and essential UI role pair in every preset.
- `accessibility_palette_cvd_and_grayscale`: deuteranopia, protanopia, tritanopia, and grayscale checks preserve every essential distinction.
- `accessibility_status_non_color`: low/critical, selection, valid/error, and connection statuses remain identifiable without colour.

## 5. Subtitles and captions

When subtitles are enabled, caption all spoken dialogue, radio/comm traffic, and meaningful non-speech audio. Include speaker identification and concise sound descriptions (for example, `[warning alarm]`) for essential cues; decorative ambience need not be captioned.

- Captions must convey the same essential information as the audio, remain synchronized, and stay visible long enough to read comfortably. Queue overlapping captions without dropping critical warnings.
- Provide enable/disable, size, and background-opacity controls. Caption placement must avoid HUD panels and dialogs at all supported scales and must not obscure controls or warnings.
- Limit captions to readable line lengths and a maximum of two lines where content permits; reflow rather than truncate or clip text.
- Subtitles are presentation-only and must not change audio mixing, gameplay, or simulation state. With audio disabled or muted, all essential audio information must still be available visually.

### Required subtitle tests

- `accessibility_subtitles_content_and_timing`: speaker labels, sound descriptions, synchronization, reading duration, overlapping-caption queuing, and critical-warning delivery.
- `accessibility_subtitles_layout_and_scale`: captions remain complete and non-overlapping at minimum/maximum HUD scales and supported resolutions.
- `accessibility_subtitles_audio_off_parity`: muted/audio-off playback preserves every essential visual information path.
- `accessibility_subtitles_persistence`: subtitle preferences round-trip without entering snapshots or replay data.

## 6. Acceptance gate

The tests above are required acceptance criteria, not a claim that they currently exist. Pure/unit tests should cover binding, layout, palette, and caption logic; headless integration tests should cover persistence and determinism; native/browser smoke tests should cover real keyboard/gamepad interaction; and visual review should cover CVD/grayscale rendering and simultaneous HUD/caption content.

Sources: `docs/research/remapping.md`, `docs/research/suit-hud.md`, `docs/research/suit-hud-implementation.md`, `docs/research/audio.md`, and `docs/research/coop-ui.md`.
