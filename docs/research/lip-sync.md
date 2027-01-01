# Research brief: Lip sync to voice for dialogue

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: implementer of a future `LipSyncPlugin` (presentation only) and
of the voice/rigged-head asset pipeline. Subordinate to
`docs/research/quests.md` (dialogue nodes, `DialogueLine`, §10 lip-sync
hooks), ADR-0001 (crate split), ADR-0006, and ADR-0007. Where this brief
and those documents disagree, they win.

Inputs read: `requirements.md` ("lip sync to voice", "rigged models with
keyframe animations", "animation blending"), `docs/research/quests.md`
(§2.1 line nodes, §4.2 `DialogueLine`, §5.4 NPC `voice`, §10 deferred
hooks), `docs/assets.md`, workspace `Cargo.toml`. **`docs/research/audio.md`
does not exist** — audio playback itself (feature enablement, formats,
spatial audio, mixing) is unresearched and is a prerequisite, flagged
throughout as a dependency, not assumed. Current state verified against
the local `bevy-0.20.1` crate sources in `~/.cargo/registry`.

---

## 0. Recommendation in one paragraph

Do **not** analyse audio at runtime and do **not** bake phonemes into
dialogue JSON. Bake, offline, one **viseme sidecar per voice line**
(phoneme-aligned timestamps → Meta 15-viseme weight keys, plus an
amplitude envelope), and at runtime only *sample* that sidecar against
the playing audio's position (`AudioSinkPlayback::position()`) and write
`MorphWeights` on the speaker's head. Dialogue nodes keep carrying only
the opaque `audio` / `viseme_track` keys that `quests.md` §2.1/§10
already reserved; the quest core never sees a viseme. The first
shippable version is the **degraded path**: an envelope-only sidecar
driving a single mouth-open/jaw target, which needs no phoneme
alignment at all. Full visemes wait for (a) rigged heads with 15 named
morph targets and (b) recorded or TTS voice assets — both of which do
not exist yet, so this whole subsystem is deferred behind those assets,
not behind dialogue work. If no sidecar, no rig, or no audio plugin is
present, a line renders as text exactly as it does today.

---

## 1. Phonemes → visemes

A phoneme is a sound; a **viseme** is a visible mouth shape. Several
phonemes share one shape (many-to-one), so lip sync is lossy by nature:
`p`/`b`/`m` all close the lips and no viewer can tell them apart.
Runtime systems therefore never need true phonemes — they need a
viseme weight vector (one float per viseme, 0..1, interpolated over
time). Meta's Oculus LipSync set is the de-facto standard: 15 visemes,
derived from MPEG-4 FAPs, used by OVRLipSync, VRChat, and OpenXR
`XR_META_face_tracking_visemes` [1][2][3].

### 1.1 Canonical set (v1)

Use exactly this order everywhere — sidecars, rig audit, validator.
Names are Meta's; phoneme examples are IPA/X-SAMPA as published [1].

| # | Viseme | Phonemes (IPA) | Mouth |
|---|---|---|---|
| 0 | `sil` | — (silence / rest) | neutral, closed-ish |
| 1 | `PP` | p, b, m | bilabial closure |
| 2 | `FF` | f, v | labiodental |
| 3 | `TH` | θ, ð | tongue between teeth |
| 4 | `DD` | t, d, l, n | alveolar |
| 5 | `kk` | k, g, ŋ | velar (lips neutral) |
| 6 | `CH` | tʃ, dʒ, ʃ, ʒ | rounded, pursed |
| 7 | `SS` | s, z | teeth close, lips neutral |
| 8 | `nn` | n, l (in some charts merged with DD) | nasal / lateral |
| 9 | `RR` | r, ɹ | lips rounded, tongue retracted |
| 10 | `aa` | a, ɑ, æ, ʌ | jaw open, spread/oval |
| 11 | `E` | e, ɛ | jaw mid, spread |
| 12 | `I` | i, ɪ | lips stretched, jaw higher |
| 13 | `O` | o, ɔ | lips rounded, jaw open |
| 14 | `U` | u, ʊ, w | lips pursed/rounded |

Notes for the implementer:

- `DD` vs `nn` overlap (`l`, `n` appear in both charts in different
  sources). Pick **one** rule at bake time and encode it in the
  phoneme→viseme table (§4.3); the runtime never remaps. This brief
  takes `l → nn`, `n → nn`, `t/d → DD`, matching the Meta reference
  table as fetched [1]. Ambiguity here is harmless: both are
  "teeth/lips neutral, jaw slightly open" shapes.
- Coarticulation is real: the mouth starts moving *before* a phoneme
  and does not snap between shapes. Baked keys therefore get an
  onset offset (typically −40 to −80 ms before the aligned phoneme)
  and linear interpolation between keys; OVRLipSync does the same
  with its smoothing/interpolation [4]. Do not author hard cuts.
- English only for v1. The mapping, dictionary, and aligner
  pronunciation model are all language-specific; localisation
  (§6.3) re-bakes per language, it does not translate visemes.

---

## 2. Runtime approaches compared

| Approach | How | Cost at runtime | Accuracy | Fit for Stellar |
|---|---|---|---|---|
| **Baked phoneme/viseme track** (recommended) | Offline alignment of final audio+transcript → keyframes; runtime samples by audio position | ~15 floats lerp/frame/speaker | High; uses transcript, catches coarticulation | **Yes — target design.** Deterministic, headless-testable, works with any voice source |
| **Runtime audio analysis** | Decode stream, MFCC/formant classifier → viseme probabilities live (uLipSync, OVRLipSync, HeadAudio) [5][6][7] | DSP + model per frame; needs a tap into the audio stream | Medium; no transcript, confuses similar shapes | **No for v1.** Bevy 0.20 audio has no sample tap (see §5.3); needs a rodio stream hook and a trained classifier. Revisit only for unscripted/live speech |
| **Facial mocap** | Capture performance → bake mouth motion into `AnimationClip` | Zero (just playback) | Highest for acted takes | **Cutscenes only.** Voice/motion are captured together, so re-recording or localising the line invalidates the capture; unusable for generated/branching dialogue |
| **Amplitude envelope only** (degraded, §3) | RMS envelope baked offline; drives one mouth-open scalar | One scalar lookup/frame | Low — loudness ≠ shape | **v1.** Needs no aligner, no 15-morph rig; ships as soon as there is any voice at all |

The baked approach is also what production dialogue tools converge on:
StoryFlow's design note states it explicitly — the editor already owns
the audio *and* the text, so it bakes at export and the runtime does
no analysis [8]. TTS engines can emit phoneme timings natively, which
is the same bake with a different front end (§6).

---

## 3. The degraded path (v1): mouth-open from amplitude envelope

This is the only lip-sync that ships before a rigged 15-morph head and
an aligner exist. It must be a *strict subset* of the full system so
the upgrade is a data swap, not a rewrite.

### 3.1 Bake (offline, same tooling as §4)

Decode the final line once, compute RMS in **40 ms windows, 20 ms hop**
(≈50 points/sec), normalise per line by the 95th-percentile amplitude
so quiet actors still open their mouths, and store the points in the
sidecar's `envelope` section (§4.2). Store the *envelope*, not the
waveform: the runtime never decodes audio (Bevy's `AudioSource` only
carries raw `bytes` [9]; decoding is a bake-time job).

### 3.2 Runtime

1. Sample `envelope` at the audio sink position (same clock as §5.4),
   linearly interpolate between points.
2. One-pole smoothing: attack τ ≈ 20 ms, release τ ≈ 80 ms. Dead zone:
   values below 0.08 → 0, so room tone does not flutter the mouth.
3. Map the scalar to exactly one target, in priority order:
   a `mouth_open` / `jaw_open` morph target, else a jaw-joint rotation
   if the rig registers one, else a 3-state portrait mouth sprite
   (closed / open / wide at thresholds 0.25 / 0.65). If none exists,
   **no-op** — never guess at viseme shapes from loudness.
4. On line end, interrupt, or missing sidecar: decay to 0 within
   ~120 ms. Never leave the mouth frozen open.

### 3.3 What it gets wrong (state it, don't hide it)

Fricatives (`s`, `f`) and plosives (`p`, `t`) are visible but quiet or
transient; loud vowels dominate. The result reads as "talking", not
as *the words*. That is acceptable for distant station announcements
and portrait dialogue, and unacceptable as a substitute for visemes on
a close-up face — which is why §7 gates full visemes on rig assets
rather than on time.

---

## 4. Baked viseme track: format and production

### 4.1 Sidecar, not dialogue JSON

`quests.md` §10 forbids embedding phoneme timelines in dialogue trees:
a re-recorded line must not require a content edit. So viseme data
lives in a **sidecar asset next to the audio**, referenced by the
line's opaque `viseme_track` key. Regenerating the sidecar never
touches `content/dialogue/*.json`.

### 4.2 Schema v1

```jsonc
{
  "schema_version": 1,
  "id": "voice.mara.greeting",          // must equal the audio key
  "audio": "voice.mara.greeting",       // asset key, resolved content-side
  "language": "en",
  "source": "mfa",                      // mfa | tts-timing | envelope-only
  "rig": "meta15",
  "duration_ms": 1840,
  "viseme_order": ["sil","PP","FF","TH","DD","kk","CH","SS",
                   "nn","RR","aa","E","I","O","U"],
  // Full 15-float weight vectors at phoneme boundaries. Runtime
  // linearly interpolates between consecutive keys.
  "keys": [
    { "t_ms": 0,    "weights": [1,0,0,0,0,0,0,0,0,0,0,0,0,0,0] },
    { "t_ms": 120,  "weights": [0,0,0,0,0,0,0,0,0,0,1,0,0,0,0] },
    { "t_ms": 340,  "weights": [0,1,0,0,0,0,0,0,0,0,0,0,0,0,0] }
  ],
  // Always present (even with visemes): the degraded fallback.
  "envelope": { "window_ms": 40, "hop_ms": 20,
                "points": [ { "t_ms": 0, "amp": 0.02 }, /* ... */ ] },
  // Provenance/debug only; runtime does not need it.
  "phonemes": [
    { "start_ms": 120, "end_ms": 300, "phoneme": "æ", "viseme": "aa" }
  ]
}
```

Rules: `t_ms` strictly increasing; `weights` length = `viseme_order`
length; each weight in [0, 1]; last key time ≤ `duration_ms` + 50 ms
slack. Weights need **not** sum to 1 — blends (e.g. `aa` + `PP`
anticipation) are legal; the rig applies them additively via morph
targets. A `source: "envelope-only"` sidecar may omit `keys` entirely;
the runtime then uses §3 automatically.

### 4.3 Production pipeline (offline tool, not in the game)

1. **Align.** Recorded voice: forced alignment of audio + transcript
   (Montreal Forced Aligner or equivalent) → phoneme start/end times
   [10][11]. TTS: take the engine's own phoneme/word timing dump and
   normalise it into the same `TimingEvent(unit, symbol, start, end)`
   shape [12] — no aligner needed.
2. **Map.** Phoneme → viseme via a fixed table (the §1.1 decision,
   including the `l/n → nn` rule). Unknown phonemes → `sil` plus a
   bake warning; never drop a key silently.
3. **Shape keys.** One key at each phoneme onset minus the onset
   offset (default 60 ms, tune per voice), weight 1.0 on the active
   viseme, decaying the previous key over the same window. Add a
   closing `sil` key at `duration_ms`.
4. **Envelope.** As §3.1, always.
5. **Validate.** The quests §7 validator gains sidecar checks:
   id/audio match, monotonic times, weight ranges, `viseme_order`
   exactly the canonical 15, envelope hop consistent. Cache bakes by
   `(audio hash, transcript hash, table version)` so re-bakes are cheap.

---

## 5. Bevy 0.20.1 integration

Verified against the local 0.20.1 registry sources, not from memory.

### 5.1 Features

The workspace `Cargo.toml` enables `3d` (which pulls `morph_animation`
via `3d_api` → `bevy_mesh/morph` + `bevy_render/morph`, so
`MorphWeights` is already available) but **not `audio`**. Lip sync
needs no new dependency beyond enabling the `audio` feature (and a
format feature — recommend `wav` + `vorbis`; use `audio-all-formats`
only if MP3/FLAC assets are actually adopted). This is a one-line
`Cargo.toml` change, deferred with the rest of audio (§7).

### 5.2 Morph targets are written directly — not via the animation graph

This is the key 0.20 fact. `AnimationGraph` nodes are only
`Clip` / `Blend` / `Add` [13]; there is **no runtime-variable or
parameter node** (unlike Unreal/Unity graphs), and `AnimationPlayer`
plays clips, not per-frame values. Morph animation through the graph
is possible via `WeightsCurve` [14], but a lip-sync track is not a
looping clip — it is a function of *audio position*, which the graph
cannot see.

Therefore:

- **Lip sync writes `MorphWeights` directly**, every frame, for the
  current speaker's head entity. `MorphWeights::weights_mut()` is the
  source of truth; the face mesh carries
  `MeshMorphWeights::Reference(head_entity)` so several face meshes
  share one set of weights [15].
- **Name → index resolution at rig registration.** Index order is the
  glTF asset's morph-target order, which is not guaranteed to match
  §1.1. At spawn, look up each of the 15 names via
  `Mesh::morph_target_names()` [16], store a `[Option<usize>; 15]`
  map, and write only present targets (missing target = 0, rig audit
  warning). Never hardcode indices.
- **One writer.** The animation graph may drive body/head *pose*
  clips, but dialogue clips must not also animate morph targets —
  `AnimationPlayer` evaluation and lip sync would fight over
  `MorphWeights`. Use a graph mask (`add_blend_with_mask`,
  `add_mask_group`) to keep body clips out of the head/mouth, or
  restrict dialogue body clips to non-morph targets. If a cutscene
  clip *does* animate morphs, lip sync is disabled for that speaker
  for the clip's duration (§2, mocap row).

### 5.3 No audio sample tap — another reason to bake

Bevy 0.20 audio is rodio behind `AudioSink` / `SpatialAudioSink`
[17][18]. There is no public callback for decoded samples and no
spectrum/analyser component, so runtime MFCC classification would
require hooking rodio's stream internally. Combined with the need for
a trained classifier, this settles §2: runtime analysis is not a
v1 option on this engine version.

### 5.4 Clocking

`AudioSinkPlayback::position()` returns a `Duration` for both
`AudioSink` and `SpatialAudioSink` [18]. Sample the sidecar at
`position()` (not `Time::elapsed()`) so pause, scrub, and dropouts
stay in sync. Fallbacks, in order: sink position → monotonic clock
since `DialogueLine` was consumed (if the audio feature is off or
playback failed) → no-op. Forbid `speed != 1.0` on voiced lines
(`PlaybackSettings` default): a pitch-shifted sink desyncs every
keyframe, and rescaling `t / speed` does not fix the pitch.

### 5.5 Plugin shape (presentation only)

```
LipSyncPlugin
  on DialogueLine { audio_id, viseme_track_id, speaker, ... }   (quests §4.2)
      resolve keys -> (AudioSource handle, VisemeTrack asset)
      spawn/lookup audio emitter; insert LipSyncState on speaker entity
  per frame (after AnimationPlayer evaluation):
      t = sink.position() ; weights = track.sample(t)   // pure fn
      write MorphWeights via name->index map (or envelope -> §3)
  on DialogueEnded / interrupt / line advance:
      stop emitter, decay weights to sil over ~120 ms, remove state
```

No quest-core change: if the plugin is absent, `DialogueLine` still
fires and the UI advances on intent / `auto_advance_ms` exactly as
`quests.md` §10 requires. Lip sync never gates progression, never
writes quest state, and is never saved (ADR-0007: sessions are
transient; the mouth resets to `sil` on load).

---

## 6. Dialogue nodes, TTS vs recorded, localisation

### 6.1 How a line carries audio + visemes

Unchanged from `quests.md`: a `line` node carries optional opaque
`audio` and `viseme_track` strings; `DialogueLine` forwards them.
Example (extends `quests.md` §9):

```jsonc
"greeting": { "kind": "line", "speaker": "npc.mara",
  "text": "dialogue.mara.greeting",
  "audio": "voice.mara.greeting",
  "viseme_track": "voice.mara.greeting",
  "next": "offer" }
```

`audio` and `viseme_track` are independent keys: a line may have audio
with no track (degraded envelope if a sidecar exists, else silent
mouth), a track with no audio (dubbed later — mouth idles), or
neither (text only). The content-side registry maps keys to asset
paths, exactly like `npc.mara.voice` in `quests.md` §5.4. Never put
`keys`, phonemes, or file paths in the dialogue JSON.

### 6.2 TTS vs recorded voice

| | Recorded | TTS (offline, baked) |
|---|---|---|
| Performance / emotion | Best; direction, breath, timing | Flat-to-decent; depends on voice model |
| Cost / iteration | Session + direction per batch; re-records cost again | Near-zero marginal; regenerate freely |
| Consistency | Varies by take/session | Extremely consistent timbre |
| Alignment | Needs forced aligner | Native phoneme timings from the engine |
| Dynamic lines | Impossible (fixed text) | Free — bake at authoring/export time |
| Rights | Actor contract, session fees | Voice licence; check clone/consent terms |
| Localisation | Re-record per language | Re-synthesise per language |

Recommendation: **recorded for named leads and key quest lines, TTS
for background NPCs, ambient station chatter, and volume.** Both feed
the identical §4.3 bake, so the runtime and rig do not care which
produced a line — and a lead's line can be re-voiced later without
touching dialogue or rigs. **Runtime (network or local) TTS is
rejected**: latency, nondeterminism, no alignment guarantee, and a
network dependency for a presentation feature. Industry cost
comparisons put recorded sessions orders of magnitude above TTS
per generated hour [19][20]; treat those numbers as directional —
the load-bearing fact is iteration cost, not the exact rate.

### 6.3 Localisation

Text is by key (`quests.md` §7), and now audio + sidecar are by key
too: translating a line means producing new `audio` and `viseme_track`
assets under the same ids for that locale. The phoneme→viseme table
and aligner pronunciation model are per-language (§1.1); a locale
without a baked sidecar falls back to envelope-only (§3) or text —
never to another language's visemes.

---

## 7. Sequencing (defer until people and voice assets exist)

Nothing in this brief is buildable usefully today: there are no
rigged people, no voice assets, no audio feature, and no
`docs/research/audio.md`. Order the work so each stage is visible
without the next:

1. **Now: hooks only.** `quests.md` §10 is already correct. No code,
   no features. Do not pre-build a viseme system against a guessed rig.
2. **Audio first.** Land `docs/research/audio.md` and the `audio`
   feature: play a recorded/TTS line on `DialogueLine`, text UI
   advances independently. This validates the emitter + `position()`
   clock with no mouth at all.
3. **Degraded v1.** One portrait or jaw rig + envelope sidecars from
   the §4.3 bake (envelope step only). Ships "talking" heads for
   stations/portraits.
4. **Full visemes.** Only when a rigged head with 15 named morph
   targets exists and passes the rig audit (name lookup, no missing
   targets). Then the `keys` sampling path replaces the envelope path
   for that speaker; the envelope stays as the missing-track fallback.
5. **Runtime analysis / mocap: only if a real need appears** —
   unscripted live speech, or a scripted cutscene with a captured
   performance. Neither is in the current requirements' near term.

Gate 4 on the *rig audit*, not on a date: a head without all 15 morph
targets gets the degraded path, not a half-viseme one.

---

## 8. Acceptance tests (headless where possible)

- **Sampling (pure):** `track.sample(t)` at key boundaries returns
  exact key weights; mid-interval returns the linear blend; `t < 0`
  and `t > duration` clamp to first/last key; missing `keys` →
  envelope path; weights always in [0, 1].
- **Envelope (pure):** silence → 0 after dead zone; steady tone →
  constant after attack; release decays monotonically.
- **Validator:** rejects non-monotonic `t_ms`, wrong weight length,
  weight > 1, `viseme_order` != canonical 15, `id` != `audio` key,
  envelope hop != declared; accepts the §4.2 example.
- **Rig audit:** a mesh missing `TH` still animates the other 14 and
  warns; a mesh with no morphs is a clean no-op (no panic).
- **Runtime (manual, once assets exist):** pause/play keeps the mouth
  on the word; interrupt mid-line returns to `sil` in ≤120 ms; line
  advance while audio is still playing stops the previous emitter;
  dialogue progression is identical with the plugin disabled.
- **Save:** save/load mid-dialogue resets the mouth to `sil`; no
  lip-sync state appears in any `SnapshotSection` (ADR-0007).

---

## 9. Sources

Project sources cited inline: `requirements.md`; `docs/research/quests.md`
(§2.1, §4.2, §5.4, §9, §10); `docs/assets.md`; workspace `Cargo.toml`;
Bevy 0.20.1 local sources — `bevy_animation/src/{graph.rs, morph.rs}`,
`bevy_mesh/src/morph.rs`, `bevy_audio/src/{audio_source.rs, sinks.rs,
audio_output.rs}`, `bevy/examples/animation/morph_targets.rs`.

External:

1. Meta Horizon OS Developers, *Viseme Reference* (Oculus LipSync,
   15 visemes, phoneme exemplars). <https://developers.meta.com/vr/documentation/native/audio-ovrlipsync-viseme-reference/>
2. Meta Horizon OS Developers, *Oculus Lipsync* (audio → viseme
   weights, interpolation; plugin now EOL, superseded by Movement SDK
   face tracking). <https://developers.meta.com/vr/documentation/unity/audio-ovrlipsync-unity/>
3. Khronos, `XR_FACE_TRACKING_VISEME_META` (15-viseme enum, MPEG-4
   derived). <https://registry.khronos.org/OpenXR/specs/1.1/man/html/XrFaceTrackingVisemeMETA.html>
4. Meta, *OVRLipSync smoothing / SetVisemeBlend* (per-viseme blend
   weights, smoothing). <https://developers.meta.com/vr/llmstxt/reference/voice/v85/class_meta_wit_ai_t_t_s_lip_sync_ovr_lip_sync_integration_lip_sync_context_base.md>
5. hecomi, *uLipSync* (runtime MFCC analysis of the playing waveform
   → visemes; the runtime-analysis precedent this brief declines).
   <https://github.com/hecomi/uLipSync/>
6. HeadAudio (MFCC + Gaussian prototypes → Oculus viseme weights in
   real time). <https://met4citizen.github.io/HeadAudio/>
7. Lejano et al., *A study on auditory feature spaces for
   speech-driven lip animation*, Interspeech 2011 (MFCC/formant
   features for viseme classification).
   <https://www.isca-archive.org/interspeech_2011/lejan11_interspeech.pdf>
8. StoryFlow, *LIPSYNC_DESIGN.md* (bake at export, not runtime
   analysis, because the editor owns audio + transcript).
   <https://github.com/storyflow-editor/storyflow-ue5-plugin/blob/master/LIPSYNC_DESIGN.md>
9. Bevy 0.20.1, `bevy_audio::AudioSource` (raw bytes only; rodio
   decode). Local registry source, cited inline in §5.3.
10. Montreal Forced Aligner (forced alignment: audio + transcript →
    phoneme timestamps). <https://github.com/MontrealForcedAligner/MontrealForcedAligner>
11. OpenFaceFX (MFA alignment → Oculus 15-viseme mapping pipeline).
    <https://github.com/OpenFaceFX/OpenFaceFX>
12. OpenFaceFX, *docs/timing.md* (TTS-native phoneme timing ingest
    into a normalised `TimingEvent` schema). <https://github.com/OpenFaceFX/OpenFaceFX/blob/main/docs/timing.md>
13. Bevy 0.20.1, `bevy_animation::graph` (`AnimationNodeType`:
    Clip / Blend / Add only; no variable nodes). Local registry source.
14. Bevy 0.20.1, `bevy_animation::morph::WeightsCurve` (morph targets
    via animation curves — possible, but clip-based, not
    audio-position-based). Local registry source.
15. Bevy 0.20.1, `bevy_mesh::morph` (`MorphWeights`,
    `MeshMorphWeights::Reference`). Local registry source.
16. Bevy 0.20.1, `examples/animation/morph_targets.rs`
    (`Mesh::morph_target_names()`). Local registry source.
17. Bevy 0.20.1, `bevy_audio` (rodio-backed `AudioSink` /
    `SpatialAudioSink`, no sample tap). Local registry source.
18. Bevy 0.20.1, `bevy_audio::sinks::AudioSinkPlayback::position()`.
    Local registry source.
19. Naavik, *The State of AI Voices in Games* (session vs API cost
    structure). <https://naavik.substack.com/p/the-state-of-ai-voices-in-games>
20. Polita, *2026 Game Localization: AI Voice vs. Voice Actor Studios*
    (effective cost per approved line; direction/QA still required
    for TTS). <https://blog.polita.ai/en/2026-game-localization-ai-voice-vs-professional-voice-3-metrics>
