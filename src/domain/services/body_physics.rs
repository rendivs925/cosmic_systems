//! Bulk physical properties derived from a body's mass, radius and orbit.
//!
//! These are presentation-facing educational quantities: they are computed from
//! the same authoritative constants the simulation integrates (mass, radius,
//! orbital radius, orbital period), so the numbers shown in the info panel
//! cannot drift away from what the simulation actually uses.
//!
//! All functions are pure and unit-tested without Bevy.
//!
//! Sources: CODATA 2018 gravitational constant; IAU 2015 nominal values for the
//! body constants themselves live in `planet_configs.rs`.

/// CODATA 2018 gravitational constant, m^3 kg^-1 s^-2. Re-exported from the
/// single gravity authority rather than duplicated here.
pub use crate::domain::services::gravity::GRAVITATIONAL_CONSTANT;

/// Mean surface gravity, m/s^2, from `g = GM/r^2` using the catalog mass.
///
/// This is a display approximation: flight gravity uses the DE440 gravitational
/// parameter, which differs from `G × catalog_mass` by about 3.4e-5 relative
/// for Earth. Returns `None` for a non-positive radius.
pub fn surface_gravity_mps2(mass_kg: f64, radius_km: f32) -> Option<f64> {
    let radius_m = f64::from(radius_km) * 1_000.0;
    if radius_m <= 0.0 || mass_kg <= 0.0 {
        return None;
    }
    Some(GRAVITATIONAL_CONSTANT * mass_kg / (radius_m * radius_m))
}

/// Escape velocity from the surface, m/s, from `v = sqrt(2GM/r)`.
pub fn escape_velocity_mps(mass_kg: f64, radius_km: f32) -> Option<f64> {
    surface_gravity_mps2(mass_kg, radius_km)
        .map(|g| (2.0 * g * f64::from(radius_km) * 1_000.0).sqrt())
}

/// Mean density, kg/m^3, from `rho = M / (4/3 pi r^3)`.
pub fn mean_density_kgm3(mass_kg: f64, radius_km: f32) -> Option<f64> {
    let radius_m = f64::from(radius_km) * 1_000.0;
    if radius_m <= 0.0 || mass_kg <= 0.0 {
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
    if orbital_distance_au <= 0.0 || orbital_period_days <= 0.0 {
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
    fn degenerate_inputs_are_rejected() {
        assert!(surface_gravity_mps2(0.0, 100.0).is_none());
        assert!(surface_gravity_mps2(1.0, 0.0).is_none());
        assert!(mean_density_kgm3(1.0, -5.0).is_none());
        assert!(mean_orbital_speed_mps(1.0, 0.0).is_none());
    }
}
