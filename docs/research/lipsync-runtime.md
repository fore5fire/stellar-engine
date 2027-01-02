# Lip-sync runtime specification

Status: runtime contract, pre-implementation. This document specifies the
presentation layer described by `docs/research/lip-sync.md`; it does not
change dialogue, quest, audio, or animation code. The implementation remains
presentation-only and is gated on voice assets, an audio backend, and a rig
or portrait target.

## 1. Data flow and ownership

```text
line node: audio / viseme_track (opaque string keys)
    -> DialogueLine { session_id, node_id, speaker, audio_id, viseme_track_id, ... }
    -> content registry: audio key -> AudioSource handle
                      track key -> VisemeTrack asset
    -> voice emitter + LipSyncState on the speaker/head
    -> sample the track at the audio sink position
    -> MorphWeights, a registered jaw joint, or a portrait mouth state
```

`LipSyncPlugin` owns only transient presentation state. It never writes quest
state, never saves lip-sync state, and never delays dialogue advancement.
`auto_advance_ms` and player intent remain authoritative; audio completion is
not an advancement condition. With the plugin absent, the line behaves exactly
as a text-only line.

The audio emitter carries a line binding (at least `session_id`, `node_id`,
`audio_id`, `viseme_track_id`, and speaker/head identity) so playback and lip
sync cannot accidentally attach to different lines. A new line stops the
previous emitter before binding the new one.

## 2. Dialogue node audio references

A `line` node keeps the existing optional fields:

```jsonc
{
  "kind": "line",
  "speaker": "npc.mara",
  "text": "dialogue.mara.greeting",
  "audio": "voice.mara.greeting",
  "viseme_track": "voice.mara.greeting",
  "auto_advance_ms": 4000,
  "next": "offer"
}
```

The keys are resolved by the content/presentation registry, never treated as
filesystem paths by quest code. Node-level `audio` overrides the speaker NPC's
default `voice`; when the node omits `audio`, that default may be used. The
explicit `viseme_track` key wins when present. If it is absent, the registry
may find a sidecar whose `audio` key matches the effective audio key; otherwise
the line is audio-only.

The two references are independent:

- audio without a track plays normally but leaves the mouth at rest;
- a track without an effective audio reference does not start playback and the
  mouth idles (a dubbed-later line is not animated from a wall clock);
- neither reference is a valid text-only line;
- a missing or unloadable optional sidecar disables lip sync, not dialogue.

Dialogue JSON contains only opaque keys. It never contains viseme keys,
phoneme timings, sidecar JSON, or audio file paths.

## 3. Sidecar data format (schema v1)

A sidecar is a separate asset next to its voice asset. The following is a
complete small example; real tracks contain more keys and envelope points.

```json
{
  "schema_version": 1,
  "id": "voice.mara.greeting",
  "audio": "voice.mara.greeting",
  "language": "en",
  "source": "tts-timing",
  "rig": "meta15",
  "duration_ms": 60,
  "viseme_order": ["sil", "PP", "FF", "TH", "DD", "kk", "CH", "SS", "nn", "RR", "aa", "E", "I", "O", "U"],
  "keys": [
    { "t_ms": 0, "weights": [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
    { "t_ms": 20, "weights": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0] },
    { "t_ms": 60, "weights": [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] }
  ],
  "envelope": {
    "window_ms": 40,
    "hop_ms": 20,
    "points": [
      { "t_ms": 0, "amp": 0.02 },
      { "t_ms": 20, "amp": 0.8 },
      { "t_ms": 40, "amp": 0.3 },
      { "t_ms": 60, "amp": 0.0 }
    ]
  },
  "phonemes": [
    { "start_ms": 20, "end_ms": 50, "phoneme": "a", "viseme": "aa" }
  ]
}
```

### Fields and validation

- `schema_version` must be `1`. `duration_ms` is the final voice asset duration
  in milliseconds and must be positive.
- `viseme_order` must be exactly the canonical 15 names, in the order shown
  above. Every key's `weights` array has exactly that length; every weight is
  finite and in `[0, 1]`. Weights need not sum to one: blended visemes are
  legal and are applied additively by the rig, not normalized at runtime.
- `keys[].t_ms` is strictly increasing. The last key may be at most
  `duration_ms + 50` to allow a closing key with a small timestamp tolerance.
  A full track (`source` other than `envelope-only`) has a non-empty `keys`
  array and normally ends with a `sil` key.
- `envelope` is always present, including on full-viseme tracks. The v1 bake
  uses 40 ms RMS windows and a 20 ms hop. Point times are strictly increasing;
  regular adjacent points are one declared hop apart, with an optional shorter
  final point at `duration_ms`. Every `amp` is finite and in `[0, 1]`.
- `source` is `mfa`, `tts-timing`, or `envelope-only`. An `envelope-only`
  sidecar may omit `keys`; the runtime then uses the envelope path.
- `phonemes` is provenance/debug data only and is not read by the runtime.
- The sidecar's `audio` field must match the resolved `audio_id`. Its `id`
  must match the resolved `viseme_track_id`. In the original one-key
  convention these are the same string; with independent dialogue keys they
  can differ, as allowed by `dialogue-schema.md` §2.2. A mismatch is a
  validation error, not a silent fallback to another line's track.
- `rig` names the expected rig/profile contract. Full `meta15` playback requires
  the corresponding named morph-target audit; an envelope-only track may name
  the jaw or portrait profile it is intended for.

The offline bake computes RMS from the final decoded audio, normalizes each
line by its 95th-percentile amplitude (clamping to `[0, 1]`), and stores the
envelope rather than the waveform. A zero normalization percentile produces an
all-zero envelope. No audio decoding or analysis occurs in the game runtime.

## 4. Playback clock and track sampling

The primary clock is `AudioSinkPlayback::position()` for either `AudioSink` or
`SpatialAudioSink`. It is the only clock used while a sink exists, so pause,
resume, and seek keep the mouth on the same audio position. Voiced lines must
use `speed == 1.0`; speed is pitch-coupled resampling and must not be "fixed"
by dividing track time by speed.

If playback fails after a line with an audio reference was consumed, the
presentation layer may use a monotonic clock since `DialogueLine` consumption
as a bounded fallback. It samples the same track and never affects dialogue
progression. If the audio/lip-sync plugin is absent, or there is no line clock
to use, lip sync is a no-op. A track-only line never uses this fallback.

Sampling is a pure function of the track and playback position:

1. For a full track, find the surrounding keys and linearly interpolate each
   of the 15 weights. At a key boundary return that key exactly. Clamp times
   before the first key to the first key and after the last key to the last
   key (normally `sil`).
2. For an envelope-only track, linearly interpolate `envelope.points` at the
   same position. Before the first point use the first amplitude; after the
   last use the last amplitude.
3. Missing `keys` selects the envelope path. Missing envelope data, an
   unloadable track, or no usable clock/target is a no-op, not a runtime
   phoneme guess.

There is no runtime MFCC/formant analysis and no animation-graph clip sampled
against wall time.

## 5. MorphWeights and rig writes

The speaker's head entity owns the `MorphWeights` component. Face meshes use
`MeshMorphWeights::Reference(head_entity)` so all related face meshes share
that weight set. Lip sync writes `MorphWeights::weights_mut()` directly every
frame after animation evaluation; it does not create a looping
`AnimationClip` or use `AnimationPlayer` to drive these values.

At rig registration, resolve each canonical viseme name through
`Mesh::morph_target_names()` into a `[Option<usize>; 15]` map. glTF morph order
is not assumed to match the sidecar order. Full-viseme mode requires the
complete audited `meta15` target set. If a required target is missing, warn and
use the envelope path rather than silently writing a partial set of visemes.
A rig with no usable morph target is a clean no-op.

There must be one writer for the lip-sync-owned targets. Dialogue/body clips
are masked away from morph targets (or restricted to non-morph channels). If a
cutscene clip animates the same morphs, lip sync is disabled for that speaker
for the clip's duration. On line end, interruption, or track loss, decay all
lip-sync-owned non-`sil` weights to zero within approximately 120 ms; set
`sil` to one when that target exists, otherwise leave the neutral all-zero
state. Unrelated face morphs such as blink are not cleared.

## 6. Degraded amplitude-envelope path

The envelope path is the first shippable version and uses the same sidecar and
clock as full visemes.

1. Sample amplitude with linear interpolation at the sink position.
2. Values below `0.08` become zero (dead zone). Apply a one-pole smoother using
   frame delta time: attack tau approximately 20 ms when the target rises,
   release tau approximately 80 ms when it falls. For each stage use
   `alpha = 1 - exp(-dt / tau)` and `value += alpha * (target - value)`.
   While a sink is paused, hold the current value rather than advancing the
   smoother.
3. Map the smoothed scalar to exactly one target, in priority order:
   - a registered `mouth_open` or `jaw_open` morph target;
   - otherwise a jaw joint with an explicitly registered closed/open rotation
     range;
   - otherwise a three-state portrait mouth sprite: closed below `0.25`, open
     from `0.25` up to `0.65`, and wide at `0.65` or above;
   - otherwise do nothing. Loudness must never be converted into guessed
     viseme shapes.
4. On natural line end, interruption, line advance, or track loss, decay the
   selected target to zero within approximately 120 ms. Never leave the mouth
   frozen open.

This path reads as "talking", not as the words: quiet fricatives and transient
plosives are poorly represented. It is intended for portraits and distant
announcements, not a close-up substitute for full visemes.

## 7. Tests

### Pure and headless tests

| Area | Required assertions |
|---|---|
| Key sampling | Exact weights at key boundaries; linear blends between keys; clamping before/after the track; missing `keys` selects envelope sampling; every result remains in `[0, 1]`. |
| Envelope sampling | Linear interpolation and endpoint clamping; silence/dead zone produces zero; a steady tone settles after attack; release decays monotonically; zero normalization is safe. |
| Smoothing | Attack and release use their respective tau values; pause holds the value; end/interrupt reaches neutral within 120 ms. |
| Validator | Accept the schema example. Reject unsupported versions, non-monotonic key/point times, wrong weight length, weights outside `[0, 1]`, non-canonical `viseme_order`, inconsistent envelope hop, and sidecar/audio/track reference mismatches. Test both one-key and independent-key references. |
| Rig audit | Shuffled glTF morph order maps by name, not index; a missing required `meta15` target warns and selects envelope fallback; a mesh with no morphs is a clean no-op; reference-based face meshes share the head's weights. |
| Morph writes | A known 15-weight sample writes the expected indices in `MorphWeights`; unrelated morphs are untouched; an animation clip cannot simultaneously own the same targets. |
| Dialogue references | Node audio overrides NPC default voice; explicit track wins; audio-only, track-only, neither, missing sidecar, and absent plugin all preserve dialogue behavior. Advancement is unchanged when audio ends early or late. |
| Clock binding | Fake sink positions drive the sampler; pause/seek use the new sink position rather than elapsed frame time; voice speed is forced to `1.0`; a new line stops the previous emitter. |
| Degraded targets | Verify morph-over-jaw-over-portrait priority, sprite thresholds `0.25`/`0.65`, and no-op when no target is registered. |
| Save/load | No lip-sync state appears in a snapshot; loading or interrupting dialogue resets the mouth to neutral. |

### Manual tests once assets exist

- Pause and resume in the middle of a word; the mouth remains on that word.
- Interrupt or advance while audio is playing; the previous emitter stops and
  the mouth returns to neutral within 120 ms.
- Compare dialogue progression with `LipSyncPlugin` disabled: it is identical.
- Check a full-viseme head and an envelope-only jaw/portrait separately,
  including a missing-target rig and a no-morph mesh.

## 8. Implementation boundaries

The pure track sampler, envelope baker/normalizer, validator, and smoothing
math are headless-testable without an audio device. Bevy integration is limited
to asset resolution, emitter/sink binding, clock reads, rig registration, and
the final presentation writes. No quest-core changes, runtime speech
recognition, runtime audio analysis, or serialized lip-sync state are part of
this contract.
