//! Post-impact water semantics for a lost stage.
//!
//! Contact at the sea-level geoid is a surface arrest and a crash verdict; it
//! carries no solver state after the terminal event. This module supplies the
//! deterministic water-entry quantities recorded with that event so splashdown
//! is not reduced to an instant of zero speed: displaced volume, hydrostatic
//! buoyancy, bluff-body drag at entry speed, whether the sealed cylinder is
//! positively buoyant, its equilibrium submerged fraction, and the terminal
//! vertical speed when it is negatively buoyant.
//!
//! The model is a quasi-static cylinder approximation for event semantics, not
//! a coupled six-DOF fluid solver. Seawater density is the nominal surface
//! value 1025 kg/m^3; the drag coefficient is 1.0, representative of a blunt
//! cylinder at high Reynolds number (Hoerner, *Fluid-Dynamic Drag*, bluff-body
//! range). Both are documented representative constants rather than claimed
//! flight-vehicle measurements.

use crate::domain::math::DVec3;

/// Nominal surface seawater density, kg/m^3.
pub const SEAWATER_DENSITY_KG_M3: f64 = 1_025.0;

/// Representative drag coefficient of a blunt cylinder at high Reynolds
/// number, used only for the post-impact water-entry event model.
pub const BLUFF_CYLINDER_DRAG_COEFFICIENT: f64 = 1.0;

/// Water-entry quantities derived at the sea-level contact instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplashdownImpact {
    /// Full cylinder volume displaced if submerged, m^3.
    pub displaced_volume_m3: f64,
    /// Projected area facing the vertical flow at the impact attitude, m^2.
    pub frontal_area_m2: f64,
    /// Hydrostatic buoyancy at full submersion, N.
    pub buoyancy_force_n: f64,
    /// Bluff-body drag at the entry speed, N.
    pub entry_drag_force_n: f64,
    /// True when the sealed cylinder is lighter than the water it displaces.
    pub positively_buoyant: bool,
    /// Equilibrium submerged fraction in `0..=1` for a positively buoyant hull.
    pub equilibrium_submerged_fraction: f64,
    /// Terminal downward speed when negatively buoyant, m/s; zero when buoyant.
    pub terminal_sink_speed_mps: f64,
}

impl SplashdownImpact {
    /// Evaluate water-entry semantics for a cylinder of `radius_m` and
    /// `height_m` with `mass_kg` striking water at `descent_speed_mps` (positive
    /// downward). `axis_dot_normal` is the absolute cosine between the cylinder
    /// axis and the local surface normal, selecting the projected area:
    /// `πr² |cosθ| + 2rh sqrt(1−cos²θ)`. Non-finite or non-positive geometry,
    /// mass, gravity, density, or speed returns a zero-impact record rather
    /// than a NaN force.
    pub fn evaluate(
        mass_kg: f64,
        radius_m: f64,
        height_m: f64,
        descent_speed_mps: f64,
        axis_dot_normal: f64,
        gravity_mps2: f64,
    ) -> Self {
        let zero = Self {
            displaced_volume_m3: 0.0,
            frontal_area_m2: 0.0,
            buoyancy_force_n: 0.0,
            entry_drag_force_n: 0.0,
            positively_buoyant: false,
            equilibrium_submerged_fraction: 0.0,
            terminal_sink_speed_mps: 0.0,
        };
        if !mass_kg.is_finite()
            || mass_kg <= 0.0
            || !radius_m.is_finite()
            || radius_m <= 0.0
            || !height_m.is_finite()
            || height_m <= 0.0
            || !descent_speed_mps.is_finite()
            || descent_speed_mps < 0.0
            || !axis_dot_normal.is_finite()
            || !gravity_mps2.is_finite()
            || gravity_mps2 <= 0.0
        {
            return zero;
        }
        let cos_axis = axis_dot_normal.abs().min(1.0);
        let sin_axis = (1.0 - cos_axis * cos_axis).max(0.0).sqrt();
        let volume = std::f64::consts::PI * radius_m * radius_m * height_m;
        let frontal_area = std::f64::consts::PI * radius_m * radius_m * cos_axis
            + 2.0 * radius_m * height_m * sin_axis;
        let buoyancy = SEAWATER_DENSITY_KG_M3 * gravity_mps2 * volume;
        let weight = mass_kg * gravity_mps2;
        let entry_drag = 0.5
            * SEAWATER_DENSITY_KG_M3
            * BLUFF_CYLINDER_DRAG_COEFFICIENT
            * frontal_area
            * descent_speed_mps
            * descent_speed_mps;
        let positively_buoyant = buoyancy > weight;
        let (fraction, terminal_sink) = if positively_buoyant {
            (
                (weight / buoyancy.max(f64::MIN_POSITIVE)).clamp(0.0, 1.0),
                0.0,
            )
        } else if frontal_area > 0.0 {
            let net_force = (weight - buoyancy).max(0.0);
            let terminal = (2.0 * net_force
                / (SEAWATER_DENSITY_KG_M3 * BLUFF_CYLINDER_DRAG_COEFFICIENT * frontal_area))
                .max(0.0)
                .sqrt();
            (1.0, terminal)
        } else {
            (1.0, 0.0)
        };
        let record = Self {
            displaced_volume_m3: volume,
            frontal_area_m2: frontal_area,
            buoyancy_force_n: buoyancy,
            entry_drag_force_n: entry_drag,
            positively_buoyant,
            equilibrium_submerged_fraction: fraction,
            terminal_sink_speed_mps: terminal_sink,
        };
        if record.displaced_volume_m3.is_finite()
            && record.frontal_area_m2.is_finite()
            && record.buoyancy_force_n.is_finite()
            && record.entry_drag_force_n.is_finite()
            && record.equilibrium_submerged_fraction.is_finite()
            && record.terminal_sink_speed_mps.is_finite()
        {
            record
        } else {
            zero
        }
    }

    /// Unit surface normal used only to keep the signature explicit for
    /// attitude-aware callers; the projection is exposed as a scalar cosine so
    /// the domain model stays vector-light.
    pub fn axis_projection(axis_inertial: DVec3, surface_normal_inertial: DVec3) -> f64 {
        if !axis_inertial.is_finite()
            || !surface_normal_inertial.is_finite()
            || surface_normal_inertial.length_squared() <= 1e-24
        {
            return 0.0;
        }
        (axis_inertial
            .normalize()
            .dot(surface_normal_inertial.normalize()))
        .abs()
        .min(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn booster_cylinder_is_buoyant_and_a_dense_body_sinks() {
        // Falcon-9-class dry booster envelope (~30 t, 1.85 m radius, 41 m).
        let booster = SplashdownImpact::evaluate(30_000.0, 1.85, 41.0, 205.0, 1.0, 9.81);
        assert!(booster.displaced_volume_m3 > 400.0);
        assert!(booster.positively_buoyant);
        assert!(
            booster.equilibrium_submerged_fraction > 0.0
                && booster.equilibrium_submerged_fraction < 1.0
        );
        assert_eq!(booster.terminal_sink_speed_mps, 0.0);
        assert!(booster.entry_drag_force_n > 0.0);
        assert!(booster.buoyancy_force_n > 30_000.0 * 9.81);

        // A compact dense body weighing more than its displaced water sinks.
        let dense = SplashdownImpact::evaluate(50_000.0, 1.0, 5.0, 20.0, 0.0, 9.81);
        assert!(!dense.positively_buoyant);
        assert_eq!(dense.equilibrium_submerged_fraction, 1.0);
        assert!(dense.terminal_sink_speed_mps > 0.0);
        let expected =
            (2.0 * 9.81 * (50_000.0 - SEAWATER_DENSITY_KG_M3 * std::f64::consts::PI * 5.0)
                / (SEAWATER_DENSITY_KG_M3 * BLUFF_CYLINDER_DRAG_COEFFICIENT * 10.0))
                .sqrt();
        assert!((dense.terminal_sink_speed_mps - expected).abs() < 1e-9);
    }

    #[test]
    fn lateral_cylinder_projects_more_area_and_invalid_inputs_fail_closed() {
        let vertical = SplashdownImpact::evaluate(30_000.0, 1.0, 10.0, 10.0, 1.0, 9.81);
        let sideways = SplashdownImpact::evaluate(30_000.0, 1.0, 10.0, 10.0, 0.0, 9.81);
        assert!((vertical.frontal_area_m2 - std::f64::consts::PI).abs() < 1e-12);
        assert!((sideways.frontal_area_m2 - 20.0).abs() < 1e-12);
        assert!(sideways.entry_drag_force_n > vertical.entry_drag_force_n);

        let zero = SplashdownImpact::evaluate(0.0, 1.0, 1.0, 1.0, 1.0, 9.81);
        assert_eq!(
            zero,
            SplashdownImpact::evaluate(f64::NAN, 1.0, 1.0, 1.0, 1.0, 9.81)
        );
        assert_eq!(
            zero,
            SplashdownImpact::evaluate(10.0, f64::INFINITY, 1.0, 1.0, 1.0, 9.81)
        );
        assert_eq!(zero.displaced_volume_m3, 0.0);
        assert_eq!(SplashdownImpact::axis_projection(DVec3::NAN, DVec3::Z), 0.0);
        assert!((SplashdownImpact::axis_projection(DVec3::Z, DVec3::Z) - 1.0).abs() < 1e-12);
    }
}
