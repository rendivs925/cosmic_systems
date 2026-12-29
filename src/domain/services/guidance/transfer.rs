//! Orbital transfer and deorbit targeting guidance.

use crate::domain::math::{DQuat, DVec3};
use crate::domain::services::physics_orbital::{
    circular_speed_mps, hohmann_transfer_dv, vis_viva_speed_mps,
};

/// Deorbit burn delta-v (m/s) to lower periapsis to `target_periapsis_m`
/// from a circular orbit at `orbit_radius_m` around a body with `mu_m3_s2`.
/// Uses the vis-viva equation for a Hohmann transfer to an elliptical orbit
/// with the target periapsis.
pub fn deorbit_burn_dv(orbit_radius_m: f64, target_periapsis_m: f64, mu_m3_s2: f64) -> f64 {
    if !orbit_radius_m.is_finite()
        || orbit_radius_m <= 0.0
        || !target_periapsis_m.is_finite()
        || target_periapsis_m <= 0.0
        || !mu_m3_s2.is_finite()
        || mu_m3_s2 <= 0.0
    {
        return 0.0;
    }
    let r1 = orbit_radius_m;
    let r2 = target_periapsis_m;
    let a = (r1 + r2) / 2.0; // semi-major axis of transfer ellipse
    let v_circular = circular_speed_mps(mu_m3_s2, r1);
    let v_transfer = vis_viva_speed_mps(mu_m3_s2, r1, a);
    let dv = (v_circular - v_transfer).max(0.0);
    if dv.is_finite() {
        dv
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// Orbital transfers (Phase 15)
// ---------------------------------------------------------------------------

/// Orbit-radius ratio above which a sufficiently tall bi-elliptic transfer
/// beats the equivalent Hohmann (classical 11.94 boundary).
pub const BIELLIPTIC_FAVORABLE_RATIO: f64 = 11.94;

/// Result of a two-impulse Hohmann computation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransferSolution {
    /// Prograde Δv at the departure orbit, m/s.
    pub departure_dv_mps: f64,
    /// Prograde/retrograde Δv at arrival for circularization, m/s.
    pub arrival_dv_mps: f64,
    /// Half-period of the transfer ellipse — coast duration, s.
    pub transfer_time_s: f64,
}

impl TransferSolution {
    /// Total Δv budget of the two impulses, m/s.
    pub fn total_dv_mps(&self) -> f64 {
        self.departure_dv_mps + self.arrival_dv_mps
    }
}

/// Result of a three-impulse bi-elliptic computation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiellipticSolution {
    /// Δv raising apoapsis from r1 to rb, m/s.
    pub departure_dv_mps: f64,
    /// Δv at rb raising periapsis to r2, m/s.
    pub mid_dv_mps: f64,
    /// Δv at r2 circularizing, m/s.
    pub arrival_dv_mps: f64,
    /// Full transfer duration (two half-ellipses), s.
    pub transfer_time_s: f64,
}

impl BiellipticSolution {
    /// Total Δv budget of the three impulses, m/s.
    pub fn total_dv_mps(&self) -> f64 {
        self.departure_dv_mps + self.mid_dv_mps + self.arrival_dv_mps
    }
}

/// Two-impulse Hohmann transfer between coplanar circular orbits at `r1_m`
/// and `r2_m` around a body with gravitational parameter `mu_m3_s2`.
/// Works in both directions (raising or lowering); Δvs are magnitudes. The
/// impulse magnitudes come from the shared transfer authority; this wrapper
/// adds the transfer time and the guidance solution type.
pub fn hohmann_transfer(r1_m: f64, r2_m: f64, mu_m3_s2: f64) -> TransferSolution {
    let zero = TransferSolution {
        departure_dv_mps: 0.0,
        arrival_dv_mps: 0.0,
        transfer_time_s: 0.0,
    };
    if !r1_m.is_finite()
        || r1_m <= 0.0
        || !r2_m.is_finite()
        || r2_m <= 0.0
        || !mu_m3_s2.is_finite()
        || mu_m3_s2 <= 0.0
    {
        return zero;
    }
    let (departure_dv, arrival_dv) = hohmann_transfer_dv(r1_m, r2_m, mu_m3_s2);
    let a_transfer = (r1_m + r2_m) / 2.0;
    let transfer_time =
        std::f64::consts::PI * (a_transfer * a_transfer * a_transfer / mu_m3_s2).sqrt();
    if !departure_dv.is_finite() || !arrival_dv.is_finite() || !transfer_time.is_finite() {
        return zero;
    }
    TransferSolution {
        departure_dv_mps: departure_dv,
        arrival_dv_mps: arrival_dv,
        transfer_time_s: transfer_time,
    }
}

/// Three-impulse bi-elliptic transfer via an intermediate apoapsis `rb_m`
/// (rb > max(r1, r2)). Beats the Hohmann only for large radius ratios and a
/// sufficiently high rb ([`BIELLIPTIC_FAVORABLE_RATIO`]).
pub fn bielliptic_transfer(r1_m: f64, r2_m: f64, rb_m: f64, mu_m3_s2: f64) -> BiellipticSolution {
    let zero = BiellipticSolution {
        departure_dv_mps: 0.0,
        mid_dv_mps: 0.0,
        arrival_dv_mps: 0.0,
        transfer_time_s: 0.0,
    };
    if !r1_m.is_finite()
        || r1_m <= 0.0
        || !r2_m.is_finite()
        || r2_m <= 0.0
        || !rb_m.is_finite()
        || rb_m <= r1_m.max(r2_m)
        || !mu_m3_s2.is_finite()
        || mu_m3_s2 <= 0.0
    {
        return zero;
    }
    let a1 = (r1_m + rb_m) / 2.0; // first ellipse: r1 → rb
    let a2 = (r2_m + rb_m) / 2.0; // second ellipse: rb → r2
    let dv1 = (vis_viva_speed_mps(mu_m3_s2, r1_m, a1) - circular_speed_mps(mu_m3_s2, r1_m)).abs();
    let dv_mid =
        (vis_viva_speed_mps(mu_m3_s2, rb_m, a2) - vis_viva_speed_mps(mu_m3_s2, rb_m, a1)).abs();
    let dv2 = (circular_speed_mps(mu_m3_s2, r2_m) - vis_viva_speed_mps(mu_m3_s2, r2_m, a2)).abs();
    // The transfer is two half-ellipses: half-period of the first plus
    // half-period of the second. Factoring the square root over a sum would
    // underestimate the coast by the cross term.
    let time =
        std::f64::consts::PI * ((a1.powi(3) / mu_m3_s2).sqrt() + (a2.powi(3) / mu_m3_s2).sqrt());
    if !dv1.is_finite() || !dv_mid.is_finite() || !dv2.is_finite() || !time.is_finite() {
        return zero;
    }
    BiellipticSolution {
        departure_dv_mps: dv1,
        mid_dv_mps: dv_mid,
        arrival_dv_mps: dv2,
        transfer_time_s: time,
    }
}

/// True when the target/current radius ratio is large enough that a tall
/// bi-elliptic transfer can beat the Hohmann (verify per case with rb).
pub fn bielliptic_potentially_favorable(r1_m: f64, r2_m: f64) -> bool {
    if !r1_m.is_finite() || r1_m <= 0.0 || !r2_m.is_finite() || r2_m <= 0.0 {
        return false;
    }
    let ratio = r1_m.max(r2_m) / r1_m.min(r2_m);
    ratio.is_finite() && ratio > BIELLIPTIC_FAVORABLE_RATIO
}

/// Combined-maneuver identity: performing a tangential burn `dv1_mps` and a
/// plane rotation whose pure cost would be `dv2_mps` **simultaneously** costs
/// the vector sum
/// `√(dv1² + dv2² − 2·dv1·dv2·cos(i))`,
/// strictly less than burning sequentially whenever both are positive.
/// `angle_between_rad` is the angle between the two Δv vectors (for a plane
/// change paired with a prograde burn this is π − i; callers pass the angle
/// they mean).
pub fn combined_maneuver_dv(dv1_mps: f64, dv2_mps: f64, angle_between_rad: f64) -> f64 {
    if !dv1_mps.is_finite()
        || dv1_mps < 0.0
        || !dv2_mps.is_finite()
        || dv2_mps < 0.0
        || !angle_between_rad.is_finite()
    {
        return 0.0;
    }
    let dv = (dv1_mps * dv1_mps + dv2_mps * dv2_mps
        - 2.0 * dv1_mps * dv2_mps * angle_between_rad.cos())
    .sqrt();
    if dv.is_finite() {
        dv
    } else {
        0.0
    }
}

/// Which leg of the two-impulse transfer the autopilot is executing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransferBurnPhase {
    /// Prograde burn until the orbit reaches the target radius as apoapsis
    /// (or periapsis, when lowering).
    #[default]
    Departure,
    /// Ballistic coast along the transfer ellipse to the arrival apsis.
    Coast,
    /// Circularization burn at the arrival apsis (hands off to
    /// [`super::AutopilotMode::OrbitInsertion`] machinery once eccentricity is low).
    Arrival,
    /// Target reached: transfer complete.
    Done,
}

/// Classify the current state into a [`TransferBurnPhase`] for a transfer
/// between the current circular radius and `target_radius_m`. Pure function;
/// the system maps phases onto throttle/attitude commands.
pub fn transfer_burn_phase(
    current_radius_m: f64,
    target_radius_m: f64,
    apoapsis_m: f64,
    periapsis_m: f64,
    eccentricity: f64,
) -> TransferBurnPhase {
    if !current_radius_m.is_finite()
        || current_radius_m <= 0.0
        || !target_radius_m.is_finite()
        || target_radius_m <= 0.0
        || !apoapsis_m.is_finite()
        || !periapsis_m.is_finite()
        || !eccentricity.is_finite()
        || eccentricity < 0.0
    {
        // An invalid state must not request a departure burn.
        return TransferBurnPhase::Coast;
    }
    if (current_radius_m - target_radius_m).abs() < 1.0 && eccentricity < 0.01 {
        return TransferBurnPhase::Done;
    }
    let raising = target_radius_m > current_radius_m;
    // Raising a circular orbit targets apoapsis; lowering it targets
    // periapsis, because a retrograde burn at the current radius makes that
    // point the transfer apoapsis.
    let apsis_at_target = if raising {
        apoapsis_m >= target_radius_m * 0.999
    } else {
        periapsis_m <= target_radius_m * 1.001
    };
    if !apsis_at_target {
        return TransferBurnPhase::Departure;
    }
    if eccentricity > 0.01 {
        // On the transfer ellipse heading to (or sitting near) the apsis.
        TransferBurnPhase::Coast
    } else {
        TransferBurnPhase::Arrival
    }
}

/// Deorbit burn targeting: computes the retrograde delta-v, burn attitude
/// (retrograde), and ignition time to achieve a target periapsis.
pub fn deorbit_burn_targeting(
    position_m: DVec3,
    velocity_mps: DVec3,
    target_periapsis_m: f64,
    mu_m3_s2: f64,
) -> (f64, DQuat) {
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !target_periapsis_m.is_finite()
        || target_periapsis_m <= 0.0
        || !mu_m3_s2.is_finite()
        || mu_m3_s2 <= 0.0
    {
        return (0.0, DQuat::IDENTITY);
    }
    let r = position_m.length();
    let v = velocity_mps.length();
    if !r.is_finite() || r <= 0.0 || !v.is_finite() {
        return (0.0, DQuat::IDENTITY);
    }
    let dv = deorbit_burn_dv(r, target_periapsis_m, mu_m3_s2);
    // Retrograde attitude: opposite to velocity vector.
    let burn_attitude = if v > 1e-6 {
        DQuat::from_rotation_arc(DVec3::Y, -velocity_mps / v)
    } else {
        DQuat::IDENTITY
    };
    if !burn_attitude.is_finite() {
        (0.0, DQuat::IDENTITY)
    } else {
        (dv, burn_attitude)
    }
}

/// One off-nominal plane-change burn command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneChangeCommand {
    /// Unit body +Y attitude target for the burn. Defined at every point in
    /// the orbit so guidance can slew before reaching a node; ignition is
    /// gated separately by [`Self::at_node`].
    pub burn_direction: DVec3,
    /// Minimum two-impulse-equivalent plane-change delta-v still required at
    /// the node, m/s: `2 v sin(|Δi|/2)`.
    pub delta_v_mps: f64,
    /// Signed inclination error about the rotation axis, radians.
    pub inclination_error_rad: f64,
    /// True while the vehicle is within the node half-width of either node,
    /// where a pure normal burn changes the plane without changing energy.
    pub at_node: bool,
}

/// Compute an off-nominal insertion plane-change burn.
///
/// The target plane is the one with the target inclination about the physical
/// rotation axis and the current line of nodes, so a pure normal burn at a
/// node rotates the orbit plane without changing its speed or apsides. The
/// required velocity vector is the current velocity projected into the target
/// plane with the same magnitude; its difference is applied along body +Y.
/// At the node this is the classical `Δv = 2 v sin(Δi/2)` plane change.
///
/// Returns `None` when the inputs are unusable or the current plane is already
/// within `tolerance_rad` of the target; a valid state away from a node
/// returns `Some` with `at_node = false` and a defined attitude target so the
/// caller can pre-slew while ignition waits for the node.
pub fn plane_change_guidance(
    position_m: DVec3,
    velocity_mps: DVec3,
    rotation_axis: DVec3,
    reference_x_axis: DVec3,
    target_inclination_rad: f64,
    tolerance_rad: f64,
    node_half_width_rad: f64,
) -> Option<PlaneChangeCommand> {
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !rotation_axis.is_finite()
        || !reference_x_axis.is_finite()
        || !target_inclination_rad.is_finite()
        || !(0.0..=std::f64::consts::PI).contains(&target_inclination_rad)
        || !tolerance_rad.is_finite()
        || tolerance_rad < 0.0
        || !node_half_width_rad.is_finite()
        || node_half_width_rad <= 0.0
        || node_half_width_rad >= std::f64::consts::FRAC_PI_2
    {
        return None;
    }
    let radius_m = position_m.length();
    let speed_mps = velocity_mps.length();
    let axis_length = rotation_axis.length();
    if radius_m <= 1.0 || speed_mps <= 1.0e-6 || axis_length <= 1.0e-12 {
        return None;
    }
    let axis = rotation_axis / axis_length;
    let h_raw = position_m.cross(velocity_mps);
    let h_length = h_raw.length();
    if h_length <= 1.0e-9 * radius_m * speed_mps {
        return None;
    }
    let h = h_raw / h_length;
    let cos_inclination = h.dot(axis).clamp(-1.0, 1.0);
    let inclination_rad = cos_inclination.acos();
    let inclination_error_rad = target_inclination_rad - inclination_rad;
    if inclination_error_rad.abs() <= tolerance_rad {
        return None;
    }
    // Build the target normal in the same plane spanned by the rotation axis
    // and the current orbit normal. This preserves the line of nodes.
    let perpendicular = h - axis * cos_inclination;
    let perpendicular_length = perpendicular.length();
    let u = if perpendicular_length > 1.0e-10 {
        perpendicular / perpendicular_length
    } else {
        // Equatorial orbit: the node line is undefined; use the supplied
        // reference x-axis projected into the equatorial plane as the fixed
        // line of nodes so the inclination change is still well defined.
        let projected = reference_x_axis - axis * reference_x_axis.dot(axis);
        if projected.length() <= 1.0e-10 {
            return None;
        }
        axis.cross(projected.normalize())
    };
    let target_normal =
        (axis * target_inclination_rad.cos() + u * target_inclination_rad.sin()).normalize();
    if !target_normal.is_finite() {
        return None;
    }
    let target_velocity = velocity_mps - target_normal * velocity_mps.dot(target_normal);
    let target_velocity_length = target_velocity.length();
    if target_velocity_length <= 1.0e-9 {
        return None;
    }
    let target_velocity = target_velocity / target_velocity_length * speed_mps;
    let delta_v = target_velocity - velocity_mps;
    let delta_v_mps = delta_v.length();
    if !delta_v_mps.is_finite() || delta_v_mps <= 1.0e-9 {
        return None;
    }
    // The line of nodes is perpendicular to both the rotation axis and the
    // current orbit normal. Equatorial planes fall back to the reference
    // x-axis used to define the target normal above.
    let node_raw = h.cross(axis);
    let node = if node_raw.length() > 1.0e-10 {
        node_raw.normalize()
    } else {
        let projected = reference_x_axis - axis * reference_x_axis.dot(axis);
        if projected.length() <= 1.0e-10 {
            return None;
        }
        projected.normalize()
    };
    let node_sine = (position_m.normalize().dot(node)).abs().min(1.0);
    let at_node = node_sine >= node_half_width_rad.cos();
    Some(PlaneChangeCommand {
        burn_direction: delta_v / delta_v_mps,
        delta_v_mps,
        inclination_error_rad,
        at_node,
    })
}
