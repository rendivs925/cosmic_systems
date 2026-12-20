//! Booster boostback (return-to-launch-site) guidance.

use super::attitude::attitude_from_direction;
use crate::domain::math::{DQuat, DVec3};

/// Horizontal distance to the pad below which boostback hands off to the
/// landing leg (m).
pub const BOOSTBACK_COMPLETE_DISTANCE_M: f64 = 5_000.0;
/// Horizontal speed below which boostback hands off (m/s).
pub const BOOSTBACK_COMPLETE_SPEED_MPS: f64 = 50.0;
/// Proportional gain on horizontal position error [1/s²]: at 50 km error this
/// commands ~2.5 m/s² of horizontal acceleration.
pub const BOOSTBACK_POSITION_GAIN_INV_S2: f64 = 5e-5;
/// Damping gain on horizontal velocity error [1/s].
pub const BOOSTBACK_VELOCITY_GAIN_INV_S: f64 = 0.02;

/// Command output of the boostback skeleton: target attitude and throttle
/// only — actuation and physics remain downstream (AGENTS.md section 18).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoostbackCommand {
    pub attitude: DQuat,
    /// Throttle fraction in [0, 1]; zero = coast.
    pub throttle: f64,
    /// True when the pad is roughly below and the landing leg should take
    /// over ([`super::AutopilotMode::Landing`]).
    pub complete: bool,
}

/// Booster flyback (RTLS) boostback targeting: a PD law on the horizontal
/// state relative to the launch site drives downrange-to-site toward zero.
/// Vertical dynamics are deliberately ignored here — the burn shapes the
/// downrange; the existing suicide-burn/hover-slam leg handles touchdown.
/// Pure function; testable without Bevy.
pub fn boostback_guidance(
    position_m: DVec3,
    velocity_mps: DVec3,
    launch_site_position_m: DVec3,
    mass_kg: f64,
    max_thrust_n: f64,
) -> BoostbackCommand {
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !launch_site_position_m.is_finite()
        || !mass_kg.is_finite()
        || mass_kg <= 0.0
    {
        return BoostbackCommand {
            attitude: DQuat::IDENTITY,
            throttle: 0.0,
            complete: false,
        };
    }
    let up = position_m.normalize_or_zero();
    if up.length_squared() < 0.5 {
        return BoostbackCommand {
            attitude: DQuat::IDENTITY,
            throttle: 0.0,
            complete: false,
        };
    }
    let rel_site = launch_site_position_m - position_m;
    let horizontal_error = rel_site - up * rel_site.dot(up);
    let horizontal_velocity = velocity_mps - up * velocity_mps.dot(up);
    if !horizontal_error.is_finite() || !horizontal_velocity.is_finite() {
        return BoostbackCommand {
            attitude: attitude_from_direction(up),
            throttle: 0.0,
            complete: false,
        };
    }

    let complete = horizontal_error.length() < BOOSTBACK_COMPLETE_DISTANCE_M
        && horizontal_velocity.length() < BOOSTBACK_COMPLETE_SPEED_MPS;

    // PD command on the horizontal state, saturated by available thrust.
    let accel_cmd = horizontal_error * BOOSTBACK_POSITION_GAIN_INV_S2
        - horizontal_velocity * BOOSTBACK_VELOCITY_GAIN_INV_S;

    let accel_mag = accel_cmd.length();
    if accel_mag < 1e-6 || !accel_mag.is_finite() {
        return BoostbackCommand {
            attitude: attitude_from_direction(up),
            throttle: 0.0,
            complete,
        };
    }

    // No usable engine authority means coast, never a saturated command:
    // dividing by zero thrust used to clamp the ratio to full throttle.
    if !max_thrust_n.is_finite() || max_thrust_n <= 0.0 {
        return BoostbackCommand {
            attitude: attitude_from_direction(up),
            throttle: 0.0,
            complete,
        };
    }
    let available_accel_mps2 = max_thrust_n / mass_kg;
    if !available_accel_mps2.is_finite() || available_accel_mps2 <= 0.0 {
        return BoostbackCommand {
            attitude: attitude_from_direction(up),
            throttle: 0.0,
            complete,
        };
    }
    let throttle = (accel_mag / available_accel_mps2).clamp(0.05, 1.0);
    if !throttle.is_finite() {
        return BoostbackCommand {
            attitude: attitude_from_direction(up),
            throttle: 0.0,
            complete,
        };
    }
    BoostbackCommand {
        attitude: attitude_from_direction(accel_cmd / accel_mag),
        throttle,
        complete,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn far_boostback_state() -> (DVec3, DVec3, DVec3) {
        let radius = 6_371_000.0;
        let site = DVec3::new(radius, 0.0, 0.0);
        let theta = 100_000.0 / radius;
        let position = DVec3::new(
            radius * theta.cos() * (radius + 200_000.0) / radius,
            radius * theta.sin() * (radius + 200_000.0) / radius,
            0.0,
        )
        .normalize()
            * (radius + 200_000.0);
        let tangent = DVec3::new(-position.y, position.x, 0.0).normalize();
        (position, tangent * 300.0, site)
    }

    #[test]
    fn boostback_fails_closed_without_valid_thrust_or_state() {
        let (position, velocity, site) = far_boostback_state();

        for (mass_kg, max_thrust_n) in [
            (25_000.0, 0.0),
            (25_000.0, -1.0),
            (25_000.0, f64::NAN),
            (25_000.0, f64::INFINITY),
            (0.0, 1_000_000.0),
            (-1.0, 1_000_000.0),
            (f64::NAN, 1_000_000.0),
            (f64::INFINITY, 1_000_000.0),
        ] {
            let command = boostback_guidance(position, velocity, site, mass_kg, max_thrust_n);
            assert_eq!(
                command.throttle, 0.0,
                "invalid mass/thrust must coast, got {} for mass {mass_kg}, thrust {max_thrust_n}",
                command.throttle
            );
            assert!(command.attitude.is_finite());
            assert!(!command.complete);
        }

        for (position_m, velocity_mps, site_m) in [
            (DVec3::NAN, velocity, site),
            (position, DVec3::NAN, site),
            (position, velocity, DVec3::INFINITY),
            (DVec3::ZERO, velocity, site),
        ] {
            let command =
                boostback_guidance(position_m, velocity_mps, site_m, 25_000.0, 1_000_000.0);
            assert_eq!(command.throttle, 0.0);
            assert!(command.attitude.is_finite());
            assert!(!command.complete);
        }

        // Finite inputs still command a bounded burn.
        let command = boostback_guidance(position, velocity, site, 25_000.0, 1_000_000.0);
        assert!(command.throttle >= 0.05 && command.throttle <= 1.0);
        assert!(!command.complete);
        assert!(command.attitude.is_finite());
    }
}
