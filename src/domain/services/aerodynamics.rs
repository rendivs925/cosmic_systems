//! Aerodynamic force and torque model for the rocket.
//!
//! All formulas consume the shared atmosphere model
//! (`domain::services::atmosphere`). Forces are expressed in the vehicle body
//! frame where +Y is the longitudinal axis, +X and +Z are the two lateral axes
//! (`X × Y = Z`) as defined by `rocket_dynamics`; systems rotate them to the
//! planet-inertial frame and feed the 6-DOF accumulators. Nothing here writes
//! a transform (AGENTS.md section 17).
//!
//! ## Body axes
//!
//! The airframe is axisymmetric, so +X and +Z have no external landmark; they
//! are the two lateral directions of the current attitude. The model therefore
//! resolves the lateral flow into two per-axis planes instead of borrowing
//! aircraft names:
//!
//! - the **X-plane flow angle** `α_x` is in-plane: the angle between the
//!   velocity projection onto the body X-Y plane and the longitudinal +Y axis,
//!   positive toward −X; its normal force acts along body +X;
//! - the **Z flow angle** `β_z` is out-of-plane: the elevation of the velocity
//!   out of the X-Y plane along +Z; its side force acts along `lift_dir × v̂`
//!   (body +Z for nose-first flow).
//!
//! ## Model
//!
//! - Dynamic pressure: `q = ½·ρ·v²`.
//! - Mach: `M = v / a`.
//! - X-plane flow angle: `α_x = atan2(−v_x, v_y)` in the body frame.
//! - Z flow angle: `β_z = asin(v_z / |v|)` in the body frame.
//! - Coefficients (analytic approximations, documented limits): axial drag
//!   `Cd = 0.3` for nose-first flow, rising to a blunt-face `Cd = 1.1` for
//!   base-first flow, and the same linear normal-force slope in both lateral
//!   planes, `Cn_x = 1.5·α_x` and `Cn_z = −1.5·β_z`. `α_x` is folded to the
//!   nearest body end for the normal-force law: an axisymmetric airframe flown
//!   engines-first sees the same lateral physics as the equivalent small angle
//!   measured from the windward end, so a 180° axial flow must not produce a
//!   `π·slope` lateral force. The airframe is
//!   axisymmetric with no modelled fins, so the two lateral planes are
//!   physically equivalent; equal slopes make the force and torque model
//!   invariant under roll about the longitudinal axis. The previous `−0.8`
//!   yaw-plane slope was an arbitrary anisotropy, not a geometry result. The
//!   common magnitude retains the validated pitch-plane slope. Tabulated data
//!   can replace these behind the same interface.
//! - Drag opposes velocity. The X normal force acts along body +X projected
//!   perpendicular to velocity; the Z force acts along `lift_dir × v̂` for
//!   nose-first flow. Coefficient signs carry deflection direction. The axial
//!   drag coefficient blends between the nose-first value and the blunt-base
//!   value by the base-facing flow fraction, so a booster descending
//!   engines-first presents its blunt aft face (a launch-vehicle base) rather
//!   than the coefficient of the pointed nose.
//! - Center of pressure is a simple geometric estimate forward of the
//!   mid-length; aerodynamic torque is `τ = (r_CoP − r_COM) × F`.

use crate::domain::math::DVec3;

/// Dynamic pressure: `q = ½·ρ·v²`. Non-finite inputs fail closed to zero.
pub fn dynamic_pressure_q(density_kg_m3: f64, speed_mps: f64) -> f64 {
    if !density_kg_m3.is_finite() || !speed_mps.is_finite() {
        return 0.0;
    }
    let q = 0.5 * density_kg_m3 * speed_mps * speed_mps;
    if q.is_finite() {
        q
    } else {
        0.0
    }
}

/// Mach number: speed divided by the local speed of sound. Zero in vacuum or
/// for non-finite inputs.
pub fn mach_number(speed_mps: f64, speed_of_sound_mps: f64) -> f64 {
    if !speed_mps.is_finite() || !speed_of_sound_mps.is_finite() || speed_of_sound_mps <= 1e-9 {
        0.0
    } else {
        let mach = speed_mps / speed_of_sound_mps;
        if mach.is_finite() {
            mach
        } else {
            0.0
        }
    }
}

/// X-plane flow angle, radians, in the body frame: the angle of the velocity
/// projection onto the body X-Y plane, measured from the longitudinal +Y axis
/// toward −X. Positive when the velocity has a −X component.
///
/// A zero air-relative velocity has no defined flow angle. Returning `atan2`
/// on the signed-zero vector yields an arbitrary ±π, so the degenerate case is
/// reported as zero, matching [`angle_of_sideslip`]. Aerodynamic forces already
/// gate on airspeed, so this only affects recorded/sensed attitude telemetry.
pub fn angle_of_attack(body_velocity: DVec3) -> f64 {
    if !body_velocity.is_finite() {
        return 0.0;
    }
    if body_velocity.length_squared() < 1e-18 {
        0.0
    } else {
        (-body_velocity.x).atan2(body_velocity.y)
    }
}

/// Z flow angle, radians, in the body frame: the elevation of the velocity out
/// of the body X-Y plane along +Z. Positive when the velocity has a +Z
/// component.
pub fn angle_of_sideslip(body_velocity: DVec3) -> f64 {
    if !body_velocity.is_finite() {
        return 0.0;
    }
    let speed = body_velocity.length();
    if !speed.is_finite() || speed < 1e-9 {
        0.0
    } else {
        let value = (body_velocity.z / speed).clamp(-1.0, 1.0).asin();
        if value.is_finite() {
            value
        } else {
            0.0
        }
    }
}

/// Total angle between the longitudinal `+Y` axis and the air-relative
/// velocity, radians in `[0, π]`.
///
/// This is the physical angle of attack reported to the pilot. The force model
/// deliberately resolves the flow into per-axis planes
/// ([`angle_of_attack`]/[`angle_of_sideslip`]); those are coefficient inputs,
/// not the total flow angle. Returns `None` when the air-relative velocity is
/// undefined (zero airspeed), rather than inventing zero.
pub fn total_angle_of_attack(body_velocity: DVec3) -> Option<f64> {
    if !body_velocity.is_finite() {
        return None;
    }
    let speed = body_velocity.length();
    if !speed.is_finite() || speed < 1e-9 {
        None
    } else {
        Some((body_velocity.y / speed).clamp(-1.0, 1.0).acos())
    }
}

/// Sideslip angle of the air-relative velocity in the longitudinal plane,
/// radians. Positive when the velocity has a `+X` lateral component.
///
/// `+X` and `+Z` are the two lateral body axes (the airframe is axisymmetric),
/// so the convention is documented rather than physical. Returns `None` for
/// zero airspeed.
pub fn total_sideslip(body_velocity: DVec3) -> Option<f64> {
    if !body_velocity.is_finite() {
        return None;
    }
    let speed = body_velocity.length();
    if !speed.is_finite() || speed < 1e-9 {
        None
    } else {
        let value = body_velocity.x.atan2(body_velocity.y);
        if value.is_finite() {
            Some(value)
        } else {
            None
        }
    }
}

/// Common lateral normal-force slope, per radian. The airframe is
/// axisymmetric, so both lateral planes must use this one value; the sign is
/// carried by each plane's coefficient definition below.
pub const LATERAL_NORMAL_FORCE_SLOPE_PER_RAD: f64 = 1.5;

/// Fold an X-plane flow angle to the windward body end, radians.
///
/// [`angle_of_attack`] reports the signed angle from the longitudinal +Y axis,
/// so an engines-first flow is near ±π. The normal-force law is only calibrated
/// for a small angle measured from the end facing the flow; feeding it ±π
/// would command a `π × slope` lateral force at perfectly axial flow. Folding
/// preserves the small-angle response bit-for-bit and is continuous at ±90°.
pub fn folded_normal_flow_angle(alpha_rad: f64) -> f64 {
    if !alpha_rad.is_finite() {
        return 0.0;
    }
    if alpha_rad > std::f64::consts::FRAC_PI_2 {
        std::f64::consts::PI - alpha_rad
    } else if alpha_rad < -std::f64::consts::FRAC_PI_2 {
        -std::f64::consts::PI - alpha_rad
    } else {
        alpha_rad
    }
}

/// Axial drag coefficient for nose-first flow, referenced to the frontal
/// area. The vehicle is streamlined toward the nose, so its axial drag is
/// modest. Documented approximation; tabulated data can replace it behind the
/// same interface.
pub const AXIAL_DRAG_COEFFICIENT: f64 = 0.3;

/// Axial drag coefficient for base-first flow, referenced to the same frontal
/// area. A launch-vehicle base is a blunt face — engine section and, on a
/// recoverable stage, the entry heat shield — not a pointed forebody. A
/// flat-faced blunt body in the supersonic regime carries `Cd ≈ 1.0–1.2`;
/// `1.1` is a representative value (Hoerner-style flat-face cylinder data),
/// not a wind-tunnel measurement of this airframe. It is the coefficient a
/// descending booster actually presents, and omitting it made the recovery
/// stage less draggy than the generic spent-stage debris path.
pub const BASE_FIRST_AXIAL_DRAG_COEFFICIENT: f64 = 1.1;

/// Fraction of the flow that reaches the blunt base, in `[0, 1]`.
///
/// Body `+Y` is tail-to-nose, so a nose-first flow has `v_y > 0` and a
/// base-first flow has `v_y < 0`. The weight is the axial component of the
/// base-facing flow direction: exactly 1 for axial base-first flow, 0 for any
/// nose-first or purely transverse flow, and continuous across ±90°.
pub fn base_first_flow_weight(body_velocity: DVec3) -> f64 {
    if !body_velocity.is_finite() {
        return 0.0;
    }
    let speed = body_velocity.length();
    if !speed.is_finite() || speed < 1e-9 {
        0.0
    } else {
        let weight = (-body_velocity.y / speed).max(0.0);
        if weight.is_finite() {
            weight
        } else {
            0.0
        }
    }
}

/// Axial drag coefficient for the current flow orientation.
///
/// `nose_first_cd` is the coefficient the model already computes (including
/// nose-bluntness growth). It is blended toward
/// [`BASE_FIRST_AXIAL_DRAG_COEFFICIENT`] by
/// [`base_first_flow_weight`]. Nose-first flow returns `nose_first_cd`
/// exactly, so the prograde ascent path is unchanged; axial base-first flow
/// returns the blunt-face value exactly. Ablation grows the nose-first term
/// only, because a base-first entry presents the heat shield, not the nose.
pub fn drag_coefficient_for_flow(nose_first_cd: f64, body_velocity: DVec3) -> f64 {
    if !nose_first_cd.is_finite() || !body_velocity.is_finite() {
        return 0.0;
    }
    let base_weight = base_first_flow_weight(body_velocity);
    let coefficient =
        nose_first_cd * (1.0 - base_weight) + BASE_FIRST_AXIAL_DRAG_COEFFICIENT * base_weight;
    if coefficient.is_finite() {
        coefficient
    } else {
        0.0
    }
}

/// Analytic aerodynamic coefficients for the two lateral body axes:
/// `(cd, cn_x, cn_z)` from the X-plane and Z-plane flow angles. `cn_x` scales
/// the normal force along +X; `cn_z` scales the side force along `lift_dir × v̂`
/// (body +Z for nose-first flow). Linear models; documented approximations.
/// Both lateral slopes have the same magnitude by axisymmetry.
///
/// `cd` here is the nose-first axial value; the caller blends it for a
/// base-first flow with [`drag_coefficient_for_flow`], which needs the body
/// velocity the coefficient pair does not carry.
pub fn aerodynamic_coefficients(alpha_rad: f64, beta_rad: f64) -> (f64, f64, f64) {
    if !alpha_rad.is_finite() || !beta_rad.is_finite() {
        return (0.0, 0.0, 0.0);
    }
    let cd = AXIAL_DRAG_COEFFICIENT;
    let cn_x = LATERAL_NORMAL_FORCE_SLOPE_PER_RAD * folded_normal_flow_angle(alpha_rad);
    let cn_z = -LATERAL_NORMAL_FORCE_SLOPE_PER_RAD * beta_rad;
    (cd, cn_x, cn_z)
}

/// How strongly relative nose bluntness raises base drag. An ablated (blunter)
/// nose increases the wave-drag contribution; the ratio is current/initial
/// nose radius, so an unablated vehicle (ratio 1) keeps the baseline Cd.
pub const NOSE_BLUNTNNESS_DRAG_FACTOR: f64 = 0.5;

/// Nose-bluntness-aware variant of [`aerodynamic_coefficients`]:
/// `nose_radius_ratio = nose_radius_current / nose_radius_initial ≥ 1`.
/// Ablation blunts the nose, raising Cd (and its base component); the two
/// lateral normal coefficients are unchanged. A ratio of exactly 1 reproduces
/// [`aerodynamic_coefficients`] bit-for-bit (regression-tested).
pub fn aerodynamic_coefficients_with_nose_bluntness(
    alpha_rad: f64,
    beta_rad: f64,
    nose_radius_ratio: f64,
) -> (f64, f64, f64) {
    if !alpha_rad.is_finite() || !beta_rad.is_finite() || !nose_radius_ratio.is_finite() {
        return (0.0, 0.0, 0.0);
    }
    let (base_cd, cn_x, cn_z) = aerodynamic_coefficients(alpha_rad, beta_rad);
    let bluntness_growth = (nose_radius_ratio.max(1.0) - 1.0).min(MAX_BLUNTNNESS_GROWTH);
    let cd = base_cd * (1.0 + NOSE_BLUNTNNESS_DRAG_FACTOR * bluntness_growth);
    (cd, cn_x, cn_z)
}

/// Cap on the modeled bluntness growth so extreme recession cannot produce
/// unphysical drag (Cd ≤ 2× baseline).
pub const MAX_BLUNTNNESS_GROWTH: f64 = 2.0;

/// Drag force in the body frame: opposes the velocity, magnitude `q·Cd·A`.
pub fn drag_force_body(
    dynamic_pressure_pa: f64,
    drag_coefficient: f64,
    reference_area_m2: f64,
    body_velocity: DVec3,
) -> DVec3 {
    if !dynamic_pressure_pa.is_finite()
        || !drag_coefficient.is_finite()
        || !reference_area_m2.is_finite()
        || !body_velocity.is_finite()
    {
        return DVec3::ZERO;
    }
    let speed = body_velocity.length();
    if !speed.is_finite() || speed < 1e-9 {
        return DVec3::ZERO;
    }
    let force =
        -body_velocity / speed * (dynamic_pressure_pa * drag_coefficient * reference_area_m2);
    if force.is_finite() {
        force
    } else {
        DVec3::ZERO
    }
}

/// X-axis normal force in the body frame: along body +X projected
/// perpendicular to the velocity, magnitude `q·Cn_x·A`.
pub fn lift_force_body(
    dynamic_pressure_pa: f64,
    normal_x_coefficient: f64,
    reference_area_m2: f64,
    body_velocity: DVec3,
) -> DVec3 {
    if !dynamic_pressure_pa.is_finite()
        || !normal_x_coefficient.is_finite()
        || !reference_area_m2.is_finite()
        || !body_velocity.is_finite()
    {
        return DVec3::ZERO;
    }
    let Some(direction) = lift_direction(body_velocity) else {
        return DVec3::ZERO;
    };
    let force = direction * (dynamic_pressure_pa * normal_x_coefficient * reference_area_m2);
    if force.is_finite() {
        force
    } else {
        DVec3::ZERO
    }
}

/// Z-axis side force in the body frame: perpendicular to both velocity and the
/// X normal direction, magnitude `q·Cn_z·A`. The cross product uses the axial
/// direction oriented toward the nose, not the raw velocity: for an
/// engines-first flow the raw `lift_dir × v̂` reverses and would reinforce the
/// sideslip instead of restoring it.
pub fn side_force_body(
    dynamic_pressure_pa: f64,
    normal_z_coefficient: f64,
    reference_area_m2: f64,
    body_velocity: DVec3,
) -> DVec3 {
    if !dynamic_pressure_pa.is_finite()
        || !normal_z_coefficient.is_finite()
        || !reference_area_m2.is_finite()
        || !body_velocity.is_finite()
    {
        return DVec3::ZERO;
    }
    let Some(lift_dir) = lift_direction(body_velocity) else {
        return DVec3::ZERO;
    };
    let speed = body_velocity.length();
    if !speed.is_finite() || speed < 1e-9 {
        return DVec3::ZERO;
    }
    let vel_unit = body_velocity / speed;
    let axial_unit = if body_velocity.y < 0.0 {
        -vel_unit
    } else {
        vel_unit
    };
    let side_dir = lift_dir.cross(axial_unit);
    let force = side_dir * (dynamic_pressure_pa * normal_z_coefficient * reference_area_m2);
    if force.is_finite() {
        force
    } else {
        DVec3::ZERO
    }
}

/// Signed X coefficients require a fixed +X normal-force basis. Projecting
/// longitudinal +Y instead would flip this basis with the flow angle and mix
/// the two lateral planes. `None` when the lateral projection is degenerate
/// (flow aligned with +X).
fn lift_direction(body_velocity: DVec3) -> Option<DVec3> {
    if !body_velocity.is_finite() {
        return None;
    }
    let speed = body_velocity.length();
    if !speed.is_finite() || speed < 1e-9 {
        return None;
    }
    let vel_unit = body_velocity / speed;
    let projection = DVec3::X - vel_unit * vel_unit.x;
    let len = projection.length();
    if !len.is_finite() || len < 1e-9 {
        None
    } else {
        Some(projection / len)
    }
}

/// Simple geometric center-of-pressure estimate in the body frame, meters:
/// +0.25·height along +Y, forward (nose-ward) of the geometric center. The
/// modeled center of mass is aft of the geometric center while propellant
/// remains, so this is a **negative** static margin: the aerodynamic torque
/// destabilizes the pitch/yaw axes and the controller must actively stabilize
/// them. That is realistic for a launch vehicle. Documented approximation;
/// refine with a real geometry model later.
pub fn center_of_pressure_m(height_m: f64) -> DVec3 {
    if !height_m.is_finite() {
        return DVec3::ZERO;
    }
    DVec3::new(0.0, height_m * 0.25, 0.0)
}

/// Aerodynamic torque about the center of mass, body frame:
/// `τ = (r_application − r_COM) × F`.
pub fn aerodynamic_torque_body(
    force_body: DVec3,
    application_point_body: DVec3,
    center_of_mass_body: DVec3,
) -> DVec3 {
    if !force_body.is_finite()
        || !application_point_body.is_finite()
        || !center_of_mass_body.is_finite()
    {
        return DVec3::ZERO;
    }
    let torque = (application_point_body - center_of_mass_body).cross(force_body);
    if torque.is_finite() {
        torque
    } else {
        DVec3::ZERO
    }
}

/// Monotonic Max Q tracking: the running maximum dynamic pressure, never
/// decreasing. Non-finite samples do not poison the stored maximum.
pub fn update_max_q(dynamic_pressure_pa: f64, max_q_pa: f64) -> f64 {
    if !dynamic_pressure_pa.is_finite() {
        return if max_q_pa.is_finite() { max_q_pa } else { 0.0 };
    }
    if !max_q_pa.is_finite() {
        return dynamic_pressure_pa;
    }
    dynamic_pressure_pa.max(max_q_pa)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_aerodynamic_coefficients_produce_mirrored_normal_forces() {
        let q = 20_000.0;
        for lateral in [-10.0, 10.0] {
            let x_plane_velocity = DVec3::new(lateral, 200.0, 0.0);
            let (_, cn_x, _) = aerodynamic_coefficients(angle_of_attack(x_plane_velocity), 0.0);
            let x_force = lift_force_body(q, cn_x, AREA, x_plane_velocity);
            assert!(
                x_force.x * lateral < 0.0,
                "X normal force must oppose X-plane flow: {x_force:?}"
            );
            assert!(
                x_force.dot(x_plane_velocity).abs() < 1e-6,
                "X normal force must do no work"
            );

            let z_plane_velocity = DVec3::new(0.0, 200.0, lateral);
            let (_, _, cn_z) = aerodynamic_coefficients(0.0, angle_of_sideslip(z_plane_velocity));
            let z_force = side_force_body(q, cn_z, AREA, z_plane_velocity);
            assert!(
                z_force.z * lateral < 0.0,
                "Z side force must oppose Z-plane flow: {z_force:?}"
            );
            assert!(
                z_force.dot(z_plane_velocity).abs() < 1e-6,
                "Z side force must do no work"
            );
        }
    }

    /// A booster descends engines-first, so the body-frame velocity is near
    /// −Y and [`angle_of_attack`] is near ±π. The normal-force law is
    /// calibrated from the windward end; without folding, a perfectly axial
    /// retrograde flow would command `π × slope` of lateral force.
    #[test]
    fn retrograde_axial_flow_produces_no_lateral_force() {
        let q = dynamic_pressure_q(1.225, 200.0);
        let vel = DVec3::new(0.0, -200.0, 0.0);
        let alpha = angle_of_attack(vel);
        assert!((alpha.abs() - std::f64::consts::PI).abs() < 1e-9);
        let folded = folded_normal_flow_angle(alpha);
        assert!(folded.abs() < 1e-12, "retrograde axial flow must fold to 0");
        let (_, cn_x, cn_z) = aerodynamic_coefficients(alpha, angle_of_sideslip(vel));
        assert!(cn_x.abs() < 1e-12);
        assert!(cn_z.abs() < 1e-12);
        assert_eq!(lift_force_body(q, cn_x, AREA, vel), DVec3::ZERO);
        assert_eq!(side_force_body(q, cn_z, AREA, vel), DVec3::ZERO);
    }

    /// Lateral forces must restore the transverse flow in both directions.
    /// Retrograde flow previously reversed the side-force basis.
    #[test]
    fn retrograde_lateral_flow_is_restored_in_both_planes() {
        let q = dynamic_pressure_q(1.225, 200.0);
        for lateral in [-10.0, 10.0] {
            let x_plane_velocity = DVec3::new(lateral, -200.0, 0.0);
            let (_, cn_x, _) = aerodynamic_coefficients(angle_of_attack(x_plane_velocity), 0.0);
            let x_force = lift_force_body(q, cn_x, AREA, x_plane_velocity);
            assert!(
                x_force.x * lateral < 0.0,
                "retrograde X normal force must oppose X-plane flow: {x_force:?}"
            );
            assert!(x_force.dot(x_plane_velocity).abs() < 1e-6);

            let z_plane_velocity = DVec3::new(0.0, -200.0, lateral);
            let (_, _, cn_z) = aerodynamic_coefficients(0.0, angle_of_sideslip(z_plane_velocity));
            let z_force = side_force_body(q, cn_z, AREA, z_plane_velocity);
            assert!(
                z_force.z * lateral < 0.0,
                "retrograde Z side force must oppose Z-plane flow: {z_force:?}"
            );
            assert!(z_force.dot(z_plane_velocity).abs() < 1e-6);
        }
    }

    /// Folding must leave the prograde small-angle response untouched.
    #[test]
    fn folding_preserves_the_prograde_small_angle_slope() {
        for alpha in [-0.4, -0.1, 0.0, 0.1, 0.4] {
            assert_eq!(folded_normal_flow_angle(alpha), alpha);
        }
        // The mirrored retrograde angle folds to the same magnitude; the
        // physical direction is carried by the lift basis, not the coefficient.
        let prograde = folded_normal_flow_angle(0.1);
        let retrograde = folded_normal_flow_angle(std::f64::consts::PI - 0.1);
        assert!((prograde - retrograde).abs() < 1e-12);
        let retrograde_negative = folded_normal_flow_angle(-std::f64::consts::PI + 0.1);
        assert!((retrograde_negative + 0.1).abs() < 1e-12);
    }

    const AREA: f64 = std::f64::consts::PI * 1.85 * 1.85; // ~10.75 m²

    /// The airframe is axisymmetric, so a given flow angle must produce the
    /// same lateral force magnitude in either plane. Rotating the same
    /// body-relative flow by 90° about the longitudinal axis must not change
    /// the force, i.e. the model is roll-invariant (SC-03/SC-04 audit).
    #[test]
    fn lateral_planes_have_equal_normal_force_slopes_by_axisymmetry() {
        let angle_rad = 0.05_f64;
        let speed_mps = 200.0;
        let (_, cn_x, _) = aerodynamic_coefficients(angle_rad, 0.0);
        let (_, _, cn_z) = aerodynamic_coefficients(0.0, angle_rad);
        assert!((cn_x.abs() - cn_z.abs()).abs() < 1e-12);

        let q = 20_000.0;
        let x_plane_velocity = DVec3::new(-angle_rad.sin(), angle_rad.cos(), 0.0) * speed_mps;
        let z_plane_velocity = DVec3::new(0.0, angle_rad.cos(), angle_rad.sin()) * speed_mps;
        let (_, cn_x, _) = aerodynamic_coefficients(angle_of_attack(x_plane_velocity), 0.0);
        let (_, _, cn_z) = aerodynamic_coefficients(0.0, angle_of_sideslip(z_plane_velocity));
        let x_force = lift_force_body(q, cn_x, AREA, x_plane_velocity);
        let z_force = side_force_body(q, cn_z, AREA, z_plane_velocity);
        assert!(
            (x_force.length() - z_force.length()).abs() < 1e-6,
            "the two lateral planes must have equal force magnitude"
        );
    }

    #[test]
    fn dynamic_pressure_is_half_rho_v_squared() {
        let q = dynamic_pressure_q(1.225, 250.0);
        assert!((q - 0.5 * 1.225 * 250.0 * 250.0).abs() < 1e-6);
    }

    #[test]
    fn mach_is_speed_over_speed_of_sound() {
        assert!((mach_number(680.6, 340.3) - 2.0).abs() < 1e-9);
        assert_eq!(mach_number(100.0, 0.0), 0.0); // vacuum
    }

    #[test]
    fn total_flow_angles_use_the_longitudinal_axis() {
        // Axial flow: zero total AoA and zero sideslip.
        assert_eq!(total_angle_of_attack(DVec3::Y * 100.0), Some(0.0));
        assert_eq!(total_sideslip(DVec3::Y * 100.0), Some(0.0));

        // 10 degrees of pitch about +X puts the velocity toward -Z; the total
        // angle is 10 degrees regardless of which lateral plane carries it.
        let alpha = 10.0_f64.to_radians();
        let pitched = DVec3::new(0.0, 100.0 * alpha.cos(), -100.0 * alpha.sin());
        assert!((total_angle_of_attack(pitched).unwrap() - alpha).abs() < 1e-9);

        // 10 degrees of yaw about +Y puts the velocity toward +X; sideslip is
        // +10 degrees and the total AoA is also 10 degrees.
        let beta = 10.0_f64.to_radians();
        let yawed = DVec3::new(100.0 * beta.sin(), 100.0 * beta.cos(), 0.0);
        assert!((total_sideslip(yawed).unwrap() - beta).abs() < 1e-9);
        assert!((total_angle_of_attack(yawed).unwrap() - beta).abs() < 1e-9);

        // Retrograde axial flow is 180 degrees, not 0.
        assert!(
            (total_angle_of_attack(-DVec3::Y * 100.0).unwrap() - std::f64::consts::PI).abs() < 1e-9
        );

        // Zero airspeed is undefined, not a fabricated zero.
        assert_eq!(total_angle_of_attack(DVec3::ZERO), None);
        assert_eq!(total_sideslip(DVec3::ZERO), None);
    }

    #[test]
    fn x_plane_flow_angle_reflects_x_velocity() {
        assert!(angle_of_attack(DVec3::new(0.0, 10.0, 0.0)).abs() < 1e-9);
        // Velocity toward −X puts the nose on the +X side of the flow.
        let alpha = angle_of_attack(DVec3::new(-1.0, 10.0, 0.0));
        assert!(alpha > 0.0);
        // Velocity toward +X gives the mirrored negative angle.
        let alpha_down = angle_of_attack(DVec3::new(1.0, 10.0, 0.0));
        assert!(alpha_down < 0.0);
        assert!((alpha + alpha_down).abs() < 1e-9);
    }

    #[test]
    fn zero_air_relative_velocity_has_zero_flow_angles() {
        assert_eq!(angle_of_attack(DVec3::ZERO), 0.0);
        // Signed zeros must not produce ±π from atan2.
        assert_eq!(angle_of_attack(DVec3::new(-0.0, -0.0, 0.0)), 0.0);
        assert_eq!(angle_of_attack(DVec3::new(0.0, -0.0, -0.0)), 0.0);
        assert_eq!(angle_of_sideslip(DVec3::new(-0.0, -0.0, -0.0)), 0.0);
    }

    #[test]
    fn z_plane_flow_angle_reflects_z_velocity() {
        assert!(angle_of_sideslip(DVec3::new(0.0, 10.0, 0.0)).abs() < 1e-9);
        let beta = angle_of_sideslip(DVec3::new(0.0, 10.0, 1.0));
        assert!((beta - (1.0 / (101.0f64).sqrt()).asin()).abs() < 1e-9);
        assert!(beta > 0.0);
    }

    #[test]
    fn drag_opposes_velocity_with_q_cd_a() {
        let q = dynamic_pressure_q(1.225, 100.0);
        let vel = DVec3::new(0.0, 100.0, 0.0);
        let drag = drag_force_body(q, 0.3, AREA, vel);
        assert!(drag.dot(vel) < 0.0, "drag must oppose velocity");
        assert!((drag.length() - q * 0.3 * AREA).abs() < 1e-6);
        // Pure axial flow → drag straight down the body axis.
        assert!(drag.x.abs() < 1e-6 && drag.z.abs() < 1e-6);
    }

    #[test]
    fn x_normal_force_is_perpendicular_and_rises_with_x_flow() {
        let q = dynamic_pressure_q(1.225, 100.0);
        let vel = DVec3::new(-1.0, 10.0, 0.0);
        let (_, cn_x, _) = aerodynamic_coefficients(angle_of_attack(vel), angle_of_sideslip(vel));
        let lift = lift_force_body(q, cn_x, AREA, vel);
        assert!(
            lift.dot(vel).abs() < 1e-6,
            "the X normal force must be perpendicular to velocity"
        );
        assert!((lift.length() - q * cn_x * AREA).abs() < 1e-6);
        assert!(
            lift.x * vel.x < 0.0 && lift.y > 0.0,
            "a positive X-plane flow angle must produce a restoring +X force"
        );
    }

    #[test]
    fn lateral_force_planes_are_the_two_body_axes() {
        let q = dynamic_pressure_q(1.225, 100.0);
        // X-plane flow: force in the X-Y plane, no Z component.
        let x_vel = DVec3::new(1.0, 10.0, 0.0);
        let (_, cn_x, _) =
            aerodynamic_coefficients(angle_of_attack(x_vel), angle_of_sideslip(x_vel));
        let x_force = lift_force_body(q, cn_x, AREA, x_vel);
        assert!(x_force.x.abs() > 0.0);
        assert!(x_force.z.abs() < 1e-9, "X-plane force must not leak into Z");

        // Z-plane flow: force in the Y-Z plane, no X component.
        let z_vel = DVec3::new(0.0, 10.0, 1.0);
        let (_, _, cn_z) =
            aerodynamic_coefficients(angle_of_attack(z_vel), angle_of_sideslip(z_vel));
        let z_force = side_force_body(q, cn_z, AREA, z_vel);
        assert!(z_force.z.abs() > 0.0);
        assert!(z_force.x.abs() < 1e-9, "Z-plane force must not leak into X");
    }

    #[test]
    fn z_side_force_is_mutually_perpendicular() {
        let q = dynamic_pressure_q(1.225, 100.0);
        let vel = DVec3::new(0.0, 10.0, 1.0);
        let (_, _, cn_z) = aerodynamic_coefficients(angle_of_attack(vel), angle_of_sideslip(vel));
        let lift = lift_force_body(q, 0.0, AREA, vel);
        let side = side_force_body(q, cn_z, AREA, vel);
        assert!(side.dot(vel).abs() < 1e-6);
        assert!(side.dot(lift).abs() < 1e-6);
        assert!((side.length() - q * cn_z.abs() * AREA).abs() < 1e-6);
    }

    #[test]
    fn no_aero_force_when_aligned_with_flow() {
        let q = dynamic_pressure_q(1.225, 100.0);
        let vel = DVec3::new(0.0, 100.0, 0.0);
        let (_, cn_x, cn_z) = aerodynamic_coefficients(0.0, 0.0);
        assert_eq!(lift_force_body(q, cn_x, AREA, vel), DVec3::ZERO);
        assert_eq!(side_force_body(q, cn_z, AREA, vel), DVec3::ZERO);
    }

    #[test]
    fn aerodynamic_torque_from_cop_offset() {
        let cop = DVec3::new(0.0, 5.0, 0.0);
        let com = DVec3::new(0.0, -20.0, 0.0);
        let force = DVec3::new(0.0, 0.0, 1_000.0);
        let torque = aerodynamic_torque_body(force, cop, com);
        // r = (0, 25, 0) × F = (25*1000, 0, 0).
        assert!((torque - DVec3::new(25_000.0, 0.0, 0.0)).length() < 1e-6);
        // Torque is perpendicular to the force it comes from.
        assert!(torque.dot(force).abs() < 1e-6);
    }

    #[test]
    fn center_of_pressure_is_forward_of_the_geometric_center() {
        let cop = center_of_pressure_m(70.0);
        assert_eq!(cop, DVec3::new(0.0, 17.5, 0.0));
    }

    #[test]
    fn fueled_center_of_mass_is_aft_of_the_center_of_pressure() {
        use crate::domain::services::rocket_dynamics::rocket_inertia_tensor;
        let (_, com) = rocket_inertia_tensor(25_600.0, 100_000.0, 1.85, 70.0);
        let cop = center_of_pressure_m(70.0);
        assert!(
            com.y < 0.0,
            "fuel-weighted center of mass must be aft of the geometric center"
        );
        assert!(
            cop.y > com.y,
            "CP forward of COM is a negative (destabilizing) static margin"
        );
    }

    #[test]
    fn max_q_peak_is_monotonic() {
        assert_eq!(update_max_q(10.0, 5.0), 10.0);
        assert_eq!(update_max_q(3.0, 5.0), 5.0);
        assert_eq!(update_max_q(8.0, 8.0), 8.0);
    }

    #[test]
    fn zero_ablation_reproduces_baseline_coefficients_exactly() {
        // Old-vs-new comparison: an unablated nose (ratio 1) must give the
        // identical coefficients the pre-ablation model produced.
        for (alpha, beta) in [(0.0, 0.0), (0.1, -0.05), (-0.35, 0.2)] {
            let (cd_old, cn_x_old, cn_z_old) = aerodynamic_coefficients(alpha, beta);
            let (cd_new, cn_x_new, cn_z_new) =
                aerodynamic_coefficients_with_nose_bluntness(alpha, beta, 1.0);
            assert_eq!((cd_old, cn_x_old, cn_z_old), (cd_new, cn_x_new, cn_z_new));
        }
    }

    #[test]
    fn ablation_grows_only_base_drag() {
        let alpha = 0.15;
        let beta = -0.03;
        let (_, cn_x, cn_z) = aerodynamic_coefficients(alpha, beta);
        let mut previous_cd = aerodynamic_coefficients(alpha, beta).0;
        for ratio in [1.5_f64, 2.0, 3.0] {
            let (cd, cn_x_r, cn_z_r) =
                aerodynamic_coefficients_with_nose_bluntness(alpha, beta, ratio);
            assert!(cd > previous_cd, "Cd must grow with bluntness ({ratio})");
            assert_eq!(
                (cn_x_r, cn_z_r),
                (cn_x, cn_z),
                "lateral normal coefficients unchanged"
            );
            assert!(cd <= 0.6 + 1e-12, "Cd capped at 2x baseline");
            previous_cd = cd;
        }
    }

    /// A booster descending engines-first has body velocity along −Y. The base
    /// is then the windward face, so the flow weight must be exactly 1 there
    /// and 0 for the nose-first and purely transverse cases.
    #[test]
    fn base_first_flow_weight_is_the_axial_base_facing_fraction() {
        assert_eq!(base_first_flow_weight(DVec3::new(0.0, -100.0, 0.0)), 1.0);
        assert_eq!(base_first_flow_weight(DVec3::new(0.0, 100.0, 0.0)), 0.0);
        assert_eq!(base_first_flow_weight(DVec3::new(100.0, 0.0, 0.0)), 0.0);
        assert_eq!(base_first_flow_weight(DVec3::new(0.0, 0.0, -100.0)), 0.0);
        assert_eq!(base_first_flow_weight(DVec3::ZERO), 0.0);
        // A 30° base-first flow reaches the base with its axial fraction.
        let angle = 30.0_f64.to_radians();
        let weight = base_first_flow_weight(DVec3::new(0.0, -angle.cos(), angle.sin()) * 100.0);
        assert!((weight - angle.cos()).abs() < 1e-12);
    }

    /// Prograde ascent must remain bit-for-bit identical: the blend returns the
    /// nose-first coefficient exactly when no flow reaches the base.
    #[test]
    fn nose_first_drag_coefficient_is_unchanged() {
        let body_velocity = DVec3::new(3.0, 200.0, -2.0);
        let (cd, _, _) = aerodynamic_coefficients(angle_of_attack(body_velocity), 0.0);
        assert_eq!(drag_coefficient_for_flow(cd, body_velocity), cd);
        assert_eq!(
            drag_coefficient_for_flow(0.45, body_velocity),
            0.45,
            "nose-bluntness growth must pass through untouched"
        );
    }

    /// Axial engines-first flow presents the blunt base, so the axial drag
    /// coefficient is the blunt-face value regardless of nose ablation.
    #[test]
    fn axial_base_first_flow_uses_the_blunt_face_coefficient() {
        let body_velocity = DVec3::new(0.0, -200.0, 0.0);
        assert_eq!(
            drag_coefficient_for_flow(AXIAL_DRAG_COEFFICIENT, body_velocity),
            BASE_FIRST_AXIAL_DRAG_COEFFICIENT
        );
        assert_eq!(
            drag_coefficient_for_flow(0.6, body_velocity),
            BASE_FIRST_AXIAL_DRAG_COEFFICIENT,
            "base-first entry presents the heat shield, not an ablated nose"
        );
        let drag = drag_force_body(
            dynamic_pressure_q(1.225, 200.0),
            drag_coefficient_for_flow(AXIAL_DRAG_COEFFICIENT, body_velocity),
            AREA,
            body_velocity,
        );
        assert!(
            drag.y > 0.0,
            "base-first drag must oppose a −Y flow by pushing +Y"
        );
        assert!(drag.x.abs() < 1e-9 && drag.z.abs() < 1e-9);
    }

    /// A purely transverse flow has no axial component, so it must keep the
    /// nose-first coefficient and not gain blunt-base drag from the blend.
    #[test]
    fn transverse_flow_keeps_the_nose_first_drag_coefficient() {
        assert_eq!(
            drag_coefficient_for_flow(0.3, DVec3::new(0.0, 0.0, 100.0)),
            0.3
        );
        // Just past ±90° the weight is continuous, not a step.
        let past = drag_coefficient_for_flow(0.3, DVec3::new(0.0, -1.0, 100.0));
        assert!(past > 0.3 && past < BASE_FIRST_AXIAL_DRAG_COEFFICIENT);
    }

    #[test]
    fn non_finite_aerodynamic_inputs_fail_closed() {
        let bad = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        for value in bad {
            assert_eq!(dynamic_pressure_q(value, 100.0), 0.0);
            assert_eq!(dynamic_pressure_q(1.225, value), 0.0);
            assert_eq!(mach_number(value, 340.0), 0.0);
            assert_eq!(mach_number(100.0, value), 0.0);
            assert_eq!(folded_normal_flow_angle(value), 0.0);

            let bad_vector = DVec3::new(value, 1.0, 0.0);
            assert_eq!(angle_of_attack(bad_vector), 0.0);
            assert_eq!(angle_of_sideslip(bad_vector), 0.0);
            assert_eq!(total_angle_of_attack(bad_vector), None);
            assert_eq!(total_sideslip(bad_vector), None);
            assert_eq!(base_first_flow_weight(bad_vector), 0.0);
            assert_eq!(drag_coefficient_for_flow(value, DVec3::Y * 100.0), 0.0);
            assert_eq!(drag_coefficient_for_flow(0.3, bad_vector), 0.0);
            assert_eq!(aerodynamic_coefficients(value, 0.0), (0.0, 0.0, 0.0));
            assert_eq!(aerodynamic_coefficients(0.0, value), (0.0, 0.0, 0.0));
            assert_eq!(
                aerodynamic_coefficients_with_nose_bluntness(0.1, 0.0, value),
                (0.0, 0.0, 0.0)
            );

            assert_eq!(
                drag_force_body(value, 0.3, AREA, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(
                drag_force_body(1000.0, value, AREA, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(
                drag_force_body(1000.0, 0.3, value, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(drag_force_body(1000.0, 0.3, AREA, bad_vector), DVec3::ZERO);
            assert_eq!(
                lift_force_body(value, 0.1, AREA, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(
                lift_force_body(1000.0, value, AREA, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(
                lift_force_body(1000.0, 0.1, value, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(lift_force_body(1000.0, 0.1, AREA, bad_vector), DVec3::ZERO);
            assert_eq!(
                side_force_body(value, 0.1, AREA, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(
                side_force_body(1000.0, value, AREA, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(
                side_force_body(1000.0, 0.1, value, DVec3::Y * 100.0),
                DVec3::ZERO
            );
            assert_eq!(side_force_body(1000.0, 0.1, AREA, bad_vector), DVec3::ZERO);
            assert_eq!(center_of_pressure_m(value), DVec3::ZERO);
            assert_eq!(
                aerodynamic_torque_body(bad_vector, DVec3::Y, DVec3::ZERO),
                DVec3::ZERO
            );
            assert_eq!(
                aerodynamic_torque_body(DVec3::X, bad_vector, DVec3::ZERO),
                DVec3::ZERO
            );
            assert_eq!(
                aerodynamic_torque_body(DVec3::X, DVec3::Y, bad_vector),
                DVec3::ZERO
            );
            assert_eq!(update_max_q(value, 500.0), 500.0);
            assert_eq!(update_max_q(500.0, value), 500.0);
            assert_eq!(update_max_q(value, value), 0.0);
        }
        // Overflowing finite inputs also fail to zero rather than infinity.
        assert_eq!(dynamic_pressure_q(1.0, 1.0e200), 0.0);
        assert_eq!(mach_number(1.0e308, 1.0e-308), 0.0);
        // Finite inputs keep their existing values.
        assert!(dynamic_pressure_q(1.225, 100.0) > 0.0);
        assert!(drag_force_body(1000.0, 0.3, AREA, DVec3::Y * 100.0).length() > 0.0);
    }
}
