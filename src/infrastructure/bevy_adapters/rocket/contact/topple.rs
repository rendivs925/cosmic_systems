//! Armed ground-contact topple: tip-over detection and attitude application.

use super::super::components::{
    LandingLegs, LandingScorecard, RocketGeometry, RocketMissionState, RocketPhysicsState,
    RocketPlanetBinding, TipOverState,
};
use crate::domain::services::guidance::roll_preserving_attitude_from_direction;
use crate::domain::services::landing_gear::{topple_critical_angle_rad, ToppleFall};
use crate::domain::services::simulation_time::SimulationTime;
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use bevy::log::info;
use bevy::math::DVec3;
use bevy::prelude::{Query, Res};

/// Advance an armed ground-contact topple and apply its attitude to the
/// authoritative simulation state. This runs after contact resolution.
pub fn advance_topple(
    sim_time: Res<SimulationTime>,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    planet_query: Query<&PlanetComponent>,
    mut rocket_query: Query<(
        &RocketPlanetBinding,
        &mut RocketPhysicsState,
        &mut TipOverState,
        &mut RocketMissionState,
    )>,
) {
    let dt = sim_time.fixed_timestep();
    for (binding, mut rocket, mut tip_over, mut mission_state) in rocket_query.iter_mut() {
        if tip_over.fall.is_none() {
            continue;
        }
        let com_height_m = tip_over.com_height_m;
        let Some(planet) = planet_query
            .iter()
            .find(|planet| planet.matches_body(&binding.planet_name))
        else {
            continue;
        };
        let Some(mu_m3_s2) =
            ephemeris_snapshot.gravitational_parameter_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };
        let radius_m = rocket.dynamics.position_m.length();
        if radius_m < 1.0 {
            continue;
        }
        let up_dir = rocket.dynamics.position_m / radius_m;
        let body_y = rocket.dynamics.orientation * DVec3::Y;
        let fall_dir_h = (body_y - up_dir * body_y.dot(up_dir)).normalize_or_zero();
        if fall_dir_h.length_squared() < 0.5 {
            continue;
        }

        let gravity_mps2 = mu_m3_s2 / radius_m.powi(2);
        let fall = tip_over.fall.as_mut().expect("armed above");
        let completed = fall.advance(gravity_mps2, com_height_m, dt);

        let y_new = up_dir * fall.tilt_rad.cos() + fall_dir_h * fall.tilt_rad.sin();
        // Rotate the existing frame by the shortest arc from the current
        // longitudinal axis to the new one. Both vectors lie in the vertical
        // fall plane, so the rotation axis is the horizontal pivot edge; the
        // existing roll is preserved and the basis stays orthonormal. The old
        // `(body_y × y_new) × body_y` construction produced an axis nearly
        // parallel to the old body X, not a frame perpendicular to `y_new`.
        rocket.dynamics.orientation =
            roll_preserving_attitude_from_direction(y_new, rocket.dynamics.orientation);

        if completed && *mission_state != RocketMissionState::Crashed {
            *mission_state = RocketMissionState::Crashed;
            info!("Vehicle toppled over; mission lost");
        }
    }
}

/// Center-of-mass height above the foot plane while grounded.
pub(crate) fn com_height_on_ground(legs: Option<&LandingLegs>, geometry: &RocketGeometry) -> f64 {
    match legs.filter(|legs| legs.deployed()) {
        Some(legs) => legs.gear.com_height_on_gear_m(geometry.height_m as f64),
        None => geometry.height_m as f64 / 2.0,
    }
}

/// Record the one-shot landing scorecard from the contact verdict.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_scorecard(
    scorecard: &mut LandingScorecard,
    descent_speed_mps: f64,
    lateral_speed_mps: f64,
    tilt_deg: f64,
    slope_deg: f64,
    position_m: DVec3,
    planet_radius_m: f64,
    target_position_m: DVec3,
    over_water: bool,
) {
    let sub_point = position_m.normalize_or_zero() * planet_radius_m;
    let distance_to_target_m = if target_position_m.length_squared() > 1.0 {
        (sub_point - target_position_m.normalize_or_zero() * planet_radius_m).length()
    } else {
        0.0
    };
    *scorecard = LandingScorecard {
        touchdown_vertical_speed_mps: descent_speed_mps,
        touchdown_lateral_speed_mps: lateral_speed_mps,
        touchdown_tilt_deg: tilt_deg,
        touchdown_slope_deg: slope_deg,
        distance_to_target_m,
        leg_compression_peak_m: scorecard.leg_compression_peak_m,
        over_water,
        recorded: true,
    };
}

/// Critical lean angle for a grounded vehicle: the regular leg-support polygon
/// inradius when deployed legs are present, or the circular bare-hull radius
/// otherwise. Returns `(critical_angle_rad, com_height_m)`.
fn ground_critical_angle(legs: Option<&LandingLegs>, geometry: &RocketGeometry) -> (f64, f64) {
    let com_height_m = com_height_on_ground(legs, geometry);
    let critical_rad = match legs.filter(|legs| legs.deployed()) {
        Some(legs) => legs.gear.spec.critical_lean_angle_rad(com_height_m),
        None => topple_critical_angle_rad(geometry.radius_m as f64, com_height_m),
    };
    (critical_rad, com_height_m)
}

/// Arm a topple immediately for a crashed vehicle beyond its critical lean.
pub(crate) fn arm_topple_if_leaning(
    tip_over: &mut TipOverState,
    legs: Option<&LandingLegs>,
    geometry: &RocketGeometry,
    tilt_deg: f64,
) -> bool {
    if tip_over.is_toppling() || !tilt_deg.is_finite() {
        return false;
    }
    let (critical_rad, com_height_m) = ground_critical_angle(legs, geometry);
    let lean_rad = tilt_deg.to_radians();
    if critical_rad <= 0.0 || lean_rad <= critical_rad {
        return false;
    }
    tip_over.com_height_m = com_height_m;
    tip_over.fall = Some(ToppleFall::from_tilt(lean_rad));
    true
}

/// Arm a topple when a grounded vehicle sustains a beyond-critical lean.
pub(crate) fn monitor_grounded_topple(
    tip_over: &mut TipOverState,
    legs: Option<&LandingLegs>,
    geometry: &RocketGeometry,
    tilt_deg: f64,
    dt: f64,
) {
    const SUSTAINED_LEAN_DURATION_S: f64 = 0.5;

    if tip_over.is_toppling() {
        return;
    }
    if !tilt_deg.is_finite() {
        tip_over.exceeded_for_s = 0.0;
        return;
    }
    let (critical_rad, com_height_m) = ground_critical_angle(legs, geometry);
    let lean_rad = tilt_deg.to_radians();
    if critical_rad <= 0.0 || lean_rad <= critical_rad {
        tip_over.exceeded_for_s = 0.0;
        return;
    }

    tip_over.exceeded_for_s += dt;
    if tip_over.exceeded_for_s < SUSTAINED_LEAN_DURATION_S {
        return;
    }
    tip_over.com_height_m = com_height_m;
    tip_over.fall = Some(ToppleFall::from_tilt(lean_rad));
    info!(
        "Vehicle leaning {:.1} deg beyond the {:.1} deg critical angle; toppling",
        tilt_deg,
        critical_rad.to_degrees()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::ephemeris::NaifBodyId;
    use crate::domain::services::gravity::gravitational_parameter;
    use crate::domain::services::planet_factory::PlanetFactory;
    use crate::domain::services::simulation_time::DEFAULT_FIXED_TIMESTEP_S;
    use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
    use crate::infrastructure::bevy_adapters::rocket::components::RocketPhysicsState;
    use bevy::math::{DMat3, DQuat};
    use bevy::prelude::{App, MinimalPlugins, Update};

    #[test]
    fn topple_rotation_stays_orthonormal_and_follows_the_new_axis() {
        let radius_m = 6_371_000.0;
        let position_m = DVec3::Y * radius_m;
        let up_dir = DVec3::Y;
        let tilt_rad = 0.35_f64;
        let roll_rad = 0.4_f64;
        let old_orientation = DQuat::from_rotation_z(-tilt_rad) * DQuat::from_rotation_y(roll_rad);
        let old_body_y = old_orientation * DVec3::Y;
        let fall_dir_h = (old_body_y - up_dir * old_body_y.dot(up_dir)).normalize_or_zero();
        let mut fall = ToppleFall::from_tilt(tilt_rad);
        fall.angular_velocity_radps = 0.2;

        let earth_mass_kg = PlanetFactory::create_by_name("Earth")
            .expect("Earth exists")
            .mass_kg;
        let mu_m3_s2 = gravitational_parameter(earth_mass_kg);
        let gravity_mps2 = mu_m3_s2 / radius_m.powi(2);
        let mut expected_fall = fall;
        expected_fall.advance(gravity_mps2, 5.0, DEFAULT_FIXED_TIMESTEP_S);
        let expected_y_new =
            up_dir * expected_fall.tilt_rad.cos() + fall_dir_h * expected_fall.tilt_rad.sin();

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(SimulationTime::new(DEFAULT_FIXED_TIMESTEP_S));
        app.insert_resource(
            crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
                Vec::new(),
                Vec::new(),
                vec![(NaifBodyId::EARTH, mu_m3_s2)],
            ),
        );
        app.add_systems(Update, advance_topple);

        let earth = PlanetFactory::create_by_id(&CelestialBodyId::earth()).expect("Earth exists");
        app.world_mut().spawn(PlanetComponent {
            domain_planet: earth,
            material: bevy::asset::Handle::default(),
            has_texture: false,
            base_reflectance: 1.0,
            base_roughness: 1.0,
        });
        let rocket_entity = app
            .world_mut()
            .spawn((
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                RocketPhysicsState {
                    dynamics: crate::domain::services::rocket_dynamics::RocketDynamicsState::new(
                        position_m,
                        DVec3::ZERO,
                        old_orientation,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                TipOverState {
                    exceeded_for_s: 0.0,
                    fall: Some(fall),
                    com_height_m: 5.0,
                },
                RocketMissionState::Landing,
            ))
            .id();

        app.update();

        let orientation = app
            .world()
            .get::<RocketPhysicsState>(rocket_entity)
            .expect("rocket keeps its dynamics")
            .dynamics
            .orientation;
        let new_body_y = orientation * DVec3::Y;
        assert!(
            (orientation.length_squared() - 1.0).abs() < 1e-9,
            "topple orientation must be a unit quaternion: {orientation:?}"
        );
        assert!(
            (new_body_y - expected_y_new).length() < 1e-9,
            "topple must point body +Y at the new tilt: {new_body_y:?} vs {expected_y_new:?}"
        );
        // The basis must remain orthonormal and roll must be preserved (the
        // relative rotation has no component about the old longitudinal axis).
        let new_body_x = orientation * DVec3::X;
        let new_body_z = orientation * DVec3::Z;
        assert!(new_body_x.dot(new_body_y).abs() < 1e-9);
        assert!(new_body_z.dot(new_body_y).abs() < 1e-9);
        assert!(new_body_x.dot(new_body_z).abs() < 1e-9);
        assert!((new_body_x.length() - 1.0).abs() < 1e-9);
        let relative = orientation * old_orientation.conjugate();
        let relative_axis = DVec3::new(relative.x, relative.y, relative.z);
        assert!(
            relative_axis.dot(old_body_y).abs() < 1e-9,
            "topple rotation must not add roll about the longitudinal axis"
        );
    }
    #[test]
    fn non_finite_tilt_does_not_arm_or_sustain_a_topple() {
        use crate::infrastructure::bevy_adapters::rocket::components::RocketGeometry;

        let geometry = RocketGeometry {
            radius_m: 1.85,
            height_m: 70.0,
            lower_extent_y_m: -35.0,
        };
        for bad_tilt in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut tip_over = TipOverState::default();
            assert!(!arm_topple_if_leaning(
                &mut tip_over,
                None,
                &geometry,
                bad_tilt
            ));
            assert!(!tip_over.is_toppling());

            monitor_grounded_topple(
                &mut tip_over,
                None,
                &geometry,
                bad_tilt,
                DEFAULT_FIXED_TIMESTEP_S,
            );
            assert!(!tip_over.is_toppling());
            assert_eq!(tip_over.exceeded_for_s, 0.0);
        }
    }
}
