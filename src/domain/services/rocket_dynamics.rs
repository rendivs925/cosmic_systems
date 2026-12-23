//! 6-DOF rigid-body dynamics for the rocket.
//!
//! Physics is the authoritative source of rocket motion: the rendered
//! rendered transform is derived from this state, never faked. Translation and
//! rotation are integrated with semi-
//! implicit (symplectic) Euler in f64; higher-order integrators are a
//! documented future option once profiling evidence justifies them (AGENTS.md
//! section 41).
//!
//! Conventions:
//! - Position/velocity are the **assembly geometric origin** in the
//!   planet-centered inertial meter frame. `center_of_mass_m` locates the
//!   center of mass in the body frame; external forces accelerate the center
//!   of mass, and accumulators express torque about the center of mass.
//!   Contact offsets and impulse lever arms are measured from the center of
//!   mass, while the contact point is the geometric origin plus the body-frame
//!   lower-extent offset.
//! - Orientation is a body→world quaternion; angular velocity and torque are
//!   in the body frame.
//! - The body frame is right-handed with `X × Y = Z`.
//! - Body +Y is the longitudinal (roll) axis: tail-to-nose, the thrust axis and
//!   the axis attitude commands point at the target.
//! - Body +X and +Z are the two lateral axes. [`orientation_from_up_and_heading`]
//!   sets +Y along the pad normal and +Z along the heading hint at spawn, which
//!   fixes +X = +Y × +Z. The airframe is axisymmetric, and roll about +Y is
//!   unconstrained in coast, so neither lateral axis has an external landmark:
//!   X and Z are simply the two lateral directions of the current attitude.
//!   Physics consumers therefore address lateral forces and torques per axis
//!   rather than through aircraft "pitch"/"yaw" plane names.
//! - `position_m` is the geometric center of the currently attached
//!   cylindrical assembly. Each `RocketEngine::position_m` is instead local to
//!   its own stage cylinder center and is translated before attached-stack
//!   torque calculations.

use crate::domain::math::{DMat3, DQuat, DVec3};

/// Cohesive 6-DOF physical state of the rocket.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RocketDynamicsState {
    /// Planet-centered inertial position, meters.
    pub position_m: DVec3,
    /// Velocity of the assembly geometric origin, m/s.
    ///
    /// The center-of-mass velocity is
    /// `velocity_mps + (orientation * angular_velocity_radps)
    /// .cross(orientation * center_of_mass_m)`.
    pub velocity_mps: DVec3,
    /// Body→world orientation.
    pub orientation: DQuat,
    /// Angular velocity in the body frame, rad/s.
    pub angular_velocity_radps: DVec3,
    /// Angular acceleration in the body frame, rad/s².
    pub angular_acceleration_radps2: DVec3,
    /// Total mass, kg.
    pub mass_kg: f64,
    /// Inertia tensor in the body frame, kg·m².
    pub inertia_body: DMat3,
    /// Center of mass in the body frame, meters.
    pub center_of_mass_m: DVec3,
}

impl RocketDynamicsState {
    pub fn new(
        position_m: DVec3,
        velocity_mps: DVec3,
        orientation: DQuat,
        mass_kg: f64,
        inertia_body: DMat3,
        center_of_mass_m: DVec3,
    ) -> Self {
        Self {
            position_m,
            velocity_mps,
            orientation,
            angular_velocity_radps: DVec3::ZERO,
            angular_acceleration_radps2: DVec3::ZERO,
            mass_kg,
            inertia_body,
            center_of_mass_m,
        }
    }

    /// Integrate translation with semi-implicit Euler: `v += (F/m)·dt`,
    /// then `p += v·dt`.
    ///
    /// This is the translation-only component update. It advances the
    /// geometric-origin state without rotational coupling, so callers that
    /// also apply torque must use [`Self::integrate_rigid_body`] to keep the
    /// center-of-mass offset consistent.
    pub fn integrate_translation(&mut self, net_force_n: DVec3, dt: f64) {
        if !dt.is_finite()
            || dt <= 0.0
            || !self.position_m.is_finite()
            || !self.velocity_mps.is_finite()
            || !self.mass_kg.is_finite()
            || self.mass_kg <= 0.0
            || !net_force_n.is_finite()
        {
            return;
        }
        self.velocity_mps += net_force_n / self.mass_kg * dt;
        self.position_m += self.velocity_mps * dt;
    }

    /// Integrate rotation with Euler for angular velocity and a normalized
    /// quaternion step: `α = I⁻¹(τ − ω × (Iω))`, `ω += α·dt`,
    /// `q = normalize(q · from_scaled_axis(ω·dt))`.
    ///
    /// This is the rotation-only component update. For the authoritative
    /// coupled step use [`Self::integrate_rigid_body`].
    pub fn integrate_rotation(&mut self, net_torque_nm: DVec3, dt: f64) {
        if !dt.is_finite()
            || dt <= 0.0
            || !net_torque_nm.is_finite()
            || !self.inertia_body.is_finite()
            || !self.angular_velocity_radps.is_finite()
            || !self.orientation.is_finite()
        {
            return;
        }
        let angular_momentum = self.inertia_body * self.angular_velocity_radps;
        let gyroscopic = self.angular_velocity_radps.cross(angular_momentum);
        let alpha = self.inertia_body.inverse() * (net_torque_nm - gyroscopic);
        if !alpha.is_finite() {
            return;
        }
        let angular_velocity_radps = self.angular_velocity_radps + alpha * dt;
        if !angular_velocity_radps.is_finite() {
            return;
        }
        let delta = DQuat::from_scaled_axis(angular_velocity_radps * dt);
        let orientation = (self.orientation * delta).normalize();
        if !orientation.is_finite() {
            return;
        }
        self.angular_acceleration_radps2 = alpha;
        self.angular_velocity_radps = angular_velocity_radps;
        self.orientation = orientation;
    }

    /// Authoritative 6-DOF semi-implicit Euler step with the state carried at
    /// the assembly **geometric origin**.
    ///
    /// The external force accelerates the **center of mass** (`v_C += F/m·dt`,
    /// `r_C += v_C·dt`) while torque updates body angular velocity and the
    /// body→world orientation exactly as in [`Self::integrate_rotation`]. The
    /// result is then converted back to geometric-origin coordinates using
    /// `r_O = r_C − R·c` and `v_O = v_C − ω_world × (R·c)`, where
    /// `c = center_of_mass_m`. This reproduces the rotational coupling
    /// `a_O = F/m − α_world × (R·c) − ω_world × (ω_world × (R·c))` and
    /// reduces bit-for-bit to the separate translation/rotation updates when
    /// `center_of_mass_m` is zero.
    pub fn integrate_rigid_body(&mut self, net_force_n: DVec3, net_torque_nm: DVec3, dt: f64) {
        if !dt.is_finite()
            || dt <= 0.0
            || !net_force_n.is_finite()
            || !net_torque_nm.is_finite()
            || !self.position_m.is_finite()
            || !self.velocity_mps.is_finite()
            || !self.orientation.is_finite()
            || !self.angular_velocity_radps.is_finite()
            || !self.mass_kg.is_finite()
            || self.mass_kg <= 0.0
            || !self.inertia_body.is_finite()
            || !self.center_of_mass_m.is_finite()
        {
            return;
        }
        let center_of_mass_world_old = self.orientation * self.center_of_mass_m;
        let omega_world_old = self.orientation * self.angular_velocity_radps;
        let center_of_mass_velocity_mps =
            self.velocity_mps + omega_world_old.cross(center_of_mass_world_old);

        let angular_momentum = self.inertia_body * self.angular_velocity_radps;
        let gyroscopic = self.angular_velocity_radps.cross(angular_momentum);
        let alpha = self.inertia_body.inverse() * (net_torque_nm - gyroscopic);
        if !alpha.is_finite() {
            return;
        }
        let angular_velocity_radps = self.angular_velocity_radps + alpha * dt;
        if !angular_velocity_radps.is_finite() {
            return;
        }
        let delta = DQuat::from_scaled_axis(angular_velocity_radps * dt);
        let orientation = (self.orientation * delta).normalize();
        if !orientation.is_finite() {
            return;
        }

        let center_of_mass_velocity_new_mps =
            center_of_mass_velocity_mps + net_force_n / self.mass_kg * dt;
        let center_of_mass_world_new = orientation * self.center_of_mass_m;
        let omega_world_new = orientation * angular_velocity_radps;
        // Write the COM displacement incrementally into the geometric origin
        // instead of subtracting two absolute planet-scale positions, which
        // would add avoidable f64 cancellation in `p_O = r_C − R·c`.
        let displacement_m = center_of_mass_velocity_new_mps * dt
            + (center_of_mass_world_old - center_of_mass_world_new);
        let position_m = self.position_m + displacement_m;
        let velocity_mps =
            center_of_mass_velocity_new_mps - omega_world_new.cross(center_of_mass_world_new);
        if !center_of_mass_velocity_new_mps.is_finite()
            || !position_m.is_finite()
            || !velocity_mps.is_finite()
        {
            return;
        }
        self.angular_acceleration_radps2 = alpha;
        self.angular_velocity_radps = angular_velocity_radps;
        self.orientation = orientation;
        self.position_m = position_m;
        self.velocity_mps = velocity_mps;
    }

    /// Normal impulse for a perfectly inelastic contact at
    /// `offset_world_from_com_m` from the center of mass. Returns zero when the
    /// contact point is already separating. The denominator is the contact-point
    /// effective inverse mass `1/m + ((I⁻¹(r × n)) × r)·n`, so the impulse
    /// changes translation and rotation together instead of applying the full
    /// point-velocity correction to the center of mass alone.
    pub fn contact_normal_impulse(
        &self,
        offset_world_from_com_m: DVec3,
        normal_world: DVec3,
        contact_velocity_mps: DVec3,
    ) -> f64 {
        if !self.mass_kg.is_finite()
            || self.mass_kg <= 0.0
            || !self.orientation.is_finite()
            || !self.inertia_body.is_finite()
            || !self.center_of_mass_m.is_finite()
            || !offset_world_from_com_m.is_finite()
            || !normal_world.is_finite()
            || !contact_velocity_mps.is_finite()
        {
            return 0.0;
        }
        let closing_speed_mps = contact_velocity_mps.dot(normal_world);
        if !closing_speed_mps.is_finite() || closing_speed_mps >= 0.0 {
            return 0.0;
        }
        let mut inverse_effective_mass = 1.0 / self.mass_kg;
        if self.inertia_body.determinant().abs() > 1e-12 {
            let r_cross_n_body =
                self.orientation.inverse() * offset_world_from_com_m.cross(normal_world);
            let angular_velocity_per_impulse_body = self.inertia_body.inverse() * r_cross_n_body;
            let angular_term = (self.orientation * angular_velocity_per_impulse_body)
                .cross(offset_world_from_com_m)
                .dot(normal_world);
            if angular_term.is_finite() {
                inverse_effective_mass += angular_term;
            }
        }
        if !inverse_effective_mass.is_finite() || inverse_effective_mass <= 0.0 {
            return 0.0;
        }
        let impulse_n_s = -closing_speed_mps / inverse_effective_mass;
        if impulse_n_s.is_finite() {
            impulse_n_s
        } else {
            0.0
        }
    }

    /// Apply an inertial-frame impulse at `offset_world_from_com_m` from the
    /// center of mass. The angular impulse is rotated into the body frame
    /// before the body-frame inertia tensor is applied, because angular
    /// velocity and inertia live in the body frame.
    ///
    /// `velocity_mps` is the velocity of the assembly geometric origin, while
    /// the impulse changes the center-of-mass velocity by `J/m`. The rotational
    /// change makes the geometric origin pick up
    /// `−Δω_world × c_world`, where `c_world` is the body-frame center of mass
    /// rotated into the inertial frame; removing that term keeps
    /// `velocity_mps = velocity_of(origin)` consistent for contact and
    /// separation consumers.
    pub fn apply_contact_impulse(
        &mut self,
        impulse_world_n_s: DVec3,
        offset_world_from_com_m: DVec3,
    ) {
        if !self.velocity_mps.is_finite()
            || !self.orientation.is_finite()
            || !self.angular_velocity_radps.is_finite()
            || !self.mass_kg.is_finite()
            || !self.inertia_body.is_finite()
            || !self.center_of_mass_m.is_finite()
            || !impulse_world_n_s.is_finite()
            || !offset_world_from_com_m.is_finite()
        {
            return;
        }
        if self.mass_kg > 0.0 {
            self.velocity_mps += impulse_world_n_s / self.mass_kg;
        }
        if self.inertia_body.determinant().abs() <= 1e-12 {
            return;
        }
        let angular_impulse_body =
            self.orientation.inverse() * offset_world_from_com_m.cross(impulse_world_n_s);
        let delta_omega_radps = self.inertia_body.inverse() * angular_impulse_body;
        if delta_omega_radps.is_finite() {
            self.angular_velocity_radps += delta_omega_radps;
            let delta_omega_world = self.orientation * delta_omega_radps;
            let center_of_mass_world_m = self.orientation * self.center_of_mass_m;
            self.velocity_mps -= delta_omega_world.cross(center_of_mass_world_m);
        }
    }
}

/// Construct a body-to-world orientation whose longitudinal +Y axis follows
/// `up_world` while its +Z axis follows the tangent projection of
/// `heading_hint_world`. This preserves a deterministic pad heading instead of
/// leaving yaw to `from_rotation_arc`'s arbitrary shortest-arc choice.
pub fn orientation_from_up_and_heading(
    up_world: DVec3,
    heading_hint_world: DVec3,
) -> Option<DQuat> {
    let up = up_world.try_normalize()?;
    let heading = heading_hint_world - up * heading_hint_world.dot(up);
    let forward = heading.try_normalize()?;
    let right = up.cross(forward).try_normalize()?;
    Some(DQuat::from_mat3(&DMat3::from_cols(right, up, forward)))
}

/// Inertia tensor of a solid cylinder about its center, returned as
/// `(transverse_pitch_yaw, longitudinal_roll)` where the longitudinal axis is
/// +Y.
pub fn cylinder_inertia(mass_kg: f64, radius_m: f64, height_m: f64) -> (f64, f64) {
    if !mass_kg.is_finite()
        || mass_kg < 0.0
        || !radius_m.is_finite()
        || radius_m < 0.0
        || !height_m.is_finite()
        || height_m < 0.0
    {
        return (0.0, 0.0);
    }
    let transverse = (1.0 / 12.0) * mass_kg * (3.0 * radius_m.powi(2) + height_m.powi(2));
    let longitudinal = 0.5 * mass_kg * radius_m.powi(2);
    if transverse.is_finite() && longitudinal.is_finite() {
        (transverse, longitudinal)
    } else {
        (0.0, 0.0)
    }
}

/// Compute the body-frame inertia tensor and center of mass for a rocket
/// modeled as a dry cylindrical structure (full height, centered) plus a fuel
/// mass occupying the lower half of the envelope. Parallel-axis theorem shifts
/// each part to the combined center of mass, so the result updates as fuel is
/// consumed.
///
/// This is a documented geometric approximation; refined mass-distribution
/// models can replace it without changing the integration.
pub fn rocket_inertia_tensor(
    dry_mass_kg: f64,
    fuel_mass_kg: f64,
    radius_m: f64,
    height_m: f64,
) -> (DMat3, DVec3) {
    let zero = (DMat3::from_diagonal(DVec3::ZERO), DVec3::ZERO);
    if !dry_mass_kg.is_finite()
        || dry_mass_kg < 0.0
        || !fuel_mass_kg.is_finite()
        || fuel_mass_kg < 0.0
        || !radius_m.is_finite()
        || radius_m < 0.0
        || !height_m.is_finite()
        || height_m < 0.0
    {
        return zero;
    }
    let fuel_height = height_m * 0.5;
    let fuel_center_y = -height_m * 0.25;
    let dry_center_y = 0.0;
    let total = (dry_mass_kg + fuel_mass_kg).max(1e-9);
    let com_y = (dry_mass_kg * dry_center_y + fuel_mass_kg * fuel_center_y) / total;

    let (dry_t, dry_l) = cylinder_inertia(dry_mass_kg, radius_m, height_m);
    let (fuel_t, fuel_l) = cylinder_inertia(fuel_mass_kg, radius_m, fuel_height);

    // Parallel-axis theorem for the transverse (pitch/yaw) axes; the
    // longitudinal (roll) axis is unaffected by a shift along the body Y.
    let transverse = dry_t
        + dry_mass_kg * (dry_center_y - com_y).powi(2)
        + fuel_t
        + fuel_mass_kg * (fuel_center_y - com_y).powi(2);
    let longitudinal = dry_l + fuel_l;
    if !transverse.is_finite() || !longitudinal.is_finite() || !com_y.is_finite() {
        return zero;
    }

    (
        DMat3::from_diagonal(DVec3::new(transverse, longitudinal, transverse)),
        DVec3::new(0.0, com_y, 0.0),
    )
}

/// Axial station of attached nose payload/fairing hardware as a fraction of
/// the stack height, measured forward (+Y) from the geometric center. Shared
/// by the inertia/COM model and detached-hardware handoff so mass and spawn
/// geometry agree.
pub const ATTACHED_PAYLOAD_CENTER_HEIGHT_FRACTION: f64 = 0.4;

/// Body-frame center of an attached nose payload/fairing of stack height
/// `stack_height_m`. Non-finite dimensions fail closed to the stack origin.
pub fn attached_payload_center_body_m(stack_height_m: f64) -> DVec3 {
    if !stack_height_m.is_finite() {
        return DVec3::ZERO;
    }
    DVec3::Y * (stack_height_m * ATTACHED_PAYLOAD_CENTER_HEIGHT_FRACTION)
}

/// Inertia and center of mass for the active vehicle including attached
/// payload hardware and TPS mass already ablated away. Payload is modeled as a
/// compact nose-mounted mass; ablation is removed from the dry cylindrical
/// structure. This geometric approximation keeps mass, COM, and inertia based
/// on the same currently attached mass inventory.
pub fn rocket_inertia_tensor_with_mass_adjustments(
    dry_mass_kg: f64,
    fuel_mass_kg: f64,
    attached_payload_kg: f64,
    ablated_mass_kg: f64,
    radius_m: f64,
    height_m: f64,
) -> (DMat3, DVec3) {
    let zero = (DMat3::from_diagonal(DVec3::ZERO), DVec3::ZERO);
    if !dry_mass_kg.is_finite()
        || !fuel_mass_kg.is_finite()
        || !attached_payload_kg.is_finite()
        || !ablated_mass_kg.is_finite()
        || !radius_m.is_finite()
        || radius_m < 0.0
        || !height_m.is_finite()
        || height_m < 0.0
    {
        return zero;
    }
    let dry_mass_kg = (dry_mass_kg - ablated_mass_kg.max(0.0)).max(0.0);
    let payload_mass_kg = attached_payload_kg.max(0.0);
    let fuel_mass_kg = fuel_mass_kg.max(0.0);
    let fuel_height = height_m * 0.5;
    let fuel_center_y = -height_m * 0.25;
    let payload_center_y = attached_payload_center_body_m(height_m).y;
    let total = (dry_mass_kg + fuel_mass_kg + payload_mass_kg).max(1e-9);
    let com_y = (fuel_mass_kg * fuel_center_y + payload_mass_kg * payload_center_y) / total;

    let (dry_t, dry_l) = cylinder_inertia(dry_mass_kg, radius_m, height_m);
    let (fuel_t, fuel_l) = cylinder_inertia(fuel_mass_kg, radius_m, fuel_height);
    // A compact fairing/payload approximation. Its axial radius is negligible
    // relative to the vehicle envelope; transverse inertia is its offset term.
    let payload_t = payload_mass_kg * (payload_center_y - com_y).powi(2);
    let transverse = dry_t
        + dry_mass_kg * com_y.powi(2)
        + fuel_t
        + fuel_mass_kg * (fuel_center_y - com_y).powi(2)
        + payload_t;
    let longitudinal = dry_l + fuel_l;
    if !transverse.is_finite() || !longitudinal.is_finite() || !com_y.is_finite() {
        return zero;
    }

    (
        DMat3::from_diagonal(DVec3::new(transverse, longitudinal, transverse)),
        DVec3::new(0.0, com_y, 0.0),
    )
}

/// Independent state of a payload released from the parent vehicle.
///
/// The caller supplies the payload's mass, inertia and centre of mass, the
/// release offset in the parent body frame, and the separation velocity in that
/// same frame. The returned state adds the parent's rotation of the offset and
/// the tangential velocity from its body angular velocity, so the payload
/// inherits the parent's motion instead of starting from a duplicated
/// inertial-frame position.
///
/// Returns `None` for non-finite inputs or a non-positive payload mass. This is
/// a pure handoff calculation; spawning the payload entity and removing its
/// mass from the parent are adapter decisions.
pub fn released_payload_state(
    parent: &RocketDynamicsState,
    release_offset_body_m: DVec3,
    separation_velocity_body_mps: DVec3,
    payload_mass_kg: f64,
    payload_inertia_body: DMat3,
    payload_center_of_mass_m: DVec3,
) -> Option<RocketDynamicsState> {
    if !parent.position_m.is_finite()
        || !parent.velocity_mps.is_finite()
        || !parent.orientation.is_finite()
        || !parent.angular_velocity_radps.is_finite()
        || !release_offset_body_m.is_finite()
        || !separation_velocity_body_mps.is_finite()
        || !payload_mass_kg.is_finite()
        || payload_mass_kg <= 0.0
        || !payload_inertia_body.is_finite()
        || !payload_center_of_mass_m.is_finite()
    {
        return None;
    }

    let offset_world_m = parent.orientation * release_offset_body_m;
    let separation_velocity_world_mps = parent.orientation * separation_velocity_body_mps;
    let angular_velocity_world_radps = parent.orientation * parent.angular_velocity_radps;
    let position_m = parent.position_m + offset_world_m;
    let velocity_mps = parent.velocity_mps
        + angular_velocity_world_radps.cross(offset_world_m)
        + separation_velocity_world_mps;
    if !position_m.is_finite() || !velocity_mps.is_finite() {
        return None;
    }

    Some(RocketDynamicsState {
        position_m,
        velocity_mps,
        orientation: parent.orientation,
        angular_velocity_radps: parent.angular_velocity_radps,
        angular_acceleration_radps2: DVec3::ZERO,
        mass_kg: payload_mass_kg,
        inertia_body: payload_inertia_body,
        center_of_mass_m: payload_center_of_mass_m,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRY: f64 = 22_200.0;
    const FUEL: f64 = 120_000.0;
    const RADIUS: f64 = 1.85;
    const HEIGHT: f64 = 70.0;

    fn test_state() -> RocketDynamicsState {
        let (inertia, com) = rocket_inertia_tensor(DRY, FUEL, RADIUS, HEIGHT);
        RocketDynamicsState::new(
            DVec3::new(6_371_000.0, 0.0, 0.0),
            DVec3::ZERO,
            DQuat::IDENTITY,
            DRY + FUEL,
            inertia,
            com,
        )
    }

    #[test]
    fn translation_integrates_under_force() {
        let mut state = test_state();
        let force = DVec3::new(100_000.0, 0.0, 0.0);
        state.integrate_translation(force, 1.0);
        // a = F/m = 100000/142200 ≈ 0.703 m/s², then position += v*dt.
        let expected_a = force / state.mass_kg;
        assert!((state.velocity_mps - expected_a).length() < 1e-9);
        assert!((state.position_m.x - (6_371_000.0 + expected_a.x)).abs() < 1e-9);
    }

    #[test]
    fn translation_reflects_mass_change() {
        let mut heavy = test_state();
        let mut light = test_state();
        light.mass_kg = DRY; // fuel exhausted
        let force = DVec3::new(100_000.0, 0.0, 0.0);
        heavy.integrate_translation(force, 1.0);
        light.integrate_translation(force, 1.0);
        assert!(
            light.velocity_mps.length() > heavy.velocity_mps.length(),
            "same force must accelerate a lighter rocket more"
        );
    }

    #[test]
    fn gravity_pulls_rocket_toward_body() {
        let mut state = test_state();
        let earth_mass = 5.97237e24;
        let mu = crate::domain::services::gravity::gravitational_parameter(earth_mass);
        let g = mu / state.position_m.length_squared();
        // Radial inward force, F = m*g (planet-centered frame).
        let force = -DVec3::new(g * state.mass_kg, 0.0, 0.0);
        state.integrate_translation(force, 0.01);
        assert!(state.velocity_mps.x < 0.0, "should fall toward the body");
        assert!(state.position_m.x < 6_371_000.0);
    }

    fn off_center_state() -> RocketDynamicsState {
        RocketDynamicsState::new(
            DVec3::new(7_000_000.0, 0.0, 0.0),
            DVec3::new(0.0, 7_500.0, 0.0),
            DQuat::from_rotation_z(0.3),
            1_000.0,
            DMat3::from_diagonal(DVec3::new(100.0, 200.0, 150.0)),
            DVec3::new(0.5, -2.0, 0.3),
        )
    }

    fn center_of_mass_position_and_velocity(state: &RocketDynamicsState) -> (DVec3, DVec3) {
        let center_of_mass_world = state.orientation * state.center_of_mass_m;
        let omega_world = state.orientation * state.angular_velocity_radps;
        (
            state.position_m + center_of_mass_world,
            state.velocity_mps + omega_world.cross(center_of_mass_world),
        )
    }

    #[test]
    fn rigid_body_step_matches_separate_steps_when_com_is_zero() {
        let mut combined = test_state();
        combined.center_of_mass_m = DVec3::ZERO;
        let mut separate = combined;
        let force = DVec3::new(120_000.0, -40_000.0, 25_000.0);
        let torque = DVec3::new(3_000.0, -1_500.0, 800.0);
        let dt = 0.01;

        combined.integrate_rigid_body(force, torque, dt);
        separate.integrate_translation(force, dt);
        separate.integrate_rotation(torque, dt);

        assert_eq!(combined.position_m, separate.position_m);
        assert_eq!(combined.velocity_mps, separate.velocity_mps);
        assert_eq!(combined.orientation, separate.orientation);
        assert_eq!(
            combined.angular_velocity_radps,
            separate.angular_velocity_radps
        );
        assert_eq!(
            combined.angular_acceleration_radps2,
            separate.angular_acceleration_radps2
        );
    }

    #[test]
    fn zero_force_spin_keeps_the_off_center_com_inertial() {
        let mut state = off_center_state();
        state.angular_velocity_radps = DVec3::new(0.0, 0.5, 0.0);
        let (com_before, com_velocity_before) = center_of_mass_position_and_velocity(&state);
        let origin_before = state.position_m;
        let orientation_before = state.orientation;
        let dt = 0.001;
        let total_s = dt * 1_000.0;
        for _ in 0..1_000 {
            state.integrate_rigid_body(DVec3::ZERO, DVec3::ZERO, dt);
        }

        let (com_after, com_velocity_after) = center_of_mass_position_and_velocity(&state);
        let expected_com = com_before + com_velocity_before * total_s;
        assert!(
            (com_after - expected_com).length() < 1.0e-8,
            "torque-free COM drifted from inertial motion by {} m",
            (com_after - expected_com).length()
        );
        assert!(
            (com_velocity_after - com_velocity_before).length() < 1.0e-9,
            "torque-free COM velocity changed by {} m/s",
            (com_velocity_after - com_velocity_before).length()
        );
        assert!(
            (state.orientation - orientation_before).length() > 0.1,
            "the body must rotate"
        );
        assert!(
            (state.position_m - origin_before).length() > 0.1,
            "a rotating off-center body must move its geometric origin around the fixed COM"
        );
    }

    #[test]
    fn zero_force_torque_rotates_the_origin_about_a_fixed_com() {
        let mut state = off_center_state();
        let dt = 0.1;
        let (com_before, com_velocity_before) = center_of_mass_position_and_velocity(&state);
        let origin_before = state.position_m;
        // Rotate about body +Z, whose inertia is not aligned with the COM
        // offset, so the orientation update must move the geometric origin.
        state.integrate_rigid_body(DVec3::ZERO, DVec3::new(0.0, 0.0, 100.0), dt);
        let (com_after, com_velocity_after) = center_of_mass_position_and_velocity(&state);
        let expected_com = com_before + com_velocity_before * dt;

        assert!(
            (com_after - expected_com).length() < 1.0e-12,
            "zero force must leave the COM on its inertial line"
        );
        assert!(
            (com_velocity_after - com_velocity_before).length() < 1.0e-12,
            "zero force must leave the COM velocity fixed"
        );
        assert!(
            (state.position_m - origin_before).length() > 1.0e-3,
            "rotating around an off-center COM must move the geometric origin"
        );
    }

    #[test]
    fn zero_torque_rotation_is_stable() {
        let mut state = test_state();
        state.angular_velocity_radps = DVec3::new(0.0, 0.2, 0.0);
        let initial_omega = state.angular_velocity_radps;
        for _ in 0..10_000 {
            state.integrate_rotation(DVec3::ZERO, 0.001);
        }
        // Angular velocity is constant without torque.
        assert!((state.angular_velocity_radps - initial_omega).length() < 1e-12);
        // Orientation stayed a unit quaternion.
        assert!((state.orientation.length() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn quaternion_stays_normalized_under_torque() {
        let mut state = test_state();
        state.angular_velocity_radps = DVec3::new(0.3, 0.1, -0.2);
        for _ in 0..5_000 {
            state.integrate_rotation(DVec3::new(50.0, 10.0, -20.0), 0.001);
        }
        assert!((state.orientation.length() - 1.0).abs() < 1e-9);
        // A full 2π rotation about Y returns near identity.
        let mut spin = test_state();
        spin.angular_velocity_radps = DVec3::new(0.0, 1.0, 0.0);
        let steps = 2_000;
        let dt = 2.0 * std::f64::consts::PI / steps as f64;
        for _ in 0..steps {
            spin.integrate_rotation(DVec3::ZERO, dt);
        }
        // Identity and -identity represent the same 2π rotation.
        let closeness = spin.orientation.dot(DQuat::IDENTITY).abs();
        assert!(
            closeness > 1.0 - 1e-9,
            "expected identity after 2π, dot = {closeness}"
        );
    }

    #[test]
    fn surface_orientation_aligns_longitudinal_axis_and_preserves_heading() {
        let up = DVec3::new(0.2, 0.9, 0.4).normalize();
        let north_hint = DVec3::new(-0.3, 0.3, 0.9).normalize();
        let orientation = orientation_from_up_and_heading(up, north_hint)
            .expect("nonparallel heading must define an orientation");

        assert!((orientation * DVec3::Y).angle_between(up) < 1e-12);
        let expected_heading = (north_hint - up * north_hint.dot(up)).normalize();
        assert!((orientation * DVec3::Z).angle_between(expected_heading) < 1e-12);
        assert!(orientation_from_up_and_heading(up, up).is_none());
    }

    #[test]
    fn torque_about_principal_axis() {
        let mut state = test_state();
        // Diagonal inertia; torque about the longitudinal (Y) axis.
        let torque = DVec3::new(0.0, 5_000.0, 0.0);
        let i_yy = state.inertia_body.y_axis.y;
        let expected_alpha = torque.y / i_yy;
        state.integrate_rotation(torque, 1.0);
        assert!(
            (state.angular_velocity_radps.y - expected_alpha).abs() < 1e-6,
            "alpha should be tau/I, got {} vs {}",
            state.angular_velocity_radps.y,
            expected_alpha
        );
    }

    /// Phase 17: with zero external torque the WORLD-frame angular momentum
    /// `L = R·(Iω)` is conserved even while the body rates tumble through the
    /// gyroscopic coupling `α = I⁻¹(τ − ω×(Iω))`. A principal-axis-only spin
    /// test would never exercise that term's sign or magnitude.
    #[test]
    fn world_angular_momentum_conserved_torque_free_tumbling() {
        let mut state = test_state();
        // Tumbling: significant rates on all three body axes of an
        // asymmetric-inertia vehicle.
        state.angular_velocity_radps = DVec3::new(0.21, 0.35, -0.13);

        let world_momentum =
            |s: &RocketDynamicsState| s.orientation * (s.inertia_body * s.angular_velocity_radps);
        let l0 = world_momentum(&state);
        let l0_mag = l0.length();

        let mut worst_rel_err = 0.0_f64;
        for _ in 0..10_000 {
            state.integrate_rotation(DVec3::ZERO, 0.001);
            let err = (world_momentum(&state) - l0).length() / l0_mag;
            worst_rel_err = worst_rel_err.max(err);
        }
        // Semi-implicit Euler is first order in rotation: the body rotates by
        // ≈|ω|·dt within one step, bounding the relative L error per step.
        // Measured worst drift 6.8e-4 over this arc (dt = 1 ms, |ω| ≈ 0.44);
        // pinned at 2e-3 with the same dt scaling implied.
        assert!(
            worst_rel_err < 2e-3,
            "world angular momentum drifted by {worst_rel_err:.3e} relative"
        );
    }

    /// Phase 17: the first-step angular acceleration must equal
    /// `α = I⁻¹(τ − ω×(Iω))` exactly as documented — validating the recorded
    /// `angular_acceleration_radps2` against the closed form including the
    /// gyroscopic term.
    #[test]
    fn angular_acceleration_matches_gyroscopic_equation() {
        let mut state = test_state();
        state.angular_velocity_radps = DVec3::new(0.2, 0.4, -0.1);
        let torque = DVec3::new(3_000.0, -1_500.0, 800.0);

        let momentum = state.inertia_body * state.angular_velocity_radps;
        let gyroscopic = state.angular_velocity_radps.cross(momentum);
        let expected_alpha = state.inertia_body.inverse() * (torque - gyroscopic);

        state.integrate_rotation(torque, 0.001);
        assert!(
            (state.angular_acceleration_radps2 - expected_alpha).length() < 1e-9,
            "recorded alpha {} vs expected {expected_alpha}",
            state.angular_acceleration_radps2
        );
    }

    #[test]
    fn inertia_and_com_update_with_fuel() {
        let (full_i, full_com) = rocket_inertia_tensor(DRY, FUEL, RADIUS, HEIGHT);
        let (empty_i, empty_com) = rocket_inertia_tensor(DRY, 0.0, RADIUS, HEIGHT);
        // Full rocket is heavier in the lower half → COM below body center.
        assert!(full_com.y < 0.0);
        // Empty rocket is symmetric → COM at body center.
        assert!(empty_com.y.abs() < 1e-9);
        // Burn reduces transverse inertia (mass moved toward center).
        let full_t = full_i.x_axis.x;
        let empty_t = empty_i.x_axis.x;
        assert!(empty_t < full_t);
        // Rolling inertia scales with mass.
        assert!(empty_i.y_axis.y < full_i.y_axis.y);
    }

    #[test]
    fn payload_and_ablation_update_mass_com_and_inertia_together() {
        let dry = 1_000.0;
        let fuel = 500.0;
        let payload = 100.0;
        let ablated = 25.0;
        let (inertia, com) =
            rocket_inertia_tensor_with_mass_adjustments(dry, fuel, payload, ablated, 1.0, 10.0);
        let (without_payload, com_without_payload) =
            rocket_inertia_tensor_with_mass_adjustments(dry, fuel, 0.0, 0.0, 1.0, 10.0);
        let (without_ablation, _) =
            rocket_inertia_tensor_with_mass_adjustments(dry, fuel, payload, 0.0, 1.0, 10.0);
        assert!(inertia.x_axis.x.is_finite() && inertia.y_axis.y.is_finite());
        assert!(
            com.y > com_without_payload.y,
            "nose payload must shift COM upward"
        );
        assert!(
            inertia.x_axis.x < without_ablation.x_axis.x,
            "ablated mass must reduce transverse inertia"
        );
        assert!(
            inertia.x_axis.x > without_payload.x_axis.x,
            "attached payload must contribute transverse inertia"
        );
    }

    fn kinetic_energy_j(state: &RocketDynamicsState) -> f64 {
        0.5 * state.mass_kg * state.velocity_mps.length_squared()
            + 0.5
                * state
                    .angular_velocity_radps
                    .dot(state.inertia_body * state.angular_velocity_radps)
    }

    #[test]
    fn central_contact_impulse_removes_normal_speed_without_spin() {
        let mut state = test_state();
        state.velocity_mps = DVec3::new(0.0, -10.0, 0.0);
        let offset = DVec3::new(0.0, -35.0, 0.0);
        let normal = DVec3::Y;

        let impulse = state.contact_normal_impulse(offset, normal, state.velocity_mps);
        assert!((impulse - state.mass_kg * 10.0).abs() < 1e-6);
        state.apply_contact_impulse(normal * impulse, offset);

        assert!(state.velocity_mps.length() < 1e-9);
        assert!(state.angular_velocity_radps.length() < 1e-12);
    }

    #[test]
    fn offset_spin_contact_impulse_zeroes_the_contact_point_speed() {
        let mut state = RocketDynamicsState::new(
            DVec3::ZERO,
            DVec3::new(2.0, -10.0, 0.0),
            DQuat::IDENTITY,
            1_000.0,
            DMat3::from_diagonal(DVec3::new(100.0, 200.0, 100.0)),
            DVec3::ZERO,
        );
        state.angular_velocity_radps = DVec3::new(0.0, 0.0, 3.0);
        let offset = DVec3::new(1.0, -5.0, 0.0);
        let normal = DVec3::Y;
        let contact_before = state.velocity_mps + state.angular_velocity_radps.cross(offset);
        let energy_before = kinetic_energy_j(&state);

        let impulse = state.contact_normal_impulse(offset, normal, contact_before);
        assert!(impulse > 0.0);
        state.apply_contact_impulse(normal * impulse, offset);

        let contact_after = state.velocity_mps + state.angular_velocity_radps.cross(offset);
        assert!(
            contact_after.dot(normal).abs() < 1e-9,
            "contact-point normal speed must be absorbed: {}",
            contact_after.dot(normal)
        );
        assert!(
            kinetic_energy_j(&state) < energy_before,
            "an inelastic contact impulse must not add energy"
        );
        assert!(
            state.angular_velocity_radps.length() > 3.0,
            "the offset impulse must transfer part of the correction into spin"
        );
    }

    #[test]
    fn contact_impulse_uses_com_lever_arm_and_preserves_origin_velocity_convention() {
        let orientation = DQuat::from_rotation_z(0.4) * DQuat::from_rotation_x(-0.2);
        let center_of_mass_body = DVec3::new(0.4, -2.0, 0.3);
        let contact_offset_body_from_origin = DVec3::new(-0.5, -4.0, 0.6);
        let inertia = DMat3::from_diagonal(DVec3::new(100.0, 200.0, 150.0));
        let mut state = RocketDynamicsState::new(
            DVec3::new(6_371_000.0, 0.0, 0.0),
            DVec3::ZERO,
            orientation,
            1_000.0,
            inertia,
            center_of_mass_body,
        );
        state.angular_velocity_radps = DVec3::new(0.05, -0.1, 0.2);

        let normal_world = (orientation * DVec3::Y).normalize();
        let contact_offset_world_from_origin = orientation * contact_offset_body_from_origin;
        let center_of_mass_world = orientation * center_of_mass_body;
        let contact_offset_world_from_com = contact_offset_world_from_origin - center_of_mass_world;
        let omega_world = orientation * state.angular_velocity_radps;
        let mut contact_before =
            state.velocity_mps + omega_world.cross(contact_offset_world_from_origin);
        if contact_before.dot(normal_world) > -1.0 {
            state.velocity_mps -= normal_world * (contact_before.dot(normal_world) + 2.0);
            contact_before =
                state.velocity_mps + omega_world.cross(contact_offset_world_from_origin);
        }
        let contact_normal_before = contact_before.dot(normal_world);
        assert!(contact_normal_before < -1.0);

        let origin_velocity_before = state.velocity_mps;
        let angular_velocity_before = state.angular_velocity_radps;
        let total_kinetic_energy_j = |state: &RocketDynamicsState| {
            let omega_world = state.orientation * state.angular_velocity_radps;
            let com_velocity_world = state.velocity_mps + omega_world.cross(center_of_mass_world);
            0.5 * state.mass_kg * com_velocity_world.length_squared()
                + 0.5
                    * state
                        .angular_velocity_radps
                        .dot(state.inertia_body * state.angular_velocity_radps)
        };
        let energy_before = total_kinetic_energy_j(&state);
        let impulse = state.contact_normal_impulse(
            contact_offset_world_from_com,
            normal_world,
            contact_before,
        );
        assert!(impulse > 0.0);
        let impulse_world = normal_world * impulse;
        state.apply_contact_impulse(impulse_world, contact_offset_world_from_com);

        // The state velocity is the geometry-origin velocity: the impulse
        // changes COM momentum by J/m, then the induced rotation carries the
        // origin by -delta_omega_world x c_world.
        let expected_delta_omega_body = state.inertia_body.inverse()
            * (orientation.inverse() * contact_offset_world_from_com.cross(impulse_world));
        assert!(
            (state.angular_velocity_radps - angular_velocity_before - expected_delta_omega_body)
                .length()
                < 1.0e-9
        );
        let expected_origin_delta = impulse_world / state.mass_kg
            - (orientation * expected_delta_omega_body).cross(center_of_mass_world);
        assert!(
            (state.velocity_mps - origin_velocity_before - expected_origin_delta).length() < 1.0e-9,
            "geometric-origin velocity update must include the COM-rotation term"
        );

        let omega_world_after = orientation * state.angular_velocity_radps;
        let contact_after = state.velocity_mps
            + omega_world_after.cross(orientation * contact_offset_body_from_origin);
        assert!(
            contact_after.dot(normal_world).abs() < 1.0e-9,
            "contact normal speed after impulse was {}",
            contact_after.dot(normal_world)
        );
        assert!(total_kinetic_energy_j(&state) < energy_before);
    }

    #[test]
    fn separating_contact_needs_no_impulse() {
        let state = test_state();
        let impulse = state.contact_normal_impulse(
            DVec3::new(0.0, -35.0, 0.0),
            DVec3::Y,
            DVec3::new(0.0, 2.0, 0.0),
        );
        assert_eq!(impulse, 0.0);
    }

    #[test]
    fn non_finite_contact_inputs_fail_closed() {
        let mut state = test_state();
        state.velocity_mps = DVec3::new(0.0, -10.0, 0.0);
        let offset = DVec3::new(0.0, -35.0, 0.0);
        let normal = DVec3::Y;
        for bad in [
            DVec3::new(f64::NAN, 0.0, 0.0),
            DVec3::new(0.0, f64::INFINITY, 0.0),
            DVec3::new(0.0, 0.0, f64::NEG_INFINITY),
        ] {
            assert_eq!(
                state.contact_normal_impulse(bad, normal, state.velocity_mps),
                0.0
            );
            assert_eq!(
                state.contact_normal_impulse(offset, bad, state.velocity_mps),
                0.0
            );
            assert_eq!(state.contact_normal_impulse(offset, normal, bad), 0.0);

            let mut unchanged = state;
            unchanged.apply_contact_impulse(bad, offset);
            assert_eq!(unchanged.velocity_mps, state.velocity_mps);
            assert_eq!(
                unchanged.angular_velocity_radps,
                state.angular_velocity_radps
            );
            unchanged.apply_contact_impulse(normal * state.mass_kg * 10.0, bad);
            assert_eq!(unchanged.velocity_mps, state.velocity_mps);
            assert_eq!(
                unchanged.angular_velocity_radps,
                state.angular_velocity_radps
            );
        }

        let mut bad_orientation = state;
        bad_orientation.orientation = DQuat::from_rotation_x(f64::NAN);
        assert_eq!(
            bad_orientation.contact_normal_impulse(offset, normal, state.velocity_mps),
            0.0
        );
        let mut unchanged = bad_orientation;
        unchanged.apply_contact_impulse(normal * 1_000.0, offset);
        assert_eq!(unchanged.velocity_mps, bad_orientation.velocity_mps);
        assert_eq!(
            unchanged.angular_velocity_radps,
            bad_orientation.angular_velocity_radps
        );

        let mut bad_inertia = state;
        bad_inertia.inertia_body = DMat3::from_diagonal(DVec3::new(f64::NAN, 1.0, 1.0));
        assert_eq!(
            bad_inertia.contact_normal_impulse(offset, normal, state.velocity_mps),
            0.0
        );
        let mut unchanged = bad_inertia;
        unchanged.apply_contact_impulse(normal * 1_000.0, offset);
        assert_eq!(unchanged.velocity_mps, bad_inertia.velocity_mps);
        assert_eq!(
            unchanged.angular_velocity_radps,
            bad_inertia.angular_velocity_radps
        );
    }

    /// Production-cadence pin: one day of the authoritative semi-implicit Euler
    /// at 1/64 s must stay inside the documented energy and angular-momentum
    /// bounds. This is the integrator the fixed flight pipeline actually runs,
    /// not the DOP853 prediction path.
    #[test]
    fn one_day_of_fixed_step_coast_preserves_energy_and_angular_momentum() {
        use crate::domain::services::gravity::{
            gravitational_acceleration, gravitational_parameter,
        };

        const EARTH_MASS_KG: f64 = 5.97237e24;
        const FIXED_TIMESTEP_S: f64 = 1.0 / 64.0;
        let mu = gravitational_parameter(EARTH_MASS_KG);
        let radius_m = 6_778_000.0;
        let speed_mps = (mu / radius_m).sqrt();
        let mut state = RocketDynamicsState::new(
            DVec3::new(radius_m, 0.0, 0.0),
            DVec3::new(0.0, 0.0, speed_mps),
            DQuat::IDENTITY,
            1_000.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let energy_j_kg = |state: &RocketDynamicsState| {
            state.velocity_mps.length_squared() * 0.5 - mu / state.position_m.length()
        };
        let energy_before = energy_j_kg(&state);
        let angular_momentum_before = state.position_m.cross(state.velocity_mps);

        let steps = (86_400.0 / FIXED_TIMESTEP_S) as usize;
        for _ in 0..steps {
            let force_n = gravitational_acceleration(EARTH_MASS_KG, state.position_m, DVec3::ZERO)
                * state.mass_kg;
            state.integrate_translation(force_n, FIXED_TIMESTEP_S);
        }

        let energy_after = energy_j_kg(&state);
        let angular_momentum_after = state.position_m.cross(state.velocity_mps);
        assert!(
            ((energy_after - energy_before) / energy_before.abs()).abs() < 1.0e-5,
            "one-day energy drift {} relative",
            ((energy_after - energy_before) / energy_before.abs()).abs()
        );
        assert!(
            ((angular_momentum_after.length() - angular_momentum_before.length())
                / angular_momentum_before.length())
            .abs()
                < 1.0e-4,
            "one-day angular-momentum drift {} relative",
            ((angular_momentum_after.length() - angular_momentum_before.length())
                / angular_momentum_before.length())
            .abs()
        );
    }

    #[test]
    fn payload_release_inherits_rotation_and_tangential_speed() {
        let mut parent = test_state();
        parent.position_m = DVec3::X * 7_000_000.0;
        parent.velocity_mps = DVec3::Y * 7_500.0;
        // Body X maps to world Y and body Y to world -X.
        parent.orientation = DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2);
        parent.angular_velocity_radps = DVec3::Z * 0.1;

        let payload = released_payload_state(
            &parent,
            DVec3::X * 2.0,
            DVec3::Y * 0.5,
            400.0,
            DMat3::from_diagonal(DVec3::new(100.0, 100.0, 100.0)),
            DVec3::ZERO,
        )
        .expect("a finite release state is valid");

        assert!(
            (payload.position_m - (parent.position_m + DVec3::Y * 2.0)).length() < 1.0e-12,
            "the body-frame offset must rotate into the world frame"
        );
        // w x r = (Z * 0.1) x (Y * 2) = -X * 0.2; separation body +Y -> -X * 0.5.
        let expected_velocity_mps = parent.velocity_mps - DVec3::X * 0.7;
        assert!(
            (payload.velocity_mps - expected_velocity_mps).length() < 1.0e-12,
            "payload velocity {} must inherit the parent's motion",
            payload.velocity_mps
        );
        assert_eq!(payload.orientation, parent.orientation);
        assert_eq!(
            payload.angular_velocity_radps,
            parent.angular_velocity_radps
        );
        assert_eq!(payload.mass_kg, 400.0);
    }

    #[test]
    fn payload_release_rejects_invalid_mass_properties_and_state() {
        let parent = test_state();
        let inertia = DMat3::from_diagonal(DVec3::new(100.0, 100.0, 100.0));
        assert!(
            released_payload_state(&parent, DVec3::ZERO, DVec3::ZERO, 0.0, inertia, DVec3::ZERO)
                .is_none(),
            "a zero-mass payload is not a body"
        );
        assert!(
            released_payload_state(
                &parent,
                DVec3::new(f64::NAN, 0.0, 0.0),
                DVec3::ZERO,
                400.0,
                inertia,
                DVec3::ZERO,
            )
            .is_none(),
            "a non-finite offset must not produce a state"
        );
    }
    #[test]
    fn non_finite_dynamics_inputs_fail_closed() {
        let initial = off_center_state();

        for (force, dt) in [
            (DVec3::NAN, 0.01),
            (DVec3::INFINITY, 0.01),
            (DVec3::X * 100.0, f64::NAN),
            (DVec3::X * 100.0, f64::INFINITY),
            (DVec3::X * 100.0, 0.0),
            (DVec3::X * 100.0, -0.01),
        ] {
            let mut state = initial;
            state.integrate_translation(force, dt);
            assert_eq!(state.position_m, initial.position_m);
            assert_eq!(state.velocity_mps, initial.velocity_mps);
        }
        let mut zero_mass = initial;
        zero_mass.mass_kg = 0.0;
        zero_mass.integrate_translation(DVec3::X * 100.0, 0.01);
        assert_eq!(zero_mass.velocity_mps, initial.velocity_mps);
        assert_eq!(zero_mass.position_m, initial.position_m);

        for (torque, dt) in [
            (DVec3::NAN, 0.01),
            (DVec3::INFINITY, 0.01),
            (DVec3::Y * 10.0, f64::NAN),
            (DVec3::Y * 10.0, f64::INFINITY),
            (DVec3::Y * 10.0, 0.0),
            (DVec3::Y * 10.0, -0.01),
        ] {
            let mut state = initial;
            state.integrate_rotation(torque, dt);
            assert_eq!(state.orientation, initial.orientation);
            assert_eq!(state.angular_velocity_radps, initial.angular_velocity_radps);
            assert_eq!(state.angular_acceleration_radps2, DVec3::ZERO);
        }

        for (force, torque, dt) in [
            (DVec3::NAN, DVec3::ZERO, 0.01),
            (DVec3::ZERO, DVec3::NAN, 0.01),
            (DVec3::ZERO, DVec3::ZERO, f64::NAN),
            (DVec3::ZERO, DVec3::ZERO, f64::INFINITY),
            (DVec3::ZERO, DVec3::ZERO, 0.0),
            (DVec3::ZERO, DVec3::ZERO, -0.01),
        ] {
            let mut state = initial;
            state.integrate_rigid_body(force, torque, dt);
            assert_eq!(state.position_m, initial.position_m);
            assert_eq!(state.velocity_mps, initial.velocity_mps);
            assert_eq!(state.orientation, initial.orientation);
            assert_eq!(state.angular_velocity_radps, initial.angular_velocity_radps);
            assert_eq!(state.angular_acceleration_radps2, DVec3::ZERO);
        }

        let mut corrupt = initial;
        corrupt.inertia_body = DMat3::from_diagonal(DVec3::new(f64::NAN, 1.0, 1.0));
        corrupt.integrate_rotation(DVec3::Y * 10.0, 0.01);
        assert!(corrupt.orientation.is_finite());
        assert!(corrupt.angular_velocity_radps.is_finite());
        assert_eq!(corrupt.angular_acceleration_radps2, DVec3::ZERO);

        // Body-property helpers fail closed to zero rather than NaN.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(cylinder_inertia(bad, 1.0, 10.0), (0.0, 0.0));
            assert_eq!(cylinder_inertia(100.0, bad, 10.0), (0.0, 0.0));
            assert_eq!(cylinder_inertia(100.0, 1.0, bad), (0.0, 0.0));
            let (inertia, com) = rocket_inertia_tensor(bad, 100.0, 1.0, 10.0);
            assert_eq!(inertia, DMat3::from_diagonal(DVec3::ZERO));
            assert_eq!(com, DVec3::ZERO);
        }
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let (inertia, com) =
                rocket_inertia_tensor_with_mass_adjustments(100.0, 100.0, 10.0, bad, 1.0, 10.0);
            assert_eq!(inertia, DMat3::from_diagonal(DVec3::ZERO));
            assert_eq!(com, DVec3::ZERO);
        }
        // Finite negative ablation retains its existing clamp-to-zero meaning.
        let (inertia, com) =
            rocket_inertia_tensor_with_mass_adjustments(100.0, 100.0, 10.0, -1.0, 1.0, 10.0);
        assert!(inertia.is_finite() && com.is_finite());
    }
}
