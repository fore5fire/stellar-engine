//! Pure presentation feedback for resolved combat damage.
//!
//! The free functions in this module consume an engine [`DamageOutcome`], not a
//! raw contact or weapon event. They do not mutate combat state, read a clock,
//! or create rendering entities. Damage and shield flashes carry the actual
//! resolved damage components; in particular, overflow is never relabelled as
//! raw hull damage.
//!
//! Flash timestamps use the renderer's timeline. `commit_render_s` is the
//! renderer timestamp for an already-committed damage result, and
//! `visual_delay_s` is a presentation-only delay (for a phaser, normally
//! `range / c`). Neither value is written back to simulation time.
//!
//! This module is intentionally not registered in `main.rs` yet. Registering
//! it and connecting it to the demo HUD/effects are separate wiring changes.

use std::collections::BTreeSet;

use stellar_engine::combat::{DamageOutcome, Facing, ModuleId};
use stellar_engine::physics::BodyId;

/// Vacuum speed of light, used only to derive presentation delays.
pub const SPEED_OF_LIGHT_M_S: f64 = 299_792_458.0;

/// Stable identity of one weapon shot for transient-effect replay suppression.
///
/// `source` is the shooter for a phaser or the warhead body for a torpedo.
/// `hardpoint` identifies the launching module, `tube` distinguishes torpedo
/// tubes, and `shot_id` distinguishes repeated shots. The combat adapter must
/// supply these authoritative values; presentation code must not invent them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CombatSourceKey {
    pub source: BodyId,
    pub hardpoint: u16,
    pub tube: Option<u16>,
    pub shot_id: u64,
}

impl CombatSourceKey {
    pub const fn new(source: BodyId, hardpoint: u16, tube: Option<u16>, shot_id: u64) -> Self {
        Self {
            source,
            hardpoint,
            tube,
            shot_id,
        }
    }
}

/// Renderer-side timing inputs for one resolved damage result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FeedbackTiming {
    /// Renderer timestamp at which the authoritative damage was committed.
    pub commit_render_s: f64,
    /// Renderer-only beam travel/impact delay, not a combat-time offset.
    pub visual_delay_s: f64,
    /// Presentation flash lifetime in renderer seconds.
    pub duration_s: f64,
}

/// A validated flash interval on the renderer timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlashTiming {
    pub start_s: f64,
    pub duration_s: f64,
}

impl FlashTiming {
    /// Linear fade-in at the start and fade-out to zero at the end.
    ///
    /// Before the start, at/after the end, and for invalid timing values the
    /// intensity is zero. This function only examines the supplied timestamps.
    pub fn intensity_at(self, sample_render_s: f64) -> f32 {
        if !self.start_s.is_finite()
            || !self.duration_s.is_finite()
            || self.duration_s <= 0.0
            || !sample_render_s.is_finite()
        {
            return 0.0;
        }

        let elapsed_s = sample_render_s - self.start_s;
        if !elapsed_s.is_finite() || elapsed_s < 0.0 || elapsed_s >= self.duration_s {
            return 0.0;
        }
        (1.0 - elapsed_s / self.duration_s).clamp(0.0, 1.0) as f32
    }
}

/// Validate timing and apply the renderer-only visual delay.
///
/// Invalid, negative, or non-finite delays and non-positive durations produce
/// no flash interval. The authoritative damage result is unaffected by this
/// calculation.
pub fn damage_flash_timing(timing: FeedbackTiming) -> Option<FlashTiming> {
    if !timing.commit_render_s.is_finite()
        || !timing.visual_delay_s.is_finite()
        || timing.visual_delay_s < 0.0
        || !timing.duration_s.is_finite()
        || timing.duration_s <= 0.0
    {
        return None;
    }

    let start_s = timing.commit_render_s + timing.visual_delay_s;
    if !start_s.is_finite() {
        return None;
    }
    Some(FlashTiming {
        start_s,
        duration_s: timing.duration_s,
    })
}

/// Derive a phaser's renderer-only impact delay from range.
pub fn phaser_visual_delay_s(range_m: f64) -> Option<f64> {
    if !range_m.is_finite() || range_m < 0.0 {
        return None;
    }
    let delay_s = range_m / SPEED_OF_LIGHT_M_S;
    delay_s.is_finite().then_some(delay_s)
}

/// Damage-flash metadata for one resolved result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DamageFlash {
    pub source_key: CombatSourceKey,
    pub target: BodyId,
    /// Actual HP removed from the selected non-hull module.
    pub module_damage: f64,
    /// Actual HP removed from the hull, including any module overflow.
    pub hull_damage: f64,
    pub timing: FlashTiming,
}

/// Shield-flash metadata for one resolved result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShieldFlash {
    pub source_key: CombatSourceKey,
    pub target: BodyId,
    pub facing: Facing,
    pub absorbed: f64,
    pub timing: FlashTiming,
}

/// A single module-loss or ship-destruction notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DestructionNotification {
    ModuleDestroyed {
        source_key: CombatSourceKey,
        target: BodyId,
        module_id: ModuleId,
    },
    ShipDestroyed {
        source_key: CombatSourceKey,
        target: BodyId,
    },
}

impl DestructionNotification {
    /// Whether the old active-ship target should be cleared/replaced.
    pub fn clears_active_target(&self) -> bool {
        matches!(self, Self::ShipDestroyed { .. })
    }
}

/// All presentation feedback derived from one resolved damage result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CombatFeedback {
    pub damage_flash: Option<DamageFlash>,
    pub shield_flash: Option<ShieldFlash>,
    pub destruction_notifications: Vec<DestructionNotification>,
}

impl CombatFeedback {
    pub fn is_empty(&self) -> bool {
        self.damage_flash.is_none()
            && self.shield_flash.is_none()
            && self.destruction_notifications.is_empty()
    }
}

/// Build a damage flash only when actual module or hull HP loss remains.
///
/// A fully absorbed hit therefore produces no damage flash/hull spark. Negative
/// or non-finite damage components are rejected rather than displayed.
pub fn damage_flash(
    source_key: CombatSourceKey,
    target: BodyId,
    outcome: &DamageOutcome,
    timing: FlashTiming,
) -> Option<DamageFlash> {
    let module_damage = outcome.module_damage;
    let hull_damage = outcome.hull_damage;
    if !module_damage.is_finite()
        || !hull_damage.is_finite()
        || module_damage < 0.0
        || hull_damage < 0.0
        || (module_damage == 0.0 && hull_damage == 0.0)
    {
        return None;
    }

    Some(DamageFlash {
        source_key,
        target,
        module_damage,
        hull_damage,
        timing,
    })
}

/// Build a shield flash only for positive resolved shield absorption.
pub fn shield_flash(
    source_key: CombatSourceKey,
    target: BodyId,
    facing: Facing,
    outcome: &DamageOutcome,
    timing: FlashTiming,
) -> Option<ShieldFlash> {
    let absorbed = outcome.shield_absorbed;
    if !absorbed.is_finite() || absorbed <= 0.0 {
        return None;
    }

    Some(ShieldFlash {
        source_key,
        target,
        facing,
        absorbed,
        timing,
    })
}

/// Emit at most one notification for each destruction reported by the result.
///
/// Module loss is emitted before ship destruction, matching the resolved
/// damage ordering. The caller remains responsible for replacing the old hull
/// with the authoritative wreck body; this helper does not fabricate a wreck.
pub fn destruction_notifications(
    source_key: CombatSourceKey,
    target: BodyId,
    outcome: &DamageOutcome,
) -> Vec<DestructionNotification> {
    let mut notifications = Vec::with_capacity(2);
    if let Some(module_id) = outcome.destroyed_module {
        notifications.push(DestructionNotification::ModuleDestroyed {
            source_key,
            target,
            module_id,
        });
    }
    if outcome.destroyed_hull {
        notifications.push(DestructionNotification::ShipDestroyed { source_key, target });
    }
    notifications
}

/// Derive all feedback from one resolved damage result.
///
/// Shield feedback is independent of damage feedback: a fully absorbed hit can
/// have a shield flash while having no damage flash. Destruction notifications
/// are still produced when flash timing is invalid.
pub fn combat_feedback(
    source_key: CombatSourceKey,
    target: BodyId,
    facing: Facing,
    outcome: &DamageOutcome,
    timing: FeedbackTiming,
) -> CombatFeedback {
    let flash_timing = damage_flash_timing(timing);
    CombatFeedback {
        damage_flash: flash_timing
            .and_then(|timing| damage_flash(source_key, target, outcome, timing)),
        shield_flash: flash_timing
            .and_then(|timing| shield_flash(source_key, target, facing, outcome, timing)),
        destruction_notifications: destruction_notifications(source_key, target, outcome),
    }
}

/// Presentation-only replay suppression keyed by authoritative source identity.
///
/// This tracker stores no HP, shield, module, body, or wreck state. It only
/// remembers source keys whose feedback has already been emitted, so duplicate
/// snapshot/cosmetic delivery does not replay transient effects. Authoritative
/// HUD corrections still come from engine snapshots and reliable events.
#[derive(Clone, Debug, Default)]
pub struct CombatFeedbackTracker {
    seen_source_keys: BTreeSet<CombatSourceKey>,
}

impl CombatFeedbackTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Accept one resolved result, returning `None` for a duplicate source key.
    /// A newly accepted result may still have no transient feedback.
    pub fn accept(
        &mut self,
        source_key: CombatSourceKey,
        target: BodyId,
        facing: Facing,
        outcome: &DamageOutcome,
        timing: FeedbackTiming,
    ) -> Option<CombatFeedback> {
        if !self.seen_source_keys.insert(source_key) {
            return None;
        }
        Some(combat_feedback(source_key, target, facing, outcome, timing))
    }

    pub fn seen_source_keys(&self) -> &BTreeSet<CombatSourceKey> {
        &self.seen_source_keys
    }

    /// Clear replay history when starting a new presentation session.
    pub fn clear(&mut self) {
        self.seen_source_keys.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: BodyId = BodyId(7);

    fn key(shot_id: u64) -> CombatSourceKey {
        CombatSourceKey::new(BodyId(99), 3, None, shot_id)
    }

    fn feedback_timing() -> FeedbackTiming {
        FeedbackTiming {
            commit_render_s: 10.0,
            visual_delay_s: 0.25,
            duration_s: 0.5,
        }
    }

    fn flash_timing() -> FlashTiming {
        FlashTiming {
            start_s: 4.0,
            duration_s: 1.0,
        }
    }

    #[test]
    fn damage_flash_timing_uses_render_delay_and_fades() {
        let timing = damage_flash_timing(feedback_timing()).unwrap();
        assert_eq!(timing.start_s, 10.25);
        assert_eq!(timing.intensity_at(10.0), 0.0);
        assert_eq!(timing.intensity_at(10.25), 1.0);
        assert_eq!(timing.intensity_at(10.5), 0.5);
        assert_eq!(timing.intensity_at(10.75), 0.0);
        assert_eq!(timing.intensity_at(f64::NAN), 0.0);

        let mut invalid = feedback_timing();
        invalid.visual_delay_s = -0.1;
        assert!(damage_flash_timing(invalid).is_none());
        invalid = feedback_timing();
        invalid.duration_s = 0.0;
        assert!(damage_flash_timing(invalid).is_none());

        assert_eq!(phaser_visual_delay_s(SPEED_OF_LIGHT_M_S), Some(1.0));
        assert_eq!(phaser_visual_delay_s(0.0), Some(0.0));
        assert!(phaser_visual_delay_s(-1.0).is_none());
        assert!(phaser_visual_delay_s(f64::INFINITY).is_none());
    }

    #[test]
    fn resolved_damage_controls_flash_type_and_actual_amounts() {
        let timing = flash_timing();
        let fully_absorbed = DamageOutcome {
            shield_absorbed: 100.0,
            ..DamageOutcome::default()
        };
        assert!(damage_flash(key(1), TARGET, &fully_absorbed, timing).is_none());
        let shield = shield_flash(key(1), TARGET, Facing::Fore, &fully_absorbed, timing).unwrap();
        assert_eq!(shield.absorbed, 100.0);
        assert_eq!(shield.facing, Facing::Fore);

        let overflow = DamageOutcome {
            shield_absorbed: 100.0,
            module_damage: 30.0,
            hull_damage: 20.0,
            ..DamageOutcome::default()
        };
        let damage = damage_flash(key(2), TARGET, &overflow, timing).unwrap();
        assert_eq!(damage.module_damage, 30.0);
        assert_eq!(damage.hull_damage, 20.0);
        assert_eq!(damage.timing.intensity_at(4.5), 0.5);

        let unshielded = DamageOutcome {
            module_damage: 30.0,
            ..DamageOutcome::default()
        };
        assert!(shield_flash(key(3), TARGET, Facing::Fore, &unshielded, timing).is_none());

        let invalid = DamageOutcome {
            module_damage: f64::NAN,
            ..DamageOutcome::default()
        };
        assert!(damage_flash(key(4), TARGET, &invalid, timing).is_none());
    }

    #[test]
    fn destruction_notifications_are_single_and_ordered() {
        let outcome = DamageOutcome {
            destroyed_module: Some(ModuleId(9)),
            destroyed_hull: true,
            ..DamageOutcome::default()
        };
        let notifications = destruction_notifications(key(1), TARGET, &outcome);
        assert_eq!(
            notifications,
            vec![
                DestructionNotification::ModuleDestroyed {
                    source_key: key(1),
                    target: TARGET,
                    module_id: ModuleId(9),
                },
                DestructionNotification::ShipDestroyed {
                    source_key: key(1),
                    target: TARGET,
                },
            ]
        );
        assert!(!notifications[0].clears_active_target());
        assert!(notifications[1].clears_active_target());
        assert!(destruction_notifications(key(2), TARGET, &DamageOutcome::default()).is_empty());
    }

    #[test]
    fn visual_delay_does_not_change_resolved_feedback() {
        let outcome = DamageOutcome {
            shield_absorbed: 1_000.0,
            module_damage: 200.0,
            hull_damage: 50.0,
            destroyed_hull: true,
            ..DamageOutcome::default()
        };
        let immediate = combat_feedback(
            key(1),
            TARGET,
            Facing::Fore,
            &outcome,
            FeedbackTiming {
                commit_render_s: 20.0,
                visual_delay_s: 0.0,
                duration_s: 1.0,
            },
        );
        let delayed = combat_feedback(
            key(1),
            TARGET,
            Facing::Fore,
            &outcome,
            FeedbackTiming {
                commit_render_s: 20.0,
                visual_delay_s: 2.0,
                duration_s: 1.0,
            },
        );

        assert_eq!(
            &immediate.destruction_notifications,
            &delayed.destruction_notifications
        );
        let immediate_damage = immediate.damage_flash.unwrap();
        let delayed_damage = delayed.damage_flash.unwrap();
        assert_eq!(immediate_damage.module_damage, delayed_damage.module_damage);
        assert_eq!(immediate_damage.hull_damage, delayed_damage.hull_damage);
        assert_eq!(immediate_damage.timing.start_s, 20.0);
        assert_eq!(delayed_damage.timing.start_s, 22.0);
        assert_eq!(delayed_damage.timing.intensity_at(20.0), 0.0);
        assert!(delayed.shield_flash.is_some());
    }

    #[test]
    fn source_key_suppresses_duplicate_feedback_replay() {
        let outcome = DamageOutcome {
            module_damage: 10.0,
            ..DamageOutcome::default()
        };
        let mut tracker = CombatFeedbackTracker::new();
        let first = tracker
            .accept(key(1), TARGET, Facing::Fore, &outcome, feedback_timing())
            .unwrap();
        assert!(first.damage_flash.is_some());
        assert!(
            tracker
                .accept(key(1), TARGET, Facing::Fore, &outcome, feedback_timing())
                .is_none()
        );
        assert!(
            tracker
                .accept(key(2), TARGET, Facing::Fore, &outcome, feedback_timing())
                .is_some()
        );
        assert_eq!(tracker.seen_source_keys().len(), 2);

        tracker.clear();
        assert!(
            tracker
                .accept(key(1), TARGET, Facing::Fore, &outcome, feedback_timing())
                .is_some()
        );
    }
}
