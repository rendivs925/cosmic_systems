//! Landing-gear physics: deployment sequencing, leg spring-damper contact,
//! tip-over stability, and energy absorption limits.
//!
//! Pure f64 domain models (AGENTS.md section 3); Bevy systems in
//! `bevy_adapters::rocket::contact` adapt them into ECS execution. The single
//! authority for ground-contact resolution stays in
//! [`crate::domain::services::terrain_collision`] and the GroundContact set:
//! this module provides the gear-specific math those systems consume.
//!
//! ## Models
//!
//! - Deployment: a one-way latch that opens when the vehicle descends through
//!   the configured radar-altitude gate. Legs cannot retract in flight.
//! - Leg springs: each leg is a linear spring-damper with stiffness sized so
//!   that (a) static weight compresses it to half stroke and (b) a touchdown
//!   at the design speed stops within the full stroke. The damper uses a
//!   sub-critical damping ratio so the explicit per-tick force application is
//!   stable at the 64 Hz fixed step (`c·dt/m ≪ 2`).
//! - Tip-over: quasi-static criterion — the vehicle topples when the center-
//!   of-mass projection leaves the support polygon formed by the leg bases.

use crate::domain::math::DVec3;

use crate::domain::services::rocket_propulsion::STANDARD_GRAVITY_MPS2;
use crate::domain::services::terrain_collision::TouchdownCriteria;

/// Touchdown vertical speed the gear is sized for (m/s). Matches
/// [`crate::domain::services::terrain_collision::TouchdownCriteria::default()
/// .max_vertical_speed_mps`] so criteria and gear capacity agree by design.
pub const DESIGN_TOUCHDOWN_SPEED_MPS: f64 = 5.0;

/// Damping ratio of the leg struts. Sub-critical: absorbs the impact while
/// keeping the explicit integrator comfortably inside its stability region.
pub const LEG_DAMPING_RATIO: f64 = 0.5;

/// Static-load ride height as a fraction of stroke: full-weight compression
/// may use up to this share of the stroke before the spring is considered
/// undersized.
pub const STATIC_RIDE_HEIGHT_FRACTION: f64 = 0.5;

/// Static configuration of a vehicle's landing gear (from the RON catalog).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LandingGearSpec {
    /// Number of legs forming the support polygon.
    pub count: u32,
    /// Distance from the body axis to each leg's foot pad, meters.
    pub base_radius_m: f64,
    /// Maximum leg compression travel, meters.
    pub stroke_m: f64,
    /// Maximum mass (kg) the gear can land; `None` means "the whole vehicle".
    pub max_landing_mass_kg: Option<f64>,
    /// Radar altitude (m) at which the legs deploy during descent.
    pub deploy_altitude_m: f64,
}

impl LandingGearSpec {
    /// Design landing mass: the configured limit, defaulting to the gross
    /// vehicle mass when the config omits `max_landing_mass_kg`.
    pub fn design_mass_kg(&self, gross_vehicle_mass_kg: f64) -> f64 {
        self.max_landing_mass_kg.unwrap_or(gross_vehicle_mass_kg)
    }

    /// Quasi-static tip-over criterion: the vehicle topples when its
    /// center-of-mass projection leaves the support polygon. Evenly spaced legs
    /// on a circle of radius `base_radius` form a regular polygon whose nearest
    /// support edge is at the inradius `base_radius · cos(π / count)`, so the
    /// azimuth-independent critical lean is
    /// `tan(tilt) = base_radius · cos(π / count) / com_height`.
    ///
    /// Boundary is exclusive: tilt exactly equal to the critical angle is
    /// still stable (the CoM projection sits exactly above the support edge).
    /// Degenerate geometry (no radius, fewer than three legs, or no CoM height)
    /// cannot stand at all.
    pub fn tips_over(&self, tilt_deg: f64, com_height_m: f64) -> bool {
        if !tilt_deg.is_finite() || !com_height_m.is_finite() {
            return true;
        }
        tilt_deg.to_radians()
            > topple_critical_angle_for_legs(self.base_radius_m, self.count, com_height_m)
    }

    /// Critical lean angle in radians for this gear installation.
    pub fn critical_lean_angle_rad(&self, com_height_m: f64) -> f64 {
        topple_critical_angle_for_legs(self.base_radius_m, self.count, com_height_m)
    }
}

/// Critical lean angle (radians) at which a vehicle standing on feet spread
/// out to `base_radius_m` with its center of mass `com_height_m` above the
/// foot plane can no longer right itself. Shared authority for gear-aware
/// (`LandingGearSpec::tips_over`) and bare-hull checks alike.
pub fn topple_critical_angle_rad(base_radius_m: f64, com_height_m: f64) -> f64 {
    if !base_radius_m.is_finite()
        || !com_height_m.is_finite()
        || base_radius_m <= 0.0
        || com_height_m <= 0.0
    {
        return 0.0; // degenerate geometry cannot stand at any tilt
    }
    base_radius_m.atan2(com_height_m)
}

/// Critical lean angle (radians) for a regular `leg_count`-leg support polygon
/// with feet on a circle of circumradius `base_radius_m`.
///
/// The nearest support edge is the polygon apothem (inradius)
/// `base_radius_m · cos(π / leg_count)`, not the foot-circle radius itself.
/// Using the inradius gives the conservative critical angle for a lean in the
/// worst azimuth (toward an edge midpoint): below it the COM projection is
/// inside the support polygon for every azimuth. Fewer than three legs do not
/// form a stable polygon, so the critical angle is zero.
pub fn topple_critical_angle_for_legs(
    base_radius_m: f64,
    leg_count: u32,
    com_height_m: f64,
) -> f64 {
    if leg_count < 3 || !base_radius_m.is_finite() {
        return 0.0;
    }
    let inradius_m = base_radius_m * (std::f64::consts::PI / f64::from(leg_count)).cos();
    topple_critical_angle_rad(inradius_m, com_height_m)
}

/// Rigid topple of a landed vehicle about a foot-plane edge, driven by
/// gravity alone. Modeled as an inverted pendulum with the vehicle mass
/// concentrated at the center of mass (height `com_height_m` above the
/// pivot): `α = g·sin(φ)/h`. Pure kinematics in tilt space; the caller maps
/// the tilt onto the body orientation. The fall ends when the longitudinal
/// axis reaches the horizontal (φ = 90°).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToppleFall {
    /// Tilt away from the surface normal, radians (0 = upright).
    pub tilt_rad: f64,
    /// Tilt rate, rad/s (always non-negative once falling).
    pub angular_velocity_radps: f64,
}

impl ToppleFall {
    /// Start a fall from the current (beyond-critical) tilt. A non-finite
    /// tilt is invalid and fails closed to upright instead of storing `NaN`.
    pub fn from_tilt(tilt_rad: f64) -> Self {
        Self {
            tilt_rad: if tilt_rad.is_finite() {
                tilt_rad.clamp(0.0, std::f64::consts::FRAC_PI_2)
            } else {
                0.0
            },
            angular_velocity_radps: 0.0,
        }
    }

    /// Advance the fall by one fixed step. Returns true when the vehicle has
    /// reached the horizontal (the fall is complete and the model is
    /// terminal). Degenerate CoM height completes immediately. Non-finite
    /// state or inputs leave the fall unchanged instead of propagating `NaN`.
    pub fn advance(&mut self, gravity_mps2: f64, com_height_m: f64, dt_s: f64) -> bool {
        if self.tilt_rad >= std::f64::consts::FRAC_PI_2 {
            self.tilt_rad = std::f64::consts::FRAC_PI_2;
            return true;
        }
        if !self.tilt_rad.is_finite()
            || !self.angular_velocity_radps.is_finite()
            || !gravity_mps2.is_finite()
            || gravity_mps2 < 0.0
            || !com_height_m.is_finite()
            || !dt_s.is_finite()
            || dt_s <= 0.0
        {
            return false;
        }
        if com_height_m <= 0.0 {
            self.tilt_rad = std::f64::consts::FRAC_PI_2;
            return true;
        }
        // Gravity torque about the pivot drives the lean further over.
        let alpha = gravity_mps2 * self.tilt_rad.sin() / com_height_m.max(1e-6);
        let next_rate = self.angular_velocity_radps + alpha * dt_s;
        let next_tilt = (self.tilt_rad + next_rate * dt_s).min(std::f64::consts::FRAC_PI_2);
        if !next_rate.is_finite() || !next_tilt.is_finite() {
            return false;
        }
        self.angular_velocity_radps = next_rate;
        self.tilt_rad = next_tilt;
        self.tilt_rad >= std::f64::consts::FRAC_PI_2
    }
}

/// Linear spring-damper parameters shared by every leg.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegSpringConfig {
    /// Spring stiffness, N/m.
    pub stiffness_n_per_m: f64,
    /// Viscous damping coefficient, N·s/m.
    pub damping_n_s_per_m: f64,
}

/// A vehicle's complete landing-gear assembly: the configured spec plus the
/// strut springs sized from it. Construct once (at spawn), then query — all
/// gear math hangs off this type so there is one authority per quantity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LandingGear {
    pub spec: LandingGearSpec,
    pub spring: LegSpringConfig,
}

impl LandingGear {
    /// Build an assembly with springs sized from the design landing
    /// condition. Stiffness is the larger of:
    /// - static requirement: full design mass at rest compresses the strut
    ///   to [`STATIC_RIDE_HEIGHT_FRACTION`] of stroke, `k = m·g/(f·x_max)`,
    /// - dynamic requirement: stopping `v_design` within the full stroke
    ///   using spring work alone across the whole compression, including the
    ///   gravitational potential `m·g·x_max` released over that stroke:
    ///   `½·k·x_max² >= ½·m·v² + m·g·x_max`.
    ///
    /// Damping is critically-scaled additional margin (`c = 2ζ√(k·m)` with
    /// ζ = [`LEG_DAMPING_RATIO`]) and is not counted toward spring capacity.
    pub fn new(spec: LandingGearSpec, gross_vehicle_mass_kg: f64) -> Self {
        let design_mass_kg = spec.design_mass_kg(gross_vehicle_mass_kg);
        if !design_mass_kg.is_finite()
            || design_mass_kg <= 0.0
            || !spec.stroke_m.is_finite()
            || spec.stroke_m <= 0.0
        {
            return Self {
                spec,
                spring: LegSpringConfig {
                    stiffness_n_per_m: 0.0,
                    damping_n_s_per_m: 0.0,
                },
            };
        }
        let m = design_mass_kg.max(1e-6);
        let x = spec.stroke_m.max(1e-6);
        let k_static = m * STANDARD_GRAVITY_MPS2 / (STATIC_RIDE_HEIGHT_FRACTION * x);
        let k_dynamic_with_gravity = m * DESIGN_TOUCHDOWN_SPEED_MPS * DESIGN_TOUCHDOWN_SPEED_MPS
            / (x * x)
            + 2.0 * m * STANDARD_GRAVITY_MPS2 / x;
        let k = k_static.max(k_dynamic_with_gravity);
        let c = 2.0 * LEG_DAMPING_RATIO * (k * m).sqrt();
        if !k.is_finite() || !c.is_finite() || k < 0.0 || c < 0.0 {
            return Self {
                spec,
                spring: LegSpringConfig {
                    stiffness_n_per_m: 0.0,
                    damping_n_s_per_m: 0.0,
                },
            };
        }
        Self {
            spec,
            spring: LegSpringConfig {
                stiffness_n_per_m: k,
                damping_n_s_per_m: c,
            },
        }
    }

    /// Height of the center of mass above the foot plane while settled on
    /// deployed struts: hull half-height (CoM ≈ geometric center) plus the
    /// full stroke as ride height (documented approximation).
    pub fn com_height_on_gear_m(&self, hull_height_m: f64) -> f64 {
        if !hull_height_m.is_finite()
            || hull_height_m < 0.0
            || !self.spec.stroke_m.is_finite()
            || self.spec.stroke_m < 0.0
        {
            return 0.0;
        }
        let height_m = hull_height_m / 2.0 + self.spec.stroke_m;
        if height_m.is_finite() && height_m >= 0.0 {
            height_m
        } else {
            0.0
        }
    }

    /// Touchdown criteria adjusted for deployed gear: a stance wider than
    /// the CoM is tall absorbs proportionally more lateral drift before the
    /// vehicle topples, so the lateral limit scales with
    /// `(1 + base_radius/com_height)`; every other limit passes through
    /// unchanged.
    pub fn touchdown_criteria(
        &self,
        base: TouchdownCriteria,
        hull_height_m: f64,
    ) -> TouchdownCriteria {
        let com_height_m = self.com_height_on_gear_m(hull_height_m);
        if !self.spec.base_radius_m.is_finite()
            || self.spec.base_radius_m <= 0.0
            || !com_height_m.is_finite()
            || com_height_m <= 0.0
        {
            return base;
        }
        let stance_aspect = self.spec.base_radius_m / com_height_m.max(1e-6);
        let lateral_limit_mps = base.max_lateral_speed_mps * (1.0 + stance_aspect);
        if !stance_aspect.is_finite() || !lateral_limit_mps.is_finite() {
            return base;
        }
        TouchdownCriteria {
            max_lateral_speed_mps: lateral_limit_mps,
            ..base
        }
    }

    /// Axial force along a compressed leg strut (N). A leg can only push:
    /// tension returns zero. `compression_rate_mps > 0` means the strut is
    /// being compressed (damper adds resistance).
    pub fn axial_force_n(&self, compression_m: f64, compression_rate_mps: f64) -> f64 {
        if !compression_m.is_finite()
            || !compression_rate_mps.is_finite()
            || !self.spring.stiffness_n_per_m.is_finite()
            || !self.spring.damping_n_s_per_m.is_finite()
            || self.spring.stiffness_n_per_m < 0.0
            || self.spring.damping_n_s_per_m < 0.0
        {
            return 0.0;
        }
        let x = compression_m.clamp(0.0, f64::MAX);
        let force = self.spring.stiffness_n_per_m * x
            + self.spring.damping_n_s_per_m * compression_rate_mps;
        if force.is_finite() {
            force.max(0.0)
        } else {
            0.0
        }
    }

    /// Spring work stored at full stroke, J.
    fn spring_energy_capacity_j(&self) -> f64 {
        0.5 * self.spring.stiffness_n_per_m * self.spec.stroke_m.powi(2)
    }

    /// True when the struts' spring work alone can absorb both the kinetic
    /// energy of `mass_kg` at `speed_mps` and the gravitational potential
    /// `mass·g·stroke` released while compressing from full extension to the
    /// full stroke. Damping is deliberately excluded: it is margin, not
    /// capacity.
    pub fn absorbs_touchdown_energy(&self, mass_kg: f64, speed_mps: f64) -> bool {
        if !mass_kg.is_finite()
            || mass_kg <= 0.0
            || !speed_mps.is_finite()
            || !self.spec.stroke_m.is_finite()
            || self.spec.stroke_m <= 0.0
        {
            return false;
        }
        let kinetic_j = 0.5 * mass_kg * speed_mps * speed_mps;
        let gravitational_work_j = mass_kg * STANDARD_GRAVITY_MPS2 * self.spec.stroke_m;
        let capacity_j = self.spring_energy_capacity_j();
        if !capacity_j.is_finite() || capacity_j <= 0.0 {
            return false;
        }
        kinetic_j + gravitational_work_j <= capacity_j * (1.0 + 1.0e-12)
    }

    /// True when the actual touchdown mass is within the configured gear
    /// rating. An omitted rating adds no explicit mass cap.
    pub fn supports_landing_mass(&self, mass_kg: f64) -> bool {
        if !mass_kg.is_finite() || mass_kg <= 0.0 {
            return false;
        }
        match self.spec.max_landing_mass_kg {
            Some(maximum_mass_kg) => {
                maximum_mass_kg.is_finite() && maximum_mass_kg > 0.0 && mass_kg <= maximum_mass_kg
            }
            None => true,
        }
    }

    /// True when the configured mass rating and spring-work capacity can both
    /// support this vertical touchdown condition.
    pub fn supports_touchdown(&self, mass_kg: f64, vertical_speed_mps: f64) -> bool {
        self.supports_landing_mass(mass_kg)
            && self.absorbs_touchdown_energy(mass_kg, vertical_speed_mps)
    }

    /// Resolve one fixed step of soft gear contact against flat ground whose
    /// surface normal is `surface_normal` (pointing away from the ground).
    ///
    /// Penalty-method formulation: `hull_penetration_m` is the MEASURED depth
    /// of the hull reference below the point-contact surface this tick
    /// (0 = struts fully extended, feet just touching). The strut responds
    /// with its spring-damper axial force along the normal, applied as a
    /// direct velocity impulse (`Δv = F·dt/m`) so GroundContact stays the
    /// single authority without coupling into the next tick's force
    /// accumulator. Penetration past the stroke flags rigid fallback instead
    /// of clamping here (no duplicated constraint code). Because compression
    /// is measured from actual geometry every tick, the contact is absolutely
    /// anchored — no state integration drift.
    pub fn resolve_contact_step(
        &self,
        velocity_mps: DVec3,
        surface_normal: DVec3,
        hull_penetration_m: f64,
        mass_kg: f64,
        dt_s: f64,
    ) -> GearContactOutcome {
        let n = surface_normal.normalize_or_zero();
        let valid_normal = n.is_finite() && n.length_squared() > 0.5;
        if !velocity_mps.is_finite()
            || !surface_normal.is_finite()
            || !valid_normal
            || !hull_penetration_m.is_finite()
            || !mass_kg.is_finite()
            || mass_kg <= 0.0
            || !dt_s.is_finite()
            || dt_s <= 0.0
        {
            return GearContactOutcome {
                velocity_mps: if velocity_mps.is_finite() {
                    velocity_mps
                } else {
                    DVec3::ZERO
                },
                compression_m: 0.0,
                bottomed_out: false,
                normal_force_n: 0.0,
            };
        }
        let normal_speed = velocity_mps.dot(n); // negative = into the ground
                                                // Signed strut rate: positive while compressing, negative while
                                                // extending. The axial-force model clamps at zero, so the damper
                                                // dissipates on both phases without ever pulling.
        let compression_rate = -normal_speed;

        let bottomed_out = hull_penetration_m > self.spec.stroke_m;
        let compression = hull_penetration_m.clamp(0.0, self.spec.stroke_m);

        let normal_force_n = if bottomed_out {
            0.0 // rigid fallback owns this step
        } else {
            self.axial_force_n(compression, compression_rate)
        };

        let mut velocity = velocity_mps;
        if normal_force_n > 0.0 && mass_kg > 0.0 {
            velocity += n * (normal_force_n * dt_s / mass_kg);
        }

        GearContactOutcome {
            velocity_mps: velocity,
            compression_m: compression,
            bottomed_out,
            normal_force_n,
        }
    }
}

/// One-way deployment latch (legs cannot retract once down).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LegDeploymentState {
    pub deployed: bool,
}

impl LegDeploymentState {
    /// Advance the latch: deploys when descending (`vertical_speed_mps < 0`)
    /// through the radar-altitude gate. Returns true on the transition tick.
    pub fn update(
        &mut self,
        deploy_gate_altitude_m: f64,
        radar_altitude_m: f64,
        vertical_speed_mps: f64,
    ) -> bool {
        if self.deployed {
            return false;
        }
        if !deploy_gate_altitude_m.is_finite()
            || !radar_altitude_m.is_finite()
            || !vertical_speed_mps.is_finite()
        {
            return false;
        }
        if radar_altitude_m <= deploy_gate_altitude_m && vertical_speed_mps < 0.0 {
            self.deployed = true;
            return true;
        }
        false
    }
}

/// Outcome of one step of gear-contact resolution.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GearContactOutcome {
    /// Updated surface-relative velocity after the strut impulse.
    pub velocity_mps: DVec3,
    /// Strut compression for this step, meters (clamped to [0, stroke]).
    pub compression_m: f64,
    /// True when the hull sat deeper than the stroke allows this step: the
    /// caller must fall back to rigid point-contact resolution.
    pub bottomed_out: bool,
    /// Total axial strut force applied along the surface normal (N).
    pub normal_force_n: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 1.0 / 64.0;
    const STROKE: f64 = 3.0;
    const DESIGN_MASS: f64 = 30_000.0;

    fn gear() -> LandingGear {
        LandingGear::new(
            LandingGearSpec {
                count: 4,
                base_radius_m: 4.5,
                stroke_m: STROKE,
                max_landing_mass_kg: Some(DESIGN_MASS),
                deploy_altitude_m: 100.0,
            },
            DESIGN_MASS,
        )
    }

    #[test]
    fn spring_sizing_meets_static_and_dynamic_requirements() {
        let g = gear();
        // Static: full weight compresses to ≤ half stroke.
        let static_compression = DESIGN_MASS * STANDARD_GRAVITY_MPS2 / g.spring.stiffness_n_per_m;
        assert!(
            static_compression <= STATIC_RIDE_HEIGHT_FRACTION * STROKE + 1e-9,
            "static sag {static_compression} exceeds half stroke"
        );
        // Dynamic: with half-stroke static sizing, the governing stiffness
        // includes both design kinetic energy and the weight released over
        // the full stroke.
        let expected_k = DESIGN_MASS
            * (DESIGN_TOUCHDOWN_SPEED_MPS * DESIGN_TOUCHDOWN_SPEED_MPS / (STROKE * STROKE)
                + 2.0 * STANDARD_GRAVITY_MPS2 / STROKE);
        assert!(
            (g.spring.stiffness_n_per_m - expected_k).abs() < 1e-9,
            "spring stiffness {} != expected {}",
            g.spring.stiffness_n_per_m,
            expected_k
        );
        assert!(g.absorbs_touchdown_energy(DESIGN_MASS, DESIGN_TOUCHDOWN_SPEED_MPS));
    }

    #[test]
    fn axial_force_is_spring_plus_damper_and_never_pulls() {
        let g = gear();
        let expected = g.spring.stiffness_n_per_m * 1.0 + g.spring.damping_n_s_per_m * 2.0;
        assert!((g.axial_force_n(1.0, 2.0) - expected).abs() < 1e-9);
        // Extension (negative rate) reduces the force but never below zero.
        assert_eq!(g.axial_force_n(0.01, -1.0e9), 0.0);
        // Zero compression and zero rate: no force.
        assert_eq!(g.axial_force_n(0.0, 0.0), 0.0);
    }

    /// Shared 1-D vertical harness: weight each tick, integrate position,
    /// measure hull penetration below the surface, respond with the strut.
    struct Drop {
        altitude_m: f64, // + above the surface
        velocity: f64,   // + upward
        compression_m: f64,
        bottomed: bool,
    }

    impl Drop {
        fn new(start_altitude_m: f64, speed_mps: f64) -> Self {
            Self {
                altitude_m: start_altitude_m,
                velocity: -speed_mps,
                compression_m: 0.0,
                bottomed: false,
            }
        }

        fn step(&mut self, g: &LandingGear, mass_kg: f64) {
            // Weight, then position integration for this tick.
            self.velocity -= STANDARD_GRAVITY_MPS2 * DT;
            self.altitude_m += self.velocity * DT;
            let penetration = (-self.altitude_m).max(0.0);
            let out = g.resolve_contact_step(
                DVec3::new(0.0, self.velocity, 0.0),
                DVec3::Y,
                penetration,
                mass_kg,
                DT,
            );
            self.velocity = out.velocity_mps.y;
            self.compression_m = out.compression_m;
            self.bottomed = out.bottomed_out;
        }
    }

    #[test]
    fn gear_contact_stops_design_touchdown_within_stroke() {
        let g = gear();
        let mut d = Drop::new(2.0, DESIGN_TOUCHDOWN_SPEED_MPS);
        for _ in 0..512 {
            d.step(&g, DESIGN_MASS);
            assert!(!d.bottomed, "design touchdown must not bottom out");
            assert!(
                d.compression_m <= STROKE + 1e-12,
                "compression escaped stroke"
            );
        }
        // Settled near the static ride height with the motion arrested.
        assert!(
            d.velocity.abs() < 0.2,
            "vertical speed not arrested: {}",
            d.velocity
        );
        let static_sag = DESIGN_MASS * STANDARD_GRAVITY_MPS2 / g.spring.stiffness_n_per_m;
        assert!(
            (d.compression_m - static_sag).abs() < 0.25,
            "settled at {}, expected ~{static_sag}",
            d.compression_m
        );
    }

    /// Damping stability at the production timestep: the explicit impulse
    /// must not overshoot into oscillation growth on the lightest plausible
    /// vehicle (worst case for c·dt/m).
    #[test]
    fn gear_contact_is_damped_not_oscillating_at_64hz() {
        let g = gear();
        // Half-design mass: stiffest normalized damping case.
        let mass = DESIGN_MASS * 0.5;
        let mut d = Drop::new(2.0, DESIGN_TOUCHDOWN_SPEED_MPS);
        let mut max_rebound_up = 0.0_f64;
        for _ in 0..1024 {
            d.step(&g, mass);
            max_rebound_up = max_rebound_up.max(d.velocity);
        }
        // Rebound never exceeds the impact speed (no energy gain).
        assert!(
            max_rebound_up < DESIGN_TOUCHDOWN_SPEED_MPS,
            "strut gained energy: rebound {max_rebound_up}"
        );
        assert!(d.velocity.abs() < 0.3, "not settled: {}", d.velocity);
        assert!(
            d.compression_m > 0.0 && d.compression_m <= STROKE,
            "settled compression {} outside physical range",
            d.compression_m
        );
    }

    #[test]
    fn bottom_out_flags_rigid_fallback_instead_of_tunneling() {
        let g = gear();
        // Hull slammed far past the stroke in one tick.
        let out = g.resolve_contact_step(
            DVec3::new(0.0, -500.0, 0.0),
            DVec3::Y,
            STROKE * 1.5,
            DESIGN_MASS,
            DT,
        );
        assert!(out.bottomed_out, "must flag bottom-out beyond the stroke");
        assert_eq!(out.compression_m, STROKE);
        assert_eq!(out.normal_force_n, 0.0);
        assert_eq!(out.velocity_mps, DVec3::new(0.0, -500.0, 0.0));
    }

    #[test]
    fn extended_strut_above_ground_produces_no_force() {
        let g = gear();
        // Fully extended and clear of the ground.
        let out = g.resolve_contact_step(DVec3::new(0.0, 2.0, 0.0), DVec3::Y, 0.0, DESIGN_MASS, DT);
        assert_eq!(out.compression_m, 0.0);
        assert_eq!(out.normal_force_n, 0.0);
        assert_eq!(out.velocity_mps, DVec3::new(0.0, 2.0, 0.0));
        assert!(!out.bottomed_out);
    }

    #[test]
    fn tip_over_boundary_is_exclusive() {
        let spec = gear().spec;
        let com_h = 35.0_f64;
        let critical = spec.critical_lean_angle_rad(com_h).to_degrees();
        assert!(critical > 0.0 && critical < 90.0);
        assert!(
            critical < spec.base_radius_m.atan2(com_h).to_degrees(),
            "the four-leg support inradius must be stricter than the foot circle"
        );
        assert!(!spec.tips_over(critical, com_h));
        assert!(!spec.tips_over(critical - 0.1, com_h));
        assert!(spec.tips_over(critical + 0.1, com_h));
        // Vertical vehicle never tips.
        assert!(!spec.tips_over(0.0, com_h));
        // Degenerate geometry cannot stand at any tilt.
        let no_radius = LandingGearSpec {
            base_radius_m: 0.0,
            ..spec
        };
        assert!(no_radius.tips_over(1.0, com_h));
        let too_few_legs = LandingGearSpec { count: 2, ..spec };
        assert!(too_few_legs.tips_over(1.0, com_h));
        assert!(spec.tips_over(1.0, 0.0));
        // Unknown tilt or CoM height fails closed as tipped over.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(spec.tips_over(bad, com_h));
            assert!(spec.tips_over(0.0, bad));
            assert!(spec.tips_over(1.0, bad));
        }
    }

    #[test]
    fn support_polygon_critical_angle_uses_the_inradius() {
        let base_radius = 4.5_f64;
        let com_h = 35.0_f64;
        for (leg_count, expected_scale) in [
            (3u32, 0.5_f64),                      // cos(60°)
            (4, std::f64::consts::FRAC_1_SQRT_2), // cos(45°)
            (6, 3.0_f64.sqrt() * 0.5),            // cos(30°)
        ] {
            let expected = (base_radius * expected_scale).atan2(com_h);
            let actual = topple_critical_angle_for_legs(base_radius, leg_count, com_h);
            assert!(
                (actual - expected).abs() < 1e-12,
                "{leg_count} legs: {actual} vs {expected}"
            );
            assert!(
                actual < topple_critical_angle_rad(base_radius, com_h),
                "the polygon inradius is always inside the foot circle"
            );
        }
        assert_eq!(topple_critical_angle_for_legs(base_radius, 2, com_h), 0.0);
        assert_eq!(topple_critical_angle_for_legs(f64::NAN, 4, com_h), 0.0);
    }

    #[test]
    fn energy_check_respects_capacity_margin() {
        let g = gear();
        assert!(g.absorbs_touchdown_energy(DESIGN_MASS, DESIGN_TOUCHDOWN_SPEED_MPS));
        // Available spring work after paying the gravitational potential over
        // the stroke bounds the kinetic energy, not the raw spring capacity.
        let available_j = 0.5 * g.spring.stiffness_n_per_m * STROKE * STROKE
            - DESIGN_MASS * STANDARD_GRAVITY_MPS2 * STROKE;
        let capacity_speed = (2.0 * available_j / DESIGN_MASS).sqrt();
        assert!(
            (capacity_speed - DESIGN_TOUCHDOWN_SPEED_MPS).abs() < 1e-9,
            "capacity speed {capacity_speed} != design {}",
            DESIGN_TOUCHDOWN_SPEED_MPS
        );
        assert!(g.absorbs_touchdown_energy(DESIGN_MASS, capacity_speed * 0.999));
        assert!(
            !g.absorbs_touchdown_energy(DESIGN_MASS, capacity_speed * 1.001),
            "energy beyond the gravity-adjusted spring capacity must not fit the stroke"
        );
        // Without gravity work, the old check would falsely accept this
        // higher speed because it used the raw ½kx² capacity.
        let raw_capacity_speed =
            (g.spring.stiffness_n_per_m * STROKE * STROKE / DESIGN_MASS).sqrt();
        assert!(raw_capacity_speed > DESIGN_TOUCHDOWN_SPEED_MPS * 1.1);
        assert!(!g.absorbs_touchdown_energy(DESIGN_MASS, raw_capacity_speed));
    }

    #[test]
    fn configured_landing_mass_rating_is_enforced() {
        let g = gear();

        assert!(g.supports_landing_mass(DESIGN_MASS));
        assert!(!g.supports_landing_mass(DESIGN_MASS + 1.0));
        assert!(!g.supports_landing_mass(0.0));
        assert!(!g.supports_landing_mass(f64::NAN));
        assert!(g.supports_touchdown(DESIGN_MASS, DESIGN_TOUCHDOWN_SPEED_MPS));
        assert!(!g.supports_touchdown(DESIGN_MASS, DESIGN_TOUCHDOWN_SPEED_MPS * 2.0));
    }

    /// Gear-aware criteria widen only the lateral limit, proportionally to
    /// the stance aspect ratio; every other limit passes through unchanged.
    #[test]
    fn touchdown_criteria_widen_lateral_limit_by_stance_aspect() {
        let g = gear();
        let base = TouchdownCriteria::default();
        let hull_height = 70.0;
        let adjusted = g.touchdown_criteria(base, hull_height);

        let com_height = g.com_height_on_gear_m(hull_height);
        let aspect = g.spec.base_radius_m / com_height;
        assert!(
            (adjusted.max_lateral_speed_mps - base.max_lateral_speed_mps * (1.0 + aspect)).abs()
                < 1e-12
        );
        assert_eq!(adjusted.max_vertical_speed_mps, base.max_vertical_speed_mps);
        assert_eq!(adjusted.max_slope_deg, base.max_slope_deg);
        assert_eq!(adjusted.max_tilt_deg, base.max_tilt_deg);
    }

    #[test]
    fn deployment_latch_opens_once_through_the_gate() {
        let mut state = LegDeploymentState::default();
        // Ascending through the gate does not deploy.
        assert!(!state.update(100.0, 50.0, 30.0));
        assert!(!state.deployed);
        // Descending through the gate deploys exactly once.
        assert!(state.update(100.0, 50.0, -20.0));
        assert!(state.deployed);
        // Latched: further updates are no-ops.
        assert!(!state.update(100.0, 50.0, -20.0));
        assert!(!state.update(100.0, 10_000.0, -200.0));
    }

    #[test]
    fn critical_angle_matches_tips_over_boundary() {
        let spec = gear().spec;
        let com_h = 38.0_f64;
        let critical = spec.critical_lean_angle_rad(com_h).to_degrees();
        assert!(!spec.tips_over(critical - 1e-9, com_h));
        assert!(spec.tips_over(critical + 1e-6, com_h));
        // Degenerate geometry: zero critical angle, any tilt topples.
        assert_eq!(
            topple_critical_angle_rad(0.0, com_h),
            0.0,
            "no base → cannot stand"
        );
        assert_eq!(
            topple_critical_angle_rad(spec.base_radius_m, 0.0),
            0.0,
            "no CoM height → cannot stand"
        );
    }

    #[test]
    fn topple_fall_accelerates_under_gravity_and_completes() {
        let mut fall = ToppleFall::from_tilt(5.0_f64.to_radians());
        let dt = DT;
        let (g, h) = (STANDARD_GRAVITY_MPS2, 35.0_f64);
        let mut previous_rate = fall.angular_velocity_radps;
        let mut ticks = 0;
        loop {
            if fall.advance(g, h, dt) {
                break;
            }
            assert!(
                fall.angular_velocity_radps >= previous_rate,
                "gravity must keep accelerating the lean"
            );
            assert!(fall.tilt_rad > 0.0 && fall.tilt_rad <= std::f64::consts::FRAC_PI_2);
            previous_rate = fall.angular_velocity_radps;
            ticks += 1;
            assert!(ticks < 100_000, "fall never completed");
        }
        assert_eq!(fall.tilt_rad, std::f64::consts::FRAC_PI_2);
        assert!(
            ticks > 10,
            "a 5°-lean tall vehicle must take a physical amount of time to fall"
        );
        // Terminal: advancing again stays complete.
        assert!(fall.advance(g, h, dt));
    }

    #[test]
    fn topple_degenerate_geometry_completes_immediately() {
        let mut fall = ToppleFall::from_tilt(1.0_f64.to_radians());
        assert!(fall.advance(STANDARD_GRAVITY_MPS2, 0.0, DT));
        assert_eq!(fall.tilt_rad, std::f64::consts::FRAC_PI_2);
    }
    #[test]
    fn non_finite_landing_gear_inputs_fail_closed() {
        let mut g = gear();
        let valid_spring = g.spring;
        // Invalid design mass or stroke produces a zero-capacity gear rather
        // than NaN or a fabricated tiny design mass.
        for bad_spec in [
            LandingGearSpec {
                stroke_m: f64::NAN,
                ..g.spec
            },
            LandingGearSpec {
                stroke_m: 0.0,
                ..g.spec
            },
            LandingGearSpec {
                max_landing_mass_kg: Some(f64::INFINITY),
                ..g.spec
            },
        ] {
            let invalid = LandingGear::new(bad_spec, DESIGN_MASS);
            assert_eq!(invalid.spring.stiffness_n_per_m, 0.0);
            assert_eq!(invalid.spring.damping_n_s_per_m, 0.0);
            assert!(!invalid.absorbs_touchdown_energy(DESIGN_MASS, 1.0));
        }
        assert_eq!(g.spring, valid_spring);

        // Non-finite hull height or invalid gear geometry cannot fabricate a
        // lateral-limit widening.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(g.com_height_on_gear_m(bad), 0.0);
        }
        let base = TouchdownCriteria::default();
        assert_eq!(g.touchdown_criteria(base, f64::NAN), base);
        let bad_radius = LandingGear {
            spec: LandingGearSpec {
                base_radius_m: f64::NAN,
                ..g.spec
            },
            ..g
        };
        assert_eq!(bad_radius.touchdown_criteria(base, 70.0), base);

        // Non-finite axial-force inputs are zero force.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(g.axial_force_n(bad, 1.0), 0.0);
            assert_eq!(g.axial_force_n(1.0, bad), 0.0);
        }
        g.spring.stiffness_n_per_m = f64::INFINITY;
        assert_eq!(g.axial_force_n(1.0, 1.0), 0.0);
        g.spring = valid_spring;

        // Invalid contact inputs return a finite zero-force outcome and do not
        // inject NaN into velocity or compression.
        let finite_velocity = DVec3::new(0.0, -2.0, 0.0);
        for outcome in [
            g.resolve_contact_step(finite_velocity, DVec3::Y, f64::NAN, DESIGN_MASS, DT),
            g.resolve_contact_step(finite_velocity, DVec3::Y, 1.0, DESIGN_MASS, f64::NAN),
            g.resolve_contact_step(finite_velocity, DVec3::Y, 1.0, DESIGN_MASS, 0.0),
            g.resolve_contact_step(finite_velocity, DVec3::Y, 1.0, f64::NAN, DT),
            g.resolve_contact_step(finite_velocity, DVec3::Y, 1.0, DESIGN_MASS, -DT),
            g.resolve_contact_step(DVec3::NAN, DVec3::Y, 1.0, DESIGN_MASS, DT),
            g.resolve_contact_step(finite_velocity, DVec3::NAN, 1.0, DESIGN_MASS, DT),
            g.resolve_contact_step(finite_velocity, DVec3::ZERO, 1.0, DESIGN_MASS, DT),
        ] {
            assert!(outcome.velocity_mps.is_finite());
            assert_eq!(outcome.compression_m, 0.0);
            assert_eq!(outcome.normal_force_n, 0.0);
            assert!(!outcome.bottomed_out);
        }
        assert_eq!(
            g.resolve_contact_step(finite_velocity, DVec3::Y, f64::NAN, DESIGN_MASS, DT)
                .velocity_mps,
            finite_velocity
        );

        // Non-finite deployment state cannot trip the one-way latch.
        let mut deployment = LegDeploymentState::default();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!deployment.update(bad, 50.0, -20.0));
            assert!(!deployment.update(100.0, bad, -20.0));
            assert!(!deployment.update(100.0, 50.0, bad));
            assert!(!deployment.deployed);
        }

        // A fall with invalid geometry/inputs stays finite and unchanged.
        let mut fall = ToppleFall::from_tilt(f64::NAN);
        assert_eq!(fall.tilt_rad, 0.0);
        assert_eq!(fall.angular_velocity_radps, 0.0);
        let before = fall;
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!fall.advance(bad, 35.0, DT));
            assert!(!fall.advance(STANDARD_GRAVITY_MPS2, bad, DT));
            assert!(!fall.advance(STANDARD_GRAVITY_MPS2, 35.0, bad));
            assert_eq!(fall, before);
        }
        assert!(!fall.advance(STANDARD_GRAVITY_MPS2, 35.0, -DT));
        assert!(!fall.advance(STANDARD_GRAVITY_MPS2, 35.0, 0.0));
        assert!(!fall.advance(-STANDARD_GRAVITY_MPS2, 35.0, DT));
        assert_eq!(fall, before);

        // Infinite mass ratings fail closed rather than accepting every load.
        let infinite_rating = LandingGear {
            spec: LandingGearSpec {
                max_landing_mass_kg: Some(f64::INFINITY),
                ..g.spec
            },
            ..g
        };
        assert!(!infinite_rating.supports_landing_mass(DESIGN_MASS));
    }
}
