//! Atmosphere and air-relative fixed-tick flight-condition adapters.

use super::components::{RocketFlightConditions, RocketPhysicsState, RocketPlanetBinding};
use crate::domain::services::atmosphere::FlightConditions;
use crate::domain::services::reference_frames::{
    body_fixed_to_terrain_lat_lon, planet_inertial_to_body_fixed,
    surface_velocity_in_planet_inertial,
};
use crate::infrastructure::bevy_adapters::entity_components::{
    PlanetAtmosphere, PlanetComponent, PlanetTerrain,
};
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use bevy::prelude::{Query, Res};

/// Refresh each vehicle's sole atmosphere sample and air-relative motion at
/// the first fixed stage. All subsequent flight consumers read this component.
pub fn refresh_flight_conditions(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    planet_query: Query<(&PlanetComponent, &PlanetAtmosphere, &PlanetTerrain)>,
    mut rocket_query: Query<(
        &RocketPlanetBinding,
        &RocketPhysicsState,
        &mut RocketFlightConditions,
    )>,
) {
    for (binding, rocket, mut conditions) in rocket_query.iter_mut() {
        let Some((planet, atmosphere, terrain)) = planet_query
            .iter()
            .find(|(planet, _, _)| planet.matches_body(&binding.planet_name))
        else {
            continue;
        };
        let radius_m = planet.domain_planet.radius_km as f64 * 1_000.0;
        let Some(orientation) =
            ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };
        let position_body_fixed =
            planet_inertial_to_body_fixed(rocket.dynamics.position_m, orientation);
        let direction = position_body_fixed.normalize_or_zero();
        let altitude_m = if direction.length_squared() > 1e-12 {
            let (latitude_deg, longitude_deg) = body_fixed_to_terrain_lat_lon(direction);
            // The ISA is defined above mean sea level. Earth's terrain source
            // reports the local EGM2008 geoid undulation, so height above the
            // mean-radius sphere is not the same datum.
            let sea_level_height_m = terrain
                .source
                .sea_level_height_m(latitude_deg, longitude_deg);
            (rocket.dynamics.position_m.length() - (radius_m + sea_level_height_m)).max(0.0)
        } else {
            (rocket.dynamics.position_m.length() - radius_m).max(0.0)
        };
        let atmosphere_relative_velocity_mps = rocket.dynamics.velocity_mps
            - surface_velocity_in_planet_inertial(rocket.dynamics.position_m, orientation);
        conditions.replace_sample(FlightConditions::from_atmosphere(
            altitude_m,
            atmosphere.source.properties(altitude_m),
            atmosphere_relative_velocity_mps,
        ));
    }
}
