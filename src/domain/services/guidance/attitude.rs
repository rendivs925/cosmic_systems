//! Shared target-attitude helpers used by every guidance mode.

use crate::domain::math::{DQuat, DVec3};

/// The horizontal pitch axis for a pitch-over toward an azimuth: the
/// normalized cross of the local vertical and the reference direction. The
/// chosen reference fixes the ascent plane; the result is horizontal
/// (perpendicular to `up_dir`).
pub fn pitch_axis_from_reference(up_dir: DVec3, reference: DVec3) -> Option<DVec3> {
    if !up_dir.is_finite() || !reference.is_finite() {
        return None;
    }
    let axis = up_dir.cross(reference);
    let length_squared = axis.length_squared();
    if !length_squared.is_finite() || length_squared < 1e-12 {
        None
    } else {
        Some(axis.normalize())
    }
}

/// Attitude (body→world) whose +Y body axis points along `direction` by the
/// shortest arc from world +Y. This leaves roll arbitrary; use
/// [`roll_preserving_attitude_from_direction`] when the current roll matters.
pub fn attitude_from_direction(direction: DVec3) -> DQuat {
    if !direction.is_finite() {
        return DQuat::IDENTITY;
    }
    let length_squared = direction.length_squared();
    if !length_squared.is_finite() || length_squared <= 1e-24 {
        return DQuat::IDENTITY;
    }
    DQuat::from_rotation_arc(DVec3::Y, direction)
}

/// Attitude whose body +Y points along `direction` while preserving the
/// roll of `current` as closely as possible: rotate the current attitude by
/// the shortest arc from its current longitudinal axis to `direction`.
///
/// A launch vehicle does not have a roll program unless one is commanded, and
/// `attitude_from_direction` picks an arbitrary roll. Using this helper for the
/// vertical hold and the gravity turn keeps the pad roll instead of slewing
/// the vehicle about its longitudinal axis at liftoff.
pub fn roll_preserving_attitude_from_direction(direction: DVec3, current: DQuat) -> DQuat {
    let current_length_squared = current.length_squared();
    let current_valid =
        current.is_finite() && current_length_squared.is_finite() && current_length_squared > 1e-24;
    let direction_valid = direction.is_finite()
        && direction.length_squared().is_finite()
        && direction.length_squared() > 1e-24;
    if !direction_valid {
        return if current_valid {
            current.normalize()
        } else {
            DQuat::IDENTITY
        };
    }
    if !current_valid {
        return attitude_from_direction(direction);
    }
    let direction = direction.try_normalize().unwrap_or(DVec3::Y);
    let current_y = (current * DVec3::Y).try_normalize().unwrap_or(DVec3::Y);
    let result = (DQuat::from_rotation_arc(current_y, direction) * current).normalize();
    if result.is_finite() {
        result
    } else {
        attitude_from_direction(direction)
    }
}

/// Prograde (velocity-aligned) target attitude. Falls back to identity for a
/// stationary vehicle.
pub fn prograde_attitude(velocity_mps: DVec3) -> DQuat {
    let speed_squared = velocity_mps.length_squared();
    if !velocity_mps.is_finite() || !speed_squared.is_finite() || speed_squared < 1e-12 {
        return DQuat::IDENTITY;
    }
    let speed = velocity_mps.length();
    DQuat::from_rotation_arc(DVec3::Y, velocity_mps / speed)
}

/// Hold the longitudinal axis along `direction` and roll the vehicle about
/// that same body +Y axis by a reentry-bank command. Banking is attitude
/// control, not a raw torque on an arbitrary body axis.
pub fn banked_attitude_from_direction(direction: DVec3, bank_angle_rad: f64) -> DQuat {
    let length_squared = direction.length_squared();
    if !direction.is_finite() || !length_squared.is_finite() || length_squared <= 1e-24 {
        return DQuat::IDENTITY;
    }
    let bank_angle_rad = if bank_angle_rad.is_finite() {
        bank_angle_rad
    } else {
        0.0
    };
    attitude_from_direction(direction) * DQuat::from_rotation_y(bank_angle_rad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roll_preserving_target_keeps_the_longitudinal_axis_and_roll() {
        // A pad-like attitude with a non-zero roll about the longitudinal axis.
        let current = DQuat::from_rotation_y(0.7) * DQuat::from_rotation_z(0.3);
        let current_y = current * DVec3::Y;

        // Same direction: the target is the current attitude, bit-for-bit.
        let same = roll_preserving_attitude_from_direction(current_y, current);
        assert!((same * DVec3::Y - current_y).length() < 1e-12);
        assert!(same.angle_between(current) < 1e-9);

        // New direction: body +Y follows it and the relative rotation has no
        // roll component about the current longitudinal axis.
        let direction = (current_y + DVec3::X * 0.2).normalize();
        let target = roll_preserving_attitude_from_direction(direction, current);
        assert!((target * DVec3::Y - direction).length() < 1e-12);
        let relative = target * current.conjugate();
        let axis = DVec3::new(relative.x, relative.y, relative.z);
        assert!(
            axis.dot(current_y).abs() < 1e-12,
            "the relative rotation must not roll about the longitudinal axis"
        );
    }

    #[test]
    fn attitude_helpers_fail_closed_on_non_finite_or_zero_inputs() {
        let bad_vectors = [
            DVec3::NAN,
            DVec3::INFINITY,
            DVec3::NEG_INFINITY,
            DVec3::ZERO,
        ];
        let direction = DVec3::new(0.2, 0.9, 0.3).normalize();

        assert_eq!(pitch_axis_from_reference(DVec3::NAN, DVec3::Z), None);
        assert_eq!(pitch_axis_from_reference(DVec3::Y, DVec3::INFINITY), None);
        assert_eq!(pitch_axis_from_reference(DVec3::ZERO, DVec3::Z), None);

        for bad in bad_vectors {
            assert!(attitude_from_direction(bad).is_finite());
            assert_eq!(attitude_from_direction(bad), DQuat::IDENTITY);
            assert!(prograde_attitude(bad).is_finite());
            assert_eq!(prograde_attitude(bad), DQuat::IDENTITY);
            assert!(banked_attitude_from_direction(bad, 0.5).is_finite());
            assert_eq!(banked_attitude_from_direction(bad, 0.5), DQuat::IDENTITY);
        }

        // Invalid bank angle becomes an unbanked finite attitude.
        assert!(banked_attitude_from_direction(direction, f64::NAN).is_finite());
        assert!(
            (banked_attitude_from_direction(direction, f64::INFINITY) * DVec3::Y).dot(direction)
                > 1.0 - 1e-12
        );

        // Valid current attitude is held when direction is invalid, and valid
        // direction is followed when current attitude is corrupt.
        let current = DQuat::from_rotation_y(0.7) * DQuat::from_rotation_z(0.3);
        let held = roll_preserving_attitude_from_direction(DVec3::NAN, current);
        assert!(held.is_finite());
        assert!((held * DVec3::Y - current * DVec3::Y).length() < 1e-12);
        for bad in [
            DQuat::from_xyzw(f64::NAN, 0.0, 0.0, 1.0),
            DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0),
        ] {
            let target = roll_preserving_attitude_from_direction(direction, bad);
            assert!(target.is_finite());
            assert!((target * DVec3::Y - direction).length() < 1e-12);
        }
        assert!(roll_preserving_attitude_from_direction(
            DVec3::NAN,
            DQuat::from_xyzw(0.0, 0.0, 0.0, 0.0)
        )
        .is_finite());
    }
}
