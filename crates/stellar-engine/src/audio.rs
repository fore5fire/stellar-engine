//! Engine-side audio policy skeleton (Bevy 0.20.1).
//!
//! The sample generators and baked one-shots live in the demo/content layer.
//! This module deliberately owns only presentation state and mixing policy:
//! it does not depend on demo types or physics types. The orchestrator will
//! declare this module and add [`AudioPlugin`] after Bevy's own audio plugin.
//!
//! [`mix_engine_audio`] handles two kinds of engine emitters:
//!
//! * non-spatial sinks are the listener's own hum and thrust and receive
//!   own-ship gain (their playback rate remains content-controlled);
//! * spatial sinks use the exterior gate/gain and the Doppler factor derived
//!   from the supplied radial velocity.
//!
//! The single radial-velocity input is intentionally a skeleton input. A
//! physics adapter will later supply per-emitter values from authoritative
//! f64 state; transforms must not be used for that calculation.

use bevy::{
    audio::{AudioSink, AudioSinkPlayback, SpatialAudioSink, Volume},
    prelude::{App, Component, Plugin, Query, Res, Resource, Update},
};

/// Speed of sound in air, used as the default Doppler medium.
pub const DEFAULT_SOUND_SPEED_M_S: f64 = 343.0;
/// Ignore radial motion below this speed to avoid pitch jitter.
pub const DOPPLER_DEAD_BAND_M_S: f64 = 0.5;
/// Lower clamp for the playback-rate/Doppler factor.
pub const MIN_DOPPLER_FACTOR: f32 = 0.5;
/// Upper clamp for the playback-rate/Doppler factor.
pub const MAX_DOPPLER_FACTOR: f32 = 2.0;

/// Default interior bus attenuation from the audio research brief.
pub const INTERIOR_BUS_DB: f32 = -6.0;
/// Default spatial/exterior bus attenuation from the audio research brief.
pub const EXTERIOR_BUS_DB: f32 = -9.0;

/// Presentation-only input for the procedural engine audio mixer.
///
/// Levels are unitless and are clamped to `[0, 1]` by the mixing helpers.
/// `exterior_level` is the medium gate/density factor: zero silences exterior
/// sources in vacuum, while one allows them at full level. Bus gains are
/// authored in decibels and converted only when calculating sink gain.
///
/// The actual procedural decoder assets remain owned by the content layer;
/// registering this resource does not require or duplicate those generators.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct ProceduralAudio {
    /// Own-ship engine-hum level.
    pub hum_level: f32,
    /// Own-ship thrust level.
    pub thrust_level: f32,
    /// Exterior medium gate/density, where zero is vacuum silence.
    pub exterior_level: f32,
    /// Source-minus-listener radial velocity; positive means approaching.
    pub radial_velocity_m_s: f64,
    /// Sound speed in the propagation medium.
    pub sound_speed_m_s: f64,
    /// Interior bus gain in decibels.
    pub interior_bus_db: f32,
    /// Spatial/exterior bus gain in decibels.
    pub exterior_bus_db: f32,
}

impl Default for ProceduralAudio {
    fn default() -> Self {
        Self {
            hum_level: 0.0,
            thrust_level: 0.0,
            exterior_level: 0.0,
            radial_velocity_m_s: 0.0,
            sound_speed_m_s: DEFAULT_SOUND_SPEED_M_S,
            interior_bus_db: INTERIOR_BUS_DB,
            exterior_bus_db: EXTERIOR_BUS_DB,
        }
    }
}

impl ProceduralAudio {
    /// Update the two own-ship engine levels, clamping them to `[0, 1]`.
    pub fn set_engine_levels(&mut self, hum_level: f32, thrust_level: f32) {
        self.hum_level = unit_level(hum_level);
        self.thrust_level = unit_level(thrust_level);
    }
}

/// Identifies the engine sound attached to an audio entity.
///
/// Attach this component to an entity with Bevy's `AudioPlayer`; the sink is
/// inserted by Bevy after playback starts. The sink type determines whether
/// the emitter is treated as own-ship (non-spatial) or exterior (spatial).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineAudioChannel {
    Hum,
    Thrust,
}

/// Convert decibels to a linear amplitude ratio.
///
/// NaN is mapped to silence rather than allowing it to contaminate a sink.
/// Finite values follow the usual `10^(dB/20)` relationship.
pub fn db_to_linear(db: f32) -> f32 {
    if db.is_nan() {
        0.0
    } else {
        10.0f32.powf(db / 20.0)
    }
}

/// Clamp a unit-level control and apply a decibel bus gain.
///
/// The result is clamped to `[0, 1]` so a mixer cannot create clipping by
/// combining a hot source with a positive bus gain. Non-finite levels are
/// handled conservatively: NaN and negative infinity are silent, while
/// positive infinity saturates at full level.
pub fn engine_gain(level: f32, bus_db: f32) -> f32 {
    let gain = unit_level(level) * db_to_linear(bus_db);
    if gain.is_nan() {
        // This can only arise from an extreme input such as 0 * +infinity.
        0.0
    } else {
        gain.clamp(0.0, 1.0)
    }
}

/// Compute a clamped Doppler playback-rate factor.
///
/// `radial_velocity_m_s` is source velocity minus listener velocity projected
/// onto the line of sight, so positive values approach and negative values
/// recede. The formula is `c / (c - v_radial)`. Motion inside the dead band,
/// invalid media, and non-finite input produce no pitch shift. Approaching
/// motion at or beyond the sound speed saturates at [`MAX_DOPPLER_FACTOR`].
pub fn doppler_factor(radial_velocity_m_s: f64, sound_speed_m_s: f64) -> f32 {
    if !radial_velocity_m_s.is_finite()
        || !sound_speed_m_s.is_finite()
        || sound_speed_m_s <= 0.0
        || radial_velocity_m_s.abs() < DOPPLER_DEAD_BAND_M_S
    {
        return 1.0;
    }

    let denominator = sound_speed_m_s - radial_velocity_m_s;
    if denominator <= 0.0 {
        return MAX_DOPPLER_FACTOR;
    }

    let factor = sound_speed_m_s / denominator;
    if factor.is_nan() {
        1.0
    } else {
        factor.clamp(MIN_DOPPLER_FACTOR as f64, MAX_DOPPLER_FACTOR as f64) as f32
    }
}

/// Mix engine hum and thrust onto Bevy audio sinks.
///
/// Non-spatial sinks receive own-ship gain; their playback rate is left to
/// the content/throttle layer. Spatial sinks additionally receive the
/// exterior gate and Doppler speed. No sink is
/// required for this system to run, which keeps headless/no-device apps safe.
pub fn mix_engine_audio(
    audio: Res<ProceduralAudio>,
    mut own_ships: Query<(&mut AudioSink, &EngineAudioChannel)>,
    mut exterior: Query<(&mut SpatialAudioSink, &EngineAudioChannel)>,
) {
    let own_hum = engine_gain(audio.hum_level, audio.interior_bus_db);
    let own_thrust = engine_gain(audio.thrust_level, audio.interior_bus_db);

    for (mut sink, channel) in &mut own_ships {
        let gain = match channel {
            EngineAudioChannel::Hum => own_hum,
            EngineAudioChannel::Thrust => own_thrust,
        };
        sink.set_volume(Volume::Linear(gain));
        // Own-ship sounds are structure-conducted/interior, not airborne.
        // Do not overwrite their playback rate here: throttle pitch is a
        // content-layer control, while Doppler belongs to spatial emitters.
    }

    let exterior_gate = unit_level(audio.exterior_level);
    let spatial_hum =
        (engine_gain(audio.hum_level, audio.exterior_bus_db) * exterior_gate).clamp(0.0, 1.0);
    let spatial_thrust =
        (engine_gain(audio.thrust_level, audio.exterior_bus_db) * exterior_gate).clamp(0.0, 1.0);
    let doppler = doppler_factor(audio.radial_velocity_m_s, audio.sound_speed_m_s);

    for (mut sink, channel) in &mut exterior {
        let gain = match channel {
            EngineAudioChannel::Hum => spatial_hum,
            EngineAudioChannel::Thrust => spatial_thrust,
        };
        sink.set_volume(Volume::Linear(gain));
        sink.set_speed(doppler);
    }
}

/// Engine audio plugin skeleton.
///
/// This registers [`ProceduralAudio`] and adds [`mix_engine_audio`] to
/// `Update`. It intentionally does **not** add `bevy::audio::AudioPlugin`;
/// the orchestrator must add Bevy's plugin first so asset/sink playback is
/// available. The demo/content layer remains responsible for procedural
/// decoder asset registration and for supplying engine state to the resource.
#[derive(Debug, Default)]
pub struct AudioPlugin;

impl Plugin for AudioPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ProceduralAudio>()
            .add_systems(Update, mix_engine_audio);
    }
}

fn unit_level(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1.0e-5,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn decibel_conversion_uses_amplitude_ratio() {
        assert_close(db_to_linear(0.0), 1.0);
        assert_close(db_to_linear(-20.0), 0.1);
        assert_close(db_to_linear(-6.0), 0.501_187_2);
        assert_eq!(db_to_linear(f32::NAN), 0.0);
    }

    #[test]
    fn engine_gain_clamps_level_and_bus_output() {
        assert_eq!(engine_gain(0.0, 0.0), 0.0);
        assert_close(engine_gain(0.5, 0.0), 0.5);
        assert_close(engine_gain(1.0, -20.0), 0.1);
        assert_eq!(engine_gain(-1.0, 0.0), 0.0);
        assert_eq!(engine_gain(2.0, 0.0), 1.0);
        assert_eq!(engine_gain(1.0, 20.0), 1.0);
        assert_eq!(engine_gain(f32::NAN, 0.0), 0.0);
    }

    #[test]
    fn doppler_factor_matches_approach_and_recession() {
        assert_eq!(doppler_factor(0.0, DEFAULT_SOUND_SPEED_M_S), 1.0);
        assert_close(
            doppler_factor(DEFAULT_SOUND_SPEED_M_S / 2.0, DEFAULT_SOUND_SPEED_M_S),
            2.0,
        );
        assert_close(
            doppler_factor(-DEFAULT_SOUND_SPEED_M_S / 2.0, DEFAULT_SOUND_SPEED_M_S),
            2.0 / 3.0,
        );
    }

    #[test]
    fn doppler_factor_dead_band_and_clamps_are_safe() {
        assert_eq!(doppler_factor(0.49, DEFAULT_SOUND_SPEED_M_S), 1.0);
        assert_eq!(doppler_factor(-0.49, DEFAULT_SOUND_SPEED_M_S), 1.0);
        assert_eq!(doppler_factor(1_000.0, DEFAULT_SOUND_SPEED_M_S), 2.0);
        assert_eq!(doppler_factor(-1_000.0, DEFAULT_SOUND_SPEED_M_S), 0.5);
        assert_eq!(doppler_factor(10.0, 0.0), 1.0);
        assert_eq!(doppler_factor(f64::NAN, DEFAULT_SOUND_SPEED_M_S), 1.0);
    }

    #[test]
    fn resource_defaults_are_vacuum_silent_and_use_air() {
        let audio = ProceduralAudio::default();
        assert_eq!(audio.hum_level, 0.0);
        assert_eq!(audio.thrust_level, 0.0);
        assert_eq!(audio.exterior_level, 0.0);
        assert_eq!(audio.sound_speed_m_s, DEFAULT_SOUND_SPEED_M_S);
    }

    #[test]
    fn engine_level_setter_clamps_controls() {
        let mut audio = ProceduralAudio::default();
        audio.set_engine_levels(-1.0, 2.0);
        assert_eq!(audio.hum_level, 0.0);
        assert_eq!(audio.thrust_level, 1.0);
    }
}
