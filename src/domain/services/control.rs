//! Attitude control: what commands should achieve the guidance target.
//!
//! Control is the middle layer of the flight loop (AGENTS.md section 18): it
//! converts the guidance target attitude and the current attitude/rate into a
//! commanded torque using a PID with anti-windup. It never writes the vehicle's
//! motion; the actuation layer converts the torque into bounded actuator
//! commands (gimbal deflection, RCS).
//!
//! The controller works on the body-frame attitude error (rotation vector) and
//! damps angular rate. The gains are **normalized**: they express desired
//! angular acceleration (rad/s² per rad of error, etc.), and the commanded
//! torque is that acceleration times the body-frame inertia,
//! `τ = I ∘ (kp·e + ki·∫e·dt − kd·ω)`. This keeps the loop gain
//! vehicle-independent: the per-step damping factor is `kd·dt`, stable at any
//! vehicle scale, whereas absolute-torque gains tuned on a heavy vehicle are
//! numerically unstable (bang-bang against actuator clamps) on light ones.

use crate::domain::math::{DQuat, DVec3};

/// PID gains for the attitude controller, plus anti-windup and output clamps.
/// Gains are normalized (acceleration-space); see the module docs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PidGains {
    /// Proportional gain, rad/s² per rad of attitude error.
    pub kp: f64,
    /// Integral gain, rad/s² per rad·s of accumulated error.
    pub ki: f64,
    /// Derivative (rate damping) gain, 1/s. Stability of the discrete loop
    /// requires `kd < 2/dt`; at the 64 Hz fixed step that means kd < 128.
    pub kd: f64,
    /// Integral clamp magnitude (anti-windup), rad·s.
    pub integral_clamp: f64,
    /// Output torque clamp magnitude, N·m (applied after inertia weighting).
    pub output_clamp: f64,
}

impl Default for PidGains {
    fn default() -> Self {
        Self {
            // Effective accelerations previously produced by the absolute
            // gains on the Falcon-9-class reference vehicle (~2e8 N·m on
            // ~1.9e7 kg·m² transverse inertia); kept so existing tuned
            // behavior is preserved.
            kp: 10.0,
            ki: 0.25,
            kd: 8.0,
            integral_clamp: 5.0,
            output_clamp: 1.0e8,
        }
    }
}

/// Relative rotation from `current` to `target` with the quaternion double
/// cover resolved to the shortest rotation (`w >= 0`).
///
/// `q` and `-q` represent the same attitude. Without this canonicalisation the
/// sign of the stored orientation or target changes the error rotation vector,
/// which can command a slew longer than 180° in the opposite direction.
fn shortest_target_error_rotation(target: DQuat, current: DQuat) -> DQuat {
    let q_err = target * current.conjugate();
    if q_err.w < 0.0 {
        DQuat::from_xyzw(-q_err.x, -q_err.y, -q_err.z, -q_err.w)
    } else {
        q_err
    }
}

/// The attitude error as a body-frame rotation vector (axis × angle): the
/// shortest rotation the vehicle must perform about its own body axes to reach
/// the target attitude.
pub fn attitude_error_body(target: DQuat, current: DQuat) -> DVec3 {
    if !target.is_finite() || !current.is_finite() {
        return DVec3::ZERO;
    }
    let q_err = shortest_target_error_rotation(target, current);
    let axis = q_err.xyz();
    let len = axis.length();
    if len < 1e-12 {
        return DVec3::ZERO;
    }
    // Rotation vector in the world frame, then rotated into the body frame.
    let angle = 2.0 * len.atan2(q_err.w);
    let rotation_world = axis / len * angle;
    current.conjugate() * rotation_world
}

/// The attitude error magnitude in radians, in `[0, π]` after resolving the
/// quaternion double cover to the shortest rotation.
pub fn attitude_error_angle(target: DQuat, current: DQuat) -> f64 {
    if !target.is_finite() || !current.is_finite() {
        return 0.0;
    }
    let q_err = shortest_target_error_rotation(target, current);
    2.0 * q_err.xyz().length().atan2(q_err.w)
}

/// Update the integral term with anti-windup (clamp before accumulation).
pub fn integral_with_anti_windup(
    integral: DVec3,
    error_body: DVec3,
    dt: f64,
    integral_clamp: f64,
) -> DVec3 {
    if !integral.is_finite() {
        return DVec3::ZERO;
    }
    if !error_body.is_finite()
        || !dt.is_finite()
        || dt < 0.0
        || !integral_clamp.is_finite()
        || integral_clamp < 0.0
    {
        return integral;
    }
    let updated = integral + error_body * dt;
    if !updated.is_finite() {
        return integral;
    }
    if updated.length() > integral_clamp {
        updated.normalize() * integral_clamp
    } else {
        updated
    }
}

/// Clamp a commanded torque to a maximum magnitude. Non-finite torques or
/// limits fail closed to zero torque.
pub fn clamp_torque(torque: DVec3, max_torque_nm: f64) -> DVec3 {
    if !torque.is_finite() || !max_torque_nm.is_finite() {
        return DVec3::ZERO;
    }
    let len = torque.length();
    if len > max_torque_nm && max_torque_nm > 0.0 {
        torque / len * max_torque_nm
    } else {
        torque
    }
}

/// Rate deadband for the saturation-aware coast attitude law, rad/s. Inside
/// this rate and its derived angle stopping band the RCS cluster is shut down
/// instead of firing against its minimum impulse bit.
pub const COAST_ATTITUDE_RATE_DEADBAND_RADPS: f64 = 0.01;

/// Minimum angular deadband for the coast law, rad. The actual per-axis band is
/// the larger of this and the distance needed to stop from the rate deadband
/// at the cluster's delivered angular acceleration, `ω_db²/(2α)`.
pub const COAST_ATTITUDE_MIN_ANGLE_DEADBAND_RAD: f64 = 0.5_f64.to_radians();

/// Saturation-aware time-optimal attitude braking for a coasting stage.
///
/// The PID commands acceleration proportional to error and saturates a
/// representative RCS cluster by orders of magnitude; with no braking curve
/// the resulting bang-bang loop limit-cycles through the manoeuvre. This law
/// uses the delivered per-axis angular acceleration `α = τ_max / I_axis` to
/// accelerate toward the target until the stopping distance `ω²/(2α)` covers
/// the remaining error, then decelerate at full authority. Inside the derived
/// deadband `|e| <= max(θ_min, ω_db²/(2α))` and `|ω| <= ω_db` the command is
/// zero. It is intended for unpowered coast attitude only; powered and
/// aerodynamic phases keep the PID, gimbal and grid-fin loop.
pub fn coast_attitude_torque(
    target: DQuat,
    current: DQuat,
    angular_velocity_body: DVec3,
    inertia_diag: DVec3,
    max_torque_per_axis_nm: f64,
    dt: f64,
) -> DVec3 {
    if !target.is_finite()
        || !current.is_finite()
        || !angular_velocity_body.is_finite()
        || !inertia_diag.is_finite()
        || !max_torque_per_axis_nm.is_finite()
        || max_torque_per_axis_nm <= 0.0
        || !dt.is_finite()
        || dt < 0.0
        || inertia_diag.x <= 0.0
        || inertia_diag.y <= 0.0
        || inertia_diag.z <= 0.0
    {
        return DVec3::ZERO;
    }
    let error = attitude_error_body(target, current);
    let inertia = [inertia_diag.x, inertia_diag.y, inertia_diag.z];
    let rate = [
        angular_velocity_body.x,
        angular_velocity_body.y,
        angular_velocity_body.z,
    ];
    let error_axis = [error.x, error.y, error.z];
    let mut command = [0.0_f64; 3];
    let rate_deadband = COAST_ATTITUDE_RATE_DEADBAND_RADPS;
    for axis in 0..3 {
        let alpha = max_torque_per_axis_nm / inertia[axis];
        if !alpha.is_finite() || alpha <= 0.0 {
            return DVec3::ZERO;
        }
        let angle_deadband = (rate_deadband * rate_deadband / (2.0 * alpha))
            .max(COAST_ATTITUDE_MIN_ANGLE_DEADBAND_RAD);
        let e = error_axis[axis];
        let w = rate[axis];
        if e.abs() <= angle_deadband && w.abs() <= rate_deadband {
            command[axis] = 0.0;
            continue;
        }
        let acceleration_sign = if w != 0.0 && e * w > 0.0 && e.abs() <= w * w / (2.0 * alpha) {
            // Moving toward the target with enough rate that full braking
            // stops within the remaining angle.
            -w.signum()
        } else if e != 0.0 {
            e.signum()
        } else {
            0.0
        };
        // Each axis command is bounded by the delivered per-axis torque
        // authority; torque = inertia * acceleration.
        command[axis] = acceleration_sign * max_torque_per_axis_nm;
    }
    let torque = DVec3::new(command[0], command[1], command[2]);
    if torque.is_finite() {
        torque
    } else {
        DVec3::ZERO
    }
}

/// Compute the commanded body-frame torque from the attitude error, angular
/// velocity, the body-frame inertia diagonal (the dynamics model is a
/// diagonal tensor), PID gains, and integral state. The gains are normalized
/// (acceleration-space), so the same values are stable for any vehicle mass:
/// `τ = I ∘ (kp·e + ki·∫e·dt − kd·ω)`. Returns the torque and the updated
/// integral (with anti-windup).
pub fn control_torque_body(
    target: DQuat,
    current: DQuat,
    angular_velocity_body: DVec3,
    inertia_diag: DVec3,
    gains: &PidGains,
    integral: &mut DVec3,
    dt: f64,
) -> DVec3 {
    // A corrupt integral is discarded; corrupt target/current/rate/inertia,
    // gains, or timestep fail closed to zero torque without poisoning a
    // previously finite integral.
    if !integral.is_finite() {
        *integral = DVec3::ZERO;
    }
    let inputs_valid = target.is_finite()
        && current.is_finite()
        && angular_velocity_body.is_finite()
        && inertia_diag.is_finite()
        && dt.is_finite()
        && dt >= 0.0
        && gains.kp.is_finite()
        && gains.ki.is_finite()
        && gains.kd.is_finite()
        && gains.integral_clamp.is_finite()
        && gains.integral_clamp >= 0.0
        && gains.output_clamp.is_finite()
        && gains.output_clamp > 0.0;
    if !inputs_valid || !integral.is_finite() {
        return DVec3::ZERO;
    }
    let error = attitude_error_body(target, current);
    *integral = integral_with_anti_windup(*integral, error, dt, gains.integral_clamp);
    let angular_accel = gains.kp * error + gains.ki * *integral - gains.kd * angular_velocity_body;
    let torque = inertia_diag * angular_accel;
    if !angular_accel.is_finite() || !torque.is_finite() {
        return DVec3::ZERO;
    }
    clamp_torque(torque, gains.output_clamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::math::DMat3;
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;

    /// Falcon-9-class reference vehicle.
    const HEAVY_INERTIA: DVec3 = DVec3::splat(5.8e7);
    /// Electron-class small launcher: ~1.3e5 transverse, ~2.3e3 roll.
    const LIGHT_INERTIA: DVec3 = DVec3::new(1.34e5, 2.26e3, 1.34e5);

    fn state() -> RocketDynamicsState {
        RocketDynamicsState::new(
            DVec3::new(6_371_000.0, 0.0, 0.0),
            DVec3::ZERO,
            DQuat::IDENTITY,
            142_200.0,
            DMat3::from_diagonal(HEAVY_INERTIA),
            DVec3::ZERO,
        )
    }

    #[test]
    fn error_is_zero_for_aligned_attitudes() {
        let e = attitude_error_body(DQuat::IDENTITY, DQuat::IDENTITY);
        assert_eq!(e, DVec3::ZERO);
    }

    #[test]
    fn error_points_along_rotation_axis() {
        // Current is rotated 90° about +Y from the target.
        let target = DQuat::IDENTITY;
        let current = DQuat::from_rotation_y(90.0_f64.to_radians());
        let error = attitude_error_body(target, current);
        assert!(error.y < 0.0, "must rotate back about -Y");
        assert!((attitude_error_angle(target, current) - 90.0_f64.to_radians()).abs() < 1e-9);
    }

    #[test]
    fn error_uses_the_shortest_rotation_and_ignores_quaternion_sign() {
        // A 190° about +Y is equivalent to −170° about +Y, so the shortest
        // correction back to the target is +170° about +Y. The old code
        // reported −190° about +Y: equivalent as a final attitude, but with the
        // opposite torque direction and a larger magnitude.
        let target = DQuat::IDENTITY;
        let current = DQuat::from_rotation_y(190.0_f64.to_radians());
        let error = attitude_error_body(target, current);
        let expected_angle = 170.0_f64.to_radians();
        let expected = DVec3::new(0.0, expected_angle, 0.0);
        assert!(
            (error - expected).length() < 1e-12,
            "shortest error was {error:?}, expected {expected:?}"
        );
        assert!((attitude_error_angle(target, current) - expected_angle).abs() < 1e-12);

        // Negating either quaternion is the same physical attitude and must not
        // change the error vector or its magnitude.
        let negated_target = DQuat::from_xyzw(-target.x, -target.y, -target.z, -target.w);
        let negated_current = DQuat::from_xyzw(-current.x, -current.y, -current.z, -current.w);
        for (t, c) in [
            (negated_target, current),
            (target, negated_current),
            (negated_target, negated_current),
        ] {
            let variant = attitude_error_body(t, c);
            assert!(
                (variant - error).length() < 1e-12,
                "quaternion sign changed the error: {variant:?} vs {error:?}"
            );
            assert!(
                (attitude_error_angle(t, c) - expected_angle).abs() < 1e-12,
                "quaternion sign changed the error magnitude"
            );
        }

        // The PID torque itself must point along the shortest correction and
        // stay identical when either quaternion is negated.
        let gains = PidGains::default();
        let mut integral = DVec3::ZERO;
        let torque = control_torque_body(
            target,
            current,
            DVec3::ZERO,
            DVec3::splat(10.0),
            &gains,
            &mut integral,
            0.01,
        );
        assert!(
            torque.y > 0.0,
            "shortest correction must command +Y: {torque:?}"
        );
        let mut negated_integral = DVec3::ZERO;
        let negated_torque = control_torque_body(
            negated_target,
            negated_current,
            DVec3::ZERO,
            DVec3::splat(10.0),
            &gains,
            &mut negated_integral,
            0.01,
        );
        assert!(
            (negated_torque - torque).length() < 1e-12,
            "quaternion sign changed the control torque: {negated_torque:?} vs {torque:?}"
        );
    }

    #[test]
    fn pid_attitude_converges_with_bounded_overshoot() {
        let gains = PidGains::default();
        let target = DQuat::from_rotation_z(30.0_f64.to_radians());
        let mut dyn_state = state();
        let mut integral = DVec3::ZERO;
        let dt = 0.02;
        let steps = 2_000; // 40 s

        for _ in 0..steps {
            let torque = control_torque_body(
                target,
                dyn_state.orientation,
                dyn_state.angular_velocity_radps,
                HEAVY_INERTIA,
                &gains,
                &mut integral,
                dt,
            );
            dyn_state.integrate_rotation(torque, dt);
        }

        let error = attitude_error_angle(target, dyn_state.orientation);
        assert!(
            error < 0.05,
            "attitude did not converge: {error} rad after 40 s"
        );
        assert!(
            dyn_state.angular_velocity_radps.length() < 0.05,
            "rate not damped: {}",
            dyn_state.angular_velocity_radps.length()
        );
        // Bounded overshoot: never exceed ~1.5× the initial error during the
        // transient on the dominant axis.
        let mut peak: f64 = 0.0;
        let mut s = state();
        let mut i = DVec3::ZERO;
        for _ in 0..steps {
            let t = control_torque_body(
                target,
                s.orientation,
                s.angular_velocity_radps,
                HEAVY_INERTIA,
                &gains,
                &mut i,
                dt,
            );
            s.integrate_rotation(t, dt);
            peak = peak.max(attitude_error_angle(target, s.orientation));
        }
        let initial_error = 30.0_f64.to_radians();
        assert!(
            peak < initial_error * 1.5,
            "overshoot too large: {peak} vs initial {initial_error}"
        );
    }

    /// Regression (Phase 12 electron tower-tip): the same normalized gains
    /// must hold a LIGHT vehicle stable at the 64 Hz fixed step. Absolute-
    /// torque gains tuned on a heavy vehicle bang-banged the light vehicle's
    /// roll axis against the actuator clamp and tumbled it.
    #[test]
    fn normalized_gains_stable_on_light_vehicle_at_64hz() {
        let gains = PidGains::default();
        let target = DQuat::from_rotation_z(10.0_f64.to_radians());
        let mut orientation = DQuat::IDENTITY;
        let mut angular_velocity = DVec3::ZERO;
        let mut integral = DVec3::ZERO;
        let dt = 1.0 / 64.0;

        for _ in 0..640 {
            let torque = control_torque_body(
                target,
                orientation,
                angular_velocity,
                LIGHT_INERTIA,
                &gains,
                &mut integral,
                dt,
            );
            // Integrate with the light vehicle's diagonal inertia.
            let alpha = DVec3::new(
                torque.x / LIGHT_INERTIA.x,
                torque.y / LIGHT_INERTIA.y,
                torque.z / LIGHT_INERTIA.z,
            );
            angular_velocity += alpha * dt;
            orientation =
                (orientation * DQuat::from_scaled_axis(angular_velocity * dt)).normalize();
        }

        let error = attitude_error_angle(target, orientation);
        assert!(error < 0.05, "light vehicle did not converge: {error} rad");
        assert!(
            angular_velocity.length() < 0.5,
            "light vehicle rate not damped: {} rad/s",
            angular_velocity.length()
        );
    }

    #[test]
    fn integral_is_clamped_by_anti_windup() {
        let gains = PidGains::default();
        let mut integral = DVec3::ZERO;
        // Persistent large error must not grow the integral past the clamp.
        for _ in 0..100 {
            integral = integral_with_anti_windup(
                integral,
                DVec3::new(1.0, 0.0, 0.0),
                1.0,
                gains.integral_clamp,
            );
        }
        assert!(
            integral.length() <= gains.integral_clamp * (1.0 + 1e-12),
            "integral escaped anti-windup: {}",
            integral.length()
        );
    }

    #[test]
    fn output_is_clamped() {
        let torque = DVec3::new(1.0e10, 0.0, 0.0);
        let clamped = clamp_torque(torque, 2.0e8);
        assert!((clamped.length() - 2.0e8).abs() < 1e-6);
        assert!(clamped.x > 0.0);
        // Under-limit torque is unchanged.
        let small = DVec3::new(1.0, 2.0, 3.0);
        assert_eq!(clamp_torque(small, 2.0e8), small);
    }

    #[test]
    fn non_finite_control_inputs_fail_closed_and_preserve_integral() {
        let gains = PidGains::default();
        let target = DQuat::from_rotation_z(0.3);
        let current = DQuat::IDENTITY;
        let inertia = DVec3::splat(10.0);
        let mut integral = DVec3::new(0.1, -0.2, 0.3);
        let baseline = integral;
        let bad_quat = DQuat::from_xyzw(f64::NAN, 0.0, 0.0, 1.0);

        let invalid_cases = [
            control_torque_body(
                bad_quat,
                current,
                DVec3::ZERO,
                inertia,
                &gains,
                &mut integral,
                0.01,
            ),
            control_torque_body(
                target,
                bad_quat,
                DVec3::ZERO,
                inertia,
                &gains,
                &mut integral,
                0.01,
            ),
            control_torque_body(
                target,
                current,
                DVec3::new(f64::INFINITY, 0.0, 0.0),
                inertia,
                &gains,
                &mut integral,
                0.01,
            ),
            control_torque_body(
                target,
                current,
                DVec3::ZERO,
                DVec3::new(10.0, f64::NAN, 10.0),
                &gains,
                &mut integral,
                0.01,
            ),
            control_torque_body(
                target,
                current,
                DVec3::ZERO,
                inertia,
                &gains,
                &mut integral,
                f64::NAN,
            ),
            control_torque_body(
                target,
                current,
                DVec3::ZERO,
                inertia,
                &gains,
                &mut integral,
                -0.01,
            ),
            control_torque_body(
                target,
                current,
                DVec3::ZERO,
                inertia,
                &PidGains {
                    kp: f64::NAN,
                    ..gains
                },
                &mut integral,
                0.01,
            ),
            control_torque_body(
                target,
                current,
                DVec3::ZERO,
                inertia,
                &PidGains {
                    output_clamp: f64::NAN,
                    ..gains
                },
                &mut integral,
                0.01,
            ),
        ];
        for torque in invalid_cases {
            assert_eq!(
                torque,
                DVec3::ZERO,
                "invalid control input must fail closed"
            );
        }
        assert_eq!(
            integral, baseline,
            "invalid control inputs must not poison the finite integral"
        );

        // A corrupt integral is discarded before the next control solve:
        // the result matches a clean zero-integral solve.
        let mut corrupt_integral = DVec3::new(f64::NAN, 0.0, 0.0);
        let corrupt_torque = control_torque_body(
            target,
            current,
            DVec3::ZERO,
            inertia,
            &gains,
            &mut corrupt_integral,
            0.01,
        );
        let mut clean_integral = DVec3::ZERO;
        let clean_torque = control_torque_body(
            target,
            current,
            DVec3::ZERO,
            inertia,
            &gains,
            &mut clean_integral,
            0.01,
        );
        assert_eq!(corrupt_torque, clean_torque);
        assert_eq!(corrupt_integral, clean_integral);
        assert!(corrupt_torque.is_finite() && corrupt_integral.is_finite());

        // Helper-level guards keep the state finite too.
        assert_eq!(attitude_error_body(bad_quat, current), DVec3::ZERO);
        assert_eq!(attitude_error_angle(target, bad_quat), 0.0);
        assert_eq!(
            integral_with_anti_windup(baseline, DVec3::new(f64::NAN, 0.0, 0.0), 0.01, 5.0),
            baseline
        );
        assert_eq!(
            integral_with_anti_windup(DVec3::new(f64::NAN, 0.0, 0.0), DVec3::ZERO, 0.01, 5.0),
            DVec3::ZERO
        );
        assert_eq!(
            clamp_torque(DVec3::new(f64::NAN, 0.0, 0.0), 1.0e8),
            DVec3::ZERO
        );
        assert_eq!(clamp_torque(DVec3::X, f64::NAN), DVec3::ZERO);

        // A valid state still produces finite, nonzero torque.
        let mut valid_integral = DVec3::ZERO;
        let valid = control_torque_body(
            target,
            current,
            DVec3::ZERO,
            inertia,
            &gains,
            &mut valid_integral,
            0.01,
        );
        assert!(valid.is_finite() && valid.length() > 0.0);
        assert!(valid_integral.is_finite());
    }

    #[test]
    fn coast_braking_converges_within_the_derived_deadband() {
        let inertia = DVec3::splat(5.2e6);
        let authority = 5_000.0;
        let target = DQuat::IDENTITY;
        // Start at a realistic large entry error and integrate only the
        // coast law; a pure bang-bang loop with braking must settle once.
        let mut orientation = DQuat::from_rotation_y(160.0_f64.to_radians());
        let mut rate = DVec3::ZERO;
        let dt = 1.0 / 64.0;
        let alpha = authority / inertia.y;
        let angle_db = (COAST_ATTITUDE_RATE_DEADBAND_RADPS * COAST_ATTITUDE_RATE_DEADBAND_RADPS
            / (2.0 * alpha))
            .max(COAST_ATTITUDE_MIN_ANGLE_DEADBAND_RAD);
        let mut entered_deadband = false;
        let mut max_error_after = 0.0_f64;
        for _ in 0..12_000 {
            let torque = coast_attitude_torque(target, orientation, rate, inertia, authority, dt);
            if torque == DVec3::ZERO {
                entered_deadband = true;
            }
            let alpha = torque / inertia;
            rate += alpha * dt;
            orientation = (orientation * DQuat::from_scaled_axis(rate * dt)).normalize();
            let error = attitude_error_angle(target, orientation);
            if entered_deadband {
                max_error_after = max_error_after.max(error);
            }
        }
        let error = attitude_error_angle(target, orientation);
        assert!(
            entered_deadband,
            "coast braking never entered its derived deadband (final error {error})"
        );
        assert!(
            error <= 3.0 * angle_db,
            "coast braking diverged: {error} rad vs {angle_db} rad deadband"
        );
        assert!(
            max_error_after <= 3.0 * angle_db,
            "coast braking drifted outside the deadband: {max_error_after} rad"
        );
        assert!(
            rate.length() <= COAST_ATTITUDE_RATE_DEADBAND_RADPS + 0.01,
            "coast brake left residual rate {}",
            rate.length()
        );
        // A state inside the derived window commands zero so the cluster can
        // shut off instead of firing against its minimum impulse bit.
        let inside_error = 0.5 * angle_db;
        let inside = DQuat::from_rotation_y(-inside_error);
        assert_eq!(
            coast_attitude_torque(target, inside, DVec3::ZERO, inertia, authority, dt),
            DVec3::ZERO,
            "inside the derived deadband the cluster must be shut down"
        );
    }

    #[test]
    fn coast_braking_uses_full_authority_against_a_large_error_and_fails_closed() {
        let inertia = DVec3::splat(5.2e6);
        let authority = 5_000.0;
        let target = DQuat::IDENTITY;
        let current = DQuat::from_rotation_y(90.0_f64.to_radians());
        let torque =
            coast_attitude_torque(target, current, DVec3::ZERO, inertia, authority, 1.0 / 64.0);
        assert!((torque.y.abs() - authority).abs() < 1e-9);
        assert!(torque.x.abs() < 1e-9 && torque.z.abs() < 1e-9);

        for bad in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert_eq!(
                coast_attitude_torque(target, current, DVec3::ZERO, inertia, bad, 1.0 / 64.0),
                DVec3::ZERO
            );
        }
        assert_eq!(
            coast_attitude_torque(
                target,
                current,
                DVec3::new(f64::NAN, 0.0, 0.0),
                inertia,
                authority,
                1.0 / 64.0
            ),
            DVec3::ZERO
        );
        assert_eq!(
            coast_attitude_torque(
                target,
                current,
                DVec3::ZERO,
                DVec3::new(0.0, 1.0, 1.0),
                authority,
                1.0 / 64.0
            ),
            DVec3::ZERO
        );
    }
}
