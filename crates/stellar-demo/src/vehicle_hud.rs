//! Pure, presentation-only surface-vehicle HUD formatting.
//!
//! The formatters read [`SurfaceVehicle`] and [`DriveInput`] without changing
//! them. Speed is the chassis velocity magnitude; throttle retains its sign
//! (positive forward, negative reverse), and brake is an unsigned amount.
//! Suspension and traction rows use the stable wheel order as `W0`, `W1`, ...
//! because [`WheelState`] has no independent public identifier.
//!
//! Traction status describes whether a contacted wheel currently passes the
//! drive-slope and normal-load gates. It is not a claim about the amount of
//! tire force at this instant. Invalid numeric display values are shown as
//! `--` rather than as `NaN` or infinity.
//!
//! This module is intentionally not registered in `main.rs` yet. Registering
//! it and connecting the rows to the demo HUD are separate wiring changes.

use crate::vehicles::{DriveInput, SurfaceVehicle, WheelState};

/// Format chassis speed in metres per second and kilometres per hour.
pub fn format_speed(vehicle: &SurfaceVehicle) -> String {
    let speed_m_s = vehicle.velocity.length();
    if !speed_m_s.is_finite() {
        return "SPEED  --".to_string();
    }

    let speed_km_h = speed_m_s * 3.6;
    if speed_km_h.is_finite() {
        format!("SPEED  {speed_m_s:.2} m/s  ({speed_km_h:.1} km/h)")
    } else {
        // Avoid printing infinity for an extreme but finite velocity.
        format!("SPEED  {speed_m_s:.2} m/s")
    }
}

/// Format signed throttle as a percentage in the driving range `[-1, 1]`.
///
/// Finite out-of-range values are clamped for display only. Non-finite input
/// is unavailable and is shown as `--`.
pub fn format_throttle(throttle: f64) -> String {
    if !throttle.is_finite() {
        return "THROTTLE  --".to_string();
    }
    let throttle = throttle.clamp(-1.0, 1.0);
    if throttle == 0.0 {
        "THROTTLE  0.0%".to_string()
    } else {
        format!("THROTTLE  {:+.1}%", throttle * 100.0)
    }
}

/// Format brake input as a percentage in the driving range `[0, 1]`.
///
/// Finite out-of-range values are clamped for display only. Non-finite input
/// is unavailable and is shown as `--`.
pub fn format_brake(brake: f64) -> String {
    if !brake.is_finite() {
        return "BRAKE  --".to_string();
    }
    let brake = brake.clamp(0.0, 1.0);
    format!("BRAKE  {:.1}%", brake * 100.0)
}

/// Format per-wheel suspension compression as a percentage of configured
/// travel.
///
/// Negative or non-finite compression, and a non-positive or non-finite
/// travel limit, are shown as `--`. Wheels remain in authoritative order.
pub fn format_suspension(vehicle: &SurfaceVehicle) -> String {
    if vehicle.wheels.is_empty() {
        return "SUSPENSION  none".to_string();
    }

    let max_travel_m = vehicle.config.max_suspension_travel_m;
    let entries = vehicle
        .wheels
        .iter()
        .enumerate()
        .map(|(index, wheel)| {
            let compression_m = wheel.compression_m;
            let fraction = if compression_m.is_finite()
                && compression_m >= 0.0
                && max_travel_m.is_finite()
                && max_travel_m > 0.0
            {
                let percentage = (compression_m / max_travel_m) * 100.0;
                if percentage.is_finite() {
                    format!("{percentage:.1}%")
                } else {
                    "--".to_string()
                }
            } else {
                "--".to_string()
            };
            format!("W{index}: {fraction}")
        })
        .collect::<Vec<_>>()
        .join("  ");
    format!("SUSPENSION  {entries}")
}

/// Per-wheel traction availability for the HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TractionStatus {
    /// Grounded, within the drive-slope limit, and carrying normal load.
    Ready,
    /// The wheel is not grounded, so tangential traction is unavailable.
    Airborne,
    /// The wheel passes the slope gate but has no normal load.
    NoLoad,
    /// The wheel's own contact normal fails the drive-slope gate.
    Slope,
}

impl TractionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::Airborne => "AIR",
            Self::NoLoad => "NO LOAD",
            Self::Slope => "SLOPE",
        }
    }
}

/// Derive the presentation status from one authoritative wheel state.
pub fn traction_status(wheel: &WheelState) -> TractionStatus {
    if !wheel.grounded {
        TractionStatus::Airborne
    } else if !wheel.drive_slope_ok {
        TractionStatus::Slope
    } else if !wheel.normal_force_n.is_finite() || wheel.normal_force_n <= 0.0 {
        TractionStatus::NoLoad
    } else {
        TractionStatus::Ready
    }
}

/// Format per-wheel traction availability in stable wheel order.
pub fn format_traction(vehicle: &SurfaceVehicle) -> String {
    if vehicle.wheels.is_empty() {
        return "TRACTION  none".to_string();
    }

    let entries = vehicle
        .wheels
        .iter()
        .enumerate()
        .map(|(index, wheel)| format!("W{index}: {}", traction_status(wheel).as_str()))
        .collect::<Vec<_>>()
        .join("  ");
    format!("TRACTION  {entries}")
}

/// Build the four fixed vehicle HUD rows.
///
/// The input is copied by value and is never written back to the vehicle or
/// the caller's input state.
pub fn format_vehicle_hud_rows(vehicle: &SurfaceVehicle, input: DriveInput) -> [String; 4] {
    [
        format_speed(vehicle),
        format!(
            "CONTROLS  {}   {}",
            format_throttle(input.throttle),
            format_brake(input.brake)
        ),
        format_suspension(vehicle),
        format_traction(vehicle),
    ]
}

/// Format the complete vehicle HUD as newline-separated ASCII rows.
pub fn format_vehicle_hud(vehicle: &SurfaceVehicle, input: DriveInput) -> String {
    format_vehicle_hud_rows(vehicle, input).join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vehicles::{VehicleConfig, WheelSpec};
    use stellar_engine::physics::{Quatd, Vec3d};

    fn test_vehicle() -> SurfaceVehicle {
        let specs = vec![
            WheelSpec::new(Vec3d::new(1.0, 0.8, 0.0), Vec3d::X, true),
            WheelSpec::new(Vec3d::new(1.0, -0.8, 0.0), Vec3d::X, true),
            WheelSpec::new(Vec3d::new(-1.0, 0.8, 0.0), Vec3d::X, false),
            WheelSpec::new(Vec3d::new(-1.0, -0.8, 0.0), Vec3d::X, false),
        ];
        let mut vehicle = SurfaceVehicle::from_state(
            Vec3d::ZERO,
            Vec3d::new(3.0, 4.0, 0.0),
            Quatd::IDENTITY,
            Vec3d::ZERO,
            specs,
            VehicleConfig {
                max_suspension_travel_m: 0.2,
                ..VehicleConfig::default()
            },
        );
        vehicle.wheels[0].compression_m = 0.05;
        vehicle.wheels[1].compression_m = 0.10;
        vehicle.wheels[2].compression_m = 0.0;
        vehicle.wheels[3].compression_m = 0.20;
        vehicle
    }

    #[test]
    fn speed_throttle_and_brake_format_units_and_signs() {
        let vehicle = test_vehicle();
        assert_eq!(format_speed(&vehicle), "SPEED  5.00 m/s  (18.0 km/h)");
        assert_eq!(format_throttle(0.75), "THROTTLE  +75.0%");
        assert_eq!(format_throttle(-0.25), "THROTTLE  -25.0%");
        assert_eq!(format_throttle(0.0), "THROTTLE  0.0%");
        assert_eq!(format_brake(0.25), "BRAKE  25.0%");

        assert_eq!(format_throttle(2.0), "THROTTLE  +100.0%");
        assert_eq!(format_throttle(-2.0), "THROTTLE  -100.0%");
        assert_eq!(format_brake(2.0), "BRAKE  100.0%");
        assert_eq!(format_brake(-1.0), "BRAKE  0.0%");
        assert_eq!(format_throttle(f64::NAN), "THROTTLE  --");
        assert_eq!(format_brake(f64::INFINITY), "BRAKE  --");
    }

    #[test]
    fn suspension_formats_wheel_order_and_invalid_values() {
        let vehicle = test_vehicle();
        assert_eq!(
            format_suspension(&vehicle),
            "SUSPENSION  W0: 25.0%  W1: 50.0%  W2: 0.0%  W3: 100.0%"
        );

        let mut invalid = test_vehicle();
        invalid.wheels[0].compression_m = f64::NAN;
        invalid.wheels[1].compression_m = -0.1;
        invalid.config.max_suspension_travel_m = 0.0;
        assert_eq!(
            format_suspension(&invalid),
            "SUSPENSION  W0: --  W1: --  W2: --  W3: --"
        );

        let empty = SurfaceVehicle::from_state(
            Vec3d::ZERO,
            Vec3d::ZERO,
            Quatd::IDENTITY,
            Vec3d::ZERO,
            Vec::new(),
            VehicleConfig::default(),
        );
        assert_eq!(format_suspension(&empty), "SUSPENSION  none");
    }

    #[test]
    fn traction_distinguishes_ready_slope_unloaded_and_airborne() {
        let mut vehicle = test_vehicle();
        vehicle.wheels[0].grounded = true;
        vehicle.wheels[0].drive_slope_ok = true;
        vehicle.wheels[0].normal_force_n = 1_000.0;
        vehicle.wheels[1].grounded = true;
        vehicle.wheels[1].drive_slope_ok = false;
        vehicle.wheels[1].normal_force_n = 1_000.0;
        vehicle.wheels[2].grounded = true;
        vehicle.wheels[2].drive_slope_ok = true;
        vehicle.wheels[2].normal_force_n = 0.0;
        vehicle.wheels[3].grounded = false;
        vehicle.wheels[3].drive_slope_ok = true;
        vehicle.wheels[3].normal_force_n = 1_000.0;

        assert_eq!(traction_status(&vehicle.wheels[0]), TractionStatus::Ready);
        assert_eq!(traction_status(&vehicle.wheels[1]), TractionStatus::Slope);
        assert_eq!(traction_status(&vehicle.wheels[2]), TractionStatus::NoLoad);
        assert_eq!(
            traction_status(&vehicle.wheels[3]),
            TractionStatus::Airborne
        );
        assert_eq!(
            format_traction(&vehicle),
            "TRACTION  W0: READY  W1: SLOPE  W2: NO LOAD  W3: AIR"
        );
    }

    #[test]
    fn complete_hud_is_deterministic_and_does_not_mutate_state() {
        let vehicle = test_vehicle();
        let original = vehicle.clone();
        let input = DriveInput {
            throttle: 0.5,
            brake: 0.25,
            steering: 1.0,
        };
        let rows = format_vehicle_hud_rows(&vehicle, input);

        assert_eq!(rows[0], "SPEED  5.00 m/s  (18.0 km/h)");
        assert_eq!(rows[1], "CONTROLS  THROTTLE  +50.0%   BRAKE  25.0%");
        assert_eq!(rows.len(), 4);
        assert_eq!(format_vehicle_hud(&vehicle, input), rows.join("\n"));
        assert_eq!(format_vehicle_hud(&vehicle, input), rows.join("\n"));
        assert_eq!(vehicle, original);
        assert!(format_vehicle_hud(&vehicle, input).is_ascii());
    }
}
