//! Ascent guidance: gravity-turn pitch-over, launch heading, and the ascent
//! phase transition.

use super::attitude::{attitude_from_direction, prograde_attitude};
use crate::domain::entities::rocket::RocketMissionState;
use crate::domain::math::{DQuat, DVec3};
use crate::domain::services::reference_frames::{
    planet_inertial_enu_basis, PlanetInertialEnuError,
};

/// Gravity-turn ascent profile with time-based pitch schedule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AscentGuidanceProfile {
    /// Altitude (m) at which Launch transitions to Ascent.
    pub ascent_start_altitude_m: f64,
    /// Altitude (m) at which the pitch-over begins.
    pub turn_start_altitude_m: f64,
    /// Altitude (m) at which the pitch-over reaches its maximum.
    pub turn_end_altitude_m: f64,
    /// Maximum pitch angle from the local vertical, radians.
    pub max_turn_angle_rad: f64,
    /// Time (s) after liftoff when pitch-over begins (for time-based schedule).
    pub turn_start_time_s: f64,
    /// Time (s) after liftoff when pitch-over ends.
    pub turn_end_time_s: f64,
    /// Pitch-gate: minimum altitude (m) the vehicle must reach before any
    /// pitch-over begins, so low-thrust vehicles clear the pad/tower first
    /// regardless of what the time schedule says.
    pub pitch_gate_min_altitude_m: f64,
    /// Pitch-gate: minimum vertical speed (m/s) required before pitch-over
    /// begins. Together with [`Self::pitch_gate_min_altitude_m`] this keeps
    /// the ascent vertical until the vehicle is genuinely flying.
    pub pitch_gate_min_vertical_speed_mps: f64,
}

impl Default for AscentGuidanceProfile {
    fn default() -> Self {
        Self {
            ascent_start_altitude_m: 5_000.0,
            turn_start_altitude_m: 2_000.0,
            turn_end_altitude_m: 80_000.0,
            max_turn_angle_rad: 80.0_f64.to_radians(),
            turn_start_time_s: 10.0,
            turn_end_time_s: 160.0,
            // Tower-clearance gates: ~8 vehicle heights up and climbing
            // decisively before the gravity turn may start.
            pitch_gate_min_altitude_m: 150.0,
            pitch_gate_min_vertical_speed_mps: 30.0,
        }
    }
}

fn usable_direction(direction: DVec3) -> bool {
    if !direction.is_finite() {
        return false;
    }
    let length_squared = direction.length_squared();
    length_squared.is_finite() && length_squared > 1e-24
}

fn gravity_turn_direction_for_angle(up_dir: DVec3, pitch_axis: DVec3, angle: f64) -> DVec3 {
    if !usable_direction(up_dir) {
        return DVec3::Y;
    }
    if !usable_direction(pitch_axis) || !angle.is_finite() {
        return up_dir.normalize();
    }
    let direction = (DQuat::from_axis_angle(pitch_axis, angle) * up_dir).normalize();
    if direction.is_finite() {
        direction
    } else {
        up_dir.normalize()
    }
}

impl AscentGuidanceProfile {
    pub fn new(
        ascent_start_altitude_m: f64,
        turn_start_altitude_m: f64,
        turn_end_altitude_m: f64,
        max_turn_angle_rad: f64,
    ) -> Self {
        Self {
            ascent_start_altitude_m,
            turn_start_altitude_m,
            turn_end_altitude_m,
            max_turn_angle_rad,
            turn_start_time_s: 10.0,
            turn_end_time_s: 160.0,
            pitch_gate_min_altitude_m: 150.0,
            pitch_gate_min_vertical_speed_mps: 30.0,
        }
    }
}

/// A prograde, ascending-node horizontal launch solution in the local
/// planet-inertial ENU-like frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AscendingNodeLaunchHeading {
    /// Unit horizontal heading in planet-centered inertial coordinates.
    pub direction_pci: DVec3,
    /// Azimuth east of north in radians.
    pub azimuth_east_of_north_rad: f64,
}

/// Reasons an inclination target cannot produce a safe local launch heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AscendingNodeLaunchHeadingError {
    InvalidTargetInclination,
    InvalidLocalFrame(PlanetInertialEnuError),
    UnreachableInclination,
}

/// Compute the deterministic prograde ascending-node heading for an orbit
/// inclination measured from `spin_axis`.
///
/// `position_m` and `spin_axis` are planet-centered inertial vectors in meters
/// and unitless direction respectively. The local frame supplies east, north,
/// and up. The selected ascending solution has a non-negative north component
/// and satisfies `cos(i) = cos(latitude) * sin(azimuth)`, where azimuth is
/// measured east of north. The other mathematical solution is southbound and
/// would descend through the equator, so it is deliberately not selected.
///
/// An orbit is reachable only when `abs(cos(i)) <= cos(latitude)`. Polar sites
/// have no defined azimuth. Both cases return an error instead of substituting
/// a generic world axis that could steer into the wrong orbital plane.
pub fn prograde_ascending_node_launch_heading(
    position_m: DVec3,
    spin_axis: DVec3,
    target_inclination_rad: f64,
) -> Result<AscendingNodeLaunchHeading, AscendingNodeLaunchHeadingError> {
    if !target_inclination_rad.is_finite()
        || !(0.0..=std::f64::consts::PI).contains(&target_inclination_rad)
    {
        return Err(AscendingNodeLaunchHeadingError::InvalidTargetInclination);
    }

    let basis = planet_inertial_enu_basis(position_m, spin_axis)
        .map_err(AscendingNodeLaunchHeadingError::InvalidLocalFrame)?;
    let normalized_spin_axis = spin_axis.normalize();
    let cos_latitude = (1.0 - normalized_spin_axis.dot(basis.up).powi(2))
        .max(0.0)
        .sqrt();
    let sin_azimuth = target_inclination_rad.cos() / cos_latitude;
    if !sin_azimuth.is_finite() || sin_azimuth.abs() > 1.0 + 1.0e-12 {
        return Err(AscendingNodeLaunchHeadingError::UnreachableInclination);
    }

    let azimuth_east_of_north_rad = sin_azimuth.clamp(-1.0, 1.0).asin();
    let direction_pci = (basis.north * azimuth_east_of_north_rad.cos()
        + basis.east * azimuth_east_of_north_rad.sin())
    .normalize();
    Ok(AscendingNodeLaunchHeading {
        direction_pci,
        azimuth_east_of_north_rad,
    })
}

/// Maximum lateral bias of ascent plane steering, radians (~10°). The
/// inherited-rotation plane error is largest while horizontal speed is still
/// low; bounding the steering angle keeps the ascent from turning sharply
/// cross-range on the pad while the propellant and thrust budget is tight.
const ASCENT_PLANE_STEERING_MAX_BIAS_RAD: f64 = 10.0_f64.to_radians();

/// Out-of-plane horizontal velocity below which ascent plane steering leaves
/// the ordinary launch heading untouched, m/s. A nominal due-east launch has
/// no inherited out-of-plane component; this deadband keeps numerical noise
/// from perturbing the committed exact-heading trajectory.
const ASCENT_PLANE_STEERING_DEADBAND_MPS: f64 = 1.0;

/// Cross-plane steering gain. With gain `k` the out-of-plane horizontal
/// velocity decays as the along-track velocity to the `-k` power during the
/// burn. Unit gain leaves a residual that grows with off-nominal inclination
/// and only just clears the 0.002 rad insertion tolerance at 45°; a gain of 2
/// gives square-law decay so higher-inclination targets finish inside the
/// tolerance while the same 10° steering cap bounds early control effort.
const ASCENT_PLANE_STEERING_GAIN: f64 = 2.0;

/// Horizontal thrust direction for ascent plane steering that removes
/// out-of-plane velocity already carried into flight.
///
/// The geometric launch heading defines the target plane through the current
/// position and spin axis. Thrusting strictly in that plane preserves any
/// out-of-plane angular momentum already present (for example the eastward
/// component of the rotating surface velocity for a target inclination above
/// the launch site's latitude), so the orbit enters insertion with a residual
/// plane error proportional to that momentum divided by final speed.
///
/// This returns a horizontal direction biased opposite the out-of-plane
/// velocity by `-gain * v_out / v_along` along the target-plane normal. With
/// [`ASCENT_PLANE_STEERING_GAIN`] = 2 the out-of-plane velocity decays as the
/// inverse square of along-track velocity during the ascent burn. The bias is capped at
/// [`ASCENT_PLANE_STEERING_MAX_BIAS_RAD`]. Returns `None` when the geometry is
/// invalid, the vehicle has no forward horizontal component, or the
/// out-of-plane component is inside [`ASCENT_PLANE_STEERING_DEADBAND_MPS`];
/// callers keep their existing heading in that case.
pub fn ascent_plane_steering_heading(
    position_m: DVec3,
    velocity_mps: DVec3,
    target_heading_direction: DVec3,
) -> Option<DVec3> {
    if !position_m.is_finite() || !velocity_mps.is_finite() || !target_heading_direction.is_finite()
    {
        return None;
    }
    let up = position_m.try_normalize()?;
    let target_heading =
        (target_heading_direction - up * target_heading_direction.dot(up)).try_normalize()?;
    let target_normal = up.cross(target_heading).try_normalize()?;
    let horizontal_velocity = velocity_mps - up * velocity_mps.dot(up);
    let along = horizontal_velocity.dot(target_heading);
    let out_of_plane = horizontal_velocity.dot(target_normal);
    if !along.is_finite()
        || !out_of_plane.is_finite()
        || along <= 1.0
        || out_of_plane.abs() <= ASCENT_PLANE_STEERING_DEADBAND_MPS
    {
        return None;
    }
    let max_bias = ASCENT_PLANE_STEERING_MAX_BIAS_RAD.tan();
    let bias = (ASCENT_PLANE_STEERING_GAIN * out_of_plane / along).clamp(-max_bias, max_bias);
    let direction = (target_heading - target_normal * bias).try_normalize()?;
    direction.is_finite().then_some(direction)
}

/// Pitch angle (radians from the local vertical) for the gravity turn at an
/// altitude, ramping from 0 at [`AscentGuidanceProfile::turn_start_altitude_m`]
/// to [`AscentGuidanceProfile::max_turn_angle_rad`] at
/// [`AscentGuidanceProfile::turn_end_altitude_m`].
pub fn gravity_turn_pitch_angle(profile: &AscentGuidanceProfile, altitude_m: f64) -> f64 {
    if !altitude_m.is_finite()
        || !profile.turn_start_altitude_m.is_finite()
        || !profile.turn_end_altitude_m.is_finite()
        || profile.turn_end_altitude_m <= profile.turn_start_altitude_m
        || !profile.max_turn_angle_rad.is_finite()
        || profile.max_turn_angle_rad < 0.0
    {
        return 0.0;
    }
    let t = ((altitude_m - profile.turn_start_altitude_m)
        / (profile.turn_end_altitude_m - profile.turn_start_altitude_m))
        .clamp(0.0, 1.0);
    let angle = profile.max_turn_angle_rad * t;
    if angle.is_finite() {
        angle
    } else {
        0.0
    }
}

/// Pitch angle for gravity turn using time-based schedule (more realistic).
/// Ramps from 0 at turn_start_time_s to max_turn_angle_rad at turn_end_time_s.
pub fn gravity_turn_pitch_angle_time(
    profile: &AscentGuidanceProfile,
    time_since_liftoff_s: f64,
) -> f64 {
    if !time_since_liftoff_s.is_finite()
        || !profile.turn_start_time_s.is_finite()
        || !profile.turn_end_time_s.is_finite()
        || profile.turn_end_time_s <= profile.turn_start_time_s
        || !profile.max_turn_angle_rad.is_finite()
        || profile.max_turn_angle_rad < 0.0
    {
        return 0.0;
    }
    let t = ((time_since_liftoff_s - profile.turn_start_time_s)
        / (profile.turn_end_time_s - profile.turn_start_time_s))
        .clamp(0.0, 1.0);
    let angle = profile.max_turn_angle_rad * t;
    if angle.is_finite() {
        angle
    } else {
        0.0
    }
}

/// Combined pitch angle using both altitude and time (whichever is more advanced).
pub fn gravity_turn_pitch_angle_combined(
    profile: &AscentGuidanceProfile,
    altitude_m: f64,
    time_since_liftoff_s: f64,
) -> f64 {
    if !altitude_m.is_finite() || !time_since_liftoff_s.is_finite() {
        return 0.0;
    }
    let altitude_angle = gravity_turn_pitch_angle(profile, altitude_m);
    let time_angle = gravity_turn_pitch_angle_time(profile, time_since_liftoff_s);
    if !altitude_angle.is_finite() || !time_angle.is_finite() {
        return 0.0;
    }
    altitude_angle.max(time_angle)
}

/// True when the vehicle has cleared the pad/tower enough for the gravity
/// turn to begin: at or beyond the gate altitude AND vertical speed. Both
/// conditions use inclusive thresholds so a gate exactly met engages the turn.
pub fn ascent_pitch_gate_clear(
    profile: &AscentGuidanceProfile,
    altitude_m: f64,
    vertical_speed_mps: f64,
) -> bool {
    altitude_m.is_finite()
        && vertical_speed_mps.is_finite()
        && profile.pitch_gate_min_altitude_m.is_finite()
        && profile.pitch_gate_min_vertical_speed_mps.is_finite()
        && altitude_m >= profile.pitch_gate_min_altitude_m
        && vertical_speed_mps >= profile.pitch_gate_min_vertical_speed_mps
}

/// Pitch angle of the gated ascent schedule: strictly vertical until the
/// tower-clearance gate passes, then the combined altitude/time schedule.
///
/// This is a stateless view of the gate and is only appropriate before the
/// pitch-over has begun. Once engaged, use [`gravity_turn_pitch_angle_engaged`]:
/// a stateless re-evaluation would command a return to vertical every time the
/// vehicle's vertical speed naturally falls back below the gate while coasting
/// through apogee at high altitude.
pub fn gravity_turn_pitch_angle_gated(
    profile: &AscentGuidanceProfile,
    altitude_m: f64,
    time_since_liftoff_s: f64,
    vertical_speed_mps: f64,
) -> f64 {
    if !ascent_pitch_gate_clear(profile, altitude_m, vertical_speed_mps) {
        return 0.0;
    }
    gravity_turn_pitch_angle_combined(profile, altitude_m, time_since_liftoff_s)
}

/// Latch the tower-clearance pitch-over gate: once the vehicle has cleared the
/// pad/tower it stays engaged for the rest of the ascent. Without the latch a
/// normal gravity turn would revert to a vertical attitude whenever vertical
/// speed dipped below the gate (e.g. coasting through high-altitude apogee),
/// producing the "almost upright at high altitude" regression.
pub fn ascent_pitch_gate_engaged(
    previously_engaged: bool,
    profile: &AscentGuidanceProfile,
    altitude_m: f64,
    vertical_speed_mps: f64,
) -> bool {
    previously_engaged || ascent_pitch_gate_clear(profile, altitude_m, vertical_speed_mps)
}

/// Pitch angle of the latched ascent schedule. Before engagement the vehicle
/// holds the local vertical; afterwards it follows the combined altitude/time
/// pitch schedule for the remainder of the ascent, independent of momentary
/// vertical speed.
pub fn gravity_turn_pitch_angle_engaged(
    profile: &AscentGuidanceProfile,
    altitude_m: f64,
    time_since_liftoff_s: f64,
    pitch_over_engaged: bool,
) -> f64 {
    if !pitch_over_engaged {
        return 0.0;
    }
    gravity_turn_pitch_angle_combined(profile, altitude_m, time_since_liftoff_s)
}

/// Desired body-axis direction for the latched ascent schedule. See
/// [`gravity_turn_pitch_angle_engaged`] for why the gate is a latch.
pub fn gravity_turn_direction_engaged(
    profile: &AscentGuidanceProfile,
    up_dir: DVec3,
    pitch_axis: DVec3,
    altitude_m: f64,
    time_since_liftoff_s: f64,
    pitch_over_engaged: bool,
) -> DVec3 {
    let angle = gravity_turn_pitch_angle_engaged(
        profile,
        altitude_m,
        time_since_liftoff_s,
        pitch_over_engaged,
    );
    gravity_turn_direction_for_angle(up_dir, pitch_axis, angle)
}

/// Desired body-axis direction for the gravity turn: the local vertical
/// rotated about the pitch axis (horizontal, perpendicular to the ascent
/// plane) by the turn angle at the current altitude.
pub fn gravity_turn_direction(
    profile: &AscentGuidanceProfile,
    up_dir: DVec3,
    pitch_axis: DVec3,
    altitude_m: f64,
) -> DVec3 {
    let angle = gravity_turn_pitch_angle(profile, altitude_m);
    gravity_turn_direction_for_angle(up_dir, pitch_axis, angle)
}

/// Desired body-axis direction for the gated ascent schedule: local vertical
/// until the tower-clearance gate passes (`altitude_m` and
/// `vertical_speed_mps` at or beyond the profile's gate), then the combined
/// altitude/time pitch schedule.
pub fn gravity_turn_direction_gated(
    profile: &AscentGuidanceProfile,
    up_dir: DVec3,
    pitch_axis: DVec3,
    altitude_m: f64,
    time_since_liftoff_s: f64,
    vertical_speed_mps: f64,
) -> DVec3 {
    let angle = gravity_turn_pitch_angle_gated(
        profile,
        altitude_m,
        time_since_liftoff_s,
        vertical_speed_mps,
    );
    gravity_turn_direction_for_angle(up_dir, pitch_axis, angle)
}

/// Advance the ascent mission phase from the current state:
/// - Launch → Ascent once above `ascent_start_altitude_m`.
/// - Ascent → Orbit only after the authoritative state satisfies the configured
///   target-orbit predicate. Raw speed alone misclassifies boosted trajectories
///   with an Earth-intersecting periapsis.
pub fn advance_ascent_phase(
    phase: RocketMissionState,
    altitude_m: f64,
    ascent_start_altitude_m: f64,
    target_orbit_reached: bool,
) -> RocketMissionState {
    if !altitude_m.is_finite() || !ascent_start_altitude_m.is_finite() {
        return phase;
    }
    match phase {
        RocketMissionState::Launch if altitude_m >= ascent_start_altitude_m => {
            RocketMissionState::Ascent
        }
        RocketMissionState::Ascent if target_orbit_reached => RocketMissionState::Orbit,
        _ => phase,
    }
}

/// The guidance target attitude for a mission phase:
/// - PreLaunch / Launch: local vertical.
/// - Ascent: gravity turn toward the downrange plane.
/// - Orbit: prograde.
/// - DeorbitBurn: retrograde.
/// - ReentryCorridor: bank angle modulated (handled by control system).
/// - PoweredDescent: thrust-aligned.
/// - UnpoweredDescent: vertical (handled by parafoil control).
/// - Landing: local vertical.
pub fn target_attitude_for_phase(
    phase: RocketMissionState,
    profile: &AscentGuidanceProfile,
    up_dir: DVec3,
    pitch_axis: DVec3,
    altitude_m: f64,
    velocity_mps: DVec3,
) -> DQuat {
    match phase {
        RocketMissionState::PreLaunch | RocketMissionState::Launch => {
            attitude_from_direction(up_dir)
        }
        RocketMissionState::Ascent => attitude_from_direction(gravity_turn_direction(
            profile, up_dir, pitch_axis, altitude_m,
        )),
        RocketMissionState::Orbit => prograde_attitude(velocity_mps),
        RocketMissionState::DeorbitBurn => {
            // Retrograde attitude.
            let speed = velocity_mps.length();
            if speed > 1e-6 {
                attitude_from_direction(-velocity_mps / speed)
            } else {
                attitude_from_direction(up_dir)
            }
        }
        RocketMissionState::ReentryCorridor => {
            // Bank angle is managed by control system; hold angle of attack.
            attitude_from_direction(up_dir)
        }
        RocketMissionState::PoweredDescent => {
            // Thrust-aligned attitude (computed by powered_descent_guidance).
            attitude_from_direction(up_dir)
        }
        RocketMissionState::UnpoweredDescent => {
            // Vertical descent; parafoil handles lateral.
            attitude_from_direction(up_dir)
        }
        RocketMissionState::Landing => attitude_from_direction(up_dir),
        _ => attitude_from_direction(up_dir),
    }
}

#[cfg(test)]
mod plane_steering_tests {
    use super::*;

    #[test]
    fn nominal_due_east_heading_has_no_plane_steering_bias() {
        use crate::domain::services::reference_frames::planet_inertial_enu_basis;

        let spin_axis = DVec3::Z;
        let latitude_rad = 28.5_f64.to_radians();
        let position_m = DVec3::X * latitude_rad.cos() + spin_axis * latitude_rad.sin();
        let heading =
            prograde_ascending_node_launch_heading(position_m, spin_axis, latitude_rad).unwrap();
        // A due-east site rotation velocity lies in the target plane.
        let east = planet_inertial_enu_basis(position_m, spin_axis)
            .unwrap()
            .east;
        let velocity_mps = east * 400.0;
        assert_eq!(
            ascent_plane_steering_heading(position_m, velocity_mps * 100.0, heading.direction_pci),
            None
        );
        assert_eq!(
            ascent_plane_steering_heading(position_m, velocity_mps, heading.direction_pci),
            None
        );
    }

    #[test]
    fn off_nominal_target_steers_opposite_the_inherited_out_of_plane_velocity() {
        use crate::domain::services::reference_frames::planet_inertial_enu_basis;

        let spin_axis = DVec3::Z;
        let latitude_rad = 25.84579_f64.to_radians();
        let position_m = DVec3::X * latitude_rad.cos() + spin_axis * latitude_rad.sin();
        let target_rad = 28.5_f64.to_radians();
        let heading =
            prograde_ascending_node_launch_heading(position_m, spin_axis, target_rad).unwrap();
        let up = position_m.normalize();
        let east = planet_inertial_enu_basis(position_m, spin_axis)
            .unwrap()
            .east;
        let target_normal = up.cross(heading.direction_pci).normalize();
        let out_of_plane = (east * 400.0).dot(target_normal);
        assert!(
            out_of_plane.abs() > 1.0,
            "the off-nominal target must carry an out-of-plane rotation component"
        );

        let steered =
            ascent_plane_steering_heading(position_m, east * 400.0, heading.direction_pci)
                .expect("off-nominal rotation must request plane steering");
        assert!(steered.dot(up).abs() < 1e-12);
        let lateral = steered.dot(target_normal);
        assert!(
            lateral * out_of_plane < 0.0,
            "steering bias must oppose the out-of-plane velocity"
        );
        assert!(lateral.abs() <= ASCENT_PLANE_STEERING_MAX_BIAS_RAD.tan() + 1e-12);
        assert!(steered.dot(heading.direction_pci) > 0.98);
    }

    #[test]
    fn plane_steering_fails_closed_on_invalid_geometry() {
        let position_m = DVec3::X * 6_378_137.0;
        let heading = DVec3::Y;
        assert_eq!(
            ascent_plane_steering_heading(
                DVec3::new(f64::NAN, 0.0, 0.0),
                DVec3::Y * 400.0,
                heading
            ),
            None
        );
        assert_eq!(
            ascent_plane_steering_heading(position_m, DVec3::Z * 400.0, heading),
            None,
            "parallel velocity and heading have no out-of-plane signal"
        );
        assert_eq!(
            ascent_plane_steering_heading(position_m, DVec3::Y * 400.0, DVec3::X),
            None,
            "a radial target heading has no horizontal direction"
        );
    }
}
