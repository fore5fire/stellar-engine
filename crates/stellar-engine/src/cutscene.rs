//! Cutscene timeline data model — pure, Bevy-free, no systems.
//!
//! This module is the data + sampler half of `docs/research/cutscenes.md`
//! §2/§6 (phase 1: frozen camera + dialogue cues). It deliberately
//! contains no Bevy types, no systems, and no writes to physics state:
//! [`camera_at`] only *reads* [`PhysicsWorld`] and returns a pose in
//! barycentric f64, which the presentation layer converts exactly once
//! through [`FrameOrigin::to_local`](crate::render::frame_origin::FrameOrigin::to_local)
//! — the same subtract-in-f64-then-cast-per-component rule used for
//! body transforms. The demo/demo wiring (tag → `BodyId` resolution,
//! cutscene clock, `step_physics` gating, skip, dialogue sessions) is
//! not part of this module.
//!
//! # Status
//!
//! Not yet registered in `lib.rs` (wiring is a separate step), so this
//! file is currently only checked with `rustfmt --edition 2024 --check`
//! and its unit tests run once `pub mod cutscene;` is added.
//!
//! # Model decisions (vs. the research brief)
//!
//! * Anchors are [`BodyId`]s, per the task spec. The brief (§2.2, §6.1)
//!   prefers stable string tags (`ship:player`) resolved at play time;
//!   that resolution belongs in the demo wiring layer, which must map
//!   tags to `BodyId`s before constructing a [`Timeline`] (or the
//!   loader must do so). Sampling here therefore never guesses.
//! * Shots are **cuts only**: no `blend_s`. Blend support is deferred
//!   wiring (brief §2.3), not silently dropped — there is no field for
//!   it yet.
//! * Interpolation is per-shot (`linear` or `smoothstep`) and applies
//!   to the position/look offsets. Each bracketing keyframe is resolved
//!   against the live world at sample time (anchor position read fresh,
//!   never cached), then the two *absolute* f64 poses are interpolated.
//!   A shot whose keyframes use different anchors therefore still
//!   follows both bodies; with a single anchor this equals offset
//!   interpolation plus anchor motion.
//! * Preconditions (enforced by a future validator, brief §6.2, not by
//!   this module): shots sorted by `from`, keyframes strictly
//!   increasing in `t` within a shot, keyframe times inside the shot's
//!   `[from, to]`. Sampling is defensive about `t` (see below) but
//!   unsorted input is not re-sorted.
//!
//! # Sampling contract
//!
//! * `camera_at` returns `None` for `NaN` `t`, for `t` before the first
//!   shot, after the last shot, in a gap between shots, or when a
//!   bracketing keyframe's anchor is absent from the world.
//! * Within a shot, `t` before the first keyframe clamps to the first
//!   keyframe and `t` after the last clamps to the last. Shots are
//!   half-open `[from, to)` except the last shot, which includes its
//!   `to`, so a boundary belongs to the incoming shot.

use crate::physics::{BodyId, PhysicsWorld, Vec3d};
use serde::{Deserialize, Serialize};

/// Schema version written by current content. Older/missing values are
/// accepted on load (defaulted); a validator should reject unknowns.
fn default_schema_version() -> u32 {
    1
}

/// Interpolation rule for the segments of one camera shot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Interpolation {
    /// Constant rate: `alpha` maps straight through.
    #[default]
    Linear,
    /// Cubic smoothstep (`3a² - 2a³`): zero slope at both ends.
    #[serde(alias = "ease-in-out")]
    Smoothstep,
}

impl Interpolation {
    /// Eases a segment fraction. `alpha` is clamped to `[0.0, 1.0]`.
    pub fn apply(self, alpha: f64) -> f64 {
        let a = alpha.clamp(0.0, 1.0);
        match self {
            Self::Linear => a,
            Self::Smoothstep => a * a * (3.0 - 2.0 * a),
        }
    }
}

/// One camera keyframe: an anchor-relative pose at time `t` (seconds,
/// on the cutscene clock). Absolute barycentric pose is
/// `anchor.position + offset` at the moment of sampling.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraKeyframe {
    /// Cutscene-clock time of this keyframe.
    pub t: f64,
    /// Body whose live position anchors this keyframe.
    pub anchor: BodyId,
    /// Camera offset from the anchor, barycentric axes, metres.
    pub position_offset_m: Vec3d,
    /// Look-target offset from the anchor, barycentric axes, metres.
    pub look_offset_m: Vec3d,
    /// Optional field of view in degrees; interpolated linearly
    /// (not eased) and clamped to `[30, 120]` when sampled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov_deg: Option<f64>,
}

/// A camera shot: keyframes sampled over `[from, to]` on the cutscene
/// clock. Keyframes must be strictly increasing in `t`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraShot {
    /// Start of the shot window (inclusive).
    pub from: f64,
    /// End of the shot window (exclusive, except for the last shot).
    pub to: f64,
    /// Keyframes, strictly increasing in `t`.
    pub keyframes: Vec<CameraKeyframe>,
    /// Interpolation for every segment of this shot.
    #[serde(default)]
    pub interpolation: Interpolation,
}

/// One dialogue cue: shown on the cutscene clock while
/// `time <= t < time + duration_s`. `text_id` is an opaque key resolved
/// by the dialogue/presentation layer (brief §4); this module never
/// interprets it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DialogueCue {
    /// Cutscene-clock time the cue starts (JSON alias: `"at"`).
    #[serde(alias = "at")]
    pub time: f64,
    /// How long the cue stays active, seconds. `<= 0` is never active.
    pub duration_s: f64,
    /// Speaker tag (e.g. `"npc.mara"`), opaque to this module.
    pub speaker: String,
    /// Opaque dialogue text id resolved by the dialogue layer.
    pub text_id: String,
}

impl DialogueCue {
    /// Exclusive end of the cue's active window.
    pub fn end(&self) -> f64 {
        self.time + self.duration_s
    }
}

/// The tracks of a [`Timeline`]. Tracks are sampled independently;
/// only `camera` is mandatory for a meaningful cutscene, and an empty
/// timeline simply never yields a pose or a cue.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tracks {
    #[serde(default)]
    pub camera: Vec<CameraShot>,
    #[serde(default)]
    pub dialogue: Vec<DialogueCue>,
}

/// A cutscene timeline: pure JSON data sampled by [`camera_at`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Timeline {
    /// Stable content id (e.g. `"veyra_dock.intro"`).
    pub id: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub tracks: Tracks,
}

impl Timeline {
    /// Parses a timeline from JSON.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// Serialises this timeline to JSON.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Total duration in seconds: the latest of the last camera shot's
    /// `to` and the last dialogue cue's end. `0.0` for an empty
    /// timeline. Never authored separately, so it cannot disagree
    /// with the tracks (brief §2.3).
    pub fn duration(&self) -> f64 {
        let mut end = 0.0_f64;
        for shot in &self.tracks.camera {
            end = end.max(shot.to);
        }
        for cue in &self.tracks.dialogue {
            end = end.max(cue.end());
        }
        end
    }

    /// Dialogue cues active at cutscene-clock time `t`
    /// (`time <= t < time + duration_s`), in track order.
    pub fn cues_at(&self, t: f64) -> Vec<&DialogueCue> {
        self.tracks
            .dialogue
            .iter()
            .filter(|cue| cue.time <= t && t < cue.end())
            .collect()
    }
}

/// A sampled camera pose in barycentric f64 space.
///
/// The presentation layer converts both vectors through
/// `FrameOrigin::to_local` (subtract the origin in f64, then cast each
/// component to `f32` once) — see [`CameraPose::to_local`], which
/// implements exactly that rule without a Bevy dependency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    /// Barycentric camera position, metres.
    pub position: Vec3d,
    /// Barycentric look target, metres.
    pub look_target: Vec3d,
    /// Interpolated field of view, degrees, clamped to `[30, 120]`.
    pub fov_deg: Option<f64>,
}

impl CameraPose {
    /// Converts both barycentric positions to local `f32` coordinates
    /// relative to `origin`, using the [`FrameOrigin`](crate::render::frame_origin::FrameOrigin)
    /// rule: subtraction in f64 first, then one `as f32` cast per
    /// component. Returns `(position, look_target)`.
    pub fn to_local(&self, origin: Vec3d) -> ([f32; 3], [f32; 3]) {
        let p = self.position - origin;
        let l = self.look_target - origin;
        (
            [p.x as f32, p.y as f32, p.z as f32],
            [l.x as f32, l.y as f32, l.z as f32],
        )
    }
}

/// Samples the camera at cutscene-clock time `t` against the live
/// `world`. Pure: reads physics state, never mutates it, and caches
/// nothing — every call re-resolves anchors, so the camera follows a
/// moving body exactly as the physics state moves.
///
/// Returns `None` outside the camera tracks (before the first shot,
/// after the last, in a gap, or `NaN`), and when a bracketing
/// keyframe's anchor is missing from `world`. Within a shot, `t`
/// clamps to the shot's keyframe range.
pub fn camera_at(timeline: &Timeline, t: f64, world: &PhysicsWorld) -> Option<CameraPose> {
    if !t.is_finite() {
        return None;
    }
    let shots = &timeline.tracks.camera;
    for (index, shot) in shots.iter().enumerate() {
        if shot.keyframes.is_empty() {
            continue;
        }
        let is_last = index + 1 == shots.len();
        if t >= shot.from && (t < shot.to || (is_last && t == shot.to)) {
            return shot_pose(shot, t, world);
        }
    }
    None
}

/// Resolves one keyframe against the live world, or `None` if its
/// anchor is absent.
fn resolve_keyframe(keyframe: &CameraKeyframe, world: &PhysicsWorld) -> Option<CameraPose> {
    let anchor_pos = world.get(keyframe.anchor)?.position;
    Some(CameraPose {
        position: anchor_pos + keyframe.position_offset_m,
        look_target: anchor_pos + keyframe.look_offset_m,
        fov_deg: keyframe.fov_deg.map(clamp_fov),
    })
}

/// Interpolates a field-of-view value into the validated range.
fn clamp_fov(fov_deg: f64) -> f64 {
    fov_deg.clamp(30.0, 120.0)
}

fn shot_pose(shot: &CameraShot, t: f64, world: &PhysicsWorld) -> Option<CameraPose> {
    let keyframes = &shot.keyframes;
    let first = &keyframes[0];
    let last = &keyframes[keyframes.len() - 1];
    // Clamp within the shot to the keyframe range.
    if keyframes.len() == 1 || t <= first.t {
        return resolve_keyframe(first, world);
    }
    if t >= last.t {
        return resolve_keyframe(last, world);
    }
    for pair in keyframes.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.t <= t && t <= b.t {
            let alpha = if b.t > a.t {
                ((t - a.t) / (b.t - a.t)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pose_a = resolve_keyframe(a, world)?;
            let pose_b = resolve_keyframe(b, world)?;
            let eased = shot.interpolation.apply(alpha);
            return Some(CameraPose {
                position: pose_a.position.lerp(pose_b.position, eased),
                look_target: pose_a.look_target.lerp(pose_b.look_target, eased),
                fov_deg: match (pose_a.fov_deg, pose_b.fov_deg) {
                    (Some(x), Some(y)) => Some(clamp_fov(x + (y - x) * alpha)),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                },
            });
        }
    }
    // Unreachable for sorted keyframes with first.t < t < last.t;
    // stay defensive rather than panic.
    resolve_keyframe(last, world)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics::{Body, Kind};

    const ANCHOR: BodyId = BodyId(1);

    fn world_with_anchor(pos: Vec3d) -> PhysicsWorld {
        let mut body = Body::new(ANCHOR, "anchor", Kind::Other, 1.0, 1.0);
        body.position = pos;
        let mut world = PhysicsWorld::new();
        world.add(body);
        world
    }

    fn keyframe(t: f64, position_offset_m: Vec3d, look_offset_m: Vec3d) -> CameraKeyframe {
        CameraKeyframe {
            t,
            anchor: ANCHOR,
            position_offset_m,
            look_offset_m,
            fov_deg: None,
        }
    }

    fn two_keyframe_timeline(interpolation: Interpolation) -> Timeline {
        Timeline {
            id: "test.two_keyframe".to_string(),
            schema_version: 1,
            tracks: Tracks {
                camera: vec![CameraShot {
                    from: 0.0,
                    to: 4.0,
                    keyframes: vec![
                        keyframe(0.0, Vec3d::ZERO, Vec3d::ZERO),
                        keyframe(
                            4.0,
                            Vec3d::new(100.0, 200.0, 300.0),
                            Vec3d::new(10.0, 20.0, 30.0),
                        ),
                    ],
                    interpolation,
                }],
                dialogue: Vec::new(),
            },
        }
    }

    #[test]
    fn linear_interpolation_between_keyframes() {
        let timeline = two_keyframe_timeline(Interpolation::Linear);
        // Anchor far from the barycentre: offsets must still resolve
        // against the live anchor, not absolute coordinates.
        let world = world_with_anchor(Vec3d::new(1.0e9, -4.0e8, 7.0e8));

        let at_start = camera_at(&timeline, 0.0, &world).unwrap();
        assert_eq!(at_start.position, Vec3d::new(1.0e9, -4.0e8, 7.0e8));
        assert_eq!(at_start.look_target, Vec3d::new(1.0e9, -4.0e8, 7.0e8));

        let mid = camera_at(&timeline, 1.0, &world).unwrap();
        assert_eq!(
            mid.position,
            Vec3d::new(1.0e9 + 25.0, -4.0e8 + 50.0, 7.0e8 + 75.0)
        );
        assert_eq!(
            mid.look_target,
            Vec3d::new(1.0e9 + 2.5, -4.0e8 + 5.0, 7.0e8 + 7.5)
        );

        let at_end = camera_at(&timeline, 4.0, &world).unwrap();
        assert_eq!(
            at_end.position,
            Vec3d::new(1.0e9 + 100.0, -4.0e8 + 200.0, 7.0e8 + 300.0)
        );
        assert_eq!(
            at_end.look_target,
            Vec3d::new(1.0e9 + 10.0, -4.0e8 + 20.0, 7.0e8 + 30.0)
        );
    }

    #[test]
    fn smoothstep_interpolation_eases_segment() {
        let timeline = two_keyframe_timeline(Interpolation::Smoothstep);
        let world = world_with_anchor(Vec3d::ZERO);
        // alpha 0.25 -> smoothstep 0.15625.
        let pose = camera_at(&timeline, 1.0, &world).unwrap();
        assert_eq!(pose.position.x, 100.0 * 0.15625);
        // Midpoint is unchanged by symmetric easing.
        let mid = camera_at(&timeline, 2.0, &world).unwrap();
        assert_eq!(mid.position.x, 50.0);
    }

    #[test]
    fn anchor_resolution_follows_a_moving_body() {
        let timeline = two_keyframe_timeline(Interpolation::Linear);
        let mut world = world_with_anchor(Vec3d::ZERO);
        let before = camera_at(&timeline, 2.0, &world).unwrap();

        // Move the anchor between calls; the same `t` must follow it
        // exactly, proving nothing was cached.
        world.get_mut(ANCHOR).unwrap().position = Vec3d::new(1000.0, -200.0, 50.0);
        let after = camera_at(&timeline, 2.0, &world).unwrap();

        assert_eq!(
            after.position - before.position,
            Vec3d::new(1000.0, -200.0, 50.0)
        );
        assert_eq!(
            after.look_target - before.look_target,
            Vec3d::new(1000.0, -200.0, 50.0)
        );
        // Sampling must not mutate physics state.
        assert_eq!(
            world.get(ANCHOR).unwrap().position,
            Vec3d::new(1000.0, -200.0, 50.0)
        );
    }

    #[test]
    fn missing_anchor_returns_none() {
        let timeline = two_keyframe_timeline(Interpolation::Linear);
        let empty = PhysicsWorld::new();
        assert!(camera_at(&timeline, 2.0, &empty).is_none());
    }

    #[test]
    fn dialogue_cue_window_is_half_open() {
        let timeline = Timeline {
            id: "test.cues".to_string(),
            schema_version: 1,
            tracks: Tracks {
                camera: vec![CameraShot {
                    from: 0.0,
                    to: 2.0,
                    keyframes: vec![keyframe(0.0, Vec3d::ZERO, Vec3d::ZERO)],
                    interpolation: Interpolation::Linear,
                }],
                dialogue: vec![
                    DialogueCue {
                        time: 1.0,
                        duration_s: 1.0,
                        speaker: "npc.mara".to_string(),
                        text_id: "test.cues.first".to_string(),
                    },
                    DialogueCue {
                        time: 2.0,
                        duration_s: 1.0,
                        speaker: "npc.mara".to_string(),
                        text_id: "test.cues.second".to_string(),
                    },
                ],
            },
        };

        assert!(timeline.cues_at(-1.0).is_empty());
        assert!(timeline.cues_at(0.999).is_empty());
        assert_eq!(
            timeline
                .cues_at(1.0)
                .iter()
                .map(|c| c.text_id.as_str())
                .collect::<Vec<_>>(),
            ["test.cues.first"]
        );
        assert_eq!(
            timeline
                .cues_at(1.999)
                .iter()
                .map(|c| c.text_id.as_str())
                .collect::<Vec<_>>(),
            ["test.cues.first"]
        );
        // End is exclusive: the second cue takes over at exactly 2.0.
        assert_eq!(
            timeline
                .cues_at(2.0)
                .iter()
                .map(|c| c.text_id.as_str())
                .collect::<Vec<_>>(),
            ["test.cues.second"]
        );
        assert!(timeline.cues_at(3.0).is_empty());
        // Duration derives from the latest track end (cue at 3.0
        // beats the camera shot ending at 2.0).
        assert_eq!(timeline.duration(), 3.0);
    }

    #[test]
    fn out_of_range_returns_none_and_within_shot_clamps() {
        // Shot window [0, 10] but keyframes only span [2, 4].
        let timeline = Timeline {
            id: "test.clamp".to_string(),
            schema_version: 1,
            tracks: Tracks {
                camera: vec![CameraShot {
                    from: 0.0,
                    to: 10.0,
                    keyframes: vec![
                        keyframe(2.0, Vec3d::new(10.0, 0.0, 0.0), Vec3d::ZERO),
                        keyframe(4.0, Vec3d::new(20.0, 0.0, 0.0), Vec3d::ZERO),
                    ],
                    interpolation: Interpolation::Linear,
                }],
                dialogue: Vec::new(),
            },
        };
        let world = world_with_anchor(Vec3d::ZERO);

        assert!(camera_at(&timeline, -0.1, &world).is_none());
        assert!(camera_at(&timeline, 10.1, &world).is_none());
        assert!(camera_at(&timeline, f64::NAN, &world).is_none());

        // Before the first keyframe: clamp to it.
        assert_eq!(camera_at(&timeline, 0.0, &world).unwrap().position.x, 10.0);
        assert_eq!(camera_at(&timeline, 1.0, &world).unwrap().position.x, 10.0);
        // After the last keyframe (still inside the shot): clamp.
        assert_eq!(camera_at(&timeline, 10.0, &world).unwrap().position.x, 20.0);
    }

    #[test]
    fn gap_between_shots_returns_none() {
        let shot = |from: f64, to: f64| CameraShot {
            from,
            to,
            keyframes: vec![keyframe(from, Vec3d::ZERO, Vec3d::ZERO)],
            interpolation: Interpolation::Linear,
        };
        let timeline = Timeline {
            id: "test.gap".to_string(),
            schema_version: 1,
            tracks: Tracks {
                camera: vec![shot(0.0, 2.0), shot(4.0, 6.0)],
                dialogue: Vec::new(),
            },
        };
        let world = world_with_anchor(Vec3d::ZERO);
        assert!(camera_at(&timeline, 1.0, &world).is_some());
        assert!(camera_at(&timeline, 3.0, &world).is_none());
        // Boundary belongs to the incoming shot.
        assert!(camera_at(&timeline, 4.0, &world).is_some());
        assert!(camera_at(&timeline, 6.0, &world).is_some());
        assert!(camera_at(&timeline, 6.1, &world).is_none());
    }

    #[test]
    fn empty_timeline_has_zero_duration_and_no_pose() {
        let timeline = Timeline {
            id: "test.empty".to_string(),
            schema_version: 1,
            tracks: Tracks::default(),
        };
        assert_eq!(timeline.duration(), 0.0);
        assert!(timeline.cues_at(0.0).is_empty());
        assert!(camera_at(&timeline, 0.0, &PhysicsWorld::new()).is_none());
    }

    #[test]
    fn json_round_trip_and_deserialize() {
        let json = r#"{
            "id": "veyra_dock.intro",
            "schema_version": 1,
            "tracks": {
                "camera": [
                    {
                        "from": 0.0,
                        "to": 4.0,
                        "interpolation": "linear",
                        "keyframes": [
                            { "t": 0.0, "anchor": 7,
                              "position_offset_m": [600.0, 120.0, 600.0],
                              "look_offset_m": [0.0, 0.0, 0.0],
                              "fov_deg": 50.0 },
                            { "t": 4.0, "anchor": 7,
                              "position_offset_m": [120.0, 40.0, 120.0],
                              "look_offset_m": [0.0, 0.0, 0.0] }
                        ]
                    }
                ],
                "dialogue": [
                    { "at": 0.5, "duration_s": 2.5,
                      "speaker": "npc.mara", "text_id": "veyra_dock.intro.greeting.1" }
                ]
            }
        }"#;
        let timeline = Timeline::from_json(json).unwrap();
        assert_eq!(timeline.id, "veyra_dock.intro");
        assert_eq!(timeline.schema_version, 1);
        assert_eq!(timeline.tracks.camera.len(), 1);
        let kf = &timeline.tracks.camera[0].keyframes[0];
        assert_eq!(kf.anchor, BodyId(7));
        assert_eq!(kf.position_offset_m, Vec3d::new(600.0, 120.0, 600.0));
        assert_eq!(kf.fov_deg, Some(50.0));
        assert_eq!(timeline.tracks.camera[0].keyframes[1].fov_deg, None);
        // `"at"` alias accepted; cue active over [0.5, 3.0).
        assert_eq!(timeline.tracks.dialogue[0].time, 0.5);
        assert_eq!(timeline.duration(), 4.0);
        assert_eq!(timeline.cues_at(1.0).len(), 1);

        // Serialise back and re-parse: value survives intact.
        let reparsed = Timeline::from_json(&timeline.to_json().unwrap()).unwrap();
        assert_eq!(reparsed, timeline);
    }

    #[test]
    fn to_local_subtracts_in_f64_before_casting() {
        // At ~1e9 m the f32 ulp is 64 m; subtracting the origin first
        // keeps the local offset exact, as in FrameOrigin::to_local.
        let pose = CameraPose {
            position: Vec3d::new(1.0e9 + 100.0, -4.0e8 + 25.0, 7.0e8 - 50.0),
            look_target: Vec3d::new(1.0e9, -4.0e8, 7.0e8),
            fov_deg: Some(50.0),
        };
        let (position, look_target) = pose.to_local(Vec3d::new(1.0e9, -4.0e8, 7.0e8));
        assert_eq!(position, [100.0, 25.0, -50.0]);
        assert_eq!(look_target, [0.0, 0.0, 0.0]);
    }
}
