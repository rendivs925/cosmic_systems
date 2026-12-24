#[cfg(test)]
use super::components::*;
#[cfg(test)]
use crate::domain::services::body_orientation::BodyOrientation;
#[cfg(test)]
use crate::domain::services::ephemeris::{NaifBodyId, TdbEpoch};
#[cfg(test)]
use crate::domain::services::gravity::gravitational_parameter;
#[cfg(test)]
use crate::domain::services::planet_factory::PlanetFactory;
#[cfg(test)]
use crate::domain::services::rocket_dynamics::RocketDynamicsState;
#[cfg(test)]
use crate::domain::services::rocket_propulsion::stage_thrust_body;
#[cfg(test)]
use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
#[cfg(test)]
#[cfg(test)]
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
#[cfg(test)]
use crate::infrastructure::bevy_adapters::rocket::events::{
    CommsBlackoutEvent, CrashEvent, EngineCutoffEvent, EngineIgnitionEvent, FairingSeparatedEvent,
    LandingGearDeployedEvent, LiftoffEvent, MissionOutcomeEvent, MissionPhaseChangedEvent,
    ParachuteDeployedEvent, SplashdownDetectedEvent, StageSeparatedEvent, TouchdownEvent,
};
#[cfg(test)]
use crate::infrastructure::bevy_adapters::simulation_time::sync_fixed_timestep;

#[cfg(test)]
use bevy::math::{DMat3, DQuat, DVec3};
#[cfg(test)]
use bevy::prelude::*;

/// Register every rocket message channel a test app may exercise. Idempotent,
/// so builders that already add a subset may call it unconditionally.
#[cfg(test)]
fn register_rocket_messages(app: &mut App) {
    app.add_message::<CommsBlackoutEvent>();
    app.add_message::<CrashEvent>();
    app.add_message::<EngineCutoffEvent>();
    app.add_message::<EngineIgnitionEvent>();
    app.add_message::<FairingSeparatedEvent>();
    app.add_message::<ParachuteDeployedEvent>();
    app.add_message::<LandingGearDeployedEvent>();
    app.add_message::<LiftoffEvent>();
    app.add_message::<MissionPhaseChangedEvent>();
    app.add_message::<MissionOutcomeEvent>();
    app.add_message::<SplashdownDetectedEvent>();
    app.add_message::<StageSeparatedEvent>();
    app.add_message::<TouchdownEvent>();
}

#[cfg(test)]
fn test_earth_orientation() -> BodyOrientation {
    BodyOrientation::from_kernel(
        NaifBodyId::EARTH,
        TdbEpoch::j2000(),
        "test-orientation".to_string(),
        DQuat::IDENTITY,
        DVec3::Z * (std::f64::consts::TAU / (23.934 * 3_600.0)),
    )
}

#[cfg(test)]
mod engine_lifecycle_pipeline_tests {
    use super::*;
    use crate::domain::entities::rocket::{
        EngineState, ParallelBoosters, Rocket, RocketEngine, RocketStage, ThrustReference,
    };
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::infrastructure::bevy_adapters::rocket::control::actuation_system;
    use crate::infrastructure::bevy_adapters::rocket::propulsion::{
        propulsion_consumption, propulsion_thrust,
    };

    fn engine(max_ignitions: u32) -> RocketEngine {
        RocketEngine {
            position_m: bevy::math::Vec3::ZERO,
            thrust_axis: bevy::math::Vec3::Y,
            isp_sea_level: 250.0,
            isp_vacuum: 250.0,
            gimbal_range_deg: 0.0,
            rated_thrust_kn: 100.0,
            thrust_reference: ThrustReference::SeaLevel,
            throttle_min: 0.0,
            throttle_max: 1.0,
            max_ignitions,
            ignition_count: 0,
            state: EngineState::Off,
        }
    }

    fn stage(name: &str, max_ignitions: u32) -> RocketStage {
        RocketStage {
            name: name.into(),
            diameter_m: 1.0,
            height_m: 4.0,
            dry_mass_kg: 100.0,
            propellant_mass_kg: 100.0,
            recovery_propellant_reserve_kg: None,
            landing_gear: None,
            grid_fins: None,
            fairing_dry_mass_kg: None,
            engines: vec![engine(max_ignitions)],
        }
    }

    #[derive(Resource, Default)]
    struct RecordedLifecycleEvents {
        ignitions: u32,
        cutoffs: u32,
    }

    fn record_lifecycle_events(
        mut ignitions: MessageReader<EngineIgnitionEvent>,
        mut cutoffs: MessageReader<EngineCutoffEvent>,
        mut recorded: ResMut<RecordedLifecycleEvents>,
    ) {
        for _ in ignitions.read() {
            recorded.ignitions += 1;
        }
        for _ in cutoffs.read() {
            recorded.cutoffs += 1;
        }
    }

    fn lifecycle_app(with_parallel_boosters: bool) -> (App, Entity) {
        let mut app = App::new();
        register_rocket_messages(&mut app);
        app.init_resource::<RecordedLifecycleEvents>();
        app.insert_resource(SimulationTime::new(0.25));
        app.add_systems(
            FixedUpdate,
            (actuation_system, propulsion_thrust, propulsion_consumption).chain(),
        );
        app.add_systems(
            FixedUpdate,
            record_lifecycle_events.after(propulsion_consumption),
        );
        let boosters = with_parallel_boosters.then(|| {
            ParallelBoosters::new(
                stage("Booster", 1),
                vec![
                    bevy::math::Vec3::new(-2.0, 0.0, 0.0),
                    bevy::math::Vec3::new(2.0, 0.0, 0.0),
                ],
            )
        });
        let vehicle = Rocket {
            name: "Lifecycle test".into(),
            diameter_m: 1.0,
            height_m: 8.0,
            stages: vec![stage("S1", 2), stage("S2", 1)],
            parallel_boosters: boosters,
        };
        let booster_attachment = BoosterAttachmentState::fresh_for(&vehicle);
        let entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::ZERO,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        500.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                RocketGeometry {
                    radius_m: 0.5,
                    height_m: 8.0,
                    lower_extent_y_m: -4.0,
                },
                RocketFlightConditions::default(),
                RocketPropulsion {
                    vehicle,
                    active_stage: 0,
                    propellant_remaining_kg: vec![100.0, 100.0],
                    booster_attachment,
                    throttle: 0.0,
                    gimbal_pitch_rad: 0.0,
                    gimbal_yaw_rad: 0.0,
                    time_since_separation_s: 2.0,
                    ullage_settle_time_s: 2.0,
                    separations_count: 0,
                    attached_payload_kg: 0.0,
                },
                RocketCommands {
                    throttle_cmd: 1.0,
                    ..default()
                },
                RocketAutopilot::default(),
                RocketMissionState::Launch,
                RetroPropulsionEffect::default(),
                ForceAccumulator::default(),
                TorqueAccumulator::default(),
            ))
            .id();
        (app, entity)
    }

    /// The core-stage write-back must run in every build profile. In release,
    /// a mutation hidden inside `debug_assert!` compiles out and pins fuel at
    /// 100%; this test fails under `cargo test --release` for that regression.
    #[test]
    fn propellant_is_consumed_in_every_build_profile() {
        let (mut app, entity) = lifecycle_app(false);
        let load_before = app
            .world()
            .get::<RocketPropulsion>(entity)
            .unwrap()
            .propellant_remaining_kg[0];
        app.world_mut().run_schedule(FixedUpdate);
        let after = app.world().get::<RocketPropulsion>(entity).unwrap();
        assert!(
            after.propellant_remaining_kg[0] < load_before,
            "active-stage propellant must decrease after a burn: before {load_before}, after {}",
            after.propellant_remaining_kg[0]
        );
    }

    #[test]
    fn ignition_and_cutoff_are_published_as_events() {
        let (mut app, entity) = lifecycle_app(false);
        app.world_mut().run_schedule(FixedUpdate);
        let recorded = app.world().resource::<RecordedLifecycleEvents>();
        assert_eq!(
            recorded.ignitions, 1,
            "the first burn must publish ignition"
        );
        assert_eq!(recorded.cutoffs, 0);

        app.world_mut()
            .entity_mut(entity)
            .get_mut::<RocketCommands>()
            .unwrap()
            .throttle_cmd = 0.0;
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(
            app.world().resource::<RecordedLifecycleEvents>().cutoffs,
            1,
            "commanded shutdown must publish cutoff"
        );
    }

    #[test]
    fn cutoff_stops_thrust_and_flow_then_budget_exhaustion_is_terminal() {
        let (mut app, entity) = lifecycle_app(false);
        app.world_mut().run_schedule(FixedUpdate);
        let after_start = app.world().get::<RocketPropulsion>(entity).unwrap();
        let propellant_after_start = after_start.propellant_remaining_kg[0];
        let engine = &after_start.vehicle.stages[0].engines[0];
        assert_eq!(engine.state, EngineState::Running);
        assert_eq!(engine.ignition_count, 1);
        assert!(
            app.world()
                .get::<ForceAccumulator>(entity)
                .unwrap()
                .force_n()
                .y
                > 0.0
        );

        {
            let mut entity_mut = app.world_mut().entity_mut(entity);
            entity_mut.get_mut::<RocketCommands>().unwrap().throttle_cmd = 0.0;
            *entity_mut.get_mut::<ForceAccumulator>().unwrap() = ForceAccumulator::default();
        }
        app.world_mut().run_schedule(FixedUpdate);
        let after_cutoff = app.world().get::<RocketPropulsion>(entity).unwrap();
        assert_eq!(
            after_cutoff.vehicle.stages[0].engines[0].state,
            EngineState::Off
        );
        assert_eq!(
            after_cutoff.propellant_remaining_kg[0],
            propellant_after_start
        );
        assert_eq!(
            app.world()
                .get::<ForceAccumulator>(entity)
                .unwrap()
                .force_n(),
            DVec3::ZERO
        );

        {
            let mut entity_mut = app.world_mut().entity_mut(entity);
            entity_mut.get_mut::<RocketCommands>().unwrap().throttle_cmd = 1.0;
        }
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(
            app.world()
                .get::<RocketPropulsion>(entity)
                .unwrap()
                .vehicle
                .stages[0]
                .engines[0]
                .ignition_count,
            2
        );
        app.world_mut()
            .entity_mut(entity)
            .get_mut::<RocketCommands>()
            .unwrap()
            .throttle_cmd = 0.0;
        app.world_mut().run_schedule(FixedUpdate);
        app.world_mut()
            .entity_mut(entity)
            .get_mut::<RocketCommands>()
            .unwrap()
            .throttle_cmd = 1.0;
        app.world_mut()
            .entity_mut(entity)
            .get_mut::<ForceAccumulator>()
            .unwrap()
            .take_force_n();
        let propellant_before_denied_restart = app
            .world()
            .get::<RocketPropulsion>(entity)
            .unwrap()
            .propellant_remaining_kg[0];
        app.world_mut().run_schedule(FixedUpdate);
        let propulsion = app.world().get::<RocketPropulsion>(entity).unwrap();
        assert_eq!(
            propulsion.vehicle.stages[0].engines[0].state,
            EngineState::Depleted
        );
        assert_eq!(
            propulsion.propellant_remaining_kg[0],
            propellant_before_denied_restart
        );
        assert_eq!(
            app.world()
                .get::<ForceAccumulator>(entity)
                .unwrap()
                .force_n(),
            DVec3::ZERO
        );
    }

    #[test]
    fn recovery_reserve_blocks_core_thrust_and_consumption() {
        let (mut app, entity) = lifecycle_app(false);
        {
            let mut propulsion = app.world_mut().get_mut::<RocketPropulsion>(entity).unwrap();
            propulsion.vehicle.stages[0].recovery_propellant_reserve_kg = Some(100.0);
        }

        app.world_mut().run_schedule(FixedUpdate);

        let propulsion = app.world().get::<RocketPropulsion>(entity).unwrap();
        assert_eq!(propulsion.propellant_remaining_kg[0], 100.0);
        // The reserve is protected, but the hardware is not terminally
        // depleted: a recoverable stage must be able to shut down here and
        // restart its engines after separation.
        assert_eq!(
            propulsion.vehicle.stages[0].engines[0].state,
            EngineState::Off
        );
        assert_eq!(
            app.world()
                .get::<ForceAccumulator>(entity)
                .unwrap()
                .force_n(),
            DVec3::ZERO
        );
    }

    #[test]
    fn serial_upper_stage_waits_for_ullage_before_its_first_start() {
        let (mut app, entity) = lifecycle_app(false);
        {
            let mut propulsion = app.world_mut().get_mut::<RocketPropulsion>(entity).unwrap();
            propulsion.active_stage = 1;
            propulsion.time_since_separation_s = 0.0;
            propulsion.separations_count = 1;
        }
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(
            app.world()
                .get::<RocketPropulsion>(entity)
                .unwrap()
                .vehicle
                .stages[1]
                .engines[0]
                .state,
            EngineState::Off
        );
        app.world_mut()
            .get_mut::<RocketPropulsion>(entity)
            .unwrap()
            .time_since_separation_s = 2.0;
        app.world_mut().run_schedule(FixedUpdate);
        let upper = &app
            .world()
            .get::<RocketPropulsion>(entity)
            .unwrap()
            .vehicle
            .stages[1]
            .engines[0];
        assert_eq!(upper.state, EngineState::Running);
        assert_eq!(upper.ignition_count, 1);
    }

    #[test]
    fn serial_and_parallel_booster_engines_share_the_same_start_lifecycle() {
        let (mut serial, serial_entity) = lifecycle_app(false);
        serial.world_mut().run_schedule(FixedUpdate);
        assert_eq!(
            serial
                .world()
                .get::<RocketPropulsion>(serial_entity)
                .unwrap()
                .vehicle
                .stages[0]
                .engines[0]
                .state,
            EngineState::Running
        );

        let (mut parallel, parallel_entity) = lifecycle_app(true);
        parallel.world_mut().run_schedule(FixedUpdate);
        let propulsion = parallel
            .world()
            .get::<RocketPropulsion>(parallel_entity)
            .unwrap();
        assert_eq!(propulsion.vehicle.stages[0].engines[0].ignition_count, 1);
        let booster = &propulsion
            .vehicle
            .parallel_boosters
            .as_ref()
            .unwrap()
            .stage
            .engines[0];
        assert_eq!(booster.state, EngineState::Running);
        assert_eq!(booster.ignition_count, 1);
    }
}

#[cfg(test)]
fn test_ephemeris_snapshot() -> EphemerisSnapshot {
    let earth_mass_kg = PlanetFactory::create_by_name("Earth").unwrap().mass_kg;
    EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
        Vec::new(),
        vec![test_earth_orientation()],
        vec![(NaifBodyId::EARTH, gravitational_parameter(earth_mass_kg))],
    )
}

#[cfg(test)]
fn ksc_terrain_coordinates() -> (f64, f64) {
    let earth = PlanetFactory::create_by_name("Earth").expect("Earth exists");
    crate::domain::services::reference_frames::geodetic_to_terrain_lat_lon(
        &crate::domain::value_objects::launch_site_coordinates::LaunchSiteCoordinates::default(),
        &earth,
    )
}

#[cfg(test)]
mod ground_contact_tests {
    use super::*;
    use crate::domain::entities::rocket::{
        EngineState, Rocket, RocketEngine, RocketStage, ThrustReference,
    };
    use crate::domain::services::landing_gear::{LandingGear, LandingGearSpec};
    use crate::domain::services::reference_frames::{
        planet_inertial_to_body_fixed, surface_velocity_in_planet_inertial,
        terrain_lat_lon_to_body_fixed,
    };
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::domain::services::terrain_collision::{radial_direction, GroundContact};
    use crate::domain::value_objects::launch_site_coordinates::LaunchSiteCoordinates;
    use crate::infrastructure::bevy_adapters::entity_components::{PlanetComponent, PlanetTerrain};
    use crate::infrastructure::bevy_adapters::rocket::components::TerrainCollisionState;
    use crate::infrastructure::bevy_adapters::rocket::contact::{
        advance_topple, apply_contact_specific_force, deploy_landing_legs, resolve_ground_contact,
    };
    use crate::infrastructure::bevy_adapters::rocket::dynamics::{
        accumulate_forces, integrate_6dof,
    };
    use crate::infrastructure::bevy_adapters::rocket::lifecycle::{
        apply_relaunch_requests, RelaunchCommandQueue,
    };
    use crate::infrastructure::bevy_adapters::rocket::payload::{
        AttachedPayload, DeployedPayload, PayloadDeployed,
    };
    use crate::infrastructure::bevy_adapters::rocket::telemetry::FlightRecorder;
    use bevy::math::DQuat;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    const EARTH_RADIUS_M: f64 = 6_371_000.0;
    const DT: f64 = 1.0 / 64.0;
    const G0: f64 = 9.80665;

    /// One-engine test vehicle with a sea-level rated thrust, +Y body axis.
    fn test_vehicle(rated_thrust_kn: f32) -> Rocket {
        Rocket {
            name: "Test".into(),
            diameter_m: 1.0,
            height_m: 10.0,
            stages: vec![RocketStage {
                name: "S1".into(),
                diameter_m: 1.0,
                height_m: 10.0,
                dry_mass_kg: 400.0,
                propellant_mass_kg: 600.0,
                recovery_propellant_reserve_kg: None,
                landing_gear: None,
                grid_fins: None,
                fairing_dry_mass_kg: None,
                engines: vec![RocketEngine {
                    position_m: bevy::math::Vec3::new(0.0, -5.0, 0.0),
                    thrust_axis: bevy::math::Vec3::Y,
                    isp_sea_level: 250.0,
                    isp_vacuum: 300.0,
                    gimbal_range_deg: 0.0,
                    rated_thrust_kn,
                    thrust_reference: ThrustReference::SeaLevel,
                    throttle_min: 0.0,
                    throttle_max: 1.0,
                    max_ignitions: 2,
                    ignition_count: 1,
                    state: EngineState::Running,
                }],
            }],
            parallel_boosters: None,
        }
    }

    /// Spawn a rocket standing exactly on the terrain at (lat, lon), plus the
    /// Earth planet entity, and run only the tail of the fixed pipeline:
    /// force writer → accumulate → integrate → ground contact.
    fn pad_app(throttle: f32, rated_thrust_kn: f32) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_rocket_messages(&mut app);
        app.insert_resource(SimulationTime::new(DT));
        app.insert_resource(test_ephemeris_snapshot());
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            DT,
        )));

        let planet =
            crate::domain::services::planet_factory::PlanetFactory::create_by_name("Earth")
                .expect("Earth exists");
        app.world_mut().spawn((
            PlanetComponent {
                domain_planet: planet,
                material: Handle::default(),
                has_texture: false,
                base_reflectance: 1.0,
                base_roughness: 1.0,
            },
            PlanetTerrain {
                source: std::sync::Arc::new(super::ascent_pipeline_tests::PadPinnedTerrain::new(
                    super::ascent_pipeline_tests::KSC_BASELINE_LAUNCH_HEIGHT_M,
                    ksc_terrain_coordinates().0,
                    ksc_terrain_coordinates().1,
                )),
            },
        ));

        let pin_terrain = || {
            super::ascent_pipeline_tests::PadPinnedTerrain::new(
                super::ascent_pipeline_tests::KSC_BASELINE_LAUNCH_HEIGHT_M,
                ksc_terrain_coordinates().0,
                ksc_terrain_coordinates().1,
            )
        };
        let source: std::sync::Arc<dyn crate::domain::services::terrain_source::TerrainSource> =
            std::sync::Arc::new(pin_terrain());
        let (lat, lon) = ksc_terrain_coordinates();
        let h = source.height_m(lat, lon);
        let up = radial_direction(lat, lon);
        let surface_radius = EARTH_RADIUS_M + h;

        let vehicle = test_vehicle(rated_thrust_kn);
        let propellant: Vec<f64> = vehicle
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();
        let (inertia, com) =
            crate::domain::services::rocket_dynamics::rocket_inertia_tensor(1000.0, 0.0, 0.5, 10.0);
        app.world_mut().spawn((
            RocketPhysicsState {
                dynamics: RocketDynamicsState::new(
                    up * (surface_radius + 5.0),
                    DVec3::ZERO,
                    DQuat::from_rotation_arc(DVec3::Y, up),
                    1000.0,
                    inertia,
                    com,
                ),
            },
            RocketGeometry {
                radius_m: 0.5,
                height_m: 10.0,
                lower_extent_y_m: -5.0,
            },
            RocketPropulsion {
                vehicle,
                active_stage: 0,
                propellant_remaining_kg: propellant,
                booster_attachment: BoosterAttachmentState::Detached,
                throttle,
                gimbal_pitch_rad: 0.0,
                gimbal_yaw_rad: 0.0,
                time_since_separation_s: 10.0,
                ullage_settle_time_s: 2.0,
                separations_count: 0,
                attached_payload_kg: 0.0,
            },
            TerrainCollisionState::default(),
            GroundRest { active: true },
            TipOverState::default(),
            LandingScorecard::default(),
            RocketAutopilot::default(),
            FlightRecorder::new(64, 1.0),
            RocketMissionState::PreLaunch,
            GravityAcceleration { value: -up * G0 },
            ForceAccumulator::default(),
            TorqueAccumulator::default(),
            RocketPlanetBinding {
                planet_name: CelestialBodyId::earth(),
            },
        ));
        let pad_entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).expect("pad rocket was just spawned")
        };
        app.world_mut().entity_mut(pad_entity).insert((
            SpecificForceAcceleration::default(),
            PreContactVelocity::default(),
        ));

        // Mirror production force writers: non-gravity forces only —
        // accumulate_forces contributes the single gravity term.
        fn write_flight_forces(
            mut query: Query<(
                &RocketPhysicsState,
                &RocketPropulsion,
                &mut ForceAccumulator,
            )>,
        ) {
            for (rocket, propulsion, mut force) in query.iter_mut() {
                if let Some(stage) = propulsion.vehicle.stages.get(propulsion.active_stage) {
                    let (body_thrust, _) =
                        stage_thrust_body(&stage.engines, propulsion.throttle, 0.0);
                    force.add_force_n(rocket.dynamics.orientation * body_thrust);
                }
            }
        }
        app.add_systems(
            FixedUpdate,
            (
                write_flight_forces,
                accumulate_forces,
                integrate_6dof,
                resolve_ground_contact,
                apply_contact_specific_force,
            )
                .chain(),
        );
        app
    }

    /// Pad hold is real physics now: a throttled-down vehicle must stay pinned
    /// to the pad instead of sinking under accumulated gravity.
    #[test]
    fn pad_hold_survives_gravity_without_sinking() {
        let mut app = pad_app(0.0, 20.0);

        for _ in 0..96 {
            app.update();
        }

        let world = app.world_mut();
        let mut q = world.query::<(&RocketPhysicsState, &GroundRest, &TerrainCollisionState)>();
        let (rocket, rest, collision) = q.single(world).unwrap();

        assert!(rest.active, "vehicle must still be resting on the pad");
        // The fixture pins its pad; read that pad, not the raw Earth source.
        let h = super::ascent_pipeline_tests::KSC_BASELINE_LAUNCH_HEIGHT_M;
        let expected_r = EARTH_RADIUS_M + h + 5.0;
        assert!(
            (rocket.dynamics.position_m.length() - expected_r).abs() < 0.05,
            "position drifted off the pad: |r|={}",
            rocket.dynamics.position_m.length()
        );
        assert!(
            rocket.dynamics.velocity_mps.length() < 0.5,
            "residual velocity too large: {}",
            rocket.dynamics.velocity_mps.length()
        );
        assert_eq!(collision.ground_contact, GroundContact::Landed);
    }

    /// Regression: a stationary accelerometer on the pad must read 1 g. The
    /// contact constraint is a velocity change, not a force in the accumulator,
    /// so the specific-force sample must include the post-contact impulse.
    #[test]
    fn pad_rest_reads_one_g_specific_force() {
        let mut app = pad_app(0.0, 20.0);
        for _ in 0..96 {
            app.update();
        }

        let world = app.world_mut();
        let mut q = world.query::<(&SpecificForceAcceleration, &GroundRest)>();
        let (specific_force, rest) = q.single(world).unwrap();
        assert!(rest.active, "vehicle must still be resting on the pad");
        let g_load = specific_force.value.length() / G0;
        assert!(
            (g_load - 1.0).abs() < 1e-3,
            "pad specific force must read 1 g, got {g_load} g ({:?})",
            specific_force.value
        );
        // The support force points away from the body, not into the ground.
        assert!(
            specific_force.value.dot(radial_direction(
                ksc_terrain_coordinates().0,
                ksc_terrain_coordinates().1
            )) > 0.0,
            "support specific force must point upward"
        );
    }

    #[test]
    fn prelaunch_vehicle_remains_at_its_rotating_launch_site() {
        let mut app = pad_app(0.0, 20.0);
        let launch_site = LaunchSiteCoordinates::default();
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        {
            let world = app.world_mut();
            world.entity_mut(entity).insert(launch_site.clone());
            let mut rocket = world.get_mut::<RocketPhysicsState>(entity).unwrap();
            rocket.dynamics.velocity_mps = DVec3::new(500.0, -100.0, 250.0);
            rocket.dynamics.angular_velocity_radps = DVec3::new(0.1, 0.2, 0.3);
        }

        for _ in 0..96 {
            app.update();
        }

        let orientation = test_earth_orientation();
        let world = app.world_mut();
        let rocket = world.get::<RocketPhysicsState>(entity).unwrap();
        let position_bf = planet_inertial_to_body_fixed(rocket.dynamics.position_m, &orientation);
        let (pad_latitude_deg, pad_longitude_deg) = ksc_terrain_coordinates();
        let expected_direction_bf =
            terrain_lat_lon_to_body_fixed(pad_latitude_deg, pad_longitude_deg);
        let expected_surface_velocity =
            surface_velocity_in_planet_inertial(rocket.dynamics.position_m, &orientation);

        // Launch sites are terrain sites: the pad sits on the terrain-radial
        // direction, not on the ellipsoid-normal direction produced by
        // evaluating `geodetic_to_body_fixed` at the site's terrain altitude.
        let direction_error = (position_bf.normalize() - expected_direction_bf).length();
        assert!(
            direction_error < 1.0e-12,
            "pre-launch position drifted away from the launch site by {direction_error} rad"
        );
        let height_above_base_m = position_bf.length()
            - (EARTH_RADIUS_M + super::ascent_pipeline_tests::KSC_BASELINE_LAUNCH_HEIGHT_M);
        assert!(
            (height_above_base_m - 5.0).abs() < 1.0e-6,
            "pre-launch stack center should sit half-height above the pinned pad, got {height_above_base_m} m"
        );
        assert!(
            (rocket.dynamics.velocity_mps - expected_surface_velocity).length() < 1e-9,
            "pre-launch velocity must match the rotating launch pad"
        );
        assert!(
            rocket.dynamics.angular_velocity_radps.length() < 1e-12,
            "pre-launch vehicle must not rotate on the pad"
        );
    }

    /// Takeoff from resting contact: throttle above TWR 1 releases the
    /// constraint and the vehicle climbs.
    #[test]
    fn takeoff_releases_rest_and_climbs() {
        let mut app = pad_app(1.0, 200.0);
        let start_r;

        {
            let world = app.world_mut();
            let mut q = world.query::<&RocketPhysicsState>();
            start_r = q.single(world).unwrap().dynamics.position_m.length();
        }

        for _ in 0..128 {
            app.update();
        }

        let world = app.world_mut();
        let mut q = world.query::<(&RocketPhysicsState, &GroundRest, &RocketMissionState)>();
        let (rocket, rest, mission) = q.single(world).unwrap();

        assert!(!rest.active, "constraint must release above TWR 1");
        assert!(
            rocket.dynamics.position_m.length() > start_r + 1.0,
            "vehicle did not climb: Δr={}",
            rocket.dynamics.position_m.length() - start_r
        );
        assert_ne!(
            *mission,
            RocketMissionState::Crashed,
            "liftoff must not be judged a crash"
        );
    }

    /// Deployed landing gear absorb a gentle touchdown through strut
    /// compression instead of the rigid point-contact snap.
    #[test]
    #[cfg(feature = "dem")]
    fn deployed_legs_absorb_touchdown_softly() {
        let surface_r;
        let mut app = {
            let mut app = pad_app(0.0, 20.0); // engines off
            let world = app.world_mut();
            let h = super::ascent_pipeline_tests::KSC_BASELINE_LAUNCH_HEIGHT_M;
            surface_r = EARTH_RADIUS_M + h;

            let (entity, up, mass_kg, inertia_body, com) = {
                let mut q = world.query::<(Entity, &RocketPhysicsState)>();
                let (entity, rocket) = q.single(world).unwrap();
                let up = rocket.dynamics.position_m.normalize();
                (
                    entity,
                    up,
                    rocket.dynamics.mass_kg,
                    rocket.dynamics.inertia_body,
                    rocket.dynamics.center_of_mass_m,
                )
            };
            // Start airborne 2 m above the pad, descending at 2 m/s, gear
            // down, released from the pad hold. A terminal verdict must wait
            // until this descent crosses the sampled contact plane.
            world.entity_mut(entity).insert(RocketPhysicsState {
                dynamics: RocketDynamicsState::new(
                    up * (surface_r + 7.0),
                    -up * 2.0,
                    DQuat::from_rotation_arc(DVec3::Y, up),
                    mass_kg,
                    inertia_body,
                    com,
                ),
            });
            world.get_mut::<GroundRest>(entity).unwrap().active = false;
            world
                .get_mut::<RocketPhysicsState>(entity)
                .unwrap()
                .dynamics
                .angular_velocity_radps = DVec3::new(0.03, -0.02, 0.01);
            // Gear down: pre-latch deployment (the latch itself is covered
            // by domain tests; this test exercises the contact path).
            let gear = LandingGear::new(
                LandingGearSpec {
                    count: 4,
                    base_radius_m: 4.5,
                    stroke_m: 3.0,
                    max_landing_mass_kg: Some(2_000.0),
                    deploy_altitude_m: 100.0,
                },
                1_000.0, // gross vehicle mass of this test vehicle
            );
            let mut legs = LandingLegs::new(gear);
            legs.deployment.deployed = true;
            world.entity_mut(entity).insert(legs);
            app
        };

        // The first Update initializes the manual fixed clock; the second
        // performs the first 1/64 s simulation tick.
        app.update();
        app.update();
        {
            let world = app.world_mut();
            let mut q = world.query::<(&GroundRest, &LandingScorecard)>();
            let (rest, scorecard) = q.single(world).unwrap();
            assert!(
                !rest.active,
                "vehicle must not land while still above terrain"
            );
            assert!(
                !scorecard.recorded,
                "touchdown must wait for the contact plane"
            );
        }
        for _ in 0..510 {
            app.update();
        }

        let world = app.world_mut();
        let mut q = world.query::<(
            &RocketPhysicsState,
            &GroundRest,
            &RocketMissionState,
            &LandingLegs,
            &LandingScorecard,
        )>();
        let (rocket, rest, mission, legs, scorecard) = q.single(world).unwrap();

        assert!(rest.active, "must be resting on gear");
        assert_ne!(*mission, RocketMissionState::Crashed);
        assert!(scorecard.recorded, "touchdown must be recorded");
        assert!(
            scorecard.touchdown_vertical_speed_mps > 0.0
                && scorecard.touchdown_vertical_speed_mps <= 5.0,
            "scorecard descent {} exceeds the accepted gear touchdown limit",
            scorecard.touchdown_vertical_speed_mps
        );
        assert!(
            scorecard.leg_compression_peak_m > 0.0
                && scorecard.leg_compression_peak_m <= legs.gear.spec.stroke_m,
            "compression peak {} outside (0, stroke]",
            scorecard.leg_compression_peak_m
        );
        assert!(
            legs.compression_m > 0.0 && legs.compression_m <= legs.gear.spec.stroke_m,
            "strut compression {} outside (0, stroke]",
            legs.compression_m
        );
        // Soft contact: the hull rides below the point-contact radius by at
        // most one stroke (documented approximation).
        let lower_contact_radius_m = (rocket.dynamics.position_m
            + rocket.dynamics.orientation * DVec3::NEG_Y * 5.0)
            .length();
        let sink = surface_r - lower_contact_radius_m;
        assert!(
            sink >= -0.5 && sink <= legs.gear.spec.stroke_m + 0.5,
            "sink depth {sink} m outside strut range"
        );
        assert!(
            rocket.dynamics.velocity_mps.length() < 0.3,
            "not settled: {}",
            rocket.dynamics.velocity_mps.length()
        );
        assert!(
            rocket.dynamics.angular_velocity_radps.length() < 1e-12,
            "supported landing must not retain free angular motion"
        );
    }

    #[test]
    fn deployed_gear_contact_does_not_inject_rotational_velocity_into_translation() {
        let mut app = pad_app(0.0, 20.0);
        // Let the first Update initialize the manual fixed clock so the next
        // Update runs exactly one fixed tick.
        app.update();
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        let gear = LandingGear::new(
            LandingGearSpec {
                count: 4,
                base_radius_m: 4.5,
                stroke_m: 3.0,
                max_landing_mass_kg: Some(1_000.0),
                deploy_altitude_m: 100.0,
            },
            1_000.0,
        );
        let mut legs = LandingLegs::new(gear);
        legs.deployment.deployed = true;
        let world = app.world_mut();
        world.entity_mut(entity).insert(legs);
        let up = world
            .get::<RocketPhysicsState>(entity)
            .unwrap()
            .dynamics
            .position_m
            .normalize();
        // A spinning resting vehicle has a contact-point velocity ω × r even
        // while its center of mass is stationary. The gear step must convert
        // the corrected contact velocity back to the body origin by removing
        // that lever-arm term instead of turning it into sideways drift.
        world
            .get_mut::<RocketPhysicsState>(entity)
            .unwrap()
            .dynamics
            .angular_velocity_radps = DVec3::X * 0.5;

        app.update();

        let rocket = app
            .world()
            .get::<RocketPhysicsState>(entity)
            .expect("rocket state survives contact");
        let velocity = rocket.dynamics.velocity_mps;
        let radial_speed = velocity.dot(up);
        let tangential_speed = (velocity - up * radial_speed).length();
        assert!(
            tangential_speed < 0.05,
            "deployed gear converted ω×r into translation: tangential {tangential_speed} m/s, velocity {velocity:?}"
        );
    }

    #[test]
    fn landing_gear_rating_failure_is_a_crash() {
        let mut app = pad_app(0.0, 20.0);
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        let gear = LandingGear::new(
            LandingGearSpec {
                count: 4,
                base_radius_m: 4.5,
                stroke_m: 3.0,
                max_landing_mass_kg: Some(500.0),
                deploy_altitude_m: 100.0,
            },
            1_000.0,
        );
        let mut legs = LandingLegs::new(gear);
        legs.deployment.deployed = true;
        let world = app.world_mut();
        world.entity_mut(entity).insert(legs);
        *world.get_mut::<RocketMissionState>(entity).unwrap() = RocketMissionState::Landing;
        world.get_mut::<GroundRest>(entity).unwrap().active = false;

        // The first Update initializes the manual fixed clock; the second
        // performs the first 1/64 s simulation tick.
        app.update();
        app.update();

        let world = app.world();
        assert_eq!(
            *world.get::<RocketMissionState>(entity).unwrap(),
            RocketMissionState::Crashed,
            "a vehicle above its configured landing-gear mass rating must not land"
        );
        assert_eq!(
            world
                .get::<TerrainCollisionState>(entity)
                .unwrap()
                .ground_contact,
            GroundContact::Crash
        );
    }

    /// A wreck that keeps penetrating the sampled surface must publish its
    /// terminal crash once, not once per fixed tick.
    #[test]
    fn a_crashed_wreck_emits_exactly_one_crash_event() {
        #[derive(Resource, Default)]
        struct CrashCount(usize);
        fn count_crashes(mut reader: MessageReader<CrashEvent>, mut count: ResMut<CrashCount>) {
            count.0 += reader.read().count();
        }

        let mut app = pad_app(0.0, 20.0);
        app.init_resource::<CrashCount>();
        app.add_systems(Update, count_crashes);
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        let mut legs = LandingLegs::new(LandingGear::new(
            LandingGearSpec {
                count: 4,
                base_radius_m: 4.5,
                stroke_m: 3.0,
                max_landing_mass_kg: Some(500.0),
                deploy_altitude_m: 100.0,
            },
            1_000.0,
        ));
        legs.deployment.deployed = true;
        let world = app.world_mut();
        world.entity_mut(entity).insert(legs);
        *world.get_mut::<RocketMissionState>(entity).unwrap() = RocketMissionState::Landing;
        world.get_mut::<GroundRest>(entity).unwrap().active = false;

        for _ in 0..12 {
            app.update();
        }
        assert_eq!(
            *app.world().get::<RocketMissionState>(entity).unwrap(),
            RocketMissionState::Crashed
        );
        assert_eq!(
            app.world().resource::<CrashCount>().0,
            1,
            "a wreck must publish one terminal crash, not one per fixed tick"
        );
    }

    /// Relaunch (Phase 14): one command restores a flown, drained vehicle to
    /// a fresh pad state and clears its jettisoned debris.
    #[test]
    fn relaunch_restores_fresh_rotating_pad_state() {
        let mut app = pad_app(0.0, 20.0);
        app.init_resource::<RelaunchCommandQueue>();
        app.add_systems(FixedUpdate, apply_relaunch_requests);

        let debris_entity;
        let rocket_entity;
        {
            let world = app.world_mut();
            let mut q = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            rocket_entity = q.single(world).unwrap();

            debris_entity = world
                .spawn(SpentStage {
                    parent_rocket: rocket_entity,
                    kind: SpentStageKind::Booster,
                })
                .id();
        }

        {
            // Fly the vehicle into a post-flight state: stage 2 active,
            // tanks empty, airborne, landed mission, gear down.
            let world = app.world_mut();
            let mut state = world.get_mut::<RocketPhysicsState>(rocket_entity).unwrap();
            state.dynamics.position_m += DVec3::X * 1_000.0;
            state.dynamics.velocity_mps = DVec3::new(50.0, -10.0, 0.0);
            let mut propulsion = world.get_mut::<RocketPropulsion>(rocket_entity).unwrap();
            propulsion.vehicle.stages[0].fairing_dry_mass_kg = Some(25.0);
            propulsion.propellant_remaining_kg = vec![0.0, 0.0];
            propulsion.active_stage = 1;
            propulsion.separations_count = 1;
            propulsion.throttle = 0.4;
            propulsion.attached_payload_kg = 0.0;
            let engine = &mut propulsion.vehicle.stages[0].engines[0];
            engine.max_ignitions = 2;
            engine.ignition_count = 2;
            engine.state = EngineState::Depleted;
            let mut mission = world.get_mut::<RocketMissionState>(rocket_entity).unwrap();
            *mission = RocketMissionState::Landed;
            world
                .entity_mut(rocket_entity)
                .insert(LaunchSiteCoordinates::default());
            world
                .entity_mut(rocket_entity)
                .insert(InitialPayloadFairing { dry_mass_kg: 25.0 });
        }

        app.world_mut()
            .resource_mut::<RelaunchCommandQueue>()
            .0
            .push(rocket_entity);

        app.update();
        app.update();
        app.world_mut().flush();

        let world = app.world_mut();
        assert!(
            world.get_entity(debris_entity).is_err(),
            "jettisoned debris must be despawned"
        );
        let mut q = world.query::<(
            &RocketPhysicsState,
            &RocketPropulsion,
            &RocketMissionState,
            &GroundRest,
        )>();
        let (rocket, propulsion, mission, rest) = q.single(world).unwrap();

        assert_eq!(*mission, RocketMissionState::PreLaunch);
        assert!(rest.active, "pad-hold must re-engage");
        assert_eq!(propulsion.active_stage, 0);
        assert_eq!(propulsion.separations_count, 0);
        assert_eq!(propulsion.throttle, 0.0);
        assert_eq!(propulsion.attached_payload_kg, 25.0);
        assert_eq!(
            world
                .get::<PayloadFairing>(rocket_entity)
                .expect("relaunch restores one attached fairing")
                .dry_mass_kg,
            25.0
        );
        for stage in &propulsion.vehicle.stages {
            for engine in &stage.engines {
                assert_eq!(engine.state, EngineState::Off);
                assert_eq!(engine.ignition_count, 0);
            }
        }
        for (stage, remaining) in propulsion
            .vehicle
            .stages
            .iter()
            .zip(&propulsion.propellant_remaining_kg)
        {
            assert!((remaining - f64::from(stage.propellant_mass_kg)).abs() < 1e-3);
        }
        let expected_surface_velocity = surface_velocity_in_planet_inertial(
            rocket.dynamics.position_m,
            &test_earth_orientation(),
        );
        assert!(
            (rocket.dynamics.velocity_mps - expected_surface_velocity).length() < 1e-9,
            "a KSC-equivalent relaunch must co-move with its rotating pad"
        );
        assert!(
            (400.0..420.0).contains(&rocket.dynamics.velocity_mps.length()),
            "the reset velocity must preserve KSC's inertial surface speed"
        );
        assert!(
            (rocket.dynamics.mass_kg
                - (propulsion.vehicle.total_mass_kg() + propulsion.attached_payload_kg) as f64)
                .abs()
                < 1e-6,
            "dynamics mass must match the refueled vehicle inventory"
        );
    }

    #[test]
    fn relaunch_reattaches_a_deployed_payload_and_restores_stage_mass() {
        let mut app = pad_app(0.0, 20.0);
        app.init_resource::<RelaunchCommandQueue>();
        app.add_systems(FixedUpdate, apply_relaunch_requests);

        let rocket_entity = {
            let world = app.world_mut();
            world
                .query_filtered::<Entity, With<RocketPhysicsState>>()
                .single(world)
                .unwrap()
        };
        let original_dry_mass_kg = app
            .world()
            .get::<RocketPropulsion>(rocket_entity)
            .unwrap()
            .vehicle
            .stages[0]
            .dry_mass_kg;
        let payload_entity = app.world_mut().spawn(DeployedPayload).id();
        {
            let world = app.world_mut();
            let mut propulsion = world.get_mut::<RocketPropulsion>(rocket_entity).unwrap();
            propulsion.vehicle.stages[0].dry_mass_kg -= 400.0;
            propulsion.active_stage = 0;
            world.entity_mut(rocket_entity).insert(PayloadDeployed {
                mass_kg: 400.0,
                stage_index: 0,
            });
        }

        app.world_mut()
            .resource_mut::<RelaunchCommandQueue>()
            .0
            .push(rocket_entity);
        app.update();
        app.update();
        app.world_mut().flush();

        let world = app.world();
        let propulsion = world.get::<RocketPropulsion>(rocket_entity).unwrap();
        assert!(
            (propulsion.vehicle.stages[0].dry_mass_kg - original_dry_mass_kg).abs() < 1.0e-3,
            "relaunch must restore the payload mass to the stage"
        );
        assert!(
            world
                .get::<AttachedPayload>(rocket_entity)
                .is_some_and(|payload| (payload.mass_kg - 400.0).abs() < 1.0e-9),
            "the payload must be attached again"
        );
        assert!(world.get::<PayloadDeployed>(rocket_entity).is_none());
        assert!(
            world.get_entity(payload_entity).is_err(),
            "the released payload entity must be despawned"
        );
    }

    #[test]
    fn relaunch_restores_only_the_first_active_stage_gear() {
        let mut app = pad_app(0.0, 20.0);
        app.init_resource::<RelaunchCommandQueue>();
        app.add_systems(FixedUpdate, apply_relaunch_requests);
        let rocket_entity = {
            let world = app.world_mut();
            world
                .query_filtered::<Entity, With<RocketPhysicsState>>()
                .single(world)
                .unwrap()
        };

        let vehicle = Rocket::falcon9_test_fixture();
        let expected_gear = vehicle.stages[0].landing_gear.expect("stage 1 has gear");
        let stale_upper_gear = LandingGearSpec {
            count: 4,
            base_radius_m: 1.0,
            stroke_m: 1.0,
            max_landing_mass_kg: Some(1_000.0),
            deploy_altitude_m: 50.0,
        };
        {
            let world = app.world_mut();
            let mut propulsion = world.get_mut::<RocketPropulsion>(rocket_entity).unwrap();
            propulsion.vehicle = vehicle;
            propulsion.active_stage = 1;
            propulsion.propellant_remaining_kg = vec![0.0, 0.0];
            propulsion.separations_count = 1;
            world
                .entity_mut(rocket_entity)
                .insert(LandingLegs::new(LandingGear::new(
                    stale_upper_gear,
                    1_000.0,
                )));
        }
        app.world_mut()
            .resource_mut::<RelaunchCommandQueue>()
            .0
            .push(rocket_entity);

        app.update();
        app.update();

        let world = app.world();
        let propulsion = world.get::<RocketPropulsion>(rocket_entity).unwrap();
        let legs = world.get::<LandingLegs>(rocket_entity).unwrap();
        assert_eq!(propulsion.active_stage, 0);
        assert_eq!(legs.gear.spec, expected_gear);
        assert_ne!(legs.gear.spec, stale_upper_gear);
    }

    /// Phase 17 scenario `tip_over` (app-level wiring): a resting vehicle
    /// tilted beyond its critical angle must arm the topple model inside
    /// GroundContact, fall under gravity, and end Crashed exactly once.
    /// The domain pendulum is covered by landing_gear tests; this pins the
    /// arm → advance → mission-lost pipeline ordering.
    #[test]
    fn leaning_past_critical_angle_topples_to_crashed() {
        let mut app = pad_app(0.0, 20.0);
        // Production order: contact first, topple advance after it.
        app.add_systems(FixedUpdate, advance_topple.after(resolve_ground_contact));

        let rocket_entity = {
            let world = app.world_mut();
            let mut q = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            q.single(world).unwrap()
        };
        {
            // Tilt 30 deg about Z: well past the gear-less critical angle
            // (atan(0.6 m base / ~5 m com height) ≈ 7 deg for this vehicle).
            let world = app.world_mut();
            let up = world
                .get::<RocketPhysicsState>(rocket_entity)
                .unwrap()
                .dynamics
                .position_m
                .normalize();
            let upright = DQuat::from_rotation_arc(DVec3::Y, up);
            let leaned = upright * DQuat::from_rotation_z(30.0_f64.to_radians());
            let mut state = world.get_mut::<RocketPhysicsState>(rocket_entity).unwrap();
            state.dynamics.orientation = leaned;
            state.dynamics.angular_velocity_radps = DVec3::ZERO;
        }

        // The fall from 30 deg to 90 deg at g=9.81, l≈5 m takes a few
        // seconds; run well past that.
        for _ in 0..1_500 {
            app.update();
        }

        let world = app.world_mut();
        let mut q = world.query::<(&TipOverState, &RocketMissionState)>();
        let (tip_over, mission) = q.single(world).unwrap();
        assert!(
            tip_over.fall.is_some() || *mission == RocketMissionState::Crashed,
            "topple never armed"
        );
        assert_eq!(*mission, RocketMissionState::Crashed);
        drop(q);
        // Once crashed it stays crashed (one-way transition).
        for _ in 0..64 {
            app.update();
        }
        let world = app.world_mut();
        let mut q = world.query::<&RocketMissionState>();
        assert_eq!(*q.single(world).unwrap(), RocketMissionState::Crashed);
    }

    /// Phase 17 scenario `gear_deployment_gate` (app-level wiring): an
    /// undeployed descending vehicle must latch its legs when passing the
    /// radar-altitude gate with negative vertical speed — and only then.
    #[test]
    fn descending_through_gate_deploys_landing_legs() {
        let mut app = pad_app(0.0, 20.0);
        app.add_systems(
            FixedUpdate,
            (deploy_landing_legs, resolve_ground_contact).chain(),
        );

        let surface_r = {
            let world = app.world_mut();
            let mut q = world.query::<&RocketPhysicsState>();
            let rocket = q.single(world).unwrap();
            rocket.dynamics.position_m.length()
        };

        let rocket_entity = {
            let world = app.world_mut();
            let mut q = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            q.single(world).unwrap()
        };
        {
            // Airborne 150 m above the pad, descending slowly; legs present
            // but NOT deployed, gate at 100 m. TerrainCollisionState is
            // initialized consistently (radar 150 m) because in production
            // GroundContact has already sampled the surface before the
            // descent begins.
            let world = app.world_mut();
            let up = world
                .get::<RocketPhysicsState>(rocket_entity)
                .unwrap()
                .dynamics
                .position_m
                .normalize();
            world.entity_mut(rocket_entity).insert(RocketPhysicsState {
                dynamics: RocketDynamicsState::new(
                    up * (surface_r + 150.0),
                    -up * 5.0,
                    DQuat::from_rotation_arc(DVec3::Y, up),
                    1_000.0,
                    bevy::math::DMat3::from_diagonal(DVec3::splat(1e4)),
                    DVec3::ZERO,
                ),
            });
            world
                .entity_mut(rocket_entity)
                .insert(TerrainCollisionState {
                    radar_altitude_m: 150.0,
                    ..TerrainCollisionState::default()
                });
            // Release the pad hold so the vehicle actually descends.
            world.get_mut::<GroundRest>(rocket_entity).unwrap().active = false;
            let gear = LandingGear::new(
                LandingGearSpec {
                    count: 4,
                    base_radius_m: 4.5,
                    stroke_m: 3.0,
                    max_landing_mass_kg: Some(2_000.0),
                    deploy_altitude_m: 100.0,
                },
                1_000.0,
            );
            world
                .entity_mut(rocket_entity)
                .insert(LandingLegs::new(gear));
        }

        // Above the gate nothing may deploy.
        for _ in 0..32 {
            app.update();
        }
        {
            let world = app.world_mut();
            let legs = world.get::<LandingLegs>(rocket_entity).unwrap();
            assert!(!legs.deployment.deployed, "deployed above the gate");
        }

        // Fall through the gate (150 m at 5 m/s ≈ 10 s); latch must trip.
        for _ in 0..800 {
            app.update();
        }
        let world = app.world_mut();
        let legs = world.get::<LandingLegs>(rocket_entity).unwrap();
        assert!(legs.deployment.deployed, "gate crossing must deploy legs");
    }
}

/// Recovery regression coverage uses the real fixed-tick guidance, control,
/// actuation, thrust, integration, and contact systems. The stages start from
/// finite descent states; neither test writes a Transform or forces a mission
/// completion verdict.
#[cfg(test)]
mod recovery_pipeline_tests {
    use super::*;
    use crate::domain::entities::rocket::{
        EngineState, Rocket, RocketEngine, RocketStage, ThrustReference,
    };
    use crate::domain::services::guidance::AutopilotMode;
    use crate::domain::services::recovery::{DroneShip as DomainDroneShip, StationKeeper};
    use crate::domain::services::rocket_dynamics::{rocket_inertia_tensor, RocketDynamicsState};
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::domain::services::terrain_collision::radial_direction;
    use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
    use crate::infrastructure::bevy_adapters::entity_components::{PlanetComponent, PlanetTerrain};
    use crate::infrastructure::bevy_adapters::rocket::contact::resolve_ground_contact;
    use crate::infrastructure::bevy_adapters::rocket::control::{actuation_system, control_system};
    use crate::infrastructure::bevy_adapters::rocket::dynamics::{
        accumulate_forces, integrate_6dof,
    };
    use crate::infrastructure::bevy_adapters::rocket::guidance::{
        guidance_system, update_drone_ship_landing_targets,
    };
    use crate::infrastructure::bevy_adapters::rocket::propulsion::{
        propulsion_consumption, propulsion_thrust,
    };
    use crate::infrastructure::bevy_adapters::rocket::recovery::{
        resolve_drone_ship_deck_contact, station_keep_drone_ships,
    };
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    const EARTH_RADIUS_M: f64 = 6_371_000.0;
    const DT: f64 = 1.0 / 64.0;

    fn recovery_stage() -> Rocket {
        Rocket {
            name: "Recovery test stage".into(),
            diameter_m: 1.0,
            height_m: 10.0,
            stages: vec![RocketStage {
                name: "Booster".into(),
                diameter_m: 1.0,
                height_m: 10.0,
                dry_mass_kg: 400.0,
                propellant_mass_kg: 600.0,
                recovery_propellant_reserve_kg: None,
                landing_gear: None,
                grid_fins: None,
                fairing_dry_mass_kg: None,
                engines: vec![RocketEngine {
                    position_m: bevy::math::Vec3::new(0.0, -5.0, 0.0),
                    thrust_axis: bevy::math::Vec3::Y,
                    isp_sea_level: 250.0,
                    isp_vacuum: 300.0,
                    gimbal_range_deg: 4.0,
                    rated_thrust_kn: 20.0,
                    thrust_reference: ThrustReference::SeaLevel,
                    throttle_min: 0.0,
                    throttle_max: 1.0,
                    max_ignitions: 3,
                    ignition_count: 1,
                    state: EngineState::Running,
                }],
            }],
            parallel_boosters: None,
        }
    }

    fn recovery_app(deck_altitude_m: f64) -> (App, DVec3) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_rocket_messages(&mut app);
        app.insert_resource(SimulationTime::new(DT));
        app.insert_resource(test_ephemeris_snapshot());
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            DT,
        )));

        let planet =
            crate::domain::services::planet_factory::PlanetFactory::create_by_name("Earth")
                .expect("Earth exists");
        let terrain = PlanetTerrain {
            source: std::sync::Arc::new(super::ascent_pipeline_tests::PadPinnedTerrain::new(
                super::ascent_pipeline_tests::KSC_BASELINE_LAUNCH_HEIGHT_M,
                ksc_terrain_coordinates().0,
                ksc_terrain_coordinates().1,
            )),
        };
        let terrain_source = terrain.source.clone();
        app.world_mut().spawn((
            PlanetComponent {
                domain_planet: planet,
                material: Handle::default(),
                has_texture: false,
                base_reflectance: 1.0,
                base_roughness: 1.0,
            },
            terrain,
        ));

        let (lat, lon) = ksc_terrain_coordinates();
        let up = radial_direction(lat, lon);
        let terrain_surface_m = EARTH_RADIUS_M + terrain_source.height_m(lat, lon);
        let deck_center_m = up * (terrain_surface_m + deck_altitude_m);
        let vehicle = recovery_stage();
        let propellant: Vec<f64> = vehicle
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();
        let (inertia, center_of_mass_m) = rocket_inertia_tensor(400.0, 600.0, 0.5, 10.0);

        let stage = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        // Physics positions are cylinder centers. Keep the
                        // lower extent 2 m clear of the deck at test start.
                        deck_center_m + up * 7.0,
                        -up * 2.0,
                        DQuat::from_rotation_arc(DVec3::Y, up),
                        1_000.0,
                        inertia,
                        center_of_mass_m,
                    ),
                },
                RocketGeometry {
                    radius_m: 0.5,
                    height_m: 10.0,
                    lower_extent_y_m: -5.0,
                },
                RocketFlightConditions::default(),
                RocketMissionState::Landing,
                RocketPropulsion {
                    vehicle,
                    active_stage: 0,
                    propellant_remaining_kg: propellant,
                    booster_attachment: BoosterAttachmentState::Detached,
                    throttle: 0.0,
                    gimbal_pitch_rad: 0.0,
                    gimbal_yaw_rad: 0.0,
                    time_since_separation_s: 10.0,
                    ullage_settle_time_s: 0.0,
                    separations_count: 0,
                    attached_payload_kg: 0.0,
                },
            ))
            .id();
        app.world_mut().entity_mut(stage).insert((
            RocketCommands::default(),
            RocketAutopilot {
                mode: AutopilotMode::Boostback,
                target_landing_position_m: deck_center_m,
                ..Default::default()
            },
            OrbitalElements::default(),
            TerrainCollisionState::default(),
            GroundRest { active: false },
            TipOverState::default(),
            LandingScorecard::default(),
            RocketPlanetBinding {
                planet_name: CelestialBodyId::earth(),
            },
            GravityAcceleration {
                value: -up * 9.80665,
            },
            ForceAccumulator::default(),
            TorqueAccumulator::default(),
            RetroPropulsionEffect::default(),
        ));

        app.add_systems(
            FixedUpdate,
            (
                station_keep_drone_ships,
                update_drone_ship_landing_targets,
                guidance_system,
                control_system,
                actuation_system,
                propulsion_thrust,
                accumulate_forces,
                integrate_6dof,
                resolve_drone_ship_deck_contact,
                resolve_ground_contact,
                propulsion_consumption,
            )
                .chain(),
        );
        (app, deck_center_m)
    }

    #[test]
    fn rtls_recovery_stage_hands_off_and_lands_through_fixed_systems() {
        let (mut app, pad_position_m) = recovery_app(0.0);
        let stage = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };

        // The first physical tick must execute real RTLS boostback guidance and
        // hand its finite, on-target state to terminal guidance.
        app.update();
        app.update();
        assert_eq!(
            app.world().get::<RocketAutopilot>(stage).unwrap().mode,
            AutopilotMode::Landing,
            "boostback did not hand off to terminal recovery"
        );
        for _ in 0..512 {
            app.update();
        }

        let world = app.world();
        let rocket = world.get::<RocketPhysicsState>(stage).unwrap();
        let mission = world.get::<RocketMissionState>(stage).unwrap();
        let scorecard = world.get::<LandingScorecard>(stage).unwrap();
        assert_eq!(*mission, RocketMissionState::Landed);
        assert!(
            scorecard.recorded,
            "terrain contact must record recovery touchdown"
        );
        assert!(scorecard.touchdown_vertical_speed_mps <= 5.0);
        // `position_m` is the cylinder centre, and the stage's lower extent is
        // 5 m below it, so a perfectly vertical touchdown on the pad is exactly
        // 5 m from the pad point. The old strict `< 5.0` only passed because the
        // stage used to settle a few centimetres off. Allow the resting offset
        // plus a small contact tolerance.
        let miss_m = (rocket.dynamics.position_m - pad_position_m).length();
        assert!(
            miss_m <= 5.0 + 0.05,
            "RTLS stage missed its explicit recovery target by {miss_m:.3} m"
        );
    }

    /// A water arrival is a splashdown and the stage is lost; it must never be
    /// recorded as a landing just because the sampled contact point is slow.
    #[cfg(feature = "dem")]
    #[test]
    fn water_arrival_is_a_crash_not_a_landing() {
        let (mut app, _pad) = recovery_app(0.0);
        let stage = {
            let world = app.world_mut();
            world
                .query_filtered::<Entity, With<RocketPhysicsState>>()
                .single(world)
                .unwrap()
        };
        // Open Gulf water: the seabed is kilometres below the sea surface.
        let (lat, lon) = (25.53904, -88.40209);
        let up = radial_direction(lat, lon);
        let sea_level_m =
            crate::infrastructure::bevy_adapters::entity_components::PlanetTerrain::earth()
                .source
                .sea_level_height_m(lat, lon);
        {
            let world = app.world_mut();
            let mut rocket = world.get_mut::<RocketPhysicsState>(stage).unwrap();
            let mass_kg = rocket.dynamics.mass_kg;
            let inertia = rocket.dynamics.inertia_body;
            let com = rocket.dynamics.center_of_mass_m;
            rocket.dynamics = RocketDynamicsState::new(
                up * (EARTH_RADIUS_M + sea_level_m + 5.05),
                -up * 1.0,
                DQuat::from_rotation_arc(DVec3::Y, up),
                mass_kg,
                inertia,
                com,
            );
            world.get_mut::<GroundRest>(stage).unwrap().active = false;
        }
        for _ in 0..4 {
            app.update();
        }
        let world = app.world();
        let collision = world.get::<TerrainCollisionState>(stage).unwrap();
        let mission = world.get::<RocketMissionState>(stage).unwrap();
        assert!(collision.over_water, "the fixture must be over open water");
        assert_eq!(
            collision.ground_contact,
            crate::domain::services::terrain_collision::GroundContact::Crash,
            "a water arrival must be a crash, not a landing"
        );
        assert_eq!(*mission, RocketMissionState::Crashed);
    }

    #[test]
    fn deck_contact_rejects_deep_and_outside_plane_crossings() {
        for offset in [-DVec3::X * 3_353.0, DVec3::new(-0.1, 20.0, 20.0)] {
            let (mut app, deck_center_m) = recovery_app(4_000.0);
            let up = deck_center_m.normalize();
            let local_to_world = DQuat::from_rotation_arc(DVec3::X, up);
            let ship = app
                .world_mut()
                .spawn(DroneShip {
                    state: DomainDroneShip {
                        position_m: deck_center_m,
                        velocity_mps: DVec3::ZERO,
                        external_accel_mps2: DVec3::ZERO,
                        mass_kg: 4.0e6,
                    },
                    station_target_position_m: deck_center_m,
                    station_keeper: StationKeeper {
                        kp: 0.05,
                        kd: 0.2,
                        max_thrust_n: 2.0e6,
                    },
                    deck_half_extent_m: 25.0,
                })
                .id();
            let stage = {
                let world = app.world_mut();
                world
                    .query_filtered::<Entity, With<RocketPhysicsState>>()
                    .single(world)
                    .unwrap()
            };
            app.world_mut()
                .get_mut::<RocketPhysicsState>(stage)
                .unwrap()
                .dynamics
                .position_m = deck_center_m + up * 5.0 + local_to_world * offset;
            app.world_mut()
                .entity_mut(stage)
                .insert(DroneShipLandingTarget {
                    drone_ship: ship,
                    prediction_horizon_s: 0.0,
                    deck_contact: false,
                });
            app.update();
            app.update();
            assert!(
                !app.world().get::<LandingScorecard>(stage).unwrap().recorded,
                "a missed deck must not record a deck impact: {offset:?}"
            );
            assert!(
                !app.world()
                    .get::<DroneShipLandingTarget>(stage)
                    .unwrap()
                    .deck_contact
            );
        }
    }

    fn droneship_outcome() -> (DVec3, DVec3, DVec3, LandingScorecard, bool, f64, bool) {
        let (mut app, deck_center_m) = recovery_app(20.0);
        let ship = app
            .world_mut()
            .spawn(DroneShip {
                state: DomainDroneShip {
                    position_m: deck_center_m,
                    velocity_mps: DVec3::new(0.0, 0.4, 0.0),
                    external_accel_mps2: DVec3::new(0.0, 0.05, 0.0),
                    mass_kg: 4.0e6,
                },
                station_target_position_m: deck_center_m,
                station_keeper: StationKeeper {
                    kp: 0.05,
                    kd: 0.2,
                    max_thrust_n: 2.0e6,
                },
                deck_half_extent_m: 25.0,
            })
            .id();
        let stage = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        app.world_mut()
            .entity_mut(stage)
            .insert(DroneShipLandingTarget {
                drone_ship: ship,
                prediction_horizon_s: 2.0,
                deck_contact: false,
            });

        // Touchdown must wait for the physical deck plane rather than use the
        // precontact band as a terminal-contact shortcut.
        app.update();
        app.update();
        let latched_above_deck = app
            .world()
            .get::<DroneShipLandingTarget>(stage)
            .unwrap()
            .deck_contact;
        for _ in 0..510 {
            app.update();
        }
        let world = app.world();
        let rocket = world.get::<RocketPhysicsState>(stage).unwrap();
        let autopilot = world.get::<RocketAutopilot>(stage).unwrap();
        let scorecard = world.get::<LandingScorecard>(stage).unwrap().clone();
        let target = world.get::<DroneShipLandingTarget>(stage).unwrap();
        let ship_state = &world.get::<DroneShip>(ship).unwrap().state;
        let deck_normal = ship_state.position_m.normalize_or_zero();
        let geometry = world.get::<RocketGeometry>(stage).unwrap();
        let lower_contact_m = rocket.dynamics.position_m
            + rocket.dynamics.orientation * geometry.lower_extent_body_m();
        let deck_separation_m = (lower_contact_m - ship_state.position_m).dot(deck_normal);
        (
            rocket.dynamics.position_m,
            rocket.dynamics.velocity_mps,
            autopilot.target_landing_position_m,
            scorecard,
            target.deck_contact,
            deck_separation_m,
            latched_above_deck,
        )
    }

    #[test]
    fn moving_droneship_recovery_is_deck_relative_and_deterministic() {
        let first = droneship_outcome();
        let second = droneship_outcome();

        assert!(
            first.4,
            "deck-relative contact must latch a successful recovery"
        );
        assert!(
            first.3.recorded,
            "deck touchdown must populate the landing scorecard"
        );
        assert!(first.3.touchdown_vertical_speed_mps <= 5.0);
        assert!(
            !first.6,
            "stage must not latch to a drone-ship deck while still airborne"
        );
        assert!(
            first.5.abs() < 1e-9,
            "deck contact must project to the deck plane, separation {} m",
            first.5
        );
        assert!(
            first.2.y.abs() > 0.01,
            "guidance must consume the moving ship's predicted target, not its static origin"
        );
        assert_eq!(
            first.0.to_array().map(f64::to_bits),
            second.0.to_array().map(f64::to_bits)
        );
        assert_eq!(
            first.1.to_array().map(f64::to_bits),
            second.1.to_array().map(f64::to_bits)
        );
        assert_eq!(
            first.2.to_array().map(f64::to_bits),
            second.2.to_array().map(f64::to_bits)
        );
        assert_eq!(
            first.3.touchdown_vertical_speed_mps.to_bits(),
            second.3.touchdown_vertical_speed_mps.to_bits()
        );
        assert_eq!(
            first.3.distance_to_target_m.to_bits(),
            second.3.distance_to_target_m.to_bits()
        );
        assert_eq!(first.6, second.6);
    }
}

/// Ascent-pipeline regression tests: the real Guidance → Control → Actuation
/// → Gravity → Forces → Integrate → GroundContact chain driving a low-thrust
/// (electron-class) vehicle off the pad. Pins two Phase 12 behaviors: the
/// throttle slew must reach the commanded maximum shortly after launch (no
/// hidden writer may cap it at the envelope floor), and the pitch-over must
/// stay gated until the vehicle clears the tower.
#[cfg(test)]
mod ascent_pipeline_tests {
    use super::*;
    use crate::domain::entities::rocket::{
        EngineState, Rocket, RocketEngine, RocketStage, ThrustReference,
    };
    use crate::domain::services::actuation::ActuationLimits;
    use crate::domain::services::cube_sphere::TerrainPatch;
    use crate::domain::services::guidance::AutopilotMode;
    use crate::domain::services::landing_gear::LandingGear;
    use crate::domain::services::physics_orbital::LowEarthOrbitTarget;
    use crate::domain::services::reference_frames::{
        planet_equatorial_reference_x_axis, planet_inertial_rotation_axis,
    };
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::domain::services::terrain_collision::radial_direction;
    use crate::domain::services::terrain_source::{ElevationBounds, TerrainSource};
    use crate::infrastructure::bevy_adapters::entity_components::{PlanetComponent, PlanetTerrain};
    use crate::infrastructure::bevy_adapters::rocket::contact::resolve_ground_contact;
    use crate::infrastructure::bevy_adapters::rocket::control::{actuation_system, control_system};
    use crate::infrastructure::bevy_adapters::rocket::dynamics::{
        accumulate_forces, integrate_6dof,
    };
    use crate::infrastructure::bevy_adapters::rocket::guidance::guidance_system;
    use crate::infrastructure::bevy_adapters::rocket::propulsion::{
        propulsion_consumption, propulsion_staging,
    };
    use bevy::asset::{AssetApp, AssetPlugin};
    use bevy::math::{DQuat, DVec3};
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    const EARTH_RADIUS_M: f64 = 6_371_000.0;
    const DT: f64 = 1.0 / 64.0;

    /// Launch altitude used by the ascent regression fixture.
    ///
    /// The baselines test flight dynamics, not the terrain field. The composed
    /// KSC height is pinned at the value measured before TD-10/TD-11
    /// (`-30.643237521788958` m, bits `0xc03ea4ab36d7a4c7`), so a terrain
    /// correction cannot move a committed trajectory while the samples stay
    /// bit-identical. `height_m` at this site is still exercised by the
    /// terrain and contact tests.
    pub(super) const KSC_BASELINE_LAUNCH_HEIGHT_M: f64 = f64::from_bits(0xc03ea4ab36d7a4c7);

    /// Earth terrain with a fixed flat pad at the launch point.
    ///
    /// The regression baselines test flight dynamics, not the terrain field. The
    /// pad is pinned at one altitude so a terrain correction cannot move a
    /// committed trajectory, while every other sample still comes from the real
    /// Earth source (the flight leaves the pad within the first ticks, and the
    /// orbital fixture never touches it).
    #[derive(Debug)]
    pub(super) struct PadPinnedTerrain {
        inner: std::sync::Arc<dyn TerrainSource>,
        pad_up: DVec3,
        pin_cos: f64,
        pad_height_m: f64,
    }

    impl PadPinnedTerrain {
        pub(super) fn new(pad_height_m: f64, pad_lat: f64, pad_lon: f64) -> Self {
            const PIN_RADIUS_M: f64 = 50_000.0;
            let pad_up = radial_direction(pad_lat, pad_lon);
            Self {
                inner: PlanetTerrain::earth().source,
                pad_up,
                pin_cos: (PIN_RADIUS_M / EARTH_RADIUS_M).cos(),
                pad_height_m,
            }
        }

        fn pinned_at(&self, latitude_deg: f64, longitude_deg: f64) -> bool {
            radial_direction(latitude_deg, longitude_deg).dot(self.pad_up) >= self.pin_cos
        }
    }

    impl TerrainSource for PadPinnedTerrain {
        fn height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
            if self.pinned_at(latitude_deg, longitude_deg) {
                self.pad_height_m
            } else {
                self.inner.height_m(latitude_deg, longitude_deg)
            }
        }

        fn mesh_height_m(&self, latitude_deg: f64, longitude_deg: f64, patch_level: u32) -> f64 {
            if self.pinned_at(latitude_deg, longitude_deg) {
                self.pad_height_m
            } else {
                self.inner
                    .mesh_height_m(latitude_deg, longitude_deg, patch_level)
            }
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            self.inner.elevation_bounds_m()
        }

        fn patch_geometric_error(
            &self,
            patch: &TerrainPatch,
        ) -> crate::domain::services::cube_sphere::PatchGeometricError {
            self.inner.patch_geometric_error(patch)
        }

        fn sea_level_height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
            self.inner.sea_level_height_m(latitude_deg, longitude_deg)
        }

        /// The pinned pad is a built platform, so it is land even though its
        /// height sits a metre below the local geoid. Without this the pad would
        /// be classified as ocean and its contact surface raised to the datum.
        fn surface_class(
            &self,
            latitude_deg: f64,
            longitude_deg: f64,
        ) -> crate::domain::services::terrain_source::SurfaceClass {
            if self.pinned_at(latitude_deg, longitude_deg) {
                crate::domain::services::terrain_source::SurfaceClass::Land
            } else {
                self.inner.surface_class(latitude_deg, longitude_deg)
            }
        }

        fn resident_measured_height_m(&self, latitude_deg: f64, longitude_deg: f64) -> Option<f64> {
            self.inner
                .resident_measured_height_m(latitude_deg, longitude_deg)
        }
    }

    /// Electron-class vehicle: nine 25.8 kN engines with a 0.6 throttle
    /// floor (stage envelope [0.6, 1.0]), ~13 t gross.
    pub(super) fn electron_like() -> Rocket {
        let engines = (0..9)
            .map(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 9.0;
                RocketEngine {
                    position_m: bevy::math::Vec3::new(
                        0.45 * angle.cos(),
                        -6.05,
                        0.45 * angle.sin(),
                    ),
                    thrust_axis: bevy::math::Vec3::Y,
                    isp_sea_level: 303.0,
                    isp_vacuum: 311.0,
                    gimbal_range_deg: 4.0,
                    rated_thrust_kn: 25.8,
                    thrust_reference: ThrustReference::SeaLevel,
                    throttle_min: 0.6,
                    throttle_max: 1.0,
                    max_ignitions: 2,
                    ignition_count: 1,
                    state: EngineState::Running,
                }
            })
            .collect();
        Rocket {
            name: "Electron".into(),
            diameter_m: 1.2,
            height_m: 18.0,
            stages: vec![
                RocketStage {
                    name: "S1".into(),
                    diameter_m: 1.2,
                    height_m: 12.1,
                    dry_mass_kg: 950.0,
                    propellant_mass_kg: 9_250.0,
                    recovery_propellant_reserve_kg: None,
                    landing_gear: None,
                    grid_fins: None,
                    fairing_dry_mass_kg: None,
                    engines,
                },
                RocketStage {
                    name: "S2".into(),
                    diameter_m: 1.2,
                    height_m: 2.4,
                    dry_mass_kg: 250.0,
                    propellant_mass_kg: 2_050.0,
                    recovery_propellant_reserve_kg: None,
                    landing_gear: None,
                    grid_fins: None,
                    fairing_dry_mass_kg: None,
                    engines: vec![RocketEngine {
                        position_m: bevy::math::Vec3::new(0.0, -1.2, 0.0),
                        thrust_axis: bevy::math::Vec3::Y,
                        isp_sea_level: 311.0,
                        isp_vacuum: 343.0,
                        gimbal_range_deg: 4.0,
                        rated_thrust_kn: 25.8,
                        thrust_reference: ThrustReference::Vacuum,
                        throttle_min: 0.6,
                        throttle_max: 1.0,
                        max_ignitions: 2,
                        ignition_count: 1,
                        state: EngineState::Running,
                    }],
                },
            ],
            parallel_boosters: None,
        }
    }

    pub(super) fn ascent_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_rocket_messages(&mut app);
        app.insert_resource(SimulationTime::new(DT));
        app.insert_resource(test_ephemeris_snapshot());
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            DT,
        )));

        let planet =
            crate::domain::services::planet_factory::PlanetFactory::create_by_name("Earth")
                .expect("Earth exists");
        let (lat, lon) = ksc_terrain_coordinates();
        app.world_mut().spawn((
            PlanetComponent {
                domain_planet: planet,
                material: Handle::default(),
                has_texture: false,
                base_reflectance: 1.0,
                base_roughness: 1.0,
            },
            PlanetTerrain {
                source: std::sync::Arc::new(PadPinnedTerrain::new(
                    KSC_BASELINE_LAUNCH_HEIGHT_M,
                    lat,
                    lon,
                )),
            },
        ));

        let vehicle = electron_like();
        let rcs_isp_s = vehicle
            .stages
            .last()
            .and_then(|stage| stage.engines.first())
            .map_or(220.0, |engine| f64::from(engine.isp_vacuum));
        let propellant: Vec<f64> = vehicle
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();
        let total_mass_kg = vehicle.total_mass_kg() as f64;
        let (inertia, com) = crate::domain::services::rocket_dynamics::rocket_inertia_tensor(
            1_250.0, 11_300.0, 0.6, 18.0,
        );

        let h = KSC_BASELINE_LAUNCH_HEIGHT_M;
        let up = radial_direction(lat, lon);
        let surface_radius = EARTH_RADIUS_M + h;

        let vehicle_entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        up * surface_radius,
                        DVec3::ZERO,
                        DQuat::from_rotation_arc(DVec3::Y, up),
                        total_mass_kg,
                        inertia,
                        com,
                    ),
                },
                RocketGeometry {
                    radius_m: 0.6,
                    height_m: 18.0,
                    lower_extent_y_m: -9.0,
                },
                RocketFlightConditions::default(),
                RocketMissionState::Launch,
                RocketPropulsion {
                    vehicle,
                    active_stage: 0,
                    propellant_remaining_kg: propellant,
                    booster_attachment: BoosterAttachmentState::Detached,
                    throttle: 0.0,
                    gimbal_pitch_rad: 0.0,
                    gimbal_yaw_rad: 0.0,
                    time_since_separation_s: 10.0,
                    ullage_settle_time_s: 2.0,
                    separations_count: 0,
                    attached_payload_kg: 50.0,
                },
            ))
            .id();
        // Second insert: Bevy bundle tuples cap at 15 items.
        app.world_mut().entity_mut(vehicle_entity).insert((
            RocketCommands::default(),
            RocketAutopilot::default(),
            RocketRcs::representative(ActuationLimits::default().max_rcs_torque_nm, rcs_isp_s),
            OrbitalElements::default(),
            TerrainCollisionState::default(),
            GroundRest { active: true },
            TipOverState::default(),
            LandingScorecard::default(),
            RocketPlanetBinding {
                planet_name: CelestialBodyId::earth(),
            },
            GravityAcceleration { value: -up * 9.81 },
            ForceAccumulator::default(),
            TorqueAccumulator::default(),
        ));

        // Mirror the production force writers: non-gravity forces only —
        // accumulate_forces owns the single gravity contribution.
        fn write_flight_forces(
            mut query: Query<(
                &RocketPhysicsState,
                &RocketPropulsion,
                &mut ForceAccumulator,
            )>,
        ) {
            for (rocket, propulsion, mut force) in query.iter_mut() {
                if let Some(stage) = propulsion.vehicle.stages.get(propulsion.active_stage) {
                    let (body_thrust, _) =
                        stage_thrust_body(&stage.engines, propulsion.throttle, 0.0);
                    force.add_force_n(rocket.dynamics.orientation * body_thrust);
                }
            }
        }

        app.add_systems(
            FixedUpdate,
            (
                guidance_system,
                control_system,
                actuation_system,
                write_flight_forces,
                accumulate_forces,
                integrate_6dof,
                resolve_ground_contact,
            )
                .chain(),
        );
        app
    }

    #[test]
    fn throttle_slew_reaches_full_command_shortly_after_launch() {
        let mut app = ascent_app();

        // Sweep tick-by-tick and find the first tick where the effective
        // throttle reaches the commanded maximum (1.0). The slew limiter is
        // 2.0/s, so from the 0.6 envelope floor this must complete well
        // inside 1 s of the Launch transition.
        let mut ticks_to_full = None;
        for tick in 1..=64 {
            app.update();
            let world = app.world_mut();
            let mut q = world.query::<&RocketPropulsion>();
            let propulsion = q.single(world).unwrap();
            if propulsion.throttle >= 0.999 {
                ticks_to_full = Some(tick);
                break;
            }
        }

        let ticks = ticks_to_full.expect("throttle must reach full command");
        assert!(
            ticks <= 32,
            "slew reached full throttle at tick {ticks} ({:.2} s), expected within 0.5 s",
            ticks as f64 * DT
        );

        // Steady-state thrust must be the FULL 232 kN (nine engines at 100%),
        // not the 139 kN envelope-floor value: nothing downstream may cap the
        // command once the slew has caught up.
        let world = app.world_mut();
        let mut q = world.query::<(&RocketPropulsion, &RocketFlightConditions, &GroundRest)>();
        let (propulsion, conditions, _rest) = q.single(world).unwrap();
        let Some(stage) = propulsion.vehicle.stages.first() else {
            panic!("stage 1 missing");
        };
        let (thrust_body, _) = stage_thrust_body(
            &stage.engines,
            propulsion.throttle,
            conditions.ambient_pressure_pa,
        );
        assert!(
            thrust_body.length() > 230_000.0,
            "steady-state thrust {} N is not the expected full-throttle output",
            thrust_body.length()
        );
    }

    #[test]
    fn ascent_holds_vertical_through_gate_then_pitches_over() {
        let mut app = ascent_app();

        // First 5 s of simulated flight: below the gate the whole way
        // (altitude crosses 150 m around t≈5.5 s), so the guidance TARGET
        // must stay exactly on the local vertical.
        for _ in 0..320 {
            app.update();
        }
        {
            let world = app.world_mut();
            let mut q = world.query::<(&RocketCommands, &RocketPhysicsState)>();
            let (commands, rocket) = q.single(world).unwrap();
            let up = rocket.dynamics.position_m.normalize();
            let body_y_world = commands.target_attitude * DVec3::Y;
            assert!(
                (body_y_world.dot(up) - 1.0).abs() < 1e-9,
                "target attitude left vertical before the gate cleared: dot={}",
                body_y_world.dot(up)
            );
        }

        // Run well past the time-schedule start (t = 10 s): with the vehicle
        // high and fast the gate is clear and the combined schedule must have
        // produced a real pitch-over by t ≈ 20 s.
        for _ in 0..960 {
            app.update();
        }
        let world = app.world_mut();
        let mut q = world.query::<(
            &RocketCommands,
            &RocketPhysicsState,
            &GroundRest,
            &RocketPropulsion,
            &RocketMissionState,
            &TerrainCollisionState,
            &RocketAutopilot,
        )>();
        let (commands, rocket, rest, propulsion, mission, collision, autopilot) =
            q.single(world).unwrap();
        assert!(!rest.active, "vehicle must have lifted off");
        assert!(
            (propulsion.throttle - 1.0).abs() < 1e-3,
            "throttle must remain fully commanded in ascent: {}",
            propulsion.throttle
        );
        let radius = rocket.dynamics.position_m.length();
        let altitude = radius - EARTH_RADIUS_M;
        let vertical_speed = rocket
            .dynamics
            .velocity_mps
            .dot(rocket.dynamics.position_m / radius);
        let up = rocket.dynamics.position_m.normalize();
        let body_y_world = commands.target_attitude * DVec3::Y;
        assert!(
            body_y_world.dot(up) < 1.0 - 1e-4,
            "gravity turn never engaged after the gate cleared: dot={} \
             alt={altitude:.1} m, vs={vertical_speed:.1} m/s, t={:.2} s, \
             mission={mission:?}, contact={:?}, radar={:.1} m",
            body_y_world.dot(up),
            autopilot.time_since_liftoff_s,
            collision.ground_contact,
            collision.radar_altitude_m,
        );
    }

    /// A completed insertion is a property of the authoritative orbital state,
    /// not a speed threshold. A circular target state completes the ascent,
    /// while a nearly orbital state with an Earth-intersecting periapsis does
    /// not, even though both are evaluated by the same guidance system.
    #[test]
    fn target_orbit_predicate_controls_ascent_completion() {
        let target = LowEarthOrbitTarget::default();
        let radius_m = EARTH_RADIUS_M + target.target_apoapsis_altitude_m;
        let circular_speed_mps = (gravitational_parameter(5.972e24) / radius_m).sqrt();
        let orientation = test_earth_orientation();
        // Inclination is measured about the rotation axis, which is antiparallel
        // to the geometric pole in the reflected solar frame.
        let reference_normal = planet_inertial_rotation_axis(&orientation);
        let reference_x_axis = planet_equatorial_reference_x_axis(&orientation);
        let position_m = reference_x_axis * radius_m;
        let orbit_normal = reference_normal * target.target_inclination_rad.cos()
            - reference_normal.cross(reference_x_axis) * target.target_inclination_rad.sin();
        let circular_velocity_mps = orbit_normal.cross(position_m).normalize() * circular_speed_mps;

        let mut safe_app = ascent_app();
        let safe_entity = {
            let world = safe_app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        {
            let world = safe_app.world_mut();
            let mut rocket = world.get_mut::<RocketPhysicsState>(safe_entity).unwrap();
            rocket.dynamics.position_m = position_m;
            rocket.dynamics.velocity_mps = circular_velocity_mps;
            *world.get_mut::<RocketMissionState>(safe_entity).unwrap() = RocketMissionState::Ascent;
            world.get_mut::<RocketAutopilot>(safe_entity).unwrap().mode = AutopilotMode::Ascent;
        }
        // The first app update initializes Bevy's fixed-time clock; the
        // second executes the configured fixed-step flight pipeline.
        safe_app.update();
        safe_app.update();
        {
            let world = safe_app.world_mut();
            assert_eq!(
                *world.get::<RocketMissionState>(safe_entity).unwrap(),
                RocketMissionState::Orbit
            );
            assert_eq!(
                world
                    .get::<RocketCommands>(safe_entity)
                    .unwrap()
                    .throttle_cmd,
                0.0
            );
        }

        let mut unsafe_app = ascent_app();
        let unsafe_entity = {
            let world = unsafe_app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        // Set the target state at the start of every fixed step: the pipeline
        // is being used as a guidance harness here, not as an orbit propagator,
        // and its default flight conditions decelerate a 200 km state within a
        // single integration tick.
        let set_unsafe_state = |app: &mut App, mode: AutopilotMode| {
            let world = app.world_mut();
            let mut rocket = world.get_mut::<RocketPhysicsState>(unsafe_entity).unwrap();
            rocket.dynamics.position_m = position_m;
            rocket.dynamics.velocity_mps = circular_velocity_mps * 0.98;
            *world.get_mut::<RocketMissionState>(unsafe_entity).unwrap() =
                RocketMissionState::Ascent;
            world
                .get_mut::<RocketAutopilot>(unsafe_entity)
                .unwrap()
                .mode = mode;
        };
        set_unsafe_state(&mut unsafe_app, AutopilotMode::Ascent);
        unsafe_app.update();
        set_unsafe_state(&mut unsafe_app, AutopilotMode::Ascent);
        unsafe_app.update();
        assert_ne!(
            *unsafe_app
                .world()
                .get::<RocketMissionState>(unsafe_entity)
                .unwrap(),
            RocketMissionState::Orbit,
            "an unsafe periapsis must not complete ascent"
        );
        // The apoapsis-targeted cutoff hands this state to the insertion law on
        // the same tick; the circularization burn starts on the next step. Either
        // way the vehicle must keep thrusting rather than coast into impact.
        set_unsafe_state(&mut unsafe_app, AutopilotMode::OrbitInsertion);
        unsafe_app.update();
        assert!(
            unsafe_app
                .world()
                .get::<RocketCommands>(unsafe_entity)
                .unwrap()
                .throttle_cmd
                > 0.0,
            "an unsafe periapsis must remain under thrust rather than coasting into impact"
        );
    }

    #[test]
    fn orbital_coast_holds_attitude_and_damps_all_body_axes() {
        let target = LowEarthOrbitTarget::default();
        let radius_m = EARTH_RADIUS_M + target.target_apoapsis_altitude_m;
        let circular_speed_mps = (gravitational_parameter(5.972e24) / radius_m).sqrt();
        let initial_rate = DVec3::new(0.2, 0.0, -0.15);
        let mut app = ascent_app();
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).unwrap()
        };
        {
            let world = app.world_mut();
            let mut rocket = world.get_mut::<RocketPhysicsState>(entity).unwrap();
            rocket.dynamics.position_m = DVec3::new(radius_m, 0.0, 0.0);
            rocket.dynamics.velocity_mps = DVec3::new(
                0.0,
                circular_speed_mps * target.target_inclination_rad.cos(),
                circular_speed_mps * target.target_inclination_rad.sin(),
            );
            rocket.dynamics.angular_velocity_radps = initial_rate;
            *world.get_mut::<RocketMissionState>(entity).unwrap() = RocketMissionState::Ascent;
        }

        // The first update initializes fixed time. The following two updates
        // complete insertion, enter the coast hold, and apply its RCS damping.
        app.update();
        app.update();
        app.update();

        let world = app.world();
        let rocket = world.get::<RocketPhysicsState>(entity).unwrap();
        let commands = world.get::<RocketCommands>(entity).unwrap();
        let autopilot = world.get::<RocketAutopilot>(entity).unwrap();
        assert_eq!(autopilot.mode, AutopilotMode::Off);
        assert_eq!(autopilot.integral, DVec3::ZERO);
        assert!(
            rocket.dynamics.angular_velocity_radps.x.abs() < initial_rate.x.abs()
                && rocket.dynamics.angular_velocity_radps.z.abs() < initial_rate.z.abs(),
            "orbital coast must damp residual pitch/yaw rates: {}",
            rocket.dynamics.angular_velocity_radps
        );
        assert!(
            commands
                .target_attitude
                .dot(rocket.dynamics.orientation)
                .abs()
                > 0.99,
            "orbital coast must hold the current attitude"
        );
    }

    /// Control allocates attitude torque only. It must retain the throttle
    /// target supplied by guidance for the subsequent actuation stage.
    #[test]
    fn control_preserves_guidance_throttle_command() {
        let mut app = ascent_app();
        app.world_mut()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketCommands>>();
            query.single(world).unwrap()
        };
        app.world_mut()
            .get_mut::<RocketCommands>(entity)
            .unwrap()
            .throttle_cmd = 0.37;
        app.add_systems(Update, control_system);
        app.update();

        assert_eq!(
            app.world()
                .get::<RocketCommands>(entity)
                .unwrap()
                .throttle_cmd,
            0.37
        );
    }

    /// Shared minimal burn rig (Phase 15/17): electron-class vehicle in
    /// vacuum, throttle forced fully open, only consumption/staging systems
    /// running so guidance policy cannot mask machinery behavior. Each
    /// FixedUpdate is scheduled at the requested warp frequency while every
    /// authoritative step remains `DT` simulation seconds.
    fn burn_rig_app(acceleration: f64) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        app.init_asset::<Mesh>();
        app.init_asset::<StandardMaterial>();
        register_rocket_messages(&mut app);
        let mut sim_time = SimulationTime::new(DT);
        sim_time.set_time_acceleration(acceleration);
        app.insert_resource(sim_time);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            DT / acceleration,
        )));

        let vehicle = electron_like();
        let propellant: Vec<f64> = vehicle
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();
        let total_mass_kg = vehicle.total_mass_kg() as f64;
        let (inertia, com) = crate::domain::services::rocket_dynamics::rocket_inertia_tensor(
            1_250.0, 11_300.0, 0.6, 18.0,
        );
        app.world_mut().spawn((
            RocketPhysicsState {
                dynamics: RocketDynamicsState::new(
                    DVec3::new(EARTH_RADIUS_M + 100.0, 0.0, 0.0),
                    DVec3::new(0.0, 2_000.0, 0.0),
                    DQuat::IDENTITY,
                    total_mass_kg,
                    inertia,
                    com,
                ),
            },
            RocketGeometry {
                radius_m: 0.6,
                height_m: 18.0,
                lower_extent_y_m: -9.0,
            },
            RocketFlightConditions::default(),
            RocketPropulsion {
                vehicle,
                active_stage: 0,
                propellant_remaining_kg: propellant,
                booster_attachment: BoosterAttachmentState::Detached,
                throttle: 0.0,
                gimbal_pitch_rad: 0.0,
                gimbal_yaw_rad: 0.0,
                time_since_separation_s: 10.0,
                ullage_settle_time_s: 2.0,
                separations_count: 0,
                attached_payload_kg: 50.0,
            },
            RocketPlanetBinding {
                planet_name: CelestialBodyId::earth(),
            },
        ));

        // Burn rig: hold full commanded throttle, consume, stage.
        fn force_full_throttle(mut q: Query<&mut RocketPropulsion>) {
            for mut p in q.iter_mut() {
                p.throttle = 1.0;
            }
        }
        app.add_systems(
            FixedUpdate,
            (
                force_full_throttle,
                propulsion_consumption,
                propulsion_staging,
            )
                .chain(),
        );
        app.add_systems(Update, sync_fixed_timestep);
        app
    }

    /// With time acceleration at 100×, propulsion still advances through
    /// bounded `DT` steps: one clean separation, drained first stage,
    /// conserved mass, and finite dynamics.
    /// A minimal burn rig drives the throttle directly so guidance policy
    /// (which legitimately coasts into insertion under coarse steps) cannot
    /// mask the machinery being tested.
    #[test]
    fn staging_and_consumption_stable_at_100x_acceleration() {
        let mut app = burn_rig_app(100.0);

        // Stage 1 drains in ~119 s; run well past that at bounded timesteps.
        for _ in 0..9_000 {
            app.world_mut().run_schedule(FixedUpdate);
        }

        let world = app.world_mut();
        let mut q = world.query::<(&RocketPhysicsState, &RocketPropulsion, &RocketGeometry)>();
        let (rocket, propulsion, geometry) = q.single(world).unwrap();

        assert_eq!(
            propulsion.separations_count, 1,
            "stage 1 must separate exactly once at 100×"
        );
        assert_eq!(propulsion.active_stage, 1);
        assert_eq!(propulsion.propellant_remaining_kg[0], 0.0);
        assert!(propulsion.propellant_remaining_kg[1] > 0.0);
        // Active-vehicle mass must equal its live components exactly:
        // upper-stage structure + whatever stage-2 propellant remains +
        // attached payload. (The rig keeps burning stage 2 after
        // separation, so absolute amounts are policy-free.)
        let expected_mass = propulsion.vehicle.stages[1].dry_mass_kg as f64
            + propulsion.propellant_remaining_kg[1] as f64
            + propulsion.attached_payload_kg as f64;
        assert!(
            (rocket.dynamics.mass_kg - expected_mass).abs() < 1.0,
            "mass {} inconsistent with stage bookkeeping {expected_mass}",
            rocket.dynamics.mass_kg
        );
        assert!(
            propulsion.propellant_remaining_kg[1]
                < f64::from(propulsion.vehicle.stages[1].propellant_mass_kg),
            "stage 2 must also have consumed propellant post-staging"
        );
        assert!(rocket.dynamics.mass_kg.is_finite() && rocket.dynamics.mass_kg > 0.0);
        assert_eq!(geometry.radius_m, 0.6);
        assert_eq!(geometry.height_m, 2.4);

        // Stage separation must replace every geometry-dependent model input:
        // the detached first stage retains its own exterior while the live
        // upper stage supplies aero area, center of pressure, and inertia.
        let mut spent = world.query_filtered::<&RocketGeometry, With<SpentStage>>();
        let spent_geometry = spent.single(world).expect("separated first stage");
        assert_eq!(spent_geometry.radius_m, 0.6);
        assert_eq!(spent_geometry.height_m, 12.1);
        let active = world
            .query_filtered::<Entity, With<RocketPropulsion>>()
            .single(world)
            .unwrap();
        assert!(world.get::<LandingLegs>(active).is_none());
        assert_eq!(
            world
                .query_filtered::<&LandingLegs, With<SpentStage>>()
                .iter(world)
                .count(),
            0,
            "gear-less serial stages retain point-contact behavior"
        );
    }

    #[test]
    fn three_stage_separation_keeps_the_remaining_stack_aggregate() {
        let mut vehicle = electron_like();
        let launch = vehicle.stages.remove(0);
        let mut middle = vehicle.stages.remove(0);
        middle.name = "S2".into();
        middle.height_m = 4.0;
        middle.diameter_m = 1.2;
        middle.dry_mass_kg = 400.0;
        middle.propellant_mass_kg = 1_000.0;
        let mut upper = middle.clone();
        upper.name = "S3".into();
        upper.height_m = 2.4;
        upper.diameter_m = 0.8;
        upper.dry_mass_kg = 250.0;
        upper.propellant_mass_kg = 500.0;
        vehicle.stages = vec![launch, middle, upper];
        vehicle.height_m = 18.7;
        vehicle.diameter_m = 1.2;

        let propulsion = RocketPropulsion {
            vehicle,
            active_stage: 0,
            propellant_remaining_kg: vec![0.0, 300.0, 200.0],
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 0.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 10.0,
            ullage_settle_time_s: 2.0,
            separations_count: 0,
            attached_payload_kg: 50.0,
        };
        let pre_geometry = RocketGeometry {
            radius_m: 0.6,
            height_m: 18.7,
            lower_extent_y_m: -9.35,
        };
        let pre_properties = propulsion.mass_properties(pre_geometry, 0.0);

        let mut app = App::new();
        app.insert_resource(SimulationTime::new(DT));
        register_rocket_messages(&mut app);
        app.add_systems(FixedUpdate, propulsion_staging);
        let entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::X * (EARTH_RADIUS_M + 1_000.0),
                        DVec3::new(10.0, 200.0, -5.0),
                        DQuat::IDENTITY,
                        pre_properties.mass_kg,
                        pre_properties.inertia_body,
                        pre_properties.center_of_mass_m,
                    ),
                },
                pre_geometry,
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                propulsion,
            ))
            .id();

        app.world_mut().run_schedule(FixedUpdate);

        let world = app.world();
        let propulsion = world
            .get::<RocketPropulsion>(entity)
            .expect("surviving stack keeps propulsion");
        let rocket = world
            .get::<RocketPhysicsState>(entity)
            .expect("surviving stack keeps physics");
        let geometry = *world
            .get::<RocketGeometry>(entity)
            .expect("surviving stack keeps geometry");
        assert_eq!(propulsion.active_stage, 1);
        assert_eq!(propulsion.separations_count, 1);
        assert_eq!(
            geometry.height_m, 6.4,
            "remaining stack height must include both upper stages"
        );
        assert_eq!(
            geometry.radius_m, 0.6,
            "envelope radius is the widest stage"
        );
        assert_eq!(geometry.lower_extent_y_m, -3.2);

        let expected_mass_kg = 400.0 + 250.0 + 300.0 + 200.0 + 50.0;
        let (expected_inertia, expected_com) =
            crate::domain::services::rocket_dynamics::rocket_inertia_tensor_with_mass_adjustments(
                650.0,
                500.0,
                50.0,
                0.0,
                f64::from(geometry.radius_m),
                f64::from(geometry.height_m),
            );
        assert!(
            (rocket.dynamics.mass_kg - expected_mass_kg).abs() < 1.0e-6,
            "surviving mass {} != remaining composite {expected_mass_kg}",
            rocket.dynamics.mass_kg
        );
        assert!(
            (rocket.dynamics.inertia_body.x_axis.x - expected_inertia.x_axis.x).abs() < 1.0e-6
                && (rocket.dynamics.inertia_body.y_axis.y - expected_inertia.y_axis.y).abs()
                    < 1.0e-6,
            "surviving inertia {:?} != composite {:?}",
            rocket.dynamics.inertia_body,
            expected_inertia
        );
        assert!(
            (rocket.dynamics.center_of_mass_m - expected_com).length() < 1.0e-9,
            "surviving COM {:?} != composite {:?}",
            rocket.dynamics.center_of_mass_m,
            expected_com
        );
        let live_properties = propulsion.mass_properties(geometry, 0.0);
        assert!((live_properties.mass_kg - rocket.dynamics.mass_kg).abs() < 1.0e-9);

        // The newly active stage sits at the bottom of the remaining stack,
        // not at the composite geometric centre.
        let stage_origin = propulsion
            .active_stage_origin_in_stack_m(geometry.height_m)
            .expect("remaining stack has an active stage origin");
        assert!(
            (stage_origin - DVec3::Y * (-1.2)).length() < 1.0e-6,
            "active stage origin {stage_origin:?} ignored the remaining upper stage"
        );

        let world = app.world_mut();
        let mut spent_query =
            world.query_filtered::<(&RocketPhysicsState, &RocketGeometry), With<SpentStage>>();
        let spent: Vec<_> = spent_query.iter(world).collect();
        assert_eq!(spent.len(), 1, "exactly one spent first stage");
        assert!((spent[0].0.dynamics.mass_kg - 950.0).abs() < 1.0e-9);
        assert_eq!(spent[0].1.radius_m, 0.6);
        assert_eq!(spent[0].1.height_m, 12.1);
    }

    #[test]
    fn reserved_booster_enters_existing_recovery_pipeline_at_separation() {
        let mut app = burn_rig_app(1.0);
        {
            let world = app.world_mut();
            let mut propulsion = world
                .query::<&mut RocketPropulsion>()
                .single_mut(world)
                .unwrap();
            propulsion.vehicle.stages[0].recovery_propellant_reserve_kg = Some(100.0);
        }
        // The ascent autopilot always carries the pad target into separation.
        // The recovery stage must re-derive its own target, so a downrange
        // stage cannot inherit a return-to-launch site.
        let rocket = {
            let world = app.world_mut();
            world
                .query_filtered::<Entity, With<RocketPropulsion>>()
                .single(world)
                .unwrap()
        };
        app.world_mut().entity_mut(rocket).insert(RocketAutopilot {
            target_landing_position_m: DVec3::new(1.0, 2.0, 3.0),
            ..Default::default()
        });

        for _ in 0..20_000 {
            app.world_mut().run_schedule(FixedUpdate);
            let world = app.world_mut();
            let mut recovering = world.query_filtered::<(
                &RocketPropulsion,
                &RocketMissionState,
                &RocketAutopilot,
                &TerrainCollisionState,
            ), With<RecoveringStage>>();
            if let Ok((propulsion, mission, autopilot, _collision)) = recovering.single(world) {
                assert_eq!(*mission, RocketMissionState::Landing);
                assert_eq!(autopilot.mode, AutopilotMode::Boostback);
                assert_eq!(
                    autopilot.target_landing_position_m,
                    DVec3::ZERO,
                    "recovery must not inherit the ascent pad target"
                );
                assert_eq!(propulsion.propellant_remaining_kg, vec![100.0]);
                assert!(propulsion.vehicle.stages[0]
                    .recovery_propellant_reserve_kg
                    .is_none());
                return;
            }
        }

        panic!("a stage with a recovery reserve must enter the recovery flight pipeline");
    }

    #[test]
    fn falcon9_separation_moves_stage_local_gear_to_the_recovering_booster() {
        let mut app = App::new();
        app.insert_resource(SimulationTime::new(DT));
        app.init_resource::<Assets<Mesh>>();
        app.init_resource::<Assets<StandardMaterial>>();
        register_rocket_messages(&mut app);
        app.add_systems(FixedUpdate, propulsion_staging);

        let mut vehicle = Rocket::falcon9_test_fixture();
        vehicle.stages[1].fairing_dry_mass_kg = Some(50.0);
        let expected_gear = vehicle.stages[0]
            .landing_gear
            .expect("fixture stage 1 gear");
        let expected_fins = vehicle.stages[0]
            .grid_fins
            .expect("fixture stage 1 grid fins");
        let reserve_kg = vehicle.stages[0]
            .recovery_propellant_reserve_kg
            .expect("fixture stage 1 recovery reserve");
        let (inertia, center_of_mass_m) =
            crate::domain::services::rocket_dynamics::rocket_inertia_tensor(
                vehicle.total_dry_mass_kg() as f64,
                45_000.0,
                vehicle.diameter_m as f64 * 0.5,
                vehicle.height_m as f64,
            );
        let parent = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::new(EARTH_RADIUS_M + 1_000.0, 0.0, 0.0),
                        DVec3::new(0.0, 2_000.0, 0.0),
                        DQuat::IDENTITY,
                        67_250.0,
                        inertia,
                        center_of_mass_m,
                    ),
                },
                RocketGeometry {
                    radius_m: vehicle.diameter_m * 0.5,
                    height_m: vehicle.height_m,
                    lower_extent_y_m: vehicle.lower_extent_in_stack_m(),
                },
                RocketPropulsion {
                    vehicle,
                    active_stage: 0,
                    propellant_remaining_kg: vec![f64::from(reserve_kg), 30_000.0],
                    booster_attachment: BoosterAttachmentState::Detached,
                    throttle: 0.0,
                    gimbal_pitch_rad: 0.0,
                    gimbal_yaw_rad: 0.0,
                    time_since_separation_s: 1.0,
                    ullage_settle_time_s: 0.0,
                    separations_count: 0,
                    attached_payload_kg: 50.0,
                },
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                LandingLegs::new(LandingGear::new(expected_gear, 67_250.0)),
            ))
            .id();

        app.world_mut().run_schedule(FixedUpdate);

        let world = app.world_mut();
        let upper = world.get::<RocketPropulsion>(parent).unwrap();
        assert_eq!(upper.active_stage, 1);
        assert_eq!(upper.attached_payload_kg, 50.0);
        assert_eq!(upper.vehicle.stages[1].fairing_dry_mass_kg, Some(50.0));
        assert!(upper.vehicle.stages[1].landing_gear.is_none());
        assert!(world.get::<LandingLegs>(parent).is_none());
        assert!(world.get::<Children>(parent).is_none());

        let mut recovering = world.query_filtered::<(
            Entity,
            &RocketPhysicsState,
            &RocketPropulsion,
            &LandingLegs,
            &GridFins,
        ), With<RecoveringStage>>();
        let (spent, physics, propulsion, legs, fins) = recovering.single(world).unwrap();
        assert_eq!(legs.gear.spec, expected_gear);
        assert_eq!(fins.spec, expected_fins);
        assert!(world.get::<RocketRcs>(spent).is_some());
        assert_eq!(
            propulsion.vehicle.stages[0].landing_gear,
            Some(expected_gear)
        );
        assert!((physics.dynamics.mass_kg - 40_600.0).abs() < 1e-6);
        assert_eq!(propulsion.attached_payload_kg, 0.0);
        assert!(propulsion.vehicle.stages[0].fairing_dry_mass_kg.is_none());
        assert!(physics.dynamics.inertia_body.is_finite());
        assert!(world.get::<Children>(spent).is_some());
    }

    /// Phase 17 scenario `time_warp_burn`: the SAME burn executed at 1×, 10×
    /// and 100× must produce identical staging decisions and consistent mass
    /// bookkeeping at equal SIMULATED time. Consumption is linear in sim
    /// seconds, so staging and mass bookkeeping must match exactly.
    #[test]
    fn burn_rig_invariants_hold_across_time_warp_factors() {
        let mut expected_post_burn: Option<(f64, f64)> = None;

        for acceleration in [1.0, 10.0, 100.0] {
            let mut app = burn_rig_app(acceleration);

            // Same simulated duration for every factor: T = 140 s > the
            // ~119 s first-stage drain. Each fixed tick advances by DT.
            let steps = (140.0 / DT).ceil() as usize + 2;
            for _ in 0..steps {
                app.world_mut().run_schedule(FixedUpdate);
            }

            let world = app.world_mut();
            let mut q = world.query::<(&RocketPhysicsState, &RocketPropulsion)>();
            let (rocket, propulsion) = q.single(world).unwrap();

            assert_eq!(
                propulsion.separations_count, 1,
                "staging decision must not depend on time-warp factor"
            );
            assert_eq!(propulsion.active_stage, 1);
            assert_eq!(propulsion.propellant_remaining_kg[0], 0.0);
            assert!(propulsion.propellant_remaining_kg[1] > 0.0);
            let expected_mass = propulsion.vehicle.stages[1].dry_mass_kg as f64
                + propulsion.propellant_remaining_kg[1] as f64
                + propulsion.attached_payload_kg as f64;
            assert!(
                (rocket.dynamics.mass_kg - expected_mass).abs() < 1.0,
                "mass bookkeeping diverged at {acceleration}x: {} vs {expected_mass}",
                rocket.dynamics.mass_kg
            );
            assert!(rocket.dynamics.mass_kg.is_finite());

            let post_burn = (
                propulsion.propellant_remaining_kg[1],
                rocket.dynamics.mass_kg,
            );
            if let Some(expected) = expected_post_burn {
                assert!(
                    (post_burn.0 - expected.0).abs() < f64::EPSILON,
                    "stage-2 propellant diverged at {acceleration}x: {} vs {}",
                    post_burn.0,
                    expected.0
                );
                assert!(
                    (post_burn.1 - expected.1).abs() < f64::EPSILON,
                    "mass diverged at {acceleration}x: {} vs {}",
                    post_burn.1,
                    expected.1
                );
            } else {
                expected_post_burn = Some(post_burn);
            }
        }
    }

    /// Phase 17 determinism: two identical full-pipeline ascent runs (same
    /// initial state, same step count) must produce bitwise-identical
    /// authoritative state. The architecture supports this: f64 math, fixed
    /// steps, single-vehicle iteration, chained systems — so exact equality
    /// is required rather than a tolerance.
    #[test]
    fn identical_ascent_runs_are_bitwise_deterministic() {
        let mut run_a = ascent_app();
        let mut run_b = ascent_app();

        // ~6.25 s of simulated flight: liftoff, throttle slew, gate region.
        for _ in 0..400 {
            run_a.update();
            run_b.update();
        }

        let snapshot = |app: &mut App| {
            let world = app.world_mut();
            let mut q = world.query::<(
                &RocketPhysicsState,
                &RocketPropulsion,
                &RocketMissionState,
                &RocketCommands,
                &GravityAcceleration,
            )>();
            let (rocket, propulsion, mission, commands, gravity) = q.single(world).unwrap();
            (
                rocket.dynamics.position_m,
                rocket.dynamics.velocity_mps,
                rocket.dynamics.orientation,
                rocket.dynamics.angular_velocity_radps,
                rocket.dynamics.mass_kg,
                propulsion.active_stage,
                propulsion.throttle,
                propulsion.separations_count,
                propulsion.propellant_remaining_kg.clone(),
                *mission,
                commands.target_attitude,
                gravity.value,
            )
        };

        let a = snapshot(&mut run_a);
        let b = snapshot(&mut run_b);

        let bits = |q: &DQuat| [q.x.to_bits(), q.y.to_bits(), q.z.to_bits(), q.w.to_bits()];
        let vec3 = |v: &DVec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];

        assert_eq!(vec3(&a.0), vec3(&b.0), "position diverged");
        assert_eq!(vec3(&a.1), vec3(&b.1), "velocity diverged");
        assert_eq!(bits(&a.2), bits(&b.2), "orientation diverged");
        assert_eq!(vec3(&a.3), vec3(&b.3), "angular velocity diverged");
        assert_eq!(a.4.to_bits(), b.4.to_bits(), "dynamics mass diverged");
        assert_eq!(a.5, b.5, "active stage diverged");
        assert_eq!(a.6.to_bits(), b.6.to_bits(), "throttle diverged");
        assert_eq!(a.7, b.7, "separations count diverged");
        assert_eq!(a.8, b.8, "propellant vector diverged");
        assert_eq!(a.9, b.9, "mission state diverged");
        assert_eq!(
            bits(&a.10),
            bits(&b.10),
            "guidance target attitude diverged"
        );
        assert_eq!(vec3(&a.11), vec3(&b.11), "gravity diverged");
    }
}

#[cfg(test)]
mod stage_coordinate_pipeline_tests {
    use super::*;
    use crate::domain::entities::rocket::{
        EngineState, Rocket, RocketEngine, RocketStage, ThrustReference,
    };
    use crate::domain::services::rocket_propulsion::{
        clamp_gimbal, engine_thrust_n, gimbal_torque_body,
    };
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::infrastructure::bevy_adapters::rocket::propulsion::propulsion_gimbal;

    #[test]
    fn detached_stage_gimbal_uses_its_declared_stage_local_station() {
        let engine = RocketEngine {
            position_m: bevy::math::Vec3::new(0.0, -5.0, 0.0),
            thrust_axis: bevy::math::Vec3::Y,
            isp_sea_level: 250.0,
            isp_vacuum: 300.0,
            gimbal_range_deg: 10.0,
            rated_thrust_kn: 100.0,
            thrust_reference: ThrustReference::SeaLevel,
            throttle_min: 0.0,
            throttle_max: 1.0,
            max_ignitions: 2,
            ignition_count: 1,
            state: EngineState::Running,
        };
        let vehicle = Rocket {
            name: "Detached stage".into(),
            diameter_m: 2.0,
            height_m: 10.0,
            stages: vec![RocketStage {
                name: "Booster".into(),
                diameter_m: 2.0,
                height_m: 10.0,
                dry_mass_kg: 100.0,
                propellant_mass_kg: 900.0,
                recovery_propellant_reserve_kg: None,
                landing_gear: None,
                grid_fins: None,
                fairing_dry_mass_kg: None,
                engines: vec![engine.clone()],
            }],
            parallel_boosters: None,
        };
        let center_of_mass_m = DVec3::new(0.0, -2.5, 0.0);
        let mut app = App::new();
        app.insert_resource(SimulationTime::new(1.0 / 64.0));
        app.add_systems(FixedUpdate, propulsion_gimbal);
        app.world_mut().spawn((
            SpentStage {
                parent_rocket: Entity::PLACEHOLDER,
                kind: SpentStageKind::Booster,
            },
            RocketPhysicsState {
                dynamics: RocketDynamicsState::new(
                    DVec3::ZERO,
                    DVec3::ZERO,
                    DQuat::IDENTITY,
                    1_000.0,
                    DMat3::IDENTITY,
                    center_of_mass_m,
                ),
            },
            RocketGeometry {
                radius_m: 1.0,
                height_m: 10.0,
                lower_extent_y_m: -5.0,
            },
            RocketFlightConditions::default(),
            RocketPropulsion {
                vehicle,
                active_stage: 0,
                propellant_remaining_kg: vec![900.0],
                booster_attachment: BoosterAttachmentState::Detached,
                throttle: 1.0,
                gimbal_pitch_rad: 0.1,
                gimbal_yaw_rad: 0.0,
                time_since_separation_s: 10.0,
                ullage_settle_time_s: 0.0,
                separations_count: 1,
                attached_payload_kg: 0.0,
            },
            TorqueAccumulator::default(),
        ));

        app.world_mut().run_schedule(FixedUpdate);

        let torque = app
            .world_mut()
            .query::<&TorqueAccumulator>()
            .single(app.world())
            .unwrap()
            .torque_nm();
        let expected = gimbal_torque_body(
            engine.position_m.as_dvec3(),
            center_of_mass_m,
            engine.thrust_axis.as_dvec3(),
            engine_thrust_n(&engine, 1.0, 0.0),
            clamp_gimbal(0.1, engine.gimbal_range_deg) as f64,
            0.0,
        );
        assert!(
            (torque - expected).length() < 1e-9,
            "{torque} vs {expected}"
        );
    }

    #[test]
    fn retro_propulsion_scales_gimbal_torque_with_effective_thrust() {
        let engine = RocketEngine {
            position_m: bevy::math::Vec3::new(0.0, -5.0, 0.0),
            thrust_axis: bevy::math::Vec3::Y,
            isp_sea_level: 250.0,
            isp_vacuum: 300.0,
            gimbal_range_deg: 10.0,
            rated_thrust_kn: 100.0,
            thrust_reference: ThrustReference::SeaLevel,
            throttle_min: 0.0,
            throttle_max: 1.0,
            max_ignitions: 2,
            ignition_count: 1,
            state: EngineState::Running,
        };
        let vehicle = Rocket {
            name: "Detached stage".into(),
            diameter_m: 2.0,
            height_m: 10.0,
            stages: vec![RocketStage {
                name: "Booster".into(),
                diameter_m: 2.0,
                height_m: 10.0,
                dry_mass_kg: 100.0,
                propellant_mass_kg: 900.0,
                recovery_propellant_reserve_kg: None,
                landing_gear: None,
                grid_fins: None,
                fairing_dry_mass_kg: None,
                engines: vec![engine.clone()],
            }],
            parallel_boosters: None,
        };
        let center_of_mass_m = DVec3::new(0.0, -2.5, 0.0);
        let mut app = App::new();
        app.insert_resource(SimulationTime::new(1.0 / 64.0));
        app.add_systems(FixedUpdate, propulsion_gimbal);
        app.world_mut().spawn((
            SpentStage {
                parent_rocket: Entity::PLACEHOLDER,
                kind: SpentStageKind::Booster,
            },
            RocketPhysicsState {
                dynamics: RocketDynamicsState::new(
                    DVec3::ZERO,
                    DVec3::ZERO,
                    DQuat::IDENTITY,
                    1_000.0,
                    DMat3::IDENTITY,
                    center_of_mass_m,
                ),
            },
            RocketGeometry {
                radius_m: 1.0,
                height_m: 10.0,
                lower_extent_y_m: -5.0,
            },
            RocketFlightConditions::default(),
            RocketPropulsion {
                vehicle,
                active_stage: 0,
                propellant_remaining_kg: vec![900.0],
                booster_attachment: BoosterAttachmentState::Detached,
                throttle: 1.0,
                gimbal_pitch_rad: 0.1,
                gimbal_yaw_rad: 0.0,
                time_since_separation_s: 10.0,
                ullage_settle_time_s: 0.0,
                separations_count: 1,
                attached_payload_kg: 0.0,
            },
            RetroPropulsionEffect {
                thrust_multiplier: 0.5,
            },
            TorqueAccumulator::default(),
        ));

        app.world_mut().run_schedule(FixedUpdate);

        let torque = app
            .world_mut()
            .query::<&TorqueAccumulator>()
            .single(app.world())
            .unwrap()
            .torque_nm();
        let full = gimbal_torque_body(
            engine.position_m.as_dvec3(),
            center_of_mass_m,
            engine.thrust_axis.as_dvec3(),
            engine_thrust_n(&engine, 1.0, 0.0),
            clamp_gimbal(0.1, engine.gimbal_range_deg) as f64,
            0.0,
        );
        let expected = full * 0.5;
        assert!(full.length() > 1.0, "fixture must produce real torque");
        assert!(
            (torque - expected).length() < 1e-9,
            "retro torque {torque:?} must be half of {full:?}"
        );
    }
}

#[cfg(test)]
mod parallel_booster_pipeline_tests {
    use super::*;
    use crate::domain::entities::rocket::{
        EngineState, ParallelBoosters, Rocket, RocketEngine, RocketStage, ThrustReference,
    };
    use crate::domain::services::rocket_dynamics::{rocket_inertia_tensor, RocketDynamicsState};
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::infrastructure::bevy_adapters::rocket::dynamics::{
        accumulate_forces, integrate_6dof,
    };
    use crate::infrastructure::bevy_adapters::rocket::propulsion::{
        propulsion_consumption, propulsion_staging, propulsion_thrust,
    };

    fn engine(thrust_kn: f32) -> RocketEngine {
        RocketEngine {
            position_m: bevy::math::Vec3::new(0.0, -4.0, 0.0),
            thrust_axis: bevy::math::Vec3::Y,
            isp_sea_level: 1_000.0,
            isp_vacuum: 1_000.0,
            gimbal_range_deg: 0.0,
            rated_thrust_kn: thrust_kn,
            thrust_reference: ThrustReference::SeaLevel,
            throttle_min: 1.0,
            throttle_max: 1.0,
            max_ignitions: 1,
            ignition_count: 1,
            state: EngineState::Running,
        }
    }

    fn parallel_vehicle() -> Rocket {
        Rocket {
            name: "Parallel test".into(),
            diameter_m: 2.0,
            height_m: 12.0,
            stages: vec![RocketStage {
                name: "Core".into(),
                diameter_m: 2.0,
                height_m: 12.0,
                dry_mass_kg: 100.0,
                propellant_mass_kg: 100.0,
                recovery_propellant_reserve_kg: None,
                landing_gear: None,
                grid_fins: None,
                fairing_dry_mass_kg: None,
                engines: vec![engine(100.0)],
            }],
            parallel_boosters: Some(ParallelBoosters::new(
                RocketStage {
                    name: "Booster".into(),
                    diameter_m: 2.0,
                    height_m: 8.0,
                    dry_mass_kg: 20.0,
                    propellant_mass_kg: 20.0,
                    recovery_propellant_reserve_kg: None,
                    landing_gear: None,
                    grid_fins: None,
                    fairing_dry_mass_kg: None,
                    engines: vec![engine(50.0)],
                },
                vec![
                    bevy::math::Vec3::new(-3.0, -1.0, 0.0),
                    bevy::math::Vec3::new(3.0, -1.0, 0.0),
                ],
            )),
        }
    }

    fn run_parallel_sequence() -> (f64, f64, Vec<(DVec3, DVec3)>) {
        let mut app = App::new();
        app.insert_resource(SimulationTime::new(0.1));
        app.init_resource::<Assets<Mesh>>();
        app.init_resource::<Assets<StandardMaterial>>();
        register_rocket_messages(&mut app);
        app.add_systems(
            FixedUpdate,
            (
                propulsion_thrust,
                accumulate_forces,
                integrate_6dof,
                propulsion_consumption,
                propulsion_staging,
            )
                .chain(),
        );
        let vehicle = parallel_vehicle();
        let booster_attachment = BoosterAttachmentState::fresh_for(&vehicle);
        let (inertia, com) = rocket_inertia_tensor(280.0, 0.0, 1.0, 12.0);
        let rocket_entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::ZERO,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        280.0,
                        inertia,
                        com,
                    ),
                },
                RocketGeometry {
                    radius_m: 1.0,
                    height_m: 12.0,
                    lower_extent_y_m: -6.0,
                },
                RocketFlightConditions::default(),
                RocketPropulsion {
                    vehicle,
                    active_stage: 0,
                    propellant_remaining_kg: vec![100.0],
                    booster_attachment,
                    throttle: 1.0,
                    gimbal_pitch_rad: 0.0,
                    gimbal_yaw_rad: 0.0,
                    time_since_separation_s: 0.0,
                    ullage_settle_time_s: 0.0,
                    separations_count: 0,
                    attached_payload_kg: 0.0,
                },
                RetroPropulsionEffect::default(),
                ForceAccumulator::default(),
                TorqueAccumulator::default(),
                GravityAcceleration::default(),
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
            ))
            .id();

        app.world_mut().run_schedule(FixedUpdate);
        let joined_velocity_mps = app
            .world()
            .get::<RocketPhysicsState>(rocket_entity)
            .unwrap()
            .dynamics
            .velocity_mps
            .y;
        assert!(
            joined_velocity_mps > 0.07,
            "core + two boosters must exceed the core-only 100 kN impulse"
        );

        app.world_mut()
            .get_mut::<RocketPropulsion>(rocket_entity)
            .unwrap()
            .attached_booster_inventory_mut()
            .expect("parallel fixture starts with attached boosters")
            .fill(0.0);
        app.world_mut().run_schedule(FixedUpdate);
        let post_jettison = app.world().get::<RocketPropulsion>(rocket_entity).unwrap();
        assert!(!post_jettison.boosters_attached());
        assert!(post_jettison.attached_booster_inventory().is_none());
        assert_eq!(
            post_jettison.active_stage, 0,
            "core serial stage must remain active"
        );
        let core_remaining_after_jettison = post_jettison.propellant_remaining_kg[0];
        let mut debris = app
            .world_mut()
            .query_filtered::<&RocketPhysicsState, With<SpentStage>>()
            .iter(app.world())
            .map(|state| (state.dynamics.position_m, state.dynamics.velocity_mps))
            .collect::<Vec<_>>();
        debris.sort_by(|left, right| left.0.x.total_cmp(&right.0.x));
        assert_eq!(debris.len(), 2);
        assert!(debris[0].0.distance(debris[1].0) > 2.0);
        assert_eq!(
            app.world_mut()
                .query_filtered::<&LandingLegs, With<SpentStage>>()
                .iter(app.world())
                .count(),
            0,
            "parallel boosters must not inherit core landing gear"
        );

        app.world_mut().run_schedule(FixedUpdate);
        assert!(
            app.world()
                .get::<RocketPropulsion>(rocket_entity)
                .unwrap()
                .propellant_remaining_kg[0]
                < core_remaining_after_jettison,
            "the core must continue burning after booster separation"
        );
        (
            joined_velocity_mps,
            core_remaining_after_jettison as f64,
            debris,
        )
    }

    #[test]
    fn boosters_join_the_fixed_pipeline_then_jettison_deterministically() {
        let first = run_parallel_sequence();
        let second = run_parallel_sequence();
        assert_eq!(first.0.to_bits(), second.0.to_bits());
        assert_eq!(first.1.to_bits(), second.1.to_bits());
        assert_eq!(
            first
                .2
                .iter()
                .map(|(p, v)| (
                    p.to_array().map(f64::to_bits),
                    v.to_array().map(f64::to_bits)
                ))
                .collect::<Vec<_>>(),
            second
                .2
                .iter()
                .map(|(p, v)| (
                    p.to_array().map(f64::to_bits),
                    v.to_array().map(f64::to_bits)
                ))
                .collect::<Vec<_>>(),
        );
    }
}

#[cfg(test)]
mod render_interpolation_tests {
    use super::*;
    use crate::infrastructure::bevy_adapters::rocket::lifecycle::handle_rocket_launch_input;
    use crate::infrastructure::bevy_adapters::rocket::presentation::{
        capture_render_state, render_dynamics_state,
    };

    #[test]
    fn render_dynamics_interpolates_distinct_fixed_snapshots() {
        let current = RocketDynamicsState::new(
            DVec3::new(10.0, 20.0, 30.0),
            DVec3::new(1.0, 2.0, 3.0),
            DQuat::IDENTITY,
            100.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let previous = RocketDynamicsState {
            position_m: DVec3::new(-10.0, -20.0, -30.0),
            ..current
        };

        let rendered = render_dynamics_state(
            RocketRenderState {
                prev: previous,
                current,
            },
            0.5,
        );

        assert_eq!(rendered.position_m, DVec3::ZERO);
    }

    #[test]
    fn airborne_render_keeps_fixed_state_interpolation() {
        let current = RocketDynamicsState::new(
            DVec3::new(10.0, 0.0, 0.0),
            DVec3::ZERO,
            DQuat::IDENTITY,
            100.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let previous = RocketDynamicsState {
            position_m: DVec3::ZERO,
            ..current
        };

        let rendered = render_dynamics_state(
            RocketRenderState {
                prev: previous,
                current,
            },
            0.25,
        );

        assert_eq!(rendered.position_m, DVec3::new(2.5, 0.0, 0.0));
    }

    #[test]
    fn terminal_surface_states_render_the_latest_fixed_snapshot() {
        let dynamics = RocketDynamicsState::new(
            DVec3::new(10.0, 20.0, 30.0),
            DVec3::new(1.0, 2.0, 3.0),
            DQuat::IDENTITY,
            100.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let stale_snapshot = RocketDynamicsState {
            position_m: DVec3::new(-10.0, -20.0, -30.0),
            ..dynamics
        };
        let mut app = App::new();
        app.add_systems(Update, capture_render_state);
        for (mission, ground_rest) in [
            (RocketMissionState::Landing, false),
            (RocketMissionState::Landed, false),
            (RocketMissionState::Crashed, false),
            (RocketMissionState::Ascent, true),
        ] {
            app.world_mut().spawn((
                RocketPhysicsState { dynamics },
                mission,
                GroundRest {
                    active: ground_rest,
                },
                RocketRenderState {
                    prev: stale_snapshot,
                    current: stale_snapshot,
                },
            ));
        }

        app.update();

        let world = app.world_mut();
        let mut render_states = world.query::<&RocketRenderState>();
        for render in render_states.iter(world) {
            assert_eq!(render.prev, dynamics);
            assert_eq!(render.current, dynamics);
            assert_eq!(render_dynamics_state(*render, 0.0), dynamics);
            assert_eq!(render_dynamics_state(*render, 0.999), dynamics);
        }
    }

    #[test]
    fn launch_resets_pad_snapshots_before_enabling_interpolation() {
        let dynamics = RocketDynamicsState::new(
            DVec3::new(10.0, 20.0, 30.0),
            DVec3::new(1.0, 2.0, 3.0),
            DQuat::IDENTITY,
            100.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let stale_snapshot = RocketDynamicsState {
            position_m: DVec3::new(-10.0, -20.0, -30.0),
            ..dynamics
        };
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>();
        let rocket = app
            .world_mut()
            .spawn((
                RocketMissionState::PreLaunch,
                RocketPhysicsState { dynamics },
                RocketRenderState {
                    prev: stale_snapshot,
                    current: stale_snapshot,
                },
                RocketAutopilot {
                    ascent_pitch_over_engaged: true,
                    ..Default::default()
                },
            ))
            .id();
        app.add_systems(Update, handle_rocket_launch_input);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Space);

        app.update();

        let world = app.world();
        assert_eq!(
            *world.get::<RocketMissionState>(rocket).unwrap(),
            RocketMissionState::Launch
        );
        let render = world.get::<RocketRenderState>(rocket).unwrap();
        assert_eq!(render.prev, dynamics);
        assert_eq!(render.current, dynamics);
        assert!(
            !world
                .get::<RocketAutopilot>(rocket)
                .unwrap()
                .ascent_pitch_over_engaged,
            "a launch order must re-arm the tower-clearance gate from the pad"
        );
    }
}

/// Baseline-recording regression suite (spec: determinism-regression). This
/// module reuses the full ascent-pipeline harness and converts the
/// authoritative state into [`RocketStateSample`] rows for the
/// [`domain::services::regression`] toolkit:
///
/// - records a canonical ascent baseline to `tests/baselines/ascent.ron`
///   (commit it as the CI gate fixture),
/// - re-simulates and compares per-tick/per-variable within the documented
///   tolerances, and
/// - proves the whole recording is bitwise reproducible across two fresh runs
///   (the deterministic-regression guarantee, AGENTS.md section 44/46).
///
/// Baseline recording is intentionally outside this test module so changing a
/// fixture always requires an explicit reviewed audit trail.
#[cfg(test)]
#[cfg(feature = "dem")]
mod determinism_regression_tests {
    use super::ascent_pipeline_tests::ascent_app;
    use super::*;
    use crate::domain::entities::rocket::RocketMissionState as DomainMission;
    use crate::domain::services::gravity::gravitational_parameter;
    use crate::domain::services::guidance::AutopilotMode;
    use crate::domain::services::physics_orbital::LowEarthOrbitTarget;
    use crate::domain::services::reference_frames::{
        planet_equatorial_reference_x_axis, planet_inertial_rotation_axis,
    };
    use crate::domain::services::regression::{
        load_baseline_ron, save_baseline_ron, RegressionConfig, RocketStateSample,
    };
    use crate::domain::services::simulation_run::SimulationRunIdentity;
    use crate::domain::services::simulation_time::DEFAULT_FIXED_TIMESTEP_S;
    use crate::infrastructure::bevy_adapters::rocket::components::{
        RocketAutopilot, RocketMissionState, RocketPhysicsState,
    };

    /// Fixed-physics ticks captured in the baseline window (~4 s of ascent:
    /// liftoff, throttle slew, gravity-turn entry). Kept short so the fixture
    /// stays small while still exercising the full Guidance→Control→Forces→
    /// Integrate→GroundContact chain.
    const RECORD_TICKS: usize = 256;
    const GRAVITY_TURN_RECORD_TICKS: usize = 1_280;
    const EARTH_RADIUS_M: f64 = 6_371_000.0;

    fn ascent_run_identity(name: &str, software_revision: &str) -> SimulationRunIdentity {
        SimulationRunIdentity {
            scenario_id: name.into(),
            vehicle_model_id: "electron-like-test-fixture".into(),
            vehicle_configuration_sha256: None,
            launch_site_id: "ksc-default-geodetic".into(),
            environment_model_id: "test-earth-default-flight-conditions".into(),
            terrain_source_id: "planet-terrain-earth-default/pinned-launch-altitude".into(),
            ephemeris_authority_id: "synthetic-earth-orientation-j2000".into(),
            start_epoch_tdb_seconds_since_j2000: 0.0,
            state_reference_frame: "Earth-centered inertial".into(),
            numerical_integrator: "semi-implicit Euler".into(),
            fixed_timestep_s: DEFAULT_FIXED_TIMESTEP_S,
            random_seed: None,
            software_revision: software_revision.into(),
        }
    }

    fn baseline_path(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::var("REGRESSION_BASELINE_DIR").unwrap_or_else(|_| "tests/baselines".into());
        std::path::PathBuf::from(dir).join(format!("{name}.ron"))
    }

    /// Map the mission phase to a stable, order-independent code byte. The
    /// codes are fixed enum indices so a reordered enum would change the
    /// recorded trajectory's guidance_mode field — exactly what the regression
    /// gate should catch.
    fn mission_code(mission: RocketMissionState) -> u8 {
        match mission.0 {
            DomainMission::PreLaunch => 0,
            DomainMission::Launch => 1,
            DomainMission::Ascent => 2,
            DomainMission::Orbit => 3,
            DomainMission::DeorbitBurn => 4,
            DomainMission::ReentryCorridor => 5,
            DomainMission::PoweredDescent => 6,
            DomainMission::UnpoweredDescent => 7,
            DomainMission::Landing => 8,
            DomainMission::Landed => 9,
            DomainMission::Crashed => 10,
        }
    }

    /// Capture one authoritative state row from the single rocket.
    fn capture_sample(app: &mut App) -> RocketStateSample {
        let world = app.world_mut();
        let mut q = world.query::<(&RocketPhysicsState, &RocketMissionState)>();
        let (rocket, mission) = q.single(world).unwrap();
        let d = &rocket.dynamics;
        RocketStateSample::new(
            [d.position_m.x, d.position_m.y, d.position_m.z],
            [d.velocity_mps.x, d.velocity_mps.y, d.velocity_mps.z],
            [
                d.orientation.x,
                d.orientation.y,
                d.orientation.z,
                d.orientation.w,
            ],
            [
                d.angular_velocity_radps.x,
                d.angular_velocity_radps.y,
                d.angular_velocity_radps.z,
            ],
            d.mass_kg,
            mission_code(*mission),
        )
    }

    /// Run one fixed-step scenario and capture the initial state plus every
    /// completed tick. The sampled state remains the authoritative physics
    /// state, not a render transform or a presentation checkpoint.
    pub(super) fn record_app_samples(mut app: App, ticks: usize) -> Vec<RocketStateSample> {
        let mut samples = Vec::with_capacity(ticks + 1);
        samples.push(capture_sample(&mut app));
        for _ in 0..ticks {
            app.update();
            samples.push(capture_sample(&mut app));
        }
        samples
    }

    fn record_ascent_samples() -> Vec<RocketStateSample> {
        record_app_samples(ascent_app(), RECORD_TICKS)
    }

    fn record_ascent_gravity_turn_samples() -> Vec<RocketStateSample> {
        record_app_samples(ascent_app(), GRAVITY_TURN_RECORD_TICKS)
    }

    pub(super) fn safe_leo_insertion_app() -> App {
        let target = LowEarthOrbitTarget::default();
        let radius_m = EARTH_RADIUS_M + target.target_apoapsis_altitude_m;
        let circular_speed_mps = (gravitational_parameter(5.972e24) / radius_m).sqrt();
        let orientation = super::test_earth_orientation();
        let reference_normal = planet_inertial_rotation_axis(&orientation);
        let reference_x_axis = planet_equatorial_reference_x_axis(&orientation);
        let position_m = reference_x_axis * radius_m;
        let orbit_normal = reference_normal * target.target_inclination_rad.cos()
            - reference_normal.cross(reference_x_axis) * target.target_inclination_rad.sin();
        let velocity_mps = orbit_normal.cross(position_m).normalize() * circular_speed_mps;

        let mut app = ascent_app();
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).expect("one ascent vehicle")
        };
        let world = app.world_mut();
        let mut rocket = world
            .get_mut::<RocketPhysicsState>(entity)
            .expect("ascent vehicle physics state");
        rocket.dynamics.position_m = position_m;
        rocket.dynamics.velocity_mps = velocity_mps;
        *world
            .get_mut::<RocketMissionState>(entity)
            .expect("ascent vehicle mission") = RocketMissionState::Ascent;
        world
            .get_mut::<RocketAutopilot>(entity)
            .expect("ascent vehicle autopilot")
            .mode = AutopilotMode::Ascent;
        // The fixture constructs an orbiting state, not a pad hold. Leaving the
        // ascent app's `GroundRest` latched made the ground-contact system damp
        // this vehicle's velocity along the local surface normal every tick.
        world
            .get_mut::<GroundRest>(entity)
            .expect("ascent vehicle ground rest")
            .active = false;
        app
    }

    fn record_safe_leo_insertion_samples() -> Vec<RocketStateSample> {
        // One update initializes Bevy's fixed clock; the second runs the
        // insertion predicate and cuts thrust for the verified orbit state.
        record_app_samples(safe_leo_insertion_app(), 2)
    }

    fn compare_or_record_baseline(name: &str, current: Vec<RocketStateSample>) {
        let path = baseline_path(name);
        assert!(
            path.exists(),
            "committed {name} baseline is missing; record and review it outside the test suite"
        );
        let ron = std::fs::read_to_string(&path).expect("baseline readable");
        let baseline = load_baseline_ron(&ron).expect("baseline RON valid");
        assert!(
            baseline.audit.is_signed_off(),
            "baseline audit trail is incomplete"
        );
        assert!(
            baseline.hash_chain_consistent(),
            "baseline hash chain is inconsistent"
        );
        baseline
            .validate_comparison_identity(&ascent_run_identity(name, "current"))
            .unwrap_or_else(|error| panic!("baseline run identity is incompatible: {error}"));

        if std::env::var_os("REGRESSION_RECORD").is_some() {
            let mut recorded = baseline;
            recorded.git_commit = std::process::Command::new("git")
                .args(["rev-parse", "--short", "HEAD"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|commit| commit.trim().to_owned())
                .filter(|commit| !commit.is_empty())
                .unwrap_or_else(|| "uncommitted".to_string());
            recorded.run_identity = ascent_run_identity(name, &recorded.git_commit);
            recorded.samples = current;
            recorded.hash_chain = recorded.recompute_hash_chain();
            std::fs::write(
                path,
                save_baseline_ron(&recorded).expect("baseline serializes"),
            )
            .expect("baseline writes");
            return;
        }

        let divergences = baseline.compare(&current, &RegressionConfig::default());
        assert!(
            divergences.is_empty(),
            "{name} diverged from committed baseline:\n{}",
            divergences
                .iter()
                .map(|d| d.describe())
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// The CI gate: the freshly simulated ascent must match the committed
    /// baseline within the documented per-variable tolerances. Baselines are
    /// deliberately immutable in tests: recording requires an explicit,
    /// reviewed maintenance workflow outside CI.
    #[test]
    fn ascent_matches_committed_baseline_within_tolerances() {
        compare_or_record_baseline("ascent", record_ascent_samples());
    }

    #[test]
    fn ascent_gravity_turn_matches_committed_baseline_within_tolerances() {
        compare_or_record_baseline("ascent-gravity-turn", record_ascent_gravity_turn_samples());
    }

    #[test]
    fn safe_leo_insertion_matches_committed_baseline_within_tolerances() {
        compare_or_record_baseline("leo-insertion-safe", record_safe_leo_insertion_samples());
    }

    /// Two independent fresh-run recordings of the same flight must be
    /// bitwise identical (AGENTS.md section 44). This exercises the full
    /// harness through the public regression API rather than a hand-written
    /// snapshot, so a future change to either side is caught by the same
    /// path.
    #[test]
    fn two_fresh_ascent_runs_are_bitwise_identical() {
        let a = record_ascent_samples();
        let b = record_ascent_samples();
        assert_eq!(a.len(), b.len());
        let divergences = crate::domain::services::regression::compare_trajectory(
            &a,
            &b,
            &RegressionConfig::default(),
        );
        assert!(
            divergences.is_empty(),
            "identical runs diverged:\n{}",
            divergences
                .iter()
                .map(|d| d.describe())
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn two_fresh_ascent_gravity_turn_runs_are_bitwise_identical() {
        let a = record_ascent_gravity_turn_samples();
        let b = record_ascent_gravity_turn_samples();
        assert!(crate::domain::services::regression::compare_trajectory(
            &a,
            &b,
            &RegressionConfig::default(),
        )
        .is_empty());
    }

    #[test]
    fn two_fresh_safe_leo_insertion_runs_are_bitwise_identical() {
        let a = record_safe_leo_insertion_samples();
        let b = record_safe_leo_insertion_samples();
        assert!(crate::domain::services::regression::compare_trajectory(
            &a,
            &b,
            &RegressionConfig::default(),
        )
        .is_empty());
    }

    /// A deliberately injected perturbation well beyond the per-variable
    /// tolerance (a 0.5 m/s velocity error at a mid-flight tick) must be
    /// caught at the exact tick and variable — the invariant the CI gate
    /// relies on.
    #[test]
    fn injected_regression_is_reported_at_exact_tick_and_variable() {
        let mut baseline = record_ascent_samples();
        baseline[100].velocity_mps[0] += 0.5; // ≫ 1 µm/s tolerance
        let reference = record_ascent_samples();
        let divergences = crate::domain::services::regression::compare_trajectory(
            &reference,
            &baseline,
            &RegressionConfig::default(),
        );
        let hit = divergences
            .iter()
            .find(|d| {
                d.variable == crate::domain::services::regression::RegressionVariable::Velocity
            })
            .cloned();
        assert!(hit.is_some(), "velocity divergence must be reported");
        let hit = hit.unwrap();
        assert_eq!(hit.tick, 100);
        assert_eq!(
            hit.variable,
            crate::domain::services::regression::RegressionVariable::Velocity
        );
    }

    /// Sanity: the recorded baseline starts on the pad (ground contact) and
    /// reaches full throttle during the window — i.e. the fixture actually
    /// exercises the launch machinery and the samples are not all identical.
    #[test]
    fn recorded_baseline_is_a_real_flight() {
        let samples = match baseline_path("ascent").exists() {
            true => {
                let ron = std::fs::read_to_string(baseline_path("ascent")).unwrap();
                load_baseline_ron(&ron).unwrap().samples
            }
            false => record_ascent_samples(),
        };
        assert!(samples.len() > 1);
        // Position must move ~ a metre or more across the window (liftoff).
        let start = &samples[0];
        let end = &samples[samples.len() - 1];
        let dr = crate::domain::services::regression::vector_abs_diff(
            &start.position_m,
            &end.position_m,
        );
        assert!(
            dr > 1.0,
            "rocket barely moved ({dr:.3} m) — baseline is not a real flight"
        );
        // Velocity must grow (the vehicle is accelerating off the pad).
        let dv = crate::domain::services::regression::vector_abs_diff(
            &start.velocity_mps,
            &end.velocity_mps,
        );
        assert!(
            dv > 1.0,
            "rocket barely gained velocity ({dv:.3} m/s) — baseline is not an ascent"
        );
        // Mass must remain finite and positive throughout.
        assert!(
            samples
                .iter()
                .all(|s| s.mass_kg.is_finite() && s.mass_kg > 0.0),
            "mass became non-finite in the ascent baseline"
        );
        // Guidance must transition out of pre-launch.
        assert!(
            end.guidance_code >= 1,
            "guidance never advanced past pre-launch"
        );
    }
}

#[cfg(test)]
mod rcs_pipeline_tests {
    use super::*;
    use crate::domain::entities::rocket::Rocket;
    use crate::domain::services::simulation_time::SimulationTime;
    use crate::infrastructure::bevy_adapters::rocket::control::actuation_system;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    #[test]
    fn per_thruster_rcs_allocates_torque_and_draws_final_stage_propellant() {
        const DT: f64 = 1.0 / 64.0;
        let vehicle = Rocket::falcon9_test_fixture();
        let propellant_remaining_kg: Vec<f64> = vehicle
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();
        let final_stage_before_kg = f64::from(*propellant_remaining_kg.last().unwrap());

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_rocket_messages(&mut app);
        app.insert_resource(SimulationTime::new(DT));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            DT,
        )));

        let entity = app
            .world_mut()
            .spawn((
                RocketCommands {
                    rcs_torque_cmd_body: DVec3::X * 1_000.0,
                    ..Default::default()
                },
                RocketPropulsion {
                    vehicle,
                    active_stage: 0,
                    propellant_remaining_kg,
                    booster_attachment: BoosterAttachmentState::Detached,
                    throttle: 0.0,
                    gimbal_pitch_rad: 0.0,
                    gimbal_yaw_rad: 0.0,
                    time_since_separation_s: 10.0,
                    ullage_settle_time_s: 0.0,
                    separations_count: 0,
                    attached_payload_kg: 0.0,
                },
                TorqueAccumulator::default(),
                RocketAutopilot::default(),
                RocketMissionState::Orbit,
                RocketRcs::representative(5_000.0, 311.0),
            ))
            .id();

        app.add_systems(Update, actuation_system);
        app.update();

        let torque = app
            .world()
            .get::<TorqueAccumulator>(entity)
            .unwrap()
            .torque_nm();
        assert!(
            (torque.x - 1_000.0).abs() < 1e-6,
            "the thruster allocation must reproduce the commanded X torque: {torque:?}"
        );
        assert!(torque.y.abs() < 1e-9 && torque.z.abs() < 1e-9);

        let rcs = app.world().get::<RocketRcs>(entity).unwrap();
        assert!(rcs.propellant_used_kg > 0.0);
        assert!(rcs.last_allocation.is_some());

        // One tick's draw is below the f32 tank resolution; run long enough for
        // the f64 accumulator to drain a measurable chunk.
        for _ in 0..1_000 {
            app.update();
        }
        let propulsion = app.world().get::<RocketPropulsion>(entity).unwrap();
        assert!(
            propulsion.final_stage_propellant_kg() < final_stage_before_kg - 1.0,
            "RCS must draw from the final stage tank"
        );
        let rcs = app.world().get::<RocketRcs>(entity).unwrap();
        assert!(rcs.propellant_used_kg > 2.0);
    }

    #[test]
    fn failed_thruster_removes_authority_in_the_pipeline() {
        const DT: f64 = 1.0 / 64.0;
        let vehicle = Rocket::falcon9_test_fixture();
        let propellant_remaining_kg: Vec<f64> = vehicle
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_rocket_messages(&mut app);
        app.insert_resource(SimulationTime::new(DT));
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            DT,
        )));

        let mut rcs = RocketRcs::representative(5_000.0, 311.0);
        assert!(rcs.cluster.set_failed(0, true));
        let entity = app
            .world_mut()
            .spawn((
                RocketCommands {
                    rcs_torque_cmd_body: DVec3::X * 1_000.0,
                    ..Default::default()
                },
                RocketPropulsion {
                    vehicle,
                    active_stage: 0,
                    propellant_remaining_kg,
                    booster_attachment: BoosterAttachmentState::Detached,
                    throttle: 0.0,
                    gimbal_pitch_rad: 0.0,
                    gimbal_yaw_rad: 0.0,
                    time_since_separation_s: 10.0,
                    ullage_settle_time_s: 0.0,
                    separations_count: 0,
                    attached_payload_kg: 0.0,
                },
                TorqueAccumulator::default(),
                RocketAutopilot::default(),
                RocketMissionState::Orbit,
                rcs,
            ))
            .id();

        app.add_systems(Update, actuation_system);
        app.update();

        let torque = app
            .world()
            .get::<TorqueAccumulator>(entity)
            .unwrap()
            .torque_nm();
        assert!(
            torque.length() < 1e-9,
            "a failed +X thruster must leave no +X authority"
        );
    }
}
