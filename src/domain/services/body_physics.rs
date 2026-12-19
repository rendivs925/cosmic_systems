//! Bulk physical properties derived from a body's GM, mass, radius and orbit.
//!
//! These are presentation-facing educational quantities. Gravity and escape
//! speed use the validated DE440 gravitational parameter when the caller has
//! one, so the panel matches the quantity flight integrates; the catalog-mass
//! variants remain as a fallback and for density.
//!
//! All functions are pure and unit-tested without Bevy.
//!
//! Sources: CODATA 2018 gravitational constant; IAU 2015 nominal values for the
//! body constants themselves live in `planet_configs.rs`.

/// CODATA 2018 gravitational constant, m^3 kg^-1 s^-2. Re-exported from the
/// single gravity authority rather than duplicated here.
pub use crate::domain::services::gravity::GRAVITATIONAL_CONSTANT;

use crate::domain::services::gravity::gravitational_parameter;

/// Mean surface gravity, m/s^2, from a validated standard gravitational
/// parameter and the catalog radius: `g = GM/r^2`.
///
/// This is the same quantity flight dynamics integrates; pass the body's
/// DE440 value when the ephemeris snapshot carries one. Returns `None` for a
/// non-positive or non-finite radius or parameter.
pub fn surface_gravity_from_mu_mps2(mu_m3_s2: f64, radius_km: f32) -> Option<f64> {
    let radius_m = f64::from(radius_km) * 1_000.0;
    if !radius_m.is_finite() || radius_m <= 0.0 || !mu_m3_s2.is_finite() || mu_m3_s2 <= 0.0 {
        return None;
    }
    Some(mu_m3_s2 / (radius_m * radius_m))
}

/// Escape velocity from the surface, m/s, from `v = sqrt(2 GM/r)`.
pub fn escape_velocity_from_mu_mps(mu_m3_s2: f64, radius_km: f32) -> Option<f64> {
    surface_gravity_from_mu_mps2(mu_m3_s2, radius_km)
        .map(|g| (2.0 * g * f64::from(radius_km) * 1_000.0).sqrt())
}

/// Mean surface gravity, m/s^2, from `g = GM/r^2` using the catalog mass.
///
/// This is a display fallback for callers without a validated DE440 parameter.
/// It differs from flight gravity by about 3.4e-5 relative for Earth because
/// `G × catalog_mass` is not the DE440 GM.
pub fn surface_gravity_mps2(mass_kg: f64, radius_km: f32) -> Option<f64> {
    if !mass_kg.is_finite() || mass_kg <= 0.0 {
        return None;
    }
    surface_gravity_from_mu_mps2(gravitational_parameter(mass_kg), radius_km)
}

/// Escape velocity from the surface, m/s, from `v = sqrt(2GM/r)`.
pub fn escape_velocity_mps(mass_kg: f64, radius_km: f32) -> Option<f64> {
    if !mass_kg.is_finite() || mass_kg <= 0.0 {
        return None;
    }
    escape_velocity_from_mu_mps(gravitational_parameter(mass_kg), radius_km)
}

/// Mean density, kg/m^3, from `rho = M / (4/3 pi r^3)`.
pub fn mean_density_kgm3(mass_kg: f64, radius_km: f32) -> Option<f64> {
    let radius_m = f64::from(radius_km) * 1_000.0;
    if !radius_m.is_finite() || radius_m <= 0.0 || !mass_kg.is_finite() || mass_kg <= 0.0 {
        return None;
    }
    let volume = 4.0 / 3.0 * std::f64::consts::PI * radius_m.powi(3);
    Some(mass_kg / volume)
}

/// Mean orbital speed, m/s, from `v = 2 pi a / T`.
///
/// `orbital_distance_au` is the mean radius of the orbit (around the Sun for a
/// planet, around the parent for a moon) and `orbital_period_days` the sidereal
/// period. A circular approximation: real orbits are ellipses, so this is the
/// mean speed, not the speed at any one point.
pub fn mean_orbital_speed_mps(orbital_distance_au: f32, orbital_period_days: f32) -> Option<f64> {
    if !orbital_distance_au.is_finite()
        || orbital_distance_au <= 0.0
        || !orbital_period_days.is_finite()
        || orbital_period_days <= 0.0
    {
        return None;
    }
    let semi_major_m = f64::from(orbital_distance_au) * crate::domain::units::AU_IN_METERS;
    let period_s = f64::from(orbital_period_days) * 86_400.0;
    Some(2.0 * std::f64::consts::PI * semi_major_m / period_s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARTH_MASS_KG: f64 = 5.972_37e24;
    const EARTH_RADIUS_KM: f32 = 6_371.0;

    #[test]
    fn earth_surface_gravity_is_close_to_measured() {
        let g = surface_gravity_mps2(EARTH_MASS_KG, EARTH_RADIUS_KM).unwrap();
        assert!((g - 9.82).abs() < 0.05, "g = {g}");
    }

    #[test]
    fn earth_escape_velocity_is_11_2_km_s() {
        let v = escape_velocity_mps(EARTH_MASS_KG, EARTH_RADIUS_KM).unwrap();
        assert!((v - 11_186.0).abs() < 150.0, "v = {v}");
    }

    #[test]
    fn earth_mean_density_is_5514_kg_m3() {
        let rho = mean_density_kgm3(EARTH_MASS_KG, EARTH_RADIUS_KM).unwrap();
        assert!((rho - 5_514.0).abs() < 40.0, "rho = {rho}");
    }

    #[test]
    fn earth_orbital_speed_is_29_8_km_s() {
        let v = mean_orbital_speed_mps(1.0, 365.256).unwrap();
        assert!((v - 29_800.0).abs() < 300.0, "v = {v}");
    }

    #[test]
    fn de440_earth_gm_surface_values_use_the_flight_parameter() {
        // BODY399_GM (3.9860043550702266E+05 km^3/s^2) converted to SI and
        // rounded to the nearest f64 literal.
        let earth_de440_mu_m3_s2 = 3.986_004_355_070_227e14;
        let g = surface_gravity_from_mu_mps2(earth_de440_mu_m3_s2, EARTH_RADIUS_KM).unwrap();
        assert!((g - 9.820_250_3).abs() < 1.0e-6, "g = {g}");
        let v = escape_velocity_from_mu_mps(earth_de440_mu_m3_s2, EARTH_RADIUS_KM).unwrap();
        assert!((v - 11_186.135_6).abs() < 1.0e-3, "v = {v}");
        assert!(surface_gravity_from_mu_mps2(f64::NAN, EARTH_RADIUS_KM).is_none());
        assert!(escape_velocity_from_mu_mps(0.0, EARTH_RADIUS_KM).is_none());
    }

    #[test]
    fn degenerate_inputs_are_rejected() {
        assert!(surface_gravity_mps2(0.0, 100.0).is_none());
        assert!(surface_gravity_mps2(1.0, 0.0).is_none());
        assert!(mean_density_kgm3(1.0, -5.0).is_none());
        assert!(mean_orbital_speed_mps(1.0, 0.0).is_none());
    }

    #[test]
    fn non_finite_property_inputs_are_rejected() {
        let mu = 3.986_004_355_070_227e14;
        for radius_km in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(surface_gravity_from_mu_mps2(mu, radius_km).is_none());
            assert!(escape_velocity_from_mu_mps(mu, radius_km).is_none());
            assert!(surface_gravity_mps2(EARTH_MASS_KG, radius_km).is_none());
            assert!(escape_velocity_mps(EARTH_MASS_KG, radius_km).is_none());
            assert!(mean_density_kgm3(EARTH_MASS_KG, radius_km).is_none());
        }
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(surface_gravity_from_mu_mps2(bad, EARTH_RADIUS_KM).is_none());
            assert!(escape_velocity_from_mu_mps(bad, EARTH_RADIUS_KM).is_none());
            assert!(surface_gravity_mps2(bad, EARTH_RADIUS_KM).is_none());
            assert!(escape_velocity_mps(bad, EARTH_RADIUS_KM).is_none());
            assert!(mean_density_kgm3(bad, EARTH_RADIUS_KM).is_none());
        }
        for (distance, period) in [
            (f32::NAN, 365.256),
            (f32::INFINITY, 365.256),
            (1.0, f32::NAN),
            (1.0, f32::INFINITY),
        ] {
            assert!(mean_orbital_speed_mps(distance, period).is_none());
        }
        // Finite physical inputs still produce finite values.
        let g = surface_gravity_from_mu_mps2(mu, EARTH_RADIUS_KM).unwrap();
        assert!(g.is_finite() && g > 0.0);
        assert!(mean_orbital_speed_mps(1.0, 365.256).unwrap().is_finite());
    }
}
