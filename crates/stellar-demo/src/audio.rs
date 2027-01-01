//! Procedural audio generators (docs/research/audio.md §2, §8).
//!
//! Two production routes, both with no audio assets:
//!
//! * **Infinite generators** — [`EngineHum`] and [`ThrustNoise`] are
//!   custom [`Decodable`] assets. Their decoders are stateful sample
//!   iterators (detuned-sine partials + one-pole filtered noise for the
//!   hum; one-pole low-passed / high-passed noise for thrust) following
//!   `bevy-0.20.1/examples/audio/decodable.rs`. They never finish
//!   (`total_duration() == None`); cleanup is by despawning the
//!   `AudioPlayer` entity.
//! * **Baked one-shots** — [`bake_ping`] and [`bake_impact`] render
//!   pure `f32` samples and encode them as in-memory WAV bytes in an
//!   [`AudioSource`]. Rendering and WAV encoding are pure functions:
//!   they need no audio device and are unit-tested headlessly.
//!
//! ## Wiring status
//!
//! This module is a skeleton. It does **not** add Bevy's own
//! `bevy::audio::AudioPlugin` (the orchestrator's `main.rs` must do
//! that, after `AssetPlugin`), adds no triggers, mixer, spatial or
//! vacuum-rule systems, and is not yet declared in `main.rs`.
//! Enabling Bevy's `audio` feature (`bevy_audio` + `vorbis`) in the
//! workspace `Cargo.toml` is a prerequisite — the current workspace
//! build has `default-features = false` without `audio`, so
//! `bevy::audio` does not exist until that is done.
//!
//! Live-modulation limit (audio.md §2.4): a decoder's parameters are
//! frozen when the asset is built. Throttle / Doppler therefore map to
//! sink `volume` / `speed` changes at the playback layer, never to a
//! live filter sweep. `ThrustNoise::throttle` selects the baked-in
//! cutoff and amplitude at spawn time.

use bevy::asset::Asset;
use bevy::audio::{AddAudioSource, AudioSource, ChannelCount, Decodable, SampleRate, Source};
use bevy::prelude::{App, Plugin};
use bevy::reflect::TypePath;
use core::time::Duration;

/// Mono render / decode sample rate for every generator and baker.
pub const SAMPLE_RATE_HZ: u32 = 44_100;

/// Peak level baked one-shots are normalised to (audio.md §2.2).
pub const BAKED_PEAK: f32 = 0.8;

/// Attack ramp baked into one-shots, in seconds (audio.md §6 rule 3).
pub const ATTACK_SECS: f32 = 0.005;

/// Sonar/radar ping duration (audio.md §2.6).
pub const PING_DURATION_SECS: f32 = 0.25;
/// Ping chirp start frequency, Hz (audio.md §2.6).
pub const PING_START_HZ: f32 = 1_200.0;
/// Ping chirp end frequency, Hz (audio.md §2.6).
pub const PING_END_HZ: f32 = 400.0;

/// Impact duration, seconds.
pub const IMPACT_DURATION_SECS: f32 = 0.4;
/// Intensity used by the zero-argument [`bake_impact`].
pub const DEFAULT_IMPACT_INTENSITY: f32 = 0.5;

/// Thrust low-pass cutoff at zero throttle, Hz (audio.md §2.1).
pub const THRUST_CUTOFF_MIN_HZ: f32 = 200.0;
/// Thrust low-pass cutoff at full throttle, Hz (audio.md §2.1).
pub const THRUST_CUTOFF_MAX_HZ: f32 = 900.0;
/// High-pass corner removing DC rumble from thrust noise, Hz (§2.1).
pub const THRUST_HIGHPASS_HZ: f32 = 60.0;

/// Engine-hum LFO rate, Hz (slow ±5% fundamental wobble, §2.1).
const HUM_LFO_HZ: f32 = 0.1;
/// Engine-hum LFO depth as a fraction of the fundamental.
const HUM_LFO_DEPTH: f32 = 0.05;
/// Engine-hum noise-bed low-pass corner, Hz.
const HUM_NOISE_CUTOFF_HZ: f32 = 180.0;
/// Engine-hum partial levels, in dB relative to the fundamental.
const HUM_SECOND_HARMONIC_DB: f32 = -12.0;
const HUM_THIRD_HARMONIC_DB: f32 = -20.0;
/// Engine-hum noise-bed level, in dB relative to the fundamental.
const HUM_NOISE_DB: f32 = -24.0;
/// Fundamental partial amplitude. With the harmonic and noise levels
/// above the worst-case sum is `0.65 * 1.351 + 0.063 < 1.0`.
const HUM_LEVEL: f32 = 0.65;

/// Thump frequency at full impact intensity, Hz (§2.5: heavier = lower).
const IMPACT_THUMP_HZ_FULL: f32 = 50.0;
/// Thump frequency at zero impact intensity, Hz.
const IMPACT_THUMP_HZ_ZERO: f32 = 80.0;
/// Impact noise low-pass corner, Hz.
const IMPACT_NOISE_CUTOFF_HZ: f32 = 300.0;
/// Fixed PRNG seed for impact renders: same intensity => identical bytes.
const IMPACT_SEED: u32 = 0xA53A_5A3A;
/// Fixed PRNG seed for the default hum.
const DEFAULT_HUM_SEED: u32 = 0x51ED_0001;

/// Convert decibels to a linear amplitude factor.
fn db_to_linear(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}

/// One-pole low-pass coefficient `a = 1 - exp(-2*pi*fc*dt)` (§2.3).
fn one_pole_coeff(cutoff_hz: f32, sample_rate: f32) -> f32 {
    (1.0 - (-2.0 * core::f32::consts::TAU * cutoff_hz / sample_rate).exp()).clamp(0.0, 1.0)
}

/// xorshift32 PRNG returning white noise in `[-1.0, 1.0)`.
/// No allocation, suitable for the audio thread. A zero state is
/// remapped to a fixed nonzero seed so a seed of `0` still works.
fn xorshift32(state: &mut u32) -> f32 {
    if *state == 0 {
        *state = 0x9E37_79B9;
    }
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    // 24-bit uniform in [0, 1), scaled to [-1, 1).
    ((x >> 8) as f32 / 16_777_216.0) * 2.0 - 1.0
}

/// Thrust low-pass cutoff for a throttle in `[0.0, 1.0]`, Hz (§2.1).
/// Throttle is clamped, so out-of-range input saturates at the ends.
pub fn thrust_cutoff_hz(throttle: f32) -> f32 {
    THRUST_CUTOFF_MIN_HZ + throttle.clamp(0.0, 1.0) * (THRUST_CUTOFF_MAX_HZ - THRUST_CUTOFF_MIN_HZ)
}

/// Linear attack ramp over [`ATTACK_SECS`], then `1.0`.
fn attack_envelope(elapsed_secs: f32) -> f32 {
    (elapsed_secs / ATTACK_SECS).clamp(0.0, 1.0)
}

/// Scale `samples` so their peak magnitude is exactly `peak` (no-op
/// for silence). Preserves the sign / shape of the render.
fn peak_normalize(samples: &mut [f32], peak: f32) {
    let max = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    if max > 0.0 {
        let scale = peak / max;
        for sample in samples.iter_mut() {
            *sample *= scale;
        }
    }
}

// ---------------------------------------------------------------------
// Engine hum (infinite generator)
// ---------------------------------------------------------------------

/// Continuous engine hum: 2 harmonics at -12 / -20 dB plus a
/// low-passed noise bed at -24 dB, with a slow ±5% LFO on the
/// fundamental (audio.md §2.1, own ship).
///
/// The asset is pure parameters; all mutable state lives in
/// [`EngineHumDecoder`], created fresh on every playback.
#[derive(Asset, Debug, Clone, Copy, PartialEq, TypePath)]
pub struct EngineHum {
    /// Fundamental frequency, Hz (spec band 30-60 Hz).
    pub base_frequency: f32,
    /// Seed for the noise-bed PRNG.
    pub seed: u32,
}

impl EngineHum {
    /// Build a hum. `base_frequency` is clamped to `[10.0, 120.0]` Hz
    /// so a decoder can never be asked for a nonsense rate.
    pub fn new(base_frequency: f32, seed: u32) -> Self {
        Self {
            base_frequency: base_frequency.clamp(10.0, 120.0),
            seed,
        }
    }

    /// Default own-ship hum: 45 Hz fundamental.
    pub fn default_hum() -> Self {
        Self::new(45.0, DEFAULT_HUM_SEED)
    }
}

/// Stateful decoder for [`EngineHum`]: sine partials from a wrapped
/// phase accumulator plus a one-pole low-passed noise bed.
pub struct EngineHumDecoder {
    phase: f32,
    lfo_phase: f32,
    lp_state: f32,
    rng_state: u32,
    base_frequency: f32,
    lp_coeff: f32,
    second_harmonic_amp: f32,
    third_harmonic_amp: f32,
    noise_amp: f32,
    sample_rate: SampleRate,
}

impl EngineHumDecoder {
    fn new(hum: &EngineHum) -> Self {
        let sample_rate = SampleRate::new(SAMPLE_RATE_HZ).unwrap();
        Self {
            phase: 0.0,
            lfo_phase: 0.0,
            lp_state: 0.0,
            rng_state: hum.seed,
            base_frequency: hum.base_frequency,
            lp_coeff: one_pole_coeff(HUM_NOISE_CUTOFF_HZ, SAMPLE_RATE_HZ as f32),
            second_harmonic_amp: db_to_linear(HUM_SECOND_HARMONIC_DB),
            third_harmonic_amp: db_to_linear(HUM_THIRD_HARMONIC_DB),
            noise_amp: db_to_linear(HUM_NOISE_DB),
            sample_rate,
        }
    }
}

impl Iterator for EngineHumDecoder {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let sample_rate = SAMPLE_RATE_HZ as f32;
        let lfo = core::f32::consts::TAU * self.lfo_phase;
        let frequency = self.base_frequency * (1.0 + HUM_LFO_DEPTH * lfo.sin());
        self.phase = (self.phase + frequency / sample_rate) % 1.0;
        self.lfo_phase = (self.lfo_phase + HUM_LFO_HZ / sample_rate) % 1.0;

        let white = xorshift32(&mut self.rng_state);
        self.lp_state += self.lp_coeff * (white - self.lp_state);

        let tau_phase = core::f32::consts::TAU * self.phase;
        let partials = tau_phase.sin()
            + self.second_harmonic_amp * (2.0 * tau_phase).sin()
            + self.third_harmonic_amp * (3.0 * tau_phase).sin();
        Some(HUM_LEVEL * partials + self.noise_amp * self.lp_state)
    }
}

impl Source for EngineHumDecoder {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        ChannelCount::new(1).unwrap()
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        // Infinite generator: cleanup is by despawn / `stop()`.
        None
    }
}

impl Decodable for EngineHum {
    type Decoder = EngineHumDecoder;

    fn decoder(&self) -> Self::Decoder {
        EngineHumDecoder::new(self)
    }
}

// ---------------------------------------------------------------------
// Thrust noise (infinite generator)
// ---------------------------------------------------------------------

/// Continuous thrust noise: white noise through a cascaded one-pole
/// low-pass (cutoff mapped from `throttle`, 200-900 Hz) with a
/// one-pole high-pass complement at 60 Hz (audio.md §2.1).
///
/// Amplitude is directly proportional to `throttle`: zero throttle is
/// silence, full throttle is the unattenuated filtered noise. The
/// cutoff is frozen into the asset at spawn time (§2.4); live
/// throttle changes belong on the sink's `volume` / `speed`.
#[derive(Asset, Debug, Clone, Copy, PartialEq, TypePath)]
pub struct ThrustNoise {
    /// Throttle in `[0.0, 1.0]`; sets both amplitude and cutoff.
    pub throttle: f32,
    /// Seed for the noise PRNG.
    pub seed: u32,
}

impl ThrustNoise {
    /// Build thrust noise, clamping `throttle` to `[0.0, 1.0]`.
    pub fn new(throttle: f32, seed: u32) -> Self {
        Self {
            throttle: throttle.clamp(0.0, 1.0),
            seed,
        }
    }

    /// Low-pass cutoff baked into this asset, Hz.
    pub fn cutoff_hz(&self) -> f32 {
        thrust_cutoff_hz(self.throttle)
    }
}

/// Stateful decoder for [`ThrustNoise`]: two cascaded one-pole
/// low-pass stages, then a high-pass formed as `x - y` from a third
/// one-pole low-pass (audio.md §2.3 complement form).
pub struct ThrustNoiseDecoder {
    lp1_state: f32,
    lp2_state: f32,
    hp_state: f32,
    rng_state: u32,
    amplitude: f32,
    lp_coeff: f32,
    hp_coeff: f32,
    sample_rate: SampleRate,
}

impl ThrustNoiseDecoder {
    fn new(thrust: &ThrustNoise) -> Self {
        let sample_rate = SampleRate::new(SAMPLE_RATE_HZ).unwrap();
        let sr = SAMPLE_RATE_HZ as f32;
        Self {
            lp1_state: 0.0,
            lp2_state: 0.0,
            hp_state: 0.0,
            rng_state: thrust.seed,
            amplitude: thrust.throttle,
            lp_coeff: one_pole_coeff(thrust_cutoff_hz(thrust.throttle), sr),
            hp_coeff: one_pole_coeff(THRUST_HIGHPASS_HZ, sr),
            sample_rate,
        }
    }
}

impl Iterator for ThrustNoiseDecoder {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let white = xorshift32(&mut self.rng_state);
        self.lp1_state += self.lp_coeff * (white - self.lp1_state);
        self.lp2_state += self.lp_coeff * (self.lp1_state - self.lp2_state);
        self.hp_state += self.hp_coeff * (self.lp2_state - self.hp_state);
        // `lp2 - hp_state` can reach +/-2 on a step, so halve it to
        // keep the output bounded by `amplitude` (<= 1.0).
        Some(0.5 * self.amplitude * (self.lp2_state - self.hp_state))
    }
}

impl Source for ThrustNoiseDecoder {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        ChannelCount::new(1).unwrap()
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl Decodable for ThrustNoise {
    type Decoder = ThrustNoiseDecoder;

    fn decoder(&self) -> Self::Decoder {
        ThrustNoiseDecoder::new(self)
    }
}

// ---------------------------------------------------------------------
// Baked one-shots (pure renderers + WAV encoding)
// ---------------------------------------------------------------------

/// Render the radar / sonar ping (§2.6): a sine chirp swept
/// exponentially from 1200 Hz to 400 Hz over 0.25 s with a faint
/// (-12 dB) second harmonic, 5 ms attack and exponential decay,
/// peak-normalised to [`BAKED_PEAK`]. Pure: no device, no state.
pub fn render_ping_samples() -> Vec<f32> {
    let count = (PING_DURATION_SECS * SAMPLE_RATE_HZ as f32).round() as usize;
    let mut samples = Vec::with_capacity(count);
    let mut phase = 0.0f32;
    for index in 0..count {
        let elapsed = index as f32 / SAMPLE_RATE_HZ as f32;
        let fraction = (elapsed / PING_DURATION_SECS).clamp(0.0, 1.0);
        // Exponential (geometric) frequency ramp.
        let frequency = PING_START_HZ * (PING_END_HZ / PING_START_HZ).powf(fraction);
        phase = (phase + frequency / SAMPLE_RATE_HZ as f32) % 1.0;
        let envelope = attack_envelope(elapsed) * (-3.0 * fraction).exp();
        let tau_phase = core::f32::consts::TAU * phase;
        samples.push(envelope * (tau_phase.sin() + db_to_linear(-12.0) * (2.0 * tau_phase).sin()));
    }
    peak_normalize(&mut samples, BAKED_PEAK);
    samples
}

/// Render a contact impact (§2.2, §2.5): low-passed noise burst plus
/// a sine thump, both under an exponential decay with a 5 ms attack,
/// peak-normalised to [`BAKED_PEAK`]. `intensity` in `[0.0, 1.0]`
/// (clamped) lowers the thump toward 50 Hz and raises the noise mix.
/// Pure and deterministic: the fixed seed makes identical intensities
/// produce identical samples.
pub fn render_impact_samples(intensity: f32) -> Vec<f32> {
    let intensity = intensity.clamp(0.0, 1.0);
    let count = (IMPACT_DURATION_SECS * SAMPLE_RATE_HZ as f32).round() as usize;
    let mut samples = Vec::with_capacity(count);
    let mut phase = 0.0f32;
    let mut rng_state = IMPACT_SEED;
    let mut lp_state = 0.0f32;
    let lp_coeff = one_pole_coeff(IMPACT_NOISE_CUTOFF_HZ, SAMPLE_RATE_HZ as f32);
    let thump_hz = IMPACT_THUMP_HZ_ZERO + intensity * (IMPACT_THUMP_HZ_FULL - IMPACT_THUMP_HZ_ZERO);
    let noise_amp = 0.35 + 0.45 * intensity;
    for index in 0..count {
        let elapsed = index as f32 / SAMPLE_RATE_HZ as f32;
        let fraction = (elapsed / IMPACT_DURATION_SECS).clamp(0.0, 1.0);
        phase = (phase + thump_hz / SAMPLE_RATE_HZ as f32) % 1.0;
        let white = xorshift32(&mut rng_state);
        lp_state += lp_coeff * (white - lp_state);
        let envelope = attack_envelope(elapsed) * (-5.0 * fraction).exp();
        samples.push(
            envelope * (0.75 * (core::f32::consts::TAU * phase).sin() + noise_amp * lp_state),
        );
    }
    peak_normalize(&mut samples, BAKED_PEAK);
    samples
}

/// Encode mono `f32` samples as a 44-byte-header 16-bit PCM WAV byte
/// vector. Samples are clamped to `[-1.0, 1.0]` before quantisation
/// to `i16` (scale 32767, rounded). Pure; no file I/O.
pub fn encode_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    // RIFF chunk header.
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    // `fmt ` chunk: PCM, mono, 16-bit.
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // audio format: PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // channels: mono
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
    bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    // `data` chunk.
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for &sample in samples {
        let quantized = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        bytes.extend_from_slice(&quantized.to_le_bytes());
    }
    bytes
}

/// Wrap rendered mono samples as an in-memory [`AudioSource`] of WAV
/// bytes at [`SAMPLE_RATE_HZ`]. Constructing the asset needs no audio
/// device; playback decodes the bytes through `rodio` (requires the
/// `wav` format feature at the Bevy layer, audio.md §1.1).
pub fn audio_source_from_samples(samples: &[f32]) -> AudioSource {
    AudioSource {
        bytes: encode_wav(samples, SAMPLE_RATE_HZ).into(),
    }
}

/// Bake the radar / sonar ping as an in-memory [`AudioSource`].
pub fn bake_ping() -> AudioSource {
    audio_source_from_samples(&render_ping_samples())
}

/// Bake an impact at [`DEFAULT_IMPACT_INTENSITY`] as an in-memory
/// [`AudioSource`]. Use [`bake_impact_with_intensity`] for a specific
/// contact intensity (audio.md §2.5).
pub fn bake_impact() -> AudioSource {
    audio_source_from_samples(&render_impact_samples(DEFAULT_IMPACT_INTENSITY))
}

/// Bake an impact at the given intensity (clamped to `[0.0, 1.0]`)
/// as an in-memory [`AudioSource`].
pub fn bake_impact_with_intensity(intensity: f32) -> AudioSource {
    audio_source_from_samples(&render_impact_samples(intensity))
}

// ---------------------------------------------------------------------
// Plugin skeleton
// ---------------------------------------------------------------------

/// Registers the procedural generators as Bevy audio assets.
///
/// Skeleton only: this registers [`EngineHum`] and [`ThrustNoise`]
/// via `add_audio_source` and adds no systems, triggers, mixer or
/// environment logic. It deliberately does **not** add
/// `bevy::audio::AudioPlugin` itself — adding the same plugin twice
/// is an error, and that plugin's `global_volume` /
/// `default_spatial_scale` are orchestrator choices.
///
/// Wiring (orchestrator, in `main.rs`):
/// 1. Enable the `audio` feature for `bevy` in the workspace
///    `Cargo.toml` (currently absent) plus `wav` if baked `AudioSource`
///    bytes are to be decoded.
/// 2. Declare `mod audio;`.
/// 3. Add `AssetPlugin`, then `bevy::audio::AudioPlugin`, then
///    `audio::AudioPlugin` (in that order; `add_audio_source`
///    requires the audio and asset plugins first).
/// 4. Spawn `AudioPlayer` entities with the generated assets and the
///    baked one-shots; drive throttle/Doppler through sink
///    `volume` / `speed` (audio.md §2.4, §4).
#[derive(Debug, Default)]
pub struct AudioPlugin;

impl Plugin for AudioPlugin {
    fn build(&self, app: &mut App) {
        app.add_audio_source::<EngineHum>()
            .add_audio_source::<ThrustNoise>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
    }

    /// Assert the 44-byte canonical WAV header describes a mono
    /// 44.1 kHz 16-bit PCM stream holding `sample_count` samples, and
    /// return the payload length implied by the header.
    fn assert_wav_header(bytes: &[u8], sample_count: usize) {
        assert!(
            bytes.len() >= 44,
            "WAV header truncated: {} bytes",
            bytes.len()
        );
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(read_u32_le(bytes, 16), 16, "fmt chunk size");
        assert_eq!(read_u16_le(bytes, 20), 1, "audio format must be PCM");
        assert_eq!(read_u16_le(bytes, 22), 1, "channel count must be mono");
        assert_eq!(read_u32_le(bytes, 24), SAMPLE_RATE_HZ);
        assert_eq!(read_u32_le(bytes, 28), SAMPLE_RATE_HZ * 2, "byte rate");
        assert_eq!(read_u16_le(bytes, 32), 2, "block align");
        assert_eq!(read_u16_le(bytes, 34), 16, "bits per sample");
        assert_eq!(&bytes[36..40], b"data");
        let data_len = read_u32_le(bytes, 40) as usize;
        assert_eq!(data_len, sample_count * 2, "data chunk size");
        assert_eq!(
            read_u32_le(bytes, 4) as usize,
            36 + data_len,
            "RIFF chunk size"
        );
        assert_eq!(bytes.len(), 44 + data_len, "trailing bytes after data");
    }

    fn assert_finite_and_bounded(samples: impl IntoIterator<Item = f32>) {
        for (index, sample) in samples.into_iter().enumerate() {
            assert!(sample.is_finite(), "non-finite sample at {index}: {sample}");
            assert!(
                sample.abs() <= 1.0,
                "sample out of [-1, 1] at {index}: {sample}"
            );
        }
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let mean_square = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
        mean_square.sqrt()
    }

    #[test]
    fn engine_hum_samples_are_finite_and_bounded() {
        let mut decoder = EngineHum::default_hum().decoder();
        let samples: Vec<f32> = decoder.by_ref().take(4_410).collect();
        assert_eq!(samples.len(), 4_410);
        assert_finite_and_bounded(samples.iter().copied());
        assert!(
            samples.iter().any(|&s| s.abs() > 0.1),
            "hum is unexpectedly quiet"
        );
    }

    #[test]
    fn engine_hum_default_is_in_spec_band() {
        assert!((30.0..=60.0).contains(&EngineHum::default_hum().base_frequency));
    }

    #[test]
    fn thrust_noise_samples_are_finite_and_bounded() {
        let mut decoder = ThrustNoise::new(1.0, 0x1234_5678).decoder();
        let samples: Vec<f32> = decoder.by_ref().take(4_410).collect();
        assert_eq!(samples.len(), 4_410);
        assert_finite_and_bounded(samples.iter().copied());
    }

    #[test]
    fn thrust_noise_amplitude_scales_with_throttle() {
        let low: Vec<f32> = ThrustNoise::new(0.1, 42).decoder().take(4_410).collect();
        let high: Vec<f32> = ThrustNoise::new(1.0, 42).decoder().take(4_410).collect();
        assert!(rms(&low) > 0.0, "low throttle should still be audible");
        assert!(
            rms(&high) > 2.0 * rms(&low),
            "rms low={} high={}",
            rms(&low),
            rms(&high)
        );
        // Amplitude is directly proportional, so zero throttle is silent.
        let idle: Vec<f32> = ThrustNoise::new(0.0, 42).decoder().take(1_000).collect();
        assert!(idle.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn thrust_cutoff_scales_with_throttle() {
        assert_eq!(thrust_cutoff_hz(0.0), THRUST_CUTOFF_MIN_HZ);
        assert_eq!(thrust_cutoff_hz(0.5), 550.0);
        assert_eq!(thrust_cutoff_hz(1.0), THRUST_CUTOFF_MAX_HZ);
        assert_eq!(thrust_cutoff_hz(-1.0), THRUST_CUTOFF_MIN_HZ);
        assert_eq!(thrust_cutoff_hz(2.0), THRUST_CUTOFF_MAX_HZ);
        assert_eq!(ThrustNoise::new(0.5, 1).cutoff_hz(), 550.0);
    }

    #[test]
    fn decoders_are_infinite_mono_streams() {
        let hum = EngineHum::default_hum().decoder();
        assert_eq!(hum.channels().get(), 1);
        assert_eq!(hum.sample_rate().get(), SAMPLE_RATE_HZ);
        assert_eq!(hum.total_duration(), None);
        assert_eq!(hum.current_span_len(), None);

        let thrust = ThrustNoise::new(0.5, 7).decoder();
        assert_eq!(thrust.channels().get(), 1);
        assert_eq!(thrust.sample_rate().get(), SAMPLE_RATE_HZ);
        assert_eq!(thrust.total_duration(), None);
        assert_eq!(thrust.current_span_len(), None);
    }

    #[test]
    fn ping_wav_header_parses() {
        let ping = bake_ping();
        let expected = (PING_DURATION_SECS * SAMPLE_RATE_HZ as f32).round() as usize;
        assert_eq!(expected, 11_025);
        assert_wav_header(&ping.bytes, expected);
    }

    #[test]
    fn ping_samples_are_finite_bounded_and_peak_normalised() {
        let samples = render_ping_samples();
        assert_eq!(samples.len(), 11_025);
        assert_finite_and_bounded(samples.iter().copied());
        let peak = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!((peak - BAKED_PEAK).abs() < 1e-6, "peak {peak}");
    }

    #[test]
    fn ping_render_is_deterministic() {
        assert_eq!(render_ping_samples(), render_ping_samples());
        assert_eq!(bake_ping().bytes, bake_ping().bytes);
    }

    #[test]
    fn impact_wav_header_parses_and_samples_are_bounded() {
        let impact = bake_impact();
        let expected = (IMPACT_DURATION_SECS * SAMPLE_RATE_HZ as f32).round() as usize;
        assert_eq!(expected, 17_640);
        assert_wav_header(&impact.bytes, expected);

        let samples = render_impact_samples(DEFAULT_IMPACT_INTENSITY);
        assert_eq!(samples.len(), expected);
        assert_finite_and_bounded(samples.iter().copied());
        let peak = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(peak <= BAKED_PEAK + 1e-6, "peak {peak}");
    }

    #[test]
    fn impact_render_is_deterministic_and_intensity_dependent() {
        assert_eq!(render_impact_samples(0.25), render_impact_samples(0.25));
        assert_ne!(render_impact_samples(0.25), render_impact_samples(0.9));
        assert_eq!(
            bake_impact_with_intensity(0.25).bytes,
            bake_impact_with_intensity(0.25).bytes
        );
    }

    #[test]
    fn encode_wav_round_trips_header_fields() {
        let bytes = encode_wav(&[0.0, 0.5, -0.5, 1.0, -1.0], 8_000);
        assert_wav_header_for_rate(&bytes, 8_000, 5);
    }

    fn assert_wav_header_for_rate(bytes: &[u8], sample_rate: u32, sample_count: usize) {
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(read_u32_le(bytes, 24), sample_rate);
        assert_eq!(read_u32_le(bytes, 28), sample_rate * 2);
        assert_eq!(read_u32_le(bytes, 40) as usize, sample_count * 2);
        assert_eq!(bytes.len(), 44 + sample_count * 2);
    }
}
