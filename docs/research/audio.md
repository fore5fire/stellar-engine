# Research brief: Procedural audio (no asset dependency)

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of a future `AudioPlugin` (engine, presentation only)
and the demo-side sound content/triggers. Subordinate to ADR-0001 (crate
split: physics stays Bevy-free), ADR-0007 (snapshots serialize authoritative
state only — audio is never saved), `docs/research/lip-sync.md` (voice /
lip-sync, which depends on this brief), `docs/research/atmosphere.md`
(atmosphere profiles), and `docs/PLAN-v0.2.md` §2.1 (contact events).
Where this brief and those documents disagree, they win.

Inputs verified against the local `bevy-0.20.1` / `bevy_audio-0.20.1` /
`rodio-0.22.2` registry sources in `~/.cargo/registry`, the Bevy audio
examples under `bevy-0.20.1/examples/audio/`, the workspace `Cargo.toml`,
and `docs/feature-audit.md`. Current state: **no audio exists** — the
`audio` feature is not enabled, no `AudioPlugin`, no assets, no sinks
(`docs/feature-audit.md` §Audio). `requirements.md` has no sound checkbox;
"lip sync to voice" is unchecked and gated on this brief (`lip-sync.md` §7).

---

## 0. Recommendation in one paragraph

Enable Bevy's `audio` feature (`bevy_audio` + `vorbis` only) and ship
**synthesized, generated-at-runtime audio with zero audio assets**: one
small set of custom `Decodable` generator assets (stateful oscillator +
filtered-noise decoders, following `examples/audio/decodable.rs`) for
continuous sounds (engine hum, thrust, interior ambience), plus
pre-rendered PCM baked into `AudioSource` WAV bytes at startup for
one-shots (impacts, pings, UI). All sound is presentation-only and lives
in `stellar-engine` (synth primitives, mixer, spatial/Doppler policy)
with demo-side triggers (`ShipIntent`, `ContactEvent`, dialogue). The
defining rule is the **vacuum rule** (§5): in vacuum there is no airborne
propagation — exterior sounds are silent unless the listener is inside a
medium (atmosphere, suit, ship interior, or structure-conducted through
a docked/contacting hull). Interior sounds (own engine, life support,
suit) are always audible; comms/voice are radio, not airborne sound.
Bevy/rodio provides pan + `1/d²` attenuation only — no HRTF, no Doppler,
no filters, no buses — so Doppler, attenuation shaping, and mixing are
implemented on top via `AudioSinkPlayback::{set_speed, set_volume}`.

---

## 1. Bevy 0.20.1 audio API notes (verified, not from memory)

### 1.1 Enabling

- Workspace `Cargo.toml` sets `default-features = false` and lists
  `3d, ui, default_font, png, keyboard, mouse, x11, wayland, webgl2` —
  **no `audio`**. `bevy`'s `audio` feature = `bevy_audio` + `vorbis`
  only (`bevy-0.20.1/Cargo.toml`); `audio-all-formats` adds
  `aac, flac, mp3, mp4, vorbis, wav`. Enable `audio` first; add `wav`
  only if baked-WAV assets are used (recommended, §2.2 — `hound`
  backend, cheap); never `audio-all-formats` speculatively
  (`docs/feature-audit.md` §Audio, recommendation 4).
- `AudioPlugin` is **not** added by `DefaultPlugins` without the
  feature. Configure it explicitly:

  ```rust
  AudioPlugin { global_volume, default_spatial_scale, ..default() }
  ```

  (`bevy_audio/src/lib.rs`.) It opens the default output via
  `rodio`/`cpal` (`DeviceSinkBuilder::open_default_sink`); on failure it
  logs a warning and playback systems are gated by
  `audio_output_available` — **headless / no-device runs degrade to
  silence, never panic**. This is the pattern our code must preserve:
  never assume a sink was inserted.

### 1.2 Playback and sinks

- Play by spawning `AudioPlayer(handle)` + `PlaybackSettings`
  (`bevy_audio/src/audio.rs`). A sink (`AudioSink` or `SpatialAudioSink`)
  is inserted in `PostUpdate` after `TransformSystems::Propagate` once
  the asset is ready. `PlaybackMode`: `Once`, `Loop`, `Despawn`
  (despawn entity on finish), `Remove` (remove audio components on
  finish). `PlaybackSettings` fields: `mode, volume, speed, paused,
  muted, spatial, spatial_scale, start_position, duration`.
- **Changes to `PlaybackSettings` after playback starts do not apply.**
  Live control is only via the sink trait `AudioSinkPlayback`
  (`bevy_audio/src/sinks.rs`): `volume()/set_volume()`,
  `speed()/set_speed()`, `play()/pause()/toggle_playback()`,
  `position()`, `try_seek()`, `stop()`, `empty()`,
  `mute()/unmute()/toggle_mute()`. `SpatialAudioSink` additionally has
  `set_emitter_position(Transform)`, `set_listener_position(Transform,
  gap)`, `set_ears_position(Vec3, Vec3)`.
- `speed` is **pitch-coupled resampling**: `set_speed(2.0)` doubles
  pitch and halves duration (`rodio` `Player::speed` docs, echoed in
  `PlaybackSettings`). This is the Doppler mechanism (§4).
- `position()` returns the current playback position accounting for
  speed — the lip-sync clock (`lip-sync.md` §5.4). Voiced lines must
  keep `speed == 1.0`.
- Initial sink volume = `settings.volume * global_volume.volume`, set
  once at start. **`GlobalVolume` changes do not affect already-playing
  sinks** (`volume.rs`). A mixer that only touches `GlobalVolume` will
  not duck anything — it must iterate sinks (§6).

### 1.3 Volumes

`Volume` is `Linear(f32)` or `Decibels(f32)` with `to_linear()`,
`to_decibels()`, `SILENT`, `fade_towards(target, factor)` (linear-domain
interpolation), `increase_by_percentage()`, `decrease_by_percentage()`,
and `Mul`/`Div` (dB add/subtract). Policy: author everything in dB,
convert at the sink boundary (§6).

### 1.4 Spatial audio — what rodio actually does

- `SpatialListener { left_ear_offset, right_ear_offset }`
  (`#[require(Transform)]`, `SpatialListener::new(gap)`, default gap
  `4.0`). **Only one listener**: the first found is used, others warn
  (`audio_output.rs::EarPositions`). Ear positions are
  `GlobalTransform.transform_point(offset) * scale`.
- Emitters need a `GlobalTransform`; `update_emitter_positions` /
  `update_listener_positions` run only when `Changed<GlobalTransform>`
  / `Changed<PlaybackSettings>` / `Changed<SpatialListener>` fires.
  Positions are multiplied by the effective `SpatialScale`
  (`PlaybackSettings::spatial_scale` overriding
  `AudioPlugin::default_spatial_scale`, default `Vec3::ONE`).
- The underlying `rodio::Spatial` (`rodio-0.22.2/src/source/spatial.rs`)
  is mono→stereo with **per-ear gain = pan modifier × distance modifier**:
  pan modifier in `[0.5, 1.0]` from `(d_left − d_right) / ear_gap`;
  distance modifier = `min(1.0, 1/d²)` per ear. Consequences:
  1. **Attenuation is `1/d²`, not `1/d`, and saturates at 1.0 inside
     1 audio unit** — far too aggressive for a pocket system measured
     in hundreds of metres. `SpatialScale` is therefore mandatory, not
     cosmetic (§3.1).
  2. **No HRTF** (`PlaybackSettings::spatial` docs: "simple left-right
     stereo panning"), no low-pass by distance, no delay, no occlusion.
  3. **No Doppler** anywhere in `bevy_audio`/`rodio` — §4.

### 1.5 Custom generated sources

- `AudioSource { bytes: Arc<[u8]> }` is raw bytes decoded by
  `rodio::Decoder` — **file formats only** (feature-gated). There is no
  built-in "raw PCM" asset in 0.20.1.
- `Decodable` trait (`audio_source.rs`): a custom `Asset` with
  `type Decoder: rodio::Source`, registered via
  `app.add_audio_source::<T>()`. Built-in example: `Pitch` (sine wave
  via `rodio::source::SineWave::take_duration`). The
  `examples/audio/decodable.rs` example shows a stateful infinite sine
  decoder — the template for all continuous synth sounds here.
- `rodio` primitives available to custom decoders (verified in
  `rodio-0.22.2/src/source/`): `SineWave`, `Chirp` (frequency-swept
  sine), `WhiteUniform`/`WhiteTriangular`/`WhiteGaussian`, `Pink`,
  `Blue`, `Violet` noise, `from_iter`, `Buffered`, `EmptyCallback`.
  **No built-in one-pole/band-pass filter** — filters are ours (§2.3).

---

## 2. Synthesis approach (no asset dependency)

Two production routes, chosen per sound:

### 2.1 Infinite generators (continuous sounds)

A custom `Decodable` asset holding *parameters* (seed, base frequency,
filter cutoff, level envelope shape); its `Decoder` is a stateful
iterator generating samples on the audio thread. This is the only way
to have a sound that never loops audibly and whose character can be
shaped by parameters (throttle → cutoff via sink speed is a poor man's
version; see §2.4 for the honest limit).

| Sound | Generator recipe |
|---|---|
| Engine hum (own ship) | Sum of 2–3 detuned sine/triangle partials (fundamental 30–60 Hz, harmonics ×2, ×3 at −12/−20 dB) + low-passed `Brown`-ish noise bed at −24 dB. Slow LFO (±5%) on fundamental. |
| Engine hum (distant ship) | Same recipe, lower base (mass), higher noise bed; played spatially. |
| Thrust (own ship) | `WhiteUniform` → one-pole low-pass (cutoff 200–900 Hz, throttle-mapped) + `Pink` bed → high-pass at 60 Hz (remove DC rumble). Amplitude ∝ thrust. |
| Thrust (distant) | Thrust recipe, low-passed harder (300 Hz), Doppler-shifted (§4). |
| Ship interior ambience | Very low-level `Pink` through band-pass 200–800 Hz + intermittent 50 Hz mains hum (sine, −30 dB) + occasional filtered-noise "airlock" ticks only via one-shots. |
| Suit ambience | Breathing loop: amplitude-modulated `Pink` (0.2 Hz AM, gated) + hiss (`White` → high-pass 4 kHz, −28 dB) + life-support tone (120 Hz sine, −32 dB). |

Constraints on the audio thread: **no allocation per sample**; one-pole
filters and an LCG/xorshift PRNG seeded from the asset; keep cost
comparable to `SineDecoder` (a few flops/sample). Generators are
infinite (`total_duration() == None`, like `decodable.rs`); cleanup is
by despawning / `PlaybackMode::Despawn` / `stop()`.

### 2.2 Baked PCM one-shots

Render one-shots **once at startup** into `Vec<f32>` (mono, 44.1 kHz),
encode as WAV bytes in memory, and insert as `AudioSource` assets
(`Assets<AudioSource>::add`). This reuses the proven decode path, gives
known `total_duration()` (seekable, loopable if ever needed), and keeps
the audio thread free of synthesis cost. Render functions are pure and
headless-testable (§7). Required set:

- **Impact** (parameterized by relative speed/mass, §2.5): low-passed
  noise burst + sine thump, exponential decay.
- **Sonar/radar ping**: `Chirp`-equivalent sweep (sine with exponential
  frequency ramp, e.g. 1200→400 Hz, 0.25 s) + faint harmonic.
- **Radar echo**: same chirp, low-passed + attenuated by range (§2.6).
- **UI blip / dock chime / warning klaxon**: short oscillator blips.

Peak-normalize baked buffers to 0.8 and embed no headroom surprises:
the mixer (§6) assumes sources are authored at `Volume::Decibels(0.0)`
= "as rendered".

### 2.3 Filters (implement once, share)

One-pole low-pass: `y += a·(x − y)`, `a = 1 − exp(−2π·fc·dt)`;
one-pole high-pass as its complement. Biquad (RBJ cookbook) only if a
resonant band-pass is needed for thrust; start with cascaded one-poles
(low-pass ×2 ≈ 12 dB/oct). All in a small `synth` module with pure
functions taking `&mut` state — unit-testable without Bevy audio.

### 2.4 The live-modulation limit (state it, design around it)

A `Decodable::decoder()` is called once per playback; its parameters
are frozen into the asset. There is **no sample tap and no live
filter/volume envelope API** (`lip-sync.md` §5.3). Live control is
exactly: `set_volume`, `set_speed` (pitch), `pause/play/stop/mute`.
Therefore:

- **Throttle** is expressed as `set_volume` (amplitude) + a small
  `set_speed` range (0.85–1.15) for pitch rise — not as a live cutoff
  sweep. If a cutoff sweep proves necessary, render **3–4 thrust
  variants** (idle/low/med/high) as looping baked buffers and
  crossfade by swapping sink volume between two emitters; never
  rebuild assets per frame.
- **Doppler** is `set_speed` only (§4).
- Never design a feature that needs per-sample access at runtime.

### 2.5 Contact impacts

Consume the physics `ContactEvent` from the contact layer
(`docs/PLAN-v0.2.md` §2.1: emitted once per contact with normal and
relative speed). Demo-side mapping:

- Intensity `I = clamp(v_rel / 50 m/s, 0.05, 1.0)` (tune; warp-speed
  impacts saturate — they are catastrophic anyway).
- Pick from 3 pre-rendered impact variants by `I` tercile; volume =
  `Decibels(20·log10(I))` clamped to `[−36, 0]` dB; playback rate
  `0.8 + 0.4·I` (heavier = lower thump).
- Spatial when the other body is external (§5: conducted if the
  listener's own hull was struck — gain by coupling, not distance).
- Cap: max 4 concurrent impact emitters; drop lowest-`I` excess.
  Impacts are `PlaybackMode::Despawn` one-shots.

### 2.6 Sonar / radar pings

- **Radar** (EM, vacuum-valid): ping is a UI/audio cue, not a physical
  echo model. Emit ping on scan request; schedule an echo per contact
  within scan range with delay `2·d/c_light` *presentation-scaled*
  (factor configurable, default ×1000 so echoes are perceivable —
  documented as a game abstraction, not physics). Echo amplitude
  `∝ 1/d²` (already in the render, clamped −48 dB floor), low-pass
  character increases with range. No Doppler on radar (EM Doppler is
  negligible at demo speeds; if ever shown, it belongs on the HUD).
- **Sonar** (acoustic, water only): not reachable in v0.2/v0.3
  (no water surfaces). Design the ping/echo API with a `Medium`
  parameter now; wire sonar only when a water body exists. In vacuum,
  sonar pings are **inaudible** — the vacuum rule applies.

---

## 3. Spatial audio model

### 3.1 Scale: compress the pocket system into audio units

Rodio's `1/d²` modifier (capped at 1.0 within 1 unit) makes `Vec3::ONE`
unusable: at 100 m everything is already inaudible. Choose a global
`default_spatial_scale` so the *audible* range maps to roughly
`1–30 audio units` (e.g. scale `1e-3` → 1 km = 1 unit, 30 km = 30 units).
Per-source `spatial_scale` overrides exist for close-range interior
sounds (use a larger scale so hull beeps pan correctly). The scale is a
**presentation** parameter; it must never be derived from physics units
in code that touches `stellar-physics` — it is a demo/audio constant.

Additionally apply a **presentation falloff in dB** via
`set_volume()` each frame (f64 distance from physics state, §3.3),
because `1/d²` saturates at 1 unit and then falls too fast. The two
attenuations multiply; tune the dB curve knowing rodio already applied
its own. Document both numbers in the tuning table; do not "fix" one
without re-measuring the other.

### 3.2 Listener and emitters

- One `SpatialListener` on the **camera/chase-ship entity**, ear gap
  `1.7` (metres, in `GlobalTransform` units — `new(1.7)`, *not* the
  default `4.0`). Bevy updates ears from `GlobalTransform` automatically;
  do not call `set_listener_position` manually.
- Emitters are ordinary entities with `GlobalTransform` (ship, station,
  other ships). Audio positions are `FrameOrigin`-local f32, exactly
  like rendering — never barycentric f64. `update_emitter_positions`
  only fires on `Changed<GlobalTransform>`, which the render sync
  already produces.
- Non-spatial (`AudioSink`) for: own engine/thrust/interior, suit,
  UI, voice/dialogue, music. Spatial (`SpatialAudioSink`) for: other
  ships' engines/thrust, impacts on external bodies, radar echoes
  (positioned at the contact).

### 3.3 Velocity-dependent parameters from physics, not transforms

Doppler (§4) and the dB falloff (§3.1) need relative velocity. Derive
them from `PhysicsWorld` f64 state (body velocity minus listener-body
velocity, projected on the line of sight) — **not** by differencing
f32 `Transform`s, which is both imprecise at system scale and wrong
under origin rebasing. Audio reads physics; physics never reads audio
(ADR-0001/§5 of PLAN-v0.2).

---

## 4. Doppler shifts for moving bodies

Bevy/rodio has no Doppler. Implement it as a pitch shift:

```
v_radial = dot(v_source − v_listener, r̂)      // f64, from physics
f_factor = c / (c − v_radial)                 // >1 approaching, <1 receding
sink.set_speed(clamp(f_factor, 0.5, 2.0))
```

- `c` is the speed of sound **in the propagation medium**: 343 m/s in
  air/interior, ~5000 m/s structure-conducted through hull metal,
  atmosphere profiles per `atmosphere.md`. In vacuum there is no `c`
  — no Doppler, because there is no sound (§5).
- Update once per frame for each active spatial emitter; skip when
  `|v_radial| < 0.5 m/s` (below one semitone-ish threshold, avoid
  jitter). Clamp the ratio to `[0.5, 2.0]`; at warp/relativistic
  relative speeds the sound is inaudible anyway (falloff §3.1), so
  clamping is inaudible, not wrong.
- `set_speed` also changes playback duration — irrelevant for loops,
  and for one-shots the pitch shift *is* the effect. Forced exception:
  **voice** always `speed == 1.0` (`lip-sync.md` §5.4).
- Delay: rodio has no propagation delay. Do not fake it with `Delay`
  sources for spatial audio; the 10 ms position-refresh cadence in
  `SpatialPlayer` already smooths motion. Radar echo delay is handled
  at scheduling level (§2.6).

---

## 5. Vacuum silence + interior ambience (the vacuum rule)

**Rule:** sound propagates only through a medium. In vacuum, the
exterior bus gain is exactly 0. The only audible sources are those
inside the listener's pressurised volume or coupled through its
structure, plus radio (voice/comms), which is not airborne sound.

### 5.1 Listener environment state

An `AudioEnvironment` resource, recomputed per frame from demo state:

| State | Exterior gain | Interior sources | Notes |
|---|---|---|---|
| `Vacuum` (EVA, outside, no atmosphere) | 0 (silent) | Suit loop only | Default in the pocket system |
| `Atmosphere` (inside atmosphere profile) | f(density) | Ship interior if inside a hull | Needs `atmosphere.md` profile; until then gate by `altitude < atmosphere_radius_factor · R_body` from content |
| `ShipInterior` (in ship/station) | 0 for airborne; **conducted** for impacts/docking on own hull | Full interior set | Docked to station counts as station interior |
| `Suit` (EVA) | 0 | Suit loop + radio | Suit mutes all exterior even in atmosphere unless an "external mic" toggle is added (deferred) |

Transitions crossfade over 200 ms (mixer, §6) — never hard-cut, or
entering atmosphere will pop.

### 5.2 What survives in vacuum

- **Own ship**: engine hum + thrust (interior-mounted, non-spatial),
  interior ambience. Volume tied to `ShipIntent` thrust, not to
  distance.
- **Suit**: breathing/hiss/life-support loop; radio voice at
  `speed == 1.0`, slightly EQ'd (band-passed render) to read as comms.
- **Structure-conducted**: impacts and docking transmitted through
  the hull (low-pass, gain by coupling), station machinery when
  docked (its hum enters as interior sound).
- **Other ships' engines in vacuum: silent.** This is the point of
  the rule — do not "help" the player hear distant ships. Visuals
  and radar carry that information. (If a future design wants
  "radio static", it must be a radio source, not a spatial emitter.)

### 5.3 Atmosphere entry

When `Atmosphere` state engages, exterior sources fade in with a
density factor `ρ/ρ_surface` (clamped 0–1) and Doppler uses `c = 343`
m/s (§4). The `atmosphere.md` visual shell is a presentation
approximation; the audio gate uses the same profile data so the two
agree. Until atmosphere profiles land, the gate is a simple
altitude threshold and the rule still holds (vacuum = silent).

---

## 6. Volume / mixing policy

Bevy has no buses. Emulate with a mixer system that, each frame,
recomputes every active sink's volume as:

```
sink_volume_dB = source_base_dB + bus_gain_dB + falloff_dB + duck_dB
```

applied via `set_volume(Volume::Decibels(...))`. `GlobalVolume` is
reserved for the user's master only (set at `AudioPlugin` build and on
user input; the mixer re-applies per-sink volumes on top, since
`GlobalVolume` does not affect playing sinks, §1.2).

| Bus | Contents | Default | Ceiling (never exceed) |
|---|---|---|---|
| Master | user volume | 0 dB | −3 dBFS output headroom assumed; never author above 0 dB |
| Interior | own engine, thrust, interior ambience, suit | −6 dB | −3 dB |
| Spatial/Exterior | other ships, impacts, echoes | −9 dB | −3 dB |
| SFX | UI, one-shots | −9 dB | 0 dB |
| Voice | dialogue, comms | −3 dB | 0 dB |
| Music | — (none yet) | −18 dB | −12 dB |

Rules:

1. **Ducking**: active voice → Interior −6 dB, SFX −6 dB, Music −12 dB,
   ramp 50 ms. Thrust > 70% → ambience −3 dB. No ducking of Voice by
   anything.
2. **Concurrency caps**: ≤ 8 one-shot SFX, ≤ 4 spatial emitters,
   ≤ 2 impact emitters (§2.5). Spawn drops lowest-priority excess.
3. **Fades**: bus changes ramp over 50 ms; environment transitions
   200 ms; one-shot in/out baked into renders (5 ms attack, decay by
   design). Use `Volume::fade_towards` for sink-level fades, in the
   linear domain as implemented.
4. **Mute**: `M` toggles master (store intended volume, restore on
   unmute — same managed-volume pattern as `AudioSinkPlayback`).
   Headless/no-device: all of this is a no-op because no sinks exist.
5. **Authoring**: all renders peak-normalized to 0.8 (§2.2); all
   policy numbers in dB. Linear values appear only at the
   `to_linear()` boundary.

---

## 7. Voice / lip-sync hooks (for later)

This brief provides the substrate `lip-sync.md` §7 stage 2 requires;
the lip-sync system itself is out of scope here. Hooks:

- `DialogueLine { audio, viseme_track, speaker }` (`quests.md` §4.2)
  → spawn `AudioPlayer` (non-spatial for portraits, spatial at the
  speaker's position for in-world speakers), `speed == 1.0` always,
  Voice bus, ducking on.
- Lip sync samples the sidecar at `sink.position()` — never
  `Time::elapsed()` (`lip-sync.md` §5.4). If no sink exists (audio
  feature off / no device), dialogue still advances on text intent.
- Voice in vacuum is **radio**: band-passed render, no Doppler, no
  spatial attenuation beyond a fixed comms distance cap. Voice inside
  a room/ship may be spatial — decide at dialogue implementation;
  default non-spatial.
- No runtime audio analysis is possible (no sample tap, §1.5), so
  lip sync remains baked-sidecar only (`lip-sync.md` §0). This brief
  does not change that conclusion.
- Lip-sync state is presentation: never in `SnapshotSection`s
  (ADR-0007); mouth resets to `sil` on load.

## 8. Plugin shape and sequencing

```
stellar-engine/src/audio.rs   (new)
  AudioPlugin (engine): registers Decodable synth assets,
    AudioSettings / AudioEnvironment resources, mixer system,
    Doppler/falloff system, synth module (filters, PRNG, render fns)
stellar-demo
  AudioContentPlugin: builds synth assets at startup, triggers from
    ShipIntent (thrust/hum), ContactEvent (impacts), scan (pings),
    DialogueLine (voice). Demo owns recipes; engine owns mechanisms.
stellar-physics: untouched (no Bevy/audio dependency, ADR-0001).
```

Sequencing (audio is not in PLAN-v0.2; earliest v0.3, per
`lip-sync.md` §7 "audio first"):

1. Feature + `AudioPlugin` + vacuum rule + own-ship hum/thrust +
   interior ambience. Acceptance: headless render tests (§9), manual
   fly test — thrust audible, distant ships silent.
2. Impacts from `ContactEvent` + spatial emitters + Doppler/falloff.
3. Pings/echoes, atmosphere gate (needs `atmosphere.md` profile).
4. Voice playback on `DialogueLine`; then `LipSyncPlugin` per
   `lip-sync.md` §7 stages 3–4.

Open questions: wasm/cpal audio unverified (`docs/feature-audit.md`);
music policy (none yet); external-mic suit toggle (deferred).

## 9. Acceptance tests (headless where possible)

- **Synth purity**: render functions are pure — same seed → identical
  bytes; buffer length = `duration · sample_rate`; silence input →
  silence output for filters; impact buffer peak ≤ 0.8; ping chirp
  frequency at t=0 and t=end matches spec within one sample-bin.
- **Doppler/falloff math**: `doppler_factor(0) == 1`; approaching at
  `c/2` → 2.0; receding at `c/2` → 0.667; clamp bounds hold;
  falloff monotonic decreasing, 0 dB at reference distance.
- **Environment transitions**: vacuum → atmosphere fades exterior gain
  0 → target over 200 ms (no jump > 1 dB/frame); suit state mutes
  exterior even inside atmosphere.
- **No-device safety**: `MinimalPlugins` + `AudioPlugin` runs a frame
  with no audio device without panic; spawning `AudioPlayer` with no
  sink inserted is harmless.
- **Determinism**: audio state never appears in snapshots; save/load
  leaves audio untouched.

## 10. Sources

Project (read for this brief):

- `requirements.md` — "lip sync to voice" (unchecked); no sound checkbox.
- `docs/PLAN-v0.2.md` §2.1 — `ContactEvent` (normal, relative speed,
  emitted once); §5.1 — physics crate stays Bevy-free.
- `docs/research/lip-sync.md` — §5 (Bevy 0.20 audio facts, no sample
  tap, `position()` clock), §7 (audio-first sequencing).
- `docs/research/atmosphere.md` — atmosphere profiles for the §5.3 gate.
- `docs/research/quests.md` §4.2, §10 — `DialogueLine` audio/viseme hooks.
- `docs/feature-audit.md` §Audio — audio absent; enable `audio`
  (`vorbis` only) first; wasm check outstanding.
- Workspace `Cargo.toml` — `default-features = false`, no `audio`.
- Bevy 0.20.1, `Cargo.toml` — `audio = [bevy_audio, vorbis]`;
  `audio-all-formats` contents.
- Bevy 0.20.1, `examples/audio/`: `audio.rs`, `audio_control.rs`,
  `decodable.rs` (custom `Decodable` sine), `pitch.rs`,
  `play_sound_effect.rs`, `soundtrack.rs`, `spatial_audio_2d.rs`,
  `spatial_audio_3d.rs` (SpatialListener gap, `with_spatial(true)`,
  `SpatialScale`).
- `bevy_audio-0.20.1/src/lib.rs` — `AudioPlugin { global_volume,
  default_spatial_scale }`, `add_audio_source`.
- `bevy_audio-0.20.1/src/audio.rs` — `PlaybackSettings`, `PlaybackMode`,
  `SpatialListener`, `SpatialScale`, `AudioPlayer`; "no HRTF" note;
  `PlaybackSettings` changes don't affect playing audio.
- `bevy_audio-0.20.1/src/audio_source.rs` — `AudioSource { bytes }`,
  `rodio::Decoder`, `Decodable` trait.
- `bevy_audio-0.20.1/src/audio_output.rs` — cpal `DeviceSinkBuilder`,
  `audio_output_available` run condition, `PostUpdate` sink insertion,
  ear/emitter position updates (changed-only, scaled).
- `bevy_audio-0.20.1/src/sinks.rs` — `AudioSinkPlayback` trait;
  `speed` pitch coupling; `position()`; `SpatialAudioSink` position
  setters.
- `bevy_audio-0.20.1/src/volume.rs` — `Volume` Linear/Decibels,
  `fade_towards`; `GlobalVolume` does not affect playing sinks.
- `bevy_audio-0.20.1/src/pitch.rs` — built-in sine `Decodable`.
- `rodio-0.22.2/src/source/spatial.rs` — per-ear gain: pan modifier ×
  `min(1, 1/d²)`; no Doppler/delay.
- `rodio-0.22.2/src/source/{noise,sine,chirp,from_iter,buffered}.rs` —
  generator primitives cited in §2.
- ADR-0001 (crate split), ADR-0007 (snapshot schema — presentation
  excluded).

External:

- Doppler effect (classical, `f′ = f·c/(c ∓ v)`): Wikipedia,
  "Doppler effect". <https://en.wikipedia.org/wiki/Doppler_effect>
- RBJ Audio EQ Cookbook (biquad coefficients, §2.3): R. Bristow-Jones,
  <https://www.w3.org/audio/wiki/RBJ_Eq_Cookbook>
- Bevy audio documentation: <https://docs.rs/bevy/latest/bevy/audio/index.html>
- rodio documentation: <https://docs.rs/rodio/latest/rodio/>
