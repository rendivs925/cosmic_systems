//! Force accumulation and authoritative rigid-body integration adapters.

use super::components::{
    AblationState, AerodynamicForces, ForceAccumulator, GravityAcceleration, MaxQTracker,
    PreContactVelocity, RocketFlightConditions, RocketGeometry, RocketPhysicsState,
    SpecificForceAcceleration, TorqueAccumulator,
};
use crate::domain::services::aerodynamics::{
    aerodynamic_coefficients_with_nose_bluntness, aerodynamic_torque_body, angle_of_attack,
    angle_of_sideslip, center_of_pressure_m, drag_coefficient_for_flow, drag_force_body,
    lift_force_body, side_force_body, update_max_q,
};
use crate::domain::services::simulation_time::SimulationTime;
use crate::infrastructure::bevy_adapters::entity_components::EntryPhysicsConfig;
use bevy::math::DVec3;
use bevy::prelude::{Query, Res};

/// Add gravity after all other force writers without overwriting their output.
pub fn accumulate_forces(
    mut rocket_query: Query<(
        &RocketPhysicsState,
        &GravityAcceleration,
        &mut ForceAccumulator,
    )>,
) {
    for (rocket, gravity, mut force_accum) in rocket_query.iter_mut() {
        force_accum.add_force_n(gravity.value * rocket.dynamics.mass_kg);
    }
}

/// Integrate the authoritative f64 state and clear each fixed-tick accumulator.
#[expect(
    clippy::type_complexity,
    reason = "Integration consumes the complete fixed-tick force and rigid-body state."
)]
pub fn integrate_6dof(
    sim_time: Res<SimulationTime>,
    mut rocket_query: Query<(
        &mut RocketPhysicsState,
        Option<&GravityAcceleration>,
        Option<&mut SpecificForceAcceleration>,
        Option<&mut PreContactVelocity>,
        &mut ForceAccumulator,
        &mut TorqueAccumulator,
    )>,
) {
    let dt = sim_time.fixed_timestep();
    for (mut rocket, gravity, specific_force, pre_contact, mut force_accum, mut torque_accum) in
        rocket_query.iter_mut()
    {
        let net_force_n = force_accum.take_force_n();
        let net_torque_nm = torque_accum.take_torque_nm();
        if let Some(mut specific_force) = specific_force {
            let gravity_mps2 = gravity.map_or(DVec3::ZERO, |gravity| gravity.value);
            specific_force.value =
                net_force_n / rocket.dynamics.mass_kg.max(f64::MIN_POSITIVE) - gravity_mps2;
        }
        rocket
            .dynamics
            .integrate_rigid_body(net_force_n, net_torque_nm, dt);
        if let Some(mut pre_contact) = pre_contact {
            pre_contact.value = rocket.dynamics.velocity_mps;
        }
    }
}

/// Compute aerodynamic forces from the fixed-tick flight-condition authority.
pub fn aerodynamic_forces(
    config: Res<EntryPhysicsConfig>,
    mut rocket_query: Query<(
        &RocketPhysicsState,
        &RocketGeometry,
        &RocketFlightConditions,
        &AblationState,
        &mut AerodynamicForces,
        &mut MaxQTracker,
        &mut ForceAccumulator,
    )>,
) {
    for (rocket, geometry, conditions, ablation, mut aero, mut max_q, mut force_accum) in
        rocket_query.iter_mut()
    {
        aero.center_of_pressure_body = center_of_pressure_m(geometry.height_m as f64);
        // A corrupt atmosphere sample must clear the force instead of
        // propagating NaN into the rigid-body accumulator.
        let sample_valid = conditions.airspeed_mps.is_finite()
            && conditions.density_kg_m3.is_finite()
            && conditions.dynamic_pressure_pa.is_finite()
            && conditions.atmosphere_relative_velocity_mps.is_finite()
            && rocket.dynamics.orientation.is_finite();
        if !sample_valid || conditions.airspeed_mps < 1.0 || conditions.density_kg_m3 <= 0.0 {
            aero.force_body = DVec3::ZERO;
            continue;
        }

        max_q.max_q_pa = update_max_q(conditions.dynamic_pressure_pa, max_q.max_q_pa);
        let reference_area_m2 = std::f64::consts::PI * (geometry.radius_m as f64).powi(2);
        let body_velocity =
            rocket.dynamics.orientation.inverse() * conditions.atmosphere_relative_velocity_mps;
        let nose_radius_ratio =
            if ablation.nose_radius_m > 0.0 && config.nose_radius_initial_m > 0.0 {
                ablation.nose_radius_m / config.nose_radius_initial_m
            } else {
                1.0
            };
        let (nose_first_cd, cn_x, cn_z) = aerodynamic_coefficients_with_nose_bluntness(
            angle_of_attack(body_velocity),
            angle_of_sideslip(body_velocity),
            nose_radius_ratio,
        );
        // The axial drag coefficient depends on which end of the airframe faces
        // the flow: a booster entering engines-first presents its blunt base,
        // not the pointed nose. The blend returns `nose_first_cd` exactly for
        // prograde flow, so the ascent path is unchanged.
        let cd = drag_coefficient_for_flow(nose_first_cd, body_velocity);
        let q = conditions.dynamic_pressure_pa;
        let force_body = drag_force_body(q, cd, reference_area_m2, body_velocity)
            + lift_force_body(q, cn_x, reference_area_m2, body_velocity)
            + side_force_body(q, cn_z, reference_area_m2, body_velocity);
        aero.force_body = force_body;
        force_accum.add_force_n(rocket.dynamics.orientation * force_body);
    }
}

/// Apply aerodynamic force at the center of pressure as body-frame torque.
pub fn aerodynamic_torque(
    mut rocket_query: Query<(
        &RocketPhysicsState,
        &AerodynamicForces,
        &mut TorqueAccumulator,
    )>,
) {
    for (rocket, aero, mut torque_accum) in rocket_query.iter_mut() {
        if aero.force_body.is_finite()
            && aero.center_of_pressure_body.is_finite()
            && aero.force_body.length_squared() > 0.0
        {
            torque_accum.add_torque_nm(aerodynamic_torque_body(
                aero.force_body,
                aero.center_of_pressure_body,
                rocket.dynamics.center_of_mass_m,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use bevy::math::{DMat3, DQuat};
    use bevy::prelude::{App, Update};

    #[test]
    fn integration_records_non_gravitational_specific_force() {
        let mut app = App::new();
        app.insert_resource(SimulationTime::new(1.0 / 60.0));
        app.add_systems(Update, integrate_6dof);
        let entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState {
                        position_m: DVec3::ZERO,
                        velocity_mps: DVec3::ZERO,
                        orientation: DQuat::IDENTITY,
                        angular_velocity_radps: DVec3::ZERO,
                        angular_acceleration_radps2: DVec3::ZERO,
                        mass_kg: 100.0,
                        inertia_body: DMat3::IDENTITY,
                        center_of_mass_m: DVec3::ZERO,
                    },
                },
                GravityAcceleration {
                    value: DVec3::new(0.0, -9.80665, 0.0),
                },
                SpecificForceAcceleration::default(),
                // 1,000 N of thrust plus the 980.665 N gravitational force.
                ForceAccumulator::from_force_n(DVec3::new(1_000.0, -980.665, 0.0)),
                TorqueAccumulator::from_torque_nm(DVec3::new(0.0, 10.0, 0.0)),
            ))
            .id();

        app.update();

        let specific_force = app
            .world()
            .get::<SpecificForceAcceleration>(entity)
            .unwrap();
        assert_eq!(specific_force.value, DVec3::new(10.0, 0.0, 0.0));
        assert_eq!(
            app.world()
                .get::<ForceAccumulator>(entity)
                .unwrap()
                .force_n(),
            DVec3::ZERO
        );
        assert_eq!(
            app.world()
                .get::<TorqueAccumulator>(entity)
                .unwrap()
                .torque_nm(),
            DVec3::ZERO
        );
    }

    #[test]
    fn non_finite_flight_conditions_clear_aerodynamic_force_and_preserve_max_q() {
        use crate::domain::services::atmosphere::{AtmosphereProperties, FlightConditions};

        let mut app = App::new();
        app.insert_resource(EntryPhysicsConfig::default());
        app.add_systems(Update, aerodynamic_forces);

        let atmosphere = AtmosphereProperties {
            temperature_k: 288.15,
            pressure_pa: 101_325.0,
            density_kg_m3: 1.225,
            speed_of_sound_mps: 340.3,
        };
        let mut bad_samples = Vec::new();
        for mutate in [
            (|c: &mut FlightConditions| c.density_kg_m3 = f64::NAN) as fn(&mut FlightConditions),
            |c: &mut FlightConditions| c.airspeed_mps = f64::NAN,
            |c: &mut FlightConditions| c.dynamic_pressure_pa = f64::NAN,
            |c: &mut FlightConditions| {
                c.atmosphere_relative_velocity_mps = DVec3::new(f64::NAN, 0.0, 0.0)
            },
            |c: &mut FlightConditions| c.density_kg_m3 = f64::INFINITY,
            |c: &mut FlightConditions| {
                c.atmosphere_relative_velocity_mps = DVec3::new(0.0, f64::NEG_INFINITY, 0.0)
            },
        ] {
            let mut sample =
                FlightConditions::from_atmosphere(1_000.0, atmosphere, DVec3::Y * 100.0);
            mutate(&mut sample);
            let entity = app
                .world_mut()
                .spawn((
                    RocketPhysicsState {
                        dynamics: RocketDynamicsState::new(
                            DVec3::X * 6_500_000.0,
                            DVec3::Y * 100.0,
                            DQuat::IDENTITY,
                            1_000.0,
                            DMat3::IDENTITY,
                            DVec3::ZERO,
                        ),
                    },
                    RocketGeometry {
                        radius_m: 1.0,
                        height_m: 10.0,
                        lower_extent_y_m: -5.0,
                    },
                    RocketFlightConditions::from_sample(sample),
                    AblationState::default(),
                    AerodynamicForces {
                        force_body: DVec3::X * 50.0,
                        center_of_pressure_body: DVec3::Y * 2.0,
                    },
                    MaxQTracker { max_q_pa: 123.0 },
                    ForceAccumulator::default(),
                ))
                .id();
            bad_samples.push(entity);
        }
        let valid_sample = FlightConditions::from_atmosphere(1_000.0, atmosphere, DVec3::Y * 100.0);
        let valid = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::X * 6_500_000.0,
                        DVec3::Y * 100.0,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                RocketGeometry {
                    radius_m: 1.0,
                    height_m: 10.0,
                    lower_extent_y_m: -5.0,
                },
                RocketFlightConditions::from_sample(valid_sample),
                AblationState::default(),
                AerodynamicForces::default(),
                MaxQTracker::default(),
                ForceAccumulator::default(),
            ))
            .id();

        app.update();

        for entity in bad_samples {
            let aero = app.world().get::<AerodynamicForces>(entity).unwrap();
            assert_eq!(
                aero.force_body,
                DVec3::ZERO,
                "non-finite sample must clear stale aerodynamic force"
            );
            assert_eq!(
                app.world().get::<MaxQTracker>(entity).unwrap().max_q_pa,
                123.0,
                "non-finite sample must not poison Max Q"
            );
            assert_eq!(
                app.world()
                    .get::<ForceAccumulator>(entity)
                    .unwrap()
                    .force_n(),
                DVec3::ZERO,
                "non-finite sample must add no force"
            );
        }
        let valid_aero = app.world().get::<AerodynamicForces>(valid).unwrap();
        assert!(
            valid_aero.force_body.length() > 0.0,
            "finite flight conditions still produce drag"
        );
        assert!(app.world().get::<MaxQTracker>(valid).unwrap().max_q_pa > 0.0);
    }
}
