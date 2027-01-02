# Research brief: Voice production and licensing-safe fallback

Status: decision-grade recommendation, pre-implementation. No engine code.
Audience: content authors, audio implementers, and the future voice/lip-sync
asset pipeline. This brief is subordinate to
`docs/research/lip-sync.md`, `docs/research/lipsync-runtime.md`,
`docs/research/audio.md`, and the dialogue schema. It does not change those
contracts.

Inputs read: `docs/research/lip-sync.md` first, then the runtime lip-sync
contract, audio research, dialogue schema, `docs/assets.md`, and
`requirements.md`. Current documented state: Bevy's `audio` feature, an
`AudioPlugin`, audio assets, and sinks are not yet implemented; voice and
lip-sync remain deferred presentation work. No voice rights ledger exists in
the researched documentation.

---

## 0. Recommendation

Use a **hybrid, offline-baked voice pipeline**: record named leads and key
quest lines, and use offline TTS only for background NPCs, ambient chatter,
and other volume lines after a separate rights review. Both sources produce
the same final audio and lip-sync sidecar format. Do not run TTS at runtime,
do not analyse audio in the game, and do not put phonemes or file paths in
dialogue JSON.

Until rights-cleared voice assets exist, ship **text-first dialogue with an
optional procedural, non-speech radio cue**. That cue has no voice model or
recorded samples and does not move the mouth. If a prototype specifically
needs speaking mouths before voice production, an original formant/babble
synthesizer may drive an **envelope-only** jaw or portrait fallback; it is not
a substitute for acted lead dialogue or full visemes.

---

## 1. Production options

| Option | Best use | Benefits | Costs and risks | Decision |
|---|---|---|---|---|
| **Recorded performance** | Named characters, emotional quest lines, cutscenes | Direction, breath, emotion, natural timing; highest production value | Session and re-recording cost; forced alignment needed; actor contract must cover the intended uses | **Use for leads and key lines** |
| **Offline TTS, baked at authoring/export time** | Background NPCs, station announcements, ambient chatter, early prototypes | Cheap iteration, consistent timbre, easy re-synthesis/localisation; native phoneme timing may be available | Voice/model licence and provenance; provider terms; consent for custom/cloned voices; pronunciation and acting QA | **Use selectively after clearance** |
| **Hybrid** | Leads recorded; supporting characters synthesized | Preserves the important performances while keeping iteration cheap | Requires the same asset registry, rights metadata, and bake path for both | **Recommended target** |
| **Procedural non-speech cue** | Prototype fallback, radio static, beeps, comms texture | Deterministic, no voice assets, no samples, no voice/likeness claim | Does not communicate dialogue; no lip sync should be inferred | **Default safe fallback** |
| **Procedural formant babble** | Short-lived prototype/background mouth motion only | Original oscillator/noise/formant synthesis can avoid third-party recordings and trained voices | Non-intelligible, easily sounds artificial; envelope-only, never fake phoneme accuracy | **Optional, not lead dialogue** |

Recorded and TTS lines are interchangeable at runtime. A line's source is
metadata for the bake and rights ledger, not a runtime branch.

### Recorded session requirements

- Keep an untouched, high-quality master (recommended 48 kHz/24-bit mono WAV)
  plus the final transcript and take/line mapping.
- Record a consistent room, microphone, gain, and performance direction across
  a character's lines. Keep alternate takes; do not overwrite the master.
- The actor contract should explicitly cover editing, game redistribution,
  localisation/dubbing, term/territory, and any synthetic voice/model use.
  Do not infer AI or voice-model rights from an ordinary studio session.

### TTS requirements

- Generate offline during content production and ship the resulting audio;
  never make dialogue depend on a network service or runtime synthesis.
- Use native phoneme timings when the engine provides them. Otherwise run
  forced alignment on the **final** exported audio and label the sidecar
  `source: "mfa"`.
- Review the engine, voice/model, dataset, and fine-tuning chain separately.
  An open-source engine is not blanket permission to use every voice model.
- Obtain explicit written consent for custom voices or voice cloning, retain
  the consent reference, and do not imitate a real person without permission.

---

## 2. Asset pipeline

### 2.1 Stable content keys

Dialogue nodes retain only opaque keys, for example:

```jsonc
{
  "kind": "line",
  "speaker": "npc.mara",
  "text": "dialogue.mara.greeting",
  "audio": "voice.mara.greeting",
  "viseme_track": "viseme.mara.greeting",
  "next": "offer"
}
```

The NPC definition may provide a default `voice` key; a node-level `audio`
key overrides it. `audio` and `viseme_track` are independent. Neither key is a
filesystem path, and neither contains timing data. Re-voicing or re-baking a
line must not require a dialogue JSON edit.

An illustrative registry layout (not files created by this brief) is:

```text
assets/voice/en/voice.mara.greeting.wav
assets/voice/en/viseme.mara.greeting.json
```

The content registry maps stable IDs to locale/variant paths. Keep source
masters, transcripts, model cards, and consent records in the production
metadata store; ship only assets whose redistribution rights are cleared.

### 2.2 Offline render and delivery

1. Edit the recorded take, or export the approved TTS line, using the final
   transcript.
2. Produce a mono delivery asset. Initial recommended delivery is 44.1 kHz,
   16-bit PCM WAV; enable Bevy `audio` plus `wav` for that path. Vorbis can
   replace the delivery encoding later without changing IDs or sidecars.
   Avoid `audio-all-formats` unless another format is actually adopted.
3. Normalise consistently and leave headroom; follow the voice bus and
   mixing policy in `audio.md`. Voice playback always uses `speed == 1.0`.
4. Hash the final audio, transcript, and mapping version for cache invalidation.

### 2.3 Bake the sidecar

```text
final audio + approved transcript
    -> recorded: forced alignment (for example MFA)
       TTS: native phoneme timing, or forced alignment of final audio
    -> phoneme events -> fixed phoneme-to-Meta-15-viseme mapping
    -> viseme keys + amplitude envelope
    -> validated sidecar JSON
```

Use the schema and validator in `lipsync-runtime.md` §3. In summary:

- `schema_version`, `id`, `audio`, `language`, `source`, `rig`, and
  `duration_ms` identify the exact line and rig profile.
- `id` matches the resolved `viseme_track_id`; `audio` matches the resolved
  `audio_id`. A mismatch is a validation error, not a reason to use another
  line's track.
- `source` is `mfa`, `tts-timing`, or `envelope-only`.
- `viseme_order` is the canonical 15-name Meta order. Full tracks have
  monotonically timed `keys` with 15 finite weights in `[0, 1]`.
- `envelope` is always present for a voiced sidecar: 40 ms RMS windows,
  20 ms hop, normalised amplitudes. It remains the degraded fallback even
  when full viseme keys exist.
- `phonemes` is provenance/debug data only; the runtime does not need it.
- Validate timestamps, weight ranges, canonical order, envelope hop, and
  audio/track references. Cache by final-audio hash + transcript hash +
  phoneme-mapping version.

A procedural babble sidecar may contain only `envelope-only` data and a
jaw/portrait rig profile. A non-speech radio cue needs **no sidecar at all**.

### 2.4 Runtime contract

The future presentation plugin resolves the two IDs, starts the audio
emitter, and samples the sidecar at `AudioSinkPlayback::position()`. It does
not use wall time, runtime speech recognition, or runtime audio analysis.
Dialogue advancement remains player intent or `auto_advance_ms`; audio end is
not a progression condition. Missing audio, missing sidecar, no rig target,
or no audio device degrades to the existing text-only behaviour. Full
Meta-15 playback requires the rig audit; otherwise use the envelope path.

---

## 3. Licensing and provenance gate

Maintain a manifest entry for every voice asset with at least:

```text
asset_id, locale, source_type (recorded|tts|procedural),
creator_or_voice_model, licence, consent_or_contract_reference,
attribution, audio_sha256, transcript_sha256, sidecar_sha256,
clearance_status
```

A missing or ambiguous rights record means **do not ship the voice asset**.
Do not reuse the unknown-licence vendored visual assets as a source of voice
recordings. For TTS, the Piper project's licensing guidance is a useful
warning: its engine and voice models have separate terms, model cards can
describe only a dataset rather than the trained weights, and fine-tuning
chains matter. Microsoft and AWS likewise require permission/consent for
custom voice use or cloning. These are review requirements, not legal
clearance by themselves.

The procedural fallback should be original and deterministic: oscillators,
filtered noise, and (for optional babble) simple formant filters, with no
recorded phonemes, voice model, or cloned speaker. Use project-owned or
appropriately licensed synthesis code and avoid realistic imitation of an
identifiable person. This is a rights-minimising design choice, not a legal
opinion; third-party synthesis libraries still need their own licence review.
In particular, eSpeak NG is GPL-3.0 and Piper's current engine is
GPL-3.0-or-later, so neither should be treated as a zero-review fallback.

---

## 4. Recommended sequence

1. **Lock the text-first contract and rights ledger.** Keep the existing
   opaque dialogue keys and text-only behaviour unchanged. Choose one lead
   line and one background line as pilots.
2. **Land the audio substrate first.** Implement the planned audio backend,
   emitter, voice bus, and no-device-safe behaviour; verify that removing
   voice assets leaves dialogue unchanged.
3. **Produce the pilot masters.** Record the lead or clear an offline TTS
   voice; store masters, transcripts, provenance, and licences. Establish
   the final WAV delivery format and registry mapping.
4. **Add the offline bake and validator.** Generate envelope-only sidecars
   first for both recorded and TTS lines; test re-bakes without dialogue
   edits.
5. **Add degraded lip sync only when a target exists.** Use a jaw or
   portrait mouth with the envelope path. Keep non-speech radio cues
   mouth-neutral.
6. **Add full visemes only after a Meta-15 rig audit.** Then produce recorded
   lead lines and selected licensed TTS supporting lines/localisation. Keep
   the procedural fallback available throughout; revisit babble only if a
   real prototype need remains.

---

## 5. Acceptance checks

- Recorded and TTS pilots produce the same validated sidecar schema; native
  TTS timing and forced alignment are labelled correctly.
- Changing/re-recording audio and regenerating its sidecar leaves dialogue
  JSON untouched and does not reuse a stale track.
- Missing, mismatched, or uncleared assets fall back to text without blocking
  dialogue; a non-speech cue never drives a mouth.
- Pause/seek follows the audio sink position; interruption returns the mouth
  to neutral; voice speed remains 1.0.
- No voice or lip-sync state is serialized into quest snapshots.
- The rights manifest can account for every shipped voice asset, including
  voice-model provenance and attribution/consent references.

---

## 6. Sources

Project:

- `docs/research/lip-sync.md` — baked sidecars, recorded/TTS comparison,
  envelope fallback, and sequencing.
- `docs/research/lipsync-runtime.md` — schema v1, reference resolution,
  playback clock, rig audit, and degraded target behaviour.
- `docs/research/audio.md` — audio feature status, WAV/format guidance,
  voice bus, and no-device behaviour.
- `docs/research/dialogue-schema.md` — opaque audio/viseme keys and speaker
  defaults.
- `docs/assets.md` — precedent for unknown-licence assets and procedural
  fallback.

External licensing references:

- Piper, *Voice licensing*: <https://github.com/OHF-Voice/piper1-gpl/blob/main/docs/LICENSING.md>
- Microsoft Foundry, *Disclosure for voice and avatar talent* (explicit
  written permission for custom neural voice): <https://learn.microsoft.com/en-us/azure/foundry/responsible-ai/speech-service/text-to-speech/disclosure-voice-talent>
- Amazon Polly, *Voice cloning in Amazon Polly* (consent and rights
  responsibilities): <https://docs.aws.amazon.com/polly/latest/dg/custom-voices.html>
- eSpeak NG, *COPYING* (GPL-3.0): <https://github.com/espeak-ng/espeak-ng/blob/master/COPYING>
