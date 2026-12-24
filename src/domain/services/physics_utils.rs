use crate::domain::entities::planet::Planet;
use crate::domain::services::planet_factory::PlanetFactory;
use crate::domain::value_objects::solar_system_params::SolarSystemParameters;

/// Calculate the rotation angle without losing phase precision over long
/// simulation durations.
pub fn calculate_planet_rotation_f64(planet: &Planet, time_days: f64) -> f64 {
    let period_hours = f64::from(planet.rotation_period_hours);
    if !time_days.is_finite() || !period_hours.is_finite() || period_hours == 0.0 {
        return 0.0;
    }
    let angle = std::f64::consts::TAU * time_days * 24.0 / period_hours;
    if angle.is_finite() {
        angle
    } else {
        0.0
    }
}

/// Calculate a body's solar-map radius in the same AU-derived units as its orbit.
pub fn calculate_visual_radius(planet: &Planet, solar_params: &SolarSystemParameters) -> f32 {
    if !planet.radius_km.is_finite()
        || planet.radius_km < 0.0
        || !solar_params.scale_factor.is_finite()
        || solar_params.scale_factor < 0.0
        || !solar_params.planet_scale.is_finite()
        || solar_params.planet_scale < 0.0
    {
        return 0.0;
    }
    let radius =
        planet.radius_km / AU_IN_KM * solar_params.scale_factor * solar_params.planet_scale;
    if radius.is_finite() {
        radius
    } else {
        0.0
    }
}

/// Calculate the visual radius for the Sun with appropriate scaling
pub fn calculate_sun_visual_radius(solar_params: &SolarSystemParameters) -> f32 {
    // Sun radius is ~696,340 km
    // Use the same TRUE mathematical proportions as planets
    // Sun will be ~285x larger than Mercury, ~109x larger than Earth
    // This preserves the real-world dominance of the Sun in the solar system
    let sun = PlanetFactory::create_by_name("Sun").unwrap();
    calculate_visual_radius(&sun, solar_params)
}

/// Get the astronomical unit in simulation units
pub const AU_IN_KM: f32 = 149597870.7; // 1 AU in kilometers

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::planet_factory::PlanetFactory;

    #[test]
    fn visual_radius_uses_the_orbital_distance_scale() {
        let solar = SolarSystemParameters::for_visualization();
        let earth = PlanetFactory::create_by_name("Earth").unwrap();

        let expected_units = earth.radius_km / AU_IN_KM * solar.scale_factor;
        assert!((calculate_visual_radius(&earth, &solar) - expected_units).abs() < 1e-6);
    }

    #[test]
    fn non_finite_rotation_and_visual_inputs_fail_closed() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let valid_angle = calculate_planet_rotation_f64(&earth, 1.0);
        assert!(valid_angle.is_finite() && valid_angle != 0.0);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(calculate_planet_rotation_f64(&earth, bad), 0.0);
        }
        let mut bad_period = earth.clone();
        bad_period.rotation_period_hours = 0.0;
        assert_eq!(calculate_planet_rotation_f64(&bad_period, 1.0), 0.0);
        bad_period.rotation_period_hours = f32::NAN;
        assert_eq!(calculate_planet_rotation_f64(&bad_period, 1.0), 0.0);

        let mut bad_radius = earth.clone();
        bad_radius.radius_km = f32::NAN;
        let mut solar = SolarSystemParameters::for_visualization();
        assert_eq!(calculate_visual_radius(&bad_radius, &solar), 0.0);
        solar.scale_factor = f32::INFINITY;
        assert_eq!(calculate_visual_radius(&earth, &solar), 0.0);
        solar.scale_factor = 1.0;
        solar.planet_scale = f32::NAN;
        assert_eq!(calculate_visual_radius(&earth, &solar), 0.0);
    }
}
