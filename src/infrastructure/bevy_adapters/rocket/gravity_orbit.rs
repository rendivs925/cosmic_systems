//! Gravity and orbital-state adapters for the fixed rocket flight pipeline.

use super::components::{
    GravityAcceleration, OrbitalElements, RocketMissionState, RocketPhysicsState,
    RocketPlanetBinding,
};
use crate::domain::services::ephemeris::NaifBodyId;
use crate::domain::services::gravity::{
    differential_gravitational_acceleration_from_mu, earth_j2_acceleration,
    gravitational_acceleration_from_mu, ForceModelConfig, ForceModelTerm, ForceModelTier,
};
use crate::domain::services::gravity_harmonics::{
    spherical_harmonic_acceleration, SphericalHarmonicGravityModel,
};
use crate::domain::services::physics_orbital::orbital_elements_from_state_in_reflected_frame;
use crate::domain::services::reference_frames::{
    icrf_j2000_to_solar_inertial, inertial_equatorial_reference_x_axis,
    planet_inertial_rotation_axis, planet_inertial_spin_axis, solar_inertial_to_icrf_j2000,
};
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::gravity_harmonics::MeasuredGravityHarmonics;
use bevy::math::DVec3;
use bevy::prelude::{Query, Res, Resource};

/// Read-only ECS composition boundary for the pure force-model configuration.
/// The selected tier is installed at rocket-mode startup and never mutated by
/// the fixed simulation pipeline.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActiveForceModel(pub ForceModelConfig);

/// Return the first missing dataset required by the selected force model.
///
/// Rocket mode reports the selected tier in telemetry and flight artifacts, so
/// a missing optional package must stop startup rather than silently fly a
/// lower-fidelity force model under the same label.
pub fn force_model_data_error(
    tier: ForceModelTier,
    snapshot: &EphemerisSnapshot,
    harmonics: Option<&SphericalHarmonicGravityModel>,
) -> Option<String> {
    if snapshot
        .gravitational_parameter_m3_s2(NaifBodyId::EARTH)
        .is_none()
    {
        return Some("Earth gravitational parameter is unavailable".to_string());
    }
    match tier {
        ForceModelTier::TwoBody => None,
        ForceModelTier::EarthJ2 => {
            if snapshot.earth_j2_model().is_none() {
                return Some("Earth J2 model is unavailable".to_string());
            }
            if snapshot.orientation(NaifBodyId::EARTH).is_none() {
                return Some("Earth orientation is unavailable".to_string());
            }
            None
        }
        ForceModelTier::EarthHarmonics => {
            if harmonics.is_none() {
                return Some(
                    "Earth spherical-harmonic package is unavailable at the configured path"
                        .to_string(),
                );
            }
            if snapshot.orientation(NaifBodyId::EARTH).is_none() {
                return Some("Earth orientation is unavailable".to_string());
            }
            None
        }
        ForceModelTier::EarthMoonSun => {
            if snapshot
                .solar_inertial_relative_state(NaifBodyId::MOON, NaifBodyId::EARTH)
                .is_none()
            {
                return Some("Moon ephemeris state is unavailable".to_string());
            }
            if snapshot
                .gravitational_parameter_m3_s2(NaifBodyId::MOON)
                .is_none()
            {
                return Some("Moon gravitational parameter is unavailable".to_string());
            }
            if snapshot
                .solar_inertial_relative_state(NaifBodyId::SUN, NaifBodyId::EARTH)
                .is_none()
            {
                return Some("Sun ephemeris state is unavailable".to_string());
            }
            if snapshot
                .gravitational_parameter_m3_s2(NaifBodyId::SUN)
                .is_none()
            {
                return Some("Sun gravitational parameter is unavailable".to_string());
            }
            None
        }
        ForceModelTier::PlanetSun => {
            if snapshot
                .solar_inertial_relative_state(NaifBodyId::SUN, NaifBodyId::EARTH)
                .is_none()
            {
                return Some("Sun ephemeris state is unavailable".to_string());
            }
            if snapshot
                .gravitational_parameter_m3_s2(NaifBodyId::SUN)
                .is_none()
            {
                return Some("Sun gravitational parameter is unavailable".to_string());
            }
            None
        }
    }
}

/// Fail startup when the selected force model's declared terms cannot all be
/// evaluated with the loaded datasets.
pub fn validate_selected_force_model(
    force_model: Res<ActiveForceModel>,
    harmonics: Res<MeasuredGravityHarmonics>,
    snapshot: Res<EphemerisSnapshot>,
) {
    if let Some(error) = force_model_data_error(force_model.0.tier(), &snapshot, harmonics.model())
    {
        panic!(
            "selected gravity force model {:?} cannot run: {error}",
            force_model.0.tier()
        );
    }
}

/// Compose every acceleration term selected by `force_model` for one
/// planet-centred inertial state.
///
/// This is the single force-model composition in the flight adapter. The fixed
/// integration system and the long-arc orbit predictor both call it, so a
/// predicted arc cannot silently integrate a different model than the flight it
/// describes. Positions and perturbing-body states are in project
/// planet-centred inertial axes; the J2 pole and harmonic field are transformed
/// through the same snapshot orientation the flight uses.
pub fn force_model_acceleration(
    bound_body: NaifBodyId,
    bound_mu_m3_s2: f64,
    position_planet_inertial_m: DVec3,
    force_model: ForceModelConfig,
    snapshot: &EphemerisSnapshot,
    harmonics: Option<&SphericalHarmonicGravityModel>,
) -> DVec3 {
    let terms = force_model.active_terms();
    let mut acceleration =
        gravitational_acceleration_from_mu(bound_mu_m3_s2, position_planet_inertial_m, DVec3::ZERO);

    if bound_body == NaifBodyId::EARTH && terms.contains(&ForceModelTerm::EarthJ2) {
        if let (Some(orientation), Some(j2_model)) = (
            snapshot.orientation(NaifBodyId::EARTH),
            snapshot.earth_j2_model(),
        ) {
            acceleration += earth_j2_acceleration(
                bound_mu_m3_s2,
                position_planet_inertial_m,
                planet_inertial_spin_axis(orientation),
                j2_model,
            );
        }
    }

    if bound_body == NaifBodyId::EARTH && terms.contains(&ForceModelTerm::EarthSphericalHarmonics) {
        if let (Some(orientation), Some(model)) =
            (snapshot.orientation(NaifBodyId::EARTH), harmonics)
        {
            acceleration += earth_spherical_harmonic_acceleration(
                bound_mu_m3_s2,
                position_planet_inertial_m,
                orientation,
                model,
            );
        }
    }

    // The state is planet-centered inertial, so every perturbing body
    // contributes only its acceleration relative to the bound planet. Adding its
    // full barycentric acceleration would double-count the frame origin's own
    // acceleration and eject local flights incorrectly.
    for (term, perturbing_body) in [
        (ForceModelTerm::LunarThirdBody, NaifBodyId::MOON),
        (ForceModelTerm::SolarThirdBody, NaifBodyId::SUN),
    ] {
        if !terms.contains(&term) {
            continue;
        }
        let relative_state = snapshot.solar_inertial_relative_state(perturbing_body, bound_body);
        let perturbing_mu_m3_s2 = snapshot.gravitational_parameter_m3_s2(perturbing_body);
        if let (Some(relative_state), Some(perturbing_mu_m3_s2)) =
            (relative_state, perturbing_mu_m3_s2)
        {
            acceleration += differential_gravitational_acceleration_from_mu(
                perturbing_mu_m3_s2,
                position_planet_inertial_m,
                DVec3::ZERO,
                relative_state.position_m,
            );
        }
    }

    acceleration
}

/// Compute the authoritative gravitational acceleration from each rocket's
/// typed dominant-body binding.
pub fn update_rocket_gravity(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    force_model: Res<ActiveForceModel>,
    harmonics: Option<Res<MeasuredGravityHarmonics>>,
    planet_query: Query<&PlanetComponent>,
    mut rocket_query: Query<(
        &RocketPlanetBinding,
        &RocketPhysicsState,
        &mut GravityAcceleration,
    )>,
) {
    for (binding, rocket, mut gravity) in rocket_query.iter_mut() {
        if planet_query
            .iter()
            .all(|planet| !planet.matches_body(&binding.planet_name))
        {
            gravity.value = DVec3::ZERO;
            continue;
        }

        let Some(bound_body) = NaifBodyId::for_catalog_name(binding.planet_name.as_str()) else {
            gravity.value = DVec3::ZERO;
            continue;
        };
        let Some(bound_mu_m3_s2) = ephemeris_snapshot.gravitational_parameter_m3_s2(bound_body)
        else {
            gravity.value = DVec3::ZERO;
            continue;
        };
        gravity.value = force_model_acceleration(
            bound_body,
            bound_mu_m3_s2,
            rocket.dynamics.position_m,
            force_model.0,
            &ephemeris_snapshot,
            harmonics.as_ref().and_then(|harmonics| harmonics.model()),
        );
    }
}

/// Evaluate measured Earth harmonics through the shared orientation snapshot.
///
/// EGM2008 coefficients use IAU body-fixed axes (+Z spin, +X prime meridian),
/// so the position is rotated through the same kernel-backed orientation as the
/// terrain and orbital-element adapters. The potential is axisymmetric only for
/// the zonal subset; tesseral terms therefore require this full body-fixed
/// rotation rather than just the spin axis that the J2 filter consumes.
fn earth_spherical_harmonic_acceleration(
    mu_m3_s2: f64,
    position_planet_inertial_m: DVec3,
    orientation: &crate::domain::services::body_orientation::BodyOrientation,
    model: &SphericalHarmonicGravityModel,
) -> DVec3 {
    let position_icrf = solar_inertial_to_icrf_j2000(position_planet_inertial_m);
    let position_body_fixed = orientation.inertial_to_body_fixed * position_icrf;
    let acceleration_body_fixed =
        spherical_harmonic_acceleration(mu_m3_s2, position_body_fixed, model);
    let acceleration_icrf = orientation.body_fixed_to_inertial * acceleration_body_fixed;
    icrf_j2000_to_solar_inertial(acceleration_icrf)
}

/// Compute post-integration orbital elements for telemetry and next-tick
/// guidance from the authoritative planet-centered inertial state.
pub fn update_orbital_elements(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    planet_query: Query<&PlanetComponent>,
    mut rocket_query: Query<(
        &RocketPlanetBinding,
        &RocketPhysicsState,
        &RocketMissionState,
        &mut OrbitalElements,
    )>,
) {
    for (binding, rocket, mission, mut elements) in rocket_query.iter_mut() {
        if *mission == RocketMissionState::PreLaunch {
            *elements = OrbitalElements::default();
            continue;
        }
        let Some(planet) = planet_query
            .iter()
            .find(|planet| planet.matches_body(&binding.planet_name))
        else {
            continue;
        };
        let Some(orientation) =
            ephemeris_snapshot.orientation_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };
        let Some(mu_m3_s2) =
            ephemeris_snapshot.gravitational_parameter_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };

        let reference_normal = planet_inertial_rotation_axis(orientation);
        let reference_x_axis = inertial_equatorial_reference_x_axis(orientation);
        let state = orbital_elements_from_state_in_reflected_frame(
            rocket.dynamics.position_m,
            rocket.dynamics.velocity_mps,
            mu_m3_s2,
            reference_normal,
            reference_x_axis,
        );
        elements.semi_major_axis_m = state.semi_major_axis_m;
        elements.eccentricity = state.eccentricity;
        elements.inclination_rad = state.inclination_rad;
        elements.longitude_ascending_node_rad = state.longitude_ascending_node_rad;
        elements.argument_of_periapsis_rad = state.argument_of_periapsis_rad;
        elements.true_anomaly_rad = state.true_anomaly_rad;
        elements.mean_anomaly_rad = state.mean_anomaly_rad;
        elements.orbital_period_s = state.orbital_period_s;
        elements.apoapsis_m = state.apoapsis_m;
        elements.periapsis_m = state.periapsis_m;
        elements.reference_normal = reference_normal;
        elements.reference_x_axis = reference_x_axis;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::ephemeris::{BodyState, TdbEpoch};
    use std::sync::Arc;

    use crate::domain::services::gravity::{
        differential_gravitational_acceleration, earth_j2_acceleration, gravitational_acceleration,
        gravitational_parameter, EarthJ2GravityModel, ForceModelTier,
    };
    use crate::domain::services::gravity_harmonics::{
        GravityHarmonicsMetadata, SphericalHarmonicGravityModel,
    };
    use crate::domain::services::planet_factory::PlanetFactory;
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
    use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
    use bevy::math::{DMat3, DQuat};
    use bevy::prelude::{default, App, Update};

    fn planet_component(name: &str) -> PlanetComponent {
        PlanetComponent {
            domain_planet: PlanetFactory::create_by_name(name).unwrap(),
            material: default(),
            has_texture: false,
            base_reflectance: 0.0,
            base_roughness: 0.0,
        }
    }

    #[test]
    fn primary_bound_rocket_adds_solar_differential_gravity() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let sun = PlanetFactory::create_by_name("Sun").unwrap();
        let rocket_position_m = DVec3::X * (earth.radius_km as f64 * 1_000.0 + 400_000.0);
        let mut app = App::new();
        let epoch = TdbEpoch::j2000();
        let earth_state = BodyState {
            target: NaifBodyId::EARTH,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::ZERO,
            velocity_mps: DVec3::ZERO,
        };
        let sun_state = BodyState {
            target: NaifBodyId::SUN,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: -DVec3::X * 149_597_870_700.0,
            velocity_mps: DVec3::ZERO,
        };
        app.insert_resource(
            EphemerisSnapshot::from_states_with_gravitational_parameters(
                vec![earth_state, sun_state],
                vec![
                    (NaifBodyId::EARTH, gravitational_parameter(earth.mass_kg)),
                    (NaifBodyId::SUN, gravitational_parameter(sun.mass_kg)),
                ],
            ),
        );
        app.insert_resource(ActiveForceModel::default());
        app.world_mut().spawn(planet_component("Earth"));
        app.world_mut().spawn(planet_component("Sun"));
        let rocket = app
            .world_mut()
            .spawn((
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        rocket_position_m,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                GravityAcceleration::default(),
            ))
            .id();
        app.add_systems(Update, update_rocket_gravity);

        app.update();

        let expected = gravitational_acceleration(earth.mass_kg, rocket_position_m, DVec3::ZERO)
            + differential_gravitational_acceleration(
                sun.mass_kg,
                rocket_position_m,
                DVec3::ZERO,
                sun_state.position_m - earth_state.position_m,
            );
        let actual = app
            .world()
            .get::<GravityAcceleration>(rocket)
            .unwrap()
            .value;

        assert_eq!(actual, expected);
        assert!(
            (actual - gravitational_acceleration(earth.mass_kg, rocket_position_m, DVec3::ZERO))
                .length()
                > 1.0e-7
        );
    }

    #[test]
    fn earth_moon_sun_tier_adds_same_epoch_lunar_and_solar_differential_gravity() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let moon = PlanetFactory::create_by_name("Moon").unwrap();
        let sun = PlanetFactory::create_by_name("Sun").unwrap();
        let rocket_position_m = DVec3::X * (earth.radius_km as f64 * 1_000.0 + 400_000.0);
        let epoch = TdbEpoch::j2000();
        let earth_state = BodyState {
            target: NaifBodyId::EARTH,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::ZERO,
            velocity_mps: DVec3::ZERO,
        };
        let moon_state = BodyState {
            target: NaifBodyId::MOON,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::X * 384_400_000.0,
            velocity_mps: DVec3::ZERO,
        };
        let sun_state = BodyState {
            target: NaifBodyId::SUN,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: -DVec3::X * 149_597_870_700.0,
            velocity_mps: DVec3::ZERO,
        };
        let mut app = App::new();
        app.insert_resource(
            EphemerisSnapshot::from_states_with_gravitational_parameters(
                vec![earth_state, moon_state, sun_state],
                vec![
                    (NaifBodyId::EARTH, gravitational_parameter(earth.mass_kg)),
                    (NaifBodyId::MOON, gravitational_parameter(moon.mass_kg)),
                    (NaifBodyId::SUN, gravitational_parameter(sun.mass_kg)),
                ],
            ),
        );
        app.insert_resource(ActiveForceModel(ForceModelConfig::new(
            ForceModelTier::EarthMoonSun,
        )));
        app.world_mut().spawn(planet_component("Earth"));
        let rocket = app
            .world_mut()
            .spawn((
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        rocket_position_m,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                GravityAcceleration::default(),
            ))
            .id();
        app.add_systems(Update, update_rocket_gravity);

        app.update();

        let expected = gravitational_acceleration(earth.mass_kg, rocket_position_m, DVec3::ZERO)
            + differential_gravitational_acceleration(
                moon.mass_kg,
                rocket_position_m,
                DVec3::ZERO,
                moon_state.position_m - earth_state.position_m,
            )
            + differential_gravitational_acceleration(
                sun.mass_kg,
                rocket_position_m,
                DVec3::ZERO,
                sun_state.position_m - earth_state.position_m,
            );
        let actual = app
            .world()
            .get::<GravityAcceleration>(rocket)
            .unwrap()
            .value;

        assert_eq!(actual, expected);
    }

    #[test]
    fn planet_sun_tier_excludes_lunar_differential_gravity() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let moon = PlanetFactory::create_by_name("Moon").unwrap();
        let sun = PlanetFactory::create_by_name("Sun").unwrap();
        let rocket_position_m = DVec3::X * (earth.radius_km as f64 * 1_000.0 + 400_000.0);
        let epoch = TdbEpoch::j2000();
        let earth_state = BodyState {
            target: NaifBodyId::EARTH,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::ZERO,
            velocity_mps: DVec3::ZERO,
        };
        let moon_state = BodyState {
            target: NaifBodyId::MOON,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::X * 384_400_000.0,
            velocity_mps: DVec3::ZERO,
        };
        let sun_state = BodyState {
            target: NaifBodyId::SUN,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: -DVec3::X * 149_597_870_700.0,
            velocity_mps: DVec3::ZERO,
        };
        let mut app = App::new();
        app.insert_resource(
            EphemerisSnapshot::from_states_with_gravitational_parameters(
                vec![earth_state, moon_state, sun_state],
                vec![
                    (NaifBodyId::EARTH, gravitational_parameter(earth.mass_kg)),
                    (NaifBodyId::MOON, gravitational_parameter(moon.mass_kg)),
                    (NaifBodyId::SUN, gravitational_parameter(sun.mass_kg)),
                ],
            ),
        );
        app.insert_resource(ActiveForceModel::default());
        app.world_mut().spawn(planet_component("Earth"));
        let rocket = app
            .world_mut()
            .spawn((
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        rocket_position_m,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                GravityAcceleration::default(),
            ))
            .id();
        app.add_systems(Update, update_rocket_gravity);

        app.update();

        let expected = gravitational_acceleration(earth.mass_kg, rocket_position_m, DVec3::ZERO)
            + differential_gravitational_acceleration(
                sun.mass_kg,
                rocket_position_m,
                DVec3::ZERO,
                sun_state.position_m - earth_state.position_m,
            );
        let actual = app
            .world()
            .get::<GravityAcceleration>(rocket)
            .unwrap()
            .value;

        assert_eq!(actual, expected);
        assert!(
            differential_gravitational_acceleration(
                moon.mass_kg,
                rocket_position_m,
                DVec3::ZERO,
                moon_state.position_m - earth_state.position_m,
            )
            .length()
                > 1.0e-8
        );
    }

    #[test]
    fn force_model_validation_reports_missing_required_data() {
        let empty = EphemerisSnapshot::default();
        for tier in [
            ForceModelTier::TwoBody,
            ForceModelTier::EarthJ2,
            ForceModelTier::EarthHarmonics,
            ForceModelTier::EarthMoonSun,
            ForceModelTier::PlanetSun,
        ] {
            assert!(
                force_model_data_error(tier, &empty, None).is_some(),
                "{tier:?} must not start without its authoritative data"
            );
        }

        let orientation = crate::domain::services::body_orientation::BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "force-model-test".to_string(),
            DQuat::IDENTITY,
            DVec3::Z * (std::f64::consts::TAU / (23.934 * 3_600.0)),
        );
        let complete_j2 = EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
            Vec::new(),
            vec![orientation],
            vec![(NaifBodyId::EARTH, gravitational_parameter(5.97237e24))],
        )
        .with_earth_j2_model(EarthJ2GravityModel {
            model_id: "test".to_string(),
            reference_radius_m: 6_378_136.3,
            j2: 1.082_626_173_852_222_7e-3,
        });
        assert_eq!(
            force_model_data_error(ForceModelTier::EarthJ2, &complete_j2, None),
            None
        );
    }

    #[test]
    fn telemetry_elements_use_the_fixed_inertial_phase_origin() {
        let a_m = 7_000_000.0;
        let eccentricity = 0.1;
        let inclination_rad = 30.0_f64.to_radians();
        let raan_rad = 40.0_f64.to_radians();
        let arg_periapsis_rad = 70.0_f64.to_radians();
        let true_anomaly_rad = 20.0_f64.to_radians();
        let earth_mu_m3_s2 = gravitational_parameter(5.97237e24);
        let p_m = a_m * (1.0 - eccentricity * eccentricity);
        let radius_m = p_m / (1.0 + eccentricity * true_anomaly_rad.cos());
        let speed_scale = (earth_mu_m3_s2 / p_m).sqrt();
        let position_perifocal_m = DVec3::new(
            radius_m * true_anomaly_rad.cos(),
            radius_m * true_anomaly_rad.sin(),
            0.0,
        );
        let velocity_perifocal_mps = DVec3::new(
            -speed_scale * true_anomaly_rad.sin(),
            speed_scale * (eccentricity + true_anomaly_rad.cos()),
            0.0,
        );
        let rotation = DQuat::from_rotation_z(raan_rad)
            * DQuat::from_rotation_x(inclination_rad)
            * DQuat::from_rotation_z(arg_periapsis_rad);
        let position_m = icrf_j2000_to_solar_inertial(rotation * position_perifocal_m);
        let velocity_mps = icrf_j2000_to_solar_inertial(rotation * velocity_perifocal_mps);

        let orientation = crate::domain::services::body_orientation::BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "telemetry-elements-test".to_string(),
            DQuat::from_rotation_z(0.7),
            DVec3::Z * (std::f64::consts::TAU / (23.934 * 3_600.0)),
        );
        let mut app = App::new();
        app.insert_resource(
            EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
                Vec::new(),
                vec![orientation.clone()],
                vec![(NaifBodyId::EARTH, earth_mu_m3_s2)],
            ),
        );
        app.world_mut().spawn(planet_component("Earth"));
        let rocket = app
            .world_mut()
            .spawn((
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        position_m,
                        velocity_mps,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                RocketMissionState::Ascent,
                OrbitalElements::default(),
            ))
            .id();
        app.add_systems(Update, update_orbital_elements);
        app.update();

        let elements = app.world().get::<OrbitalElements>(rocket).unwrap();
        assert!((elements.inclination_rad - inclination_rad).abs() < 1.0e-10);
        assert!((elements.longitude_ascending_node_rad - raan_rad).abs() < 1.0e-10);
        assert!((elements.argument_of_periapsis_rad - arg_periapsis_rad).abs() < 1.0e-10);
        assert!((elements.true_anomaly_rad - true_anomaly_rad).abs() < 1.0e-10);
        assert!(
            (elements.reference_normal - planet_inertial_rotation_axis(&orientation)).length()
                < 1.0e-12
        );
        assert!(
            (elements.reference_x_axis - inertial_equatorial_reference_x_axis(&orientation))
                .length()
                < 1.0e-12
        );
    }

    #[test]
    fn earth_j2_tier_uses_the_snapshot_orientation_and_model() {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let radius_m = earth.radius_km as f64 * 1_000.0 + 400_000.0;
        let orientation = crate::domain::services::body_orientation::BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "test-orientation".to_string(),
            DQuat::IDENTITY,
            DVec3::Z,
        );
        let j2_model = EarthJ2GravityModel {
            model_id: "test".to_string(),
            reference_radius_m: 6_378_136.3,
            j2: 1.082_626_173_852_222_7e-3,
        };
        let mut app = App::new();
        app.insert_resource(
            EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
                Vec::new(),
                vec![orientation.clone()],
                vec![(NaifBodyId::EARTH, gravitational_parameter(earth.mass_kg))],
            )
            .with_earth_j2_model(j2_model.clone()),
        );
        app.insert_resource(ActiveForceModel(ForceModelConfig::new(
            ForceModelTier::EarthJ2,
        )));
        app.world_mut().spawn(planet_component("Earth"));
        let rocket = app
            .world_mut()
            .spawn((
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::X * radius_m,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                GravityAcceleration::default(),
            ))
            .id();
        app.add_systems(Update, update_rocket_gravity);

        app.update();

        let mu_m3_s2 = gravitational_parameter(earth.mass_kg);
        let expected =
            gravitational_acceleration_from_mu(mu_m3_s2, DVec3::X * radius_m, DVec3::ZERO)
                + earth_j2_acceleration(mu_m3_s2, DVec3::X * radius_m, DVec3::Z, &j2_model);
        let actual = app
            .world()
            .get::<GravityAcceleration>(rocket)
            .unwrap()
            .value;
        assert_eq!(actual, expected);
    }

    fn degree_two_harmonics(j2: f64) -> SphericalHarmonicGravityModel {
        SphericalHarmonicGravityModel::from_parts(
            2,
            6_378_136.3,
            GravityHarmonicsMetadata {
                model_id: "EGM2008".into(),
                body: "Earth".into(),
                source: "unit test".into(),
                source_url: "https://example.invalid/egm2008".into(),
                source_sha256: "0".repeat(64),
                normalization: "fully-normalized-4pi".into(),
                tide_system: "tide-free".into(),
                license: "test".into(),
                attribution: "test".into(),
                conversion_version: 1,
            },
            vec![-j2 / 5.0_f64.sqrt(), 0.0, 0.0, 0.0, 0.0, 0.0],
        )
        .unwrap()
    }

    fn harmonics_test_app(
        model: Option<SphericalHarmonicGravityModel>,
    ) -> (App, bevy::prelude::Entity, f64, f64, DQuat) {
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let radius_m = earth.radius_km as f64 * 1_000.0 + 400_000.0;
        let orientation = crate::domain::services::body_orientation::BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "test-orientation".to_string(),
            DQuat::IDENTITY,
            DVec3::Z,
        );
        let mut app = App::new();
        app.insert_resource(
            EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
                Vec::new(),
                vec![orientation.clone()],
                vec![(NaifBodyId::EARTH, gravitational_parameter(earth.mass_kg))],
            ),
        );
        app.insert_resource(MeasuredGravityHarmonics(model.map(Arc::new)));
        app.insert_resource(ActiveForceModel(ForceModelConfig::new(
            ForceModelTier::EarthHarmonics,
        )));
        app.world_mut().spawn(planet_component("Earth"));
        let rocket = app
            .world_mut()
            .spawn((
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::X * radius_m,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                GravityAcceleration::default(),
            ))
            .id();
        app.add_systems(Update, update_rocket_gravity);
        (
            app,
            rocket,
            radius_m,
            gravitational_parameter(earth.mass_kg),
            DQuat::IDENTITY,
        )
    }

    #[test]
    fn earth_harmonics_tier_without_a_package_uses_point_mass() {
        let (mut app, rocket, radius_m, mu_m3_s2, _) = harmonics_test_app(None);
        app.update();
        let actual = app
            .world()
            .get::<GravityAcceleration>(rocket)
            .unwrap()
            .value;
        let expected =
            gravitational_acceleration_from_mu(mu_m3_s2, DVec3::X * radius_m, DVec3::ZERO);
        assert_eq!(actual, expected);
    }

    #[test]
    fn earth_harmonics_tier_rotates_the_measured_field_through_the_snapshot() {
        let j2 = 1.082_626_173_852_222_7e-3;
        let j2_model = EarthJ2GravityModel {
            model_id: "EGM2008".into(),
            reference_radius_m: 6_378_136.3,
            j2,
        };
        let (mut app, rocket, radius_m, mu_m3_s2, _) =
            harmonics_test_app(Some(degree_two_harmonics(j2)));
        app.update();
        let actual = app
            .world()
            .get::<GravityAcceleration>(rocket)
            .unwrap()
            .value;

        let orientation = app
            .world()
            .resource::<EphemerisSnapshot>()
            .orientation(NaifBodyId::EARTH)
            .unwrap()
            .clone();
        let position = DVec3::X * radius_m;
        let expected = gravitational_acceleration_from_mu(mu_m3_s2, position, DVec3::ZERO)
            + earth_j2_acceleration(
                mu_m3_s2,
                position,
                planet_inertial_spin_axis(&orientation),
                &j2_model,
            );
        assert!(
            (actual - expected).length() < expected.length() * 1.0e-12,
            "rotated degree-two field disagrees with the J2 authority: {actual} vs {expected}"
        );
    }
}
