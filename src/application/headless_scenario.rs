//! Presentation-free execution of one deterministic rocket scenario.

use crate::application::plugins::RocketFixedSimulationPlugin;
use crate::application::rocket_config::{RocketCatalog, VehicleSelection};
use crate::application::rocket_spawning::{spawn_rocket_physics, LaunchConfiguration};
use crate::domain::services::simulation_analysis::{
    analyze_simulation_artifact, EngineeringConstraint, SimulationAnalysisResult,
};
use crate::domain::services::simulation_artifact::{SimulationArtifact, SimulationTelemetryFrame};
use crate::domain::services::simulation_run::{
    SimulationRunIdentity, NUMERICAL_INTEGRATOR_SEMI_IMPLICIT_EULER,
    STATE_REFERENCE_FRAME_EARTH_CENTERED_INERTIAL,
};
use crate::domain::services::simulation_time::{SimulationTime, DEFAULT_FIXED_TIMESTEP_S};
#[cfg(feature = "dem")]
use crate::domain::services::terrain_source::resolved_earth_dem;
use crate::domain::value_objects::launch_site_coordinates::PredefinedLaunchSite;
use crate::domain::value_objects::recovery_deck::RecoveryDeckCoordinates;
use crate::infrastructure::bevy_adapters::entity_components::{
    PlanetAtmosphere, PlanetComponent, PlanetTerrain,
};
use crate::infrastructure::bevy_adapters::ephemeris::{
    update_ephemeris_snapshot, EphemerisAuthority, EphemerisPlugin, EphemerisSnapshot,
};
use crate::infrastructure::bevy_adapters::rocket::components::{
    LandingScorecard, ParachuteState, PrimaryVehicle, RecoveringStage, RocketMissionState,
    RocketPhysicsState, RocketPropulsion, RocketRcs, SpentStage, TerrainCollisionState,
};
use crate::infrastructure::bevy_adapters::rocket::recovery::RecoveryDeckRequest;
use crate::infrastructure::bevy_adapters::rocket::sets::RocketSet;
use crate::infrastructure::bevy_adapters::rocket::telemetry::{
    build_simulation_telemetry_frame, record_simulation_telemetry_system,
    SimulationTelemetryAccess, SimulationTelemetryRecorder,
};
use bevy::math::DVec3;
use bevy::prelude::*;
#[cfg(feature = "dem")]
use sha2::{Digest, Sha256};

#[cfg(feature = "dem")]
fn terrain_source_identity() -> Result<String, String> {
    let selection = resolved_earth_dem();
    let terrain_bytes = std::fs::read(&selection.path).map_err(|error| {
        format!(
            "cannot read terrain input {}: {error}",
            selection.path.display()
        )
    })?;
    Ok(format!(
        "earth-csdem-sha256:{:x}",
        Sha256::digest(terrain_bytes)
    ))
}

#[cfg(not(feature = "dem"))]
fn terrain_source_identity() -> Result<String, String> {
    Ok("earth-procedural-default".to_string())
}

/// A bounded, deterministic non-interactive flight execution request.
#[derive(Debug, Clone)]
pub struct HeadlessScenario {
    pub scenario_id: String,
    pub vehicle_key: Option<String>,
    pub launch_site: PredefinedLaunchSite,
    /// Optional downrange recovery deck at the sea surface. Presence selects
    /// the downrange profile: no boostback, an entry burn, then a deck landing.
    pub recovery_deck: Option<RecoveryDeckCoordinates>,
    pub fixed_steps: u64,
}

impl Default for HeadlessScenario {
    fn default() -> Self {
        Self {
            scenario_id: "papua-ascent".to_string(),
            vehicle_key: None,
            launch_site: PredefinedLaunchSite::Papua,
            recovery_deck: None,
            fixed_steps: 64 * 60,
        }
    }
}

/// Result data is simulation state only; no render transform is observed.
#[derive(Debug, Clone)]
pub struct HeadlessScenarioResult {
    pub identity: SimulationRunIdentity,
    pub executed_steps: u64,
    pub final_position_m: DVec3,
    pub final_velocity_mps: DVec3,
    pub final_mass_kg: f64,
}

/// Sequential batch result. Every scenario creates a fresh Bevy world through
/// `run_headless_scenario_artifact`, so no physics or clock resource is shared.
#[derive(Debug)]
pub struct BatchScenarioResult {
    pub scenario_id: String,
    pub result: Result<SimulationArtifact, String>,
}

/// Per-scenario analysis preserves batch isolation: artifacts are analyzed
/// after their fresh simulation worlds have completed.
#[derive(Debug)]
pub struct BatchScenarioAnalysisResult {
    pub scenario_id: String,
    pub result: Result<SimulationAnalysisResult, String>,
}

pub fn run_headless_batch(
    scenarios: impl IntoIterator<Item = HeadlessScenario>,
) -> Vec<BatchScenarioResult> {
    scenarios
        .into_iter()
        .map(|scenario| {
            let scenario_id = scenario.scenario_id.clone();
            let result = run_headless_scenario_artifact(scenario);
            BatchScenarioResult {
                scenario_id,
                result,
            }
        })
        .collect()
}

pub fn analyze_headless_batch(
    batch: &[BatchScenarioResult],
    constraints: &[EngineeringConstraint],
) -> Vec<BatchScenarioAnalysisResult> {
    batch
        .iter()
        .map(|scenario| BatchScenarioAnalysisResult {
            scenario_id: scenario.scenario_id.clone(),
            result: scenario
                .result
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|artifact| analyze_simulation_artifact(artifact, constraints)),
        })
        .collect()
}

/// Capture the initial primary-vehicle frame before the first fixed tick. The
/// shared fixed pipeline records every completed tick into the
/// [`SimulationTelemetryRecorder`] through the same frame model.
fn capture_telemetry_frame(app: &mut App) -> Result<SimulationTelemetryFrame, String> {
    let time = app.world().resource::<SimulationTime>();
    let epoch = time
        .tdb_epoch()
        .map_err(|error| error.to_string())?
        .seconds_since_j2000();
    let simulation_time_s = time.sim_time_s;
    let world = app.world_mut();
    let mut query = world.query_filtered::<SimulationTelemetryAccess, Without<SpentStage>>();
    let access = query.single(world).map_err(|error| error.to_string())?;
    let gravitational_parameter_m3_s2 = world
        .resource::<EphemerisSnapshot>()
        .gravitational_parameter_for_catalog_body(access.binding.planet_name.as_str());
    Ok(build_simulation_telemetry_frame(
        simulation_time_s,
        epoch,
        gravitational_parameter_m3_s2,
        &access,
    ))
}

fn spawn_headless_scenario(
    mut commands: Commands,
    catalog: Res<RocketCatalog>,
    selection: Res<VehicleSelection>,
    launch_site: Res<PredefinedLaunchSite>,
    snapshot: Res<EphemerisSnapshot>,
) {
    let earth_orientation = snapshot
        .orientation_for_catalog_body("Earth")
        .expect("ephemeris startup must provide Earth orientation");
    let terrain = PlanetTerrain::earth();
    let earth = crate::domain::services::planet_factory::PlanetFactory::create_by_name("Earth")
        .expect("Earth must exist in the celestial catalog");
    commands.spawn((
        PlanetComponent {
            domain_planet: earth,
            material: Handle::default(),
            has_texture: false,
            base_reflectance: 1.0,
            base_roughness: 1.0,
        },
        terrain.clone(),
        PlanetAtmosphere::default_for("Earth"),
    ));
    let configuration = LaunchConfiguration {
        catalog: &catalog,
        vehicle: &selection,
        site: *launch_site,
    };
    let rocket = spawn_rocket_physics(
        &mut commands,
        &configuration,
        terrain.source.as_ref(),
        earth_orientation,
    );
    commands.entity(rocket).insert(RocketMissionState::Launch);
}

/// Execute existing fixed rocket systems without constructing an interactive
/// world. Scientific kernels and the selected vehicle are validated while the
/// app is composed, before a single simulation tick runs.
pub fn run_headless_scenario(scenario: HeadlessScenario) -> Result<HeadlessScenarioResult, String> {
    let artifact = run_headless_scenario_artifact(scenario.clone())?;
    let final_frame = artifact
        .telemetry
        .last()
        .ok_or_else(|| "headless scenario did not record a rocket state".to_string())?;
    Ok(HeadlessScenarioResult {
        identity: artifact.run_identity,
        executed_steps: scenario.fixed_steps,
        final_position_m: DVec3::from_array(final_frame.state.position_m),
        final_velocity_mps: DVec3::from_array(final_frame.state.velocity_mps),
        final_mass_kg: final_frame.state.mass_kg,
    })
}

/// Compose and start a fresh isolated rocket-run world, returning the app and
/// the run identity derived from its validated kernel and vehicle selection.
fn build_headless_app(scenario: &HeadlessScenario) -> Result<(App, SimulationRunIdentity), String> {
    let catalog = RocketCatalog::from_dir().map_err(|error| error.to_string())?;
    let selection = VehicleSelection::from(scenario.vehicle_key.clone());
    let (_, vehicle) = catalog
        .resolve(&selection)
        .ok_or_else(|| format!("unknown vehicle '{}'", selection.selected_key()))?;
    let vehicle_model_id = vehicle.rocket.name.clone();
    let vehicle_configuration_sha256 = vehicle.configuration_sha256.clone();

    let terrain_source_id = terrain_source_identity()?;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    // The headless runner is a diagnostic tool: guidance and lifecycle edges
    // are the only way to see why a burn ended, and the fixed simulation does
    // not otherwise install a logger.
    app.add_plugins(bevy::log::LogPlugin::default());
    app.insert_resource(SimulationTime::new(DEFAULT_FIXED_TIMESTEP_S));
    app.insert_resource(catalog);
    app.insert_resource(selection);
    app.insert_resource(scenario.launch_site);
    if let Some(deck) = scenario.recovery_deck {
        app.insert_resource(RecoveryDeckRequest(deck));
    }
    app.add_plugins((EphemerisPlugin, RocketFixedSimulationPlugin));
    // Frame capture is consumed only by the artifact, so the headless
    // composition registers it instead of the interactive mode.
    app.add_systems(
        FixedUpdate,
        record_simulation_telemetry_system.in_set(RocketSet::Telemetry),
    );
    app.add_systems(
        Startup,
        spawn_headless_scenario.after(update_ephemeris_snapshot),
    );
    app.update();

    let simulation_time = app.world().resource::<SimulationTime>();
    let ephemeris = app.world().resource::<EphemerisAuthority>();
    let identity = SimulationRunIdentity {
        scenario_id: scenario.scenario_id.clone(),
        vehicle_model_id,
        vehicle_configuration_sha256: Some(vehicle_configuration_sha256),
        launch_site_id: scenario.launch_site.id().to_string(),
        environment_model_id: "earth-standard-atmosphere-v1".to_string(),
        terrain_source_id,
        ephemeris_authority_id: ephemeris.0.provenance().run_identity(),
        start_epoch_tdb_seconds_since_j2000: simulation_time
            .tdb_epoch()
            .map_err(|error| error.to_string())?
            .seconds_since_j2000(),
        state_reference_frame: STATE_REFERENCE_FRAME_EARTH_CENTERED_INERTIAL.to_string(),
        numerical_integrator: NUMERICAL_INTEGRATOR_SEMI_IMPLICIT_EULER.to_string(),
        fixed_timestep_s: DEFAULT_FIXED_TIMESTEP_S,
        random_seed: None,
        software_revision: option_env!("GIT_HASH").unwrap_or("unknown").to_string(),
    };
    identity.validate()?;
    Ok((app, identity))
}

/// Execute a fresh isolated simulation context and retain its fixed-tick output.
/// RCS propellant draw per vehicle entity, labelled by role.
///
/// The recovering booster remains in the normal rocket pipeline, so it carries
/// its own `RocketRcs`. Reporting only the first match conflated the two
/// vehicles and could not substantiate a per-vehicle fuel comparison.
fn collect_rcs_summaries(world: &mut World) -> Vec<(Entity, &'static str, f64)> {
    let mut primary_query = world.query_filtered::<(Entity, &RocketRcs), PrimaryVehicle>();
    let mut rows = primary_query
        .iter(world)
        .map(|(entity, rcs)| (entity, "primary", rcs.propellant_used_kg))
        .collect::<Vec<_>>();
    let mut recovering_query =
        world.query_filtered::<(Entity, &RocketRcs), With<RecoveringStage>>();
    rows.extend(
        recovering_query
            .iter(world)
            .map(|(entity, rcs)| (entity, "recovering-stage", rcs.propellant_used_kg)),
    );
    rows
}

pub fn run_headless_scenario_artifact(
    scenario: HeadlessScenario,
) -> Result<SimulationArtifact, String> {
    let (mut app, identity) = build_headless_app(&scenario)?;
    let mut artifact = SimulationArtifact::new(identity);
    artifact.telemetry.push(capture_telemetry_frame(&mut app)?);
    // The shared fixed pipeline records each completed tick through the same
    // frame model. Discard any frame a stray startup fixed step may have
    // produced, then drain per tick so the artifact owns every frame without
    // ever hitting the interactive bound.
    app.world_mut()
        .resource_mut::<SimulationTelemetryRecorder>()
        .frames
        .clear();

    for _ in 0..scenario.fixed_steps {
        app.world_mut().run_schedule(FixedUpdate);
        artifact.telemetry.append(
            &mut app
                .world_mut()
                .resource_mut::<SimulationTelemetryRecorder>()
                .frames,
        );
    }
    artifact.events = std::mem::take(
        &mut app
            .world_mut()
            .resource_mut::<SimulationTelemetryRecorder>()
            .events,
    );
    // Report RCS draw per vehicle. Selecting the first `RocketRcs` entity hid
    // which vehicle it belonged to: a recovering booster draws from its own
    // final stage, so a single number is not a comparison between vehicles.
    for (entity, role, propellant_used_kg) in collect_rcs_summaries(app.world_mut()) {
        bevy::log::info!(
            target: "rcs_summary",
            role,
            entity = ?entity,
            propellant_used_kg,
            "RCS propellant summary"
        );
    }
    // The artifact telemetry records the primary vehicle only. The booster
    // recovery entity flies an independent mission state machine, so its final
    // disposition has to be reported separately or it is invisible in a
    // headless run.
    let recovery_summaries = {
        let world = app.world_mut();
        let mut query = world.query_filtered::<(
            &RocketPhysicsState,
            &RocketPropulsion,
            &RocketMissionState,
            &TerrainCollisionState,
            &LandingScorecard,
            &ParachuteState,
        ), With<RecoveringStage>>();
        query
            .iter(world)
            .map(
                |(state, propulsion, mission, collision, scorecard, parachute)| {
                    let radius_m = state.dynamics.position_m.length();
                    (
                        state.dynamics.position_m,
                        state.dynamics.mass_kg,
                        propulsion
                            .propellant_remaining_kg
                            .first()
                            .copied()
                            .unwrap_or(0.0),
                        mission.code(),
                        collision.radar_altitude_m,
                        collision.ground_contact,
                        scorecard.recorded,
                        scorecard.touchdown_vertical_speed_mps,
                        scorecard.touchdown_lateral_speed_mps,
                        scorecard.touchdown_tilt_deg,
                        scorecard.distance_to_target_m,
                        parachute.drogue_deployed || parachute.main_deployed,
                        state.dynamics.velocity_mps.length(),
                        if radius_m > 1.0 {
                            state
                                .dynamics
                                .velocity_mps
                                .dot(state.dynamics.position_m / radius_m)
                        } else {
                            0.0
                        },
                        state.dynamics.angular_velocity_radps.length(),
                    )
                },
            )
            .collect::<Vec<_>>()
    };
    for (
        position_m,
        mass_kg,
        propellant_remaining_kg,
        mission_state_code,
        radar_altitude_m,
        ground_contact,
        scorecard_recorded,
        touchdown_vertical_speed_mps,
        touchdown_lateral_speed_mps,
        touchdown_tilt_deg,
        distance_to_target_m,
        parachute_deployed,
        speed_mps,
        radial_speed_mps,
        angular_speed_radps,
    ) in recovery_summaries
    {
        bevy::log::info!(
            target: "recovery_summary",
            position_x_m = position_m.x,
            position_y_m = position_m.y,
            position_z_m = position_m.z,
            mass_kg = mass_kg,
            propellant_remaining_kg = propellant_remaining_kg,
            mission_state_code = mission_state_code,
            radar_altitude_m = radar_altitude_m,
            ground_contact = ?ground_contact,
            scorecard_recorded = scorecard_recorded,
            touchdown_vertical_speed_mps = touchdown_vertical_speed_mps,
            touchdown_lateral_speed_mps = touchdown_lateral_speed_mps,
            touchdown_tilt_deg = touchdown_tilt_deg,
            distance_to_target_m = distance_to_target_m,
            parachute_deployed = parachute_deployed,
            speed_mps = speed_mps,
            radial_speed_mps = radial_speed_mps,
            angular_speed_radps = angular_speed_radps,
            "Recovery stage summary"
        );
    }
    artifact.validate()?;
    Ok(artifact)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::guidance::{
        attitude_from_direction, plane_change_guidance, AutopilotMode, EntryBurnPlan,
        LandingBurnSequence,
    };
    use crate::domain::services::reference_frames::{
        body_fixed_to_terrain_lat_lon, inertial_equatorial_reference_x_axis,
        planet_inertial_rotation_axis, planet_inertial_to_body_fixed,
    };
    use crate::domain::services::rocket_propulsion::STANDARD_GRAVITY_MPS2;
    use crate::domain::services::simulation_artifact::SimulationEventType;
    use crate::infrastructure::bevy_adapters::rocket::components::{
        AerodynamicForces, EntryBurnState, GroundRest, OrbitalElements, RocketAutopilot,
        RocketFlightConditions, RocketGeometry, RocketTelemetry, SpecificForceAcceleration,
        ThermalState,
    };
    use bevy::ecs::query::QueryData;
    use bevy::math::DQuat;
    use std::fmt::Write as _;

    #[test]
    fn rcs_summary_attributes_each_vehicle_separately() {
        let mut world = World::new();
        let primary = world.spawn(RocketRcs::representative(1.0e4, 220.0)).id();
        world
            .get_mut::<RocketRcs>(primary)
            .unwrap()
            .propellant_used_kg = 42.5;
        let stage = world
            .spawn((RocketRcs::representative(1.0e4, 220.0), RecoveringStage))
            .id();
        world
            .get_mut::<RocketRcs>(stage)
            .unwrap()
            .propellant_used_kg = 15.9;

        let rows = collect_rcs_summaries(&mut world);
        assert_eq!(rows.len(), 2, "each vehicle reports its own draw");
        assert!(rows.contains(&(primary, "primary", 42.5)));
        assert!(rows.contains(&(stage, "recovering-stage", 15.9)));
    }

    #[test]
    fn repeated_headless_runs_are_bitwise_deterministic_and_identified() {
        let scenario = HeadlessScenario {
            fixed_steps: 4,
            ..default()
        };
        let first = run_headless_scenario(scenario.clone()).expect("first headless run succeeds");
        let second = run_headless_scenario(scenario).expect("second headless run succeeds");

        assert_eq!(first.identity, second.identity);
        assert_eq!(
            first.final_position_m.to_array(),
            second.final_position_m.to_array()
        );
        assert_eq!(
            first.final_velocity_mps.to_array(),
            second.final_velocity_mps.to_array()
        );
        assert_eq!(
            first.final_mass_kg.to_bits(),
            second.final_mass_kg.to_bits()
        );
        assert!(first
            .identity
            .vehicle_configuration_sha256
            .as_deref()
            .is_some_and(|checksum| checksum.len() == 64));
        let recorded = run_headless_scenario_artifact(HeadlessScenario {
            fixed_steps: 2,
            ..default()
        })
        .unwrap();
        let replay = crate::domain::services::simulation_artifact::ReplayTimeline::new(
            SimulationArtifact::from_ron(&recorded.to_ron().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(replay.artifact().telemetry.len(), 3);
        assert_eq!(replay.current().unwrap().state, recorded.telemetry[0].state);
        #[cfg(feature = "dem")]
        assert!(first.identity.terrain_source_id.contains("sha256:"));
    }

    #[test]
    fn every_predefined_launch_site_starts_its_own_terrain_scenario() {
        for site in PredefinedLaunchSite::ALL {
            let artifact = run_headless_scenario_artifact(HeadlessScenario {
                launch_site: site,
                fixed_steps: 1,
                ..default()
            })
            .unwrap_or_else(|error| panic!("{} headless run failed: {error}", site.label()));

            assert_eq!(artifact.run_identity.launch_site_id, site.id());
            assert_eq!(artifact.telemetry.len(), 2);
        }
    }

    #[test]
    fn batch_runs_are_isolated_and_report_their_scenarios() {
        let runs = run_headless_batch([
            HeadlessScenario {
                scenario_id: "one".into(),
                fixed_steps: 1,
                ..default()
            },
            HeadlessScenario {
                scenario_id: "two".into(),
                fixed_steps: 1,
                ..default()
            },
        ]);
        assert_eq!(runs.len(), 2);
        assert!(
            runs.iter().all(|run| run.result.is_ok()),
            "batch failures: {:?}",
            runs.iter()
                .map(|run| (&run.scenario_id, run.result.as_ref().err()))
                .collect::<Vec<_>>()
        );
        assert_ne!(
            runs[0].result.as_ref().unwrap().run_identity.scenario_id,
            runs[1].result.as_ref().unwrap().run_identity.scenario_id
        );
    }

    #[test]
    fn live_telemetry_propellant_fraction_falls_during_burn() {
        let scenario = HeadlessScenario {
            fixed_steps: 300,
            ..default()
        };
        let (mut app, _) = build_headless_app(&scenario).expect("headless app builds");

        for _ in 0..300 {
            app.world_mut().run_schedule(FixedUpdate);
        }

        let telemetry = app.world().resource::<RocketTelemetry>();
        assert!(
            telemetry.active_stage_propellant_fraction < 0.99,
            "active-stage fuel must fall below 99% after 4.7 s of burn, got {}",
            telemetry.active_stage_propellant_fraction
        );
        assert!(
            telemetry.active_stage_propellant_kg < telemetry.active_stage_initial_propellant_kg,
            "active-stage propellant must drop below its {} kg load, got {}",
            telemetry.active_stage_initial_propellant_kg,
            telemetry.active_stage_propellant_kg
        );
        assert!(
            telemetry.total_thrust_n > 0.0,
            "engines must be producing thrust, got {}",
            telemetry.total_thrust_n
        );
    }

    #[test]
    fn recorded_event_timeline_is_deterministic_and_ordered() {
        let scenario = HeadlessScenario {
            fixed_steps: 64 * 10,
            ..default()
        };
        let first = run_headless_scenario_artifact(scenario.clone()).expect("first run");
        let second = run_headless_scenario_artifact(scenario).expect("second run");

        assert_eq!(first.events, second.events);
        assert!(
            !first.events.is_empty(),
            "an ascent must record authoritative lifecycle events"
        );
        assert_eq!(
            first.events[0].event_type,
            Some(SimulationEventType::Ignition),
            "the first recorded event must be the engine ignition"
        );
        for window in first.events.windows(2) {
            assert!(window[1].simulation_time_s >= window[0].simulation_time_s);
        }
    }

    #[test]
    fn batch_analysis_uses_each_completed_artifact() {
        let batch = run_headless_batch([HeadlessScenario {
            fixed_steps: 1,
            ..default()
        }]);
        let analysis = analyze_headless_batch(&batch, &[]);
        assert_eq!(analysis.len(), 1);
        assert!(analysis[0].result.is_ok());
    }

    /// The verified deck landing is the headline recovery result, so the suite
    /// must be able to reproduce it, not only a manually typed command line.
    ///
    /// Requires the Earth DEM payload the committed flight used. Without it the
    /// procedural fallback is a different surface, so the test returns early
    /// rather than asserting a landing on geometry that was never verified.
    #[cfg(feature = "dem")]
    #[test]
    fn committed_deck_landing_reproduces_its_verified_touchdown() {
        let dem_root = std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid");
        let starbase_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_starbase");
        if !dem_root.exists() || !starbase_root.exists() {
            return;
        }

        // Deck placement re-verified after the lower 45→30 km entry-burn band
        // and deck-plane tangent normal moved the downrange track. This
        // placement reproduces a Landed verdict inside the unchanged
        // vertical/lateral touchdown bands with a positive propellant reserve.
        let artifact = run_headless_scenario_artifact(HeadlessScenario {
            scenario_id: "deck-landing-regression".into(),
            launch_site: PredefinedLaunchSite::Starbase,
            recovery_deck: Some(
                RecoveryDeckCoordinates::try_new(25.532_071, -88.534_745)
                    .expect("verified deck coordinate"),
            ),
            fixed_steps: 42_000,
            ..HeadlessScenario::default()
        })
        .expect("deck flight runs");

        let touchdown = artifact
            .events
            .iter()
            .find(|event| event.event_type == Some(SimulationEventType::Touchdown))
            .unwrap_or_else(|| {
                panic!(
                    "the verified placement must record a touchdown; events: {:#?}",
                    artifact.events
                )
            });
        assert!(
            !artifact.events.iter().any(|event| matches!(
                event.event_type,
                Some(SimulationEventType::Crash | SimulationEventType::Splashdown)
            )),
            "the verified placement must not crash or splash"
        );
        assert!(
            touchdown.simulation_time_s > 500.0,
            "touchdown at T+{:.1} s is not the recovery-phase landing",
            touchdown.simulation_time_s
        );

        // The typed artifact event carries the verdict as text; parsing it here
        // keeps the verified approach speed under regression instead of only
        // checking that some touchdown happened.
        let mut touchdown_detail = touchdown.detail.split_whitespace();
        let vertical = touchdown_detail
            .find_map(|field| field.strip_prefix("vertical_speed_mps="))
            .expect("touchdown detail carries the vertical speed")
            .parse::<f64>()
            .expect("vertical speed is numeric");
        let lateral = touchdown
            .detail
            .split_whitespace()
            .find_map(|field| field.strip_prefix("lateral_mps="))
            .expect("touchdown detail carries the lateral speed")
            .parse::<f64>()
            .expect("lateral speed is numeric");
        assert!(
            (0.5..=2.5).contains(&vertical),
            "touchdown vertical speed {vertical:.3} m/s left the verified band"
        );
        assert!(
            lateral <= 2.5,
            "touchdown lateral speed {lateral:.3} m/s left the verified band"
        );
    }

    #[derive(QueryData)]
    struct RecoverySweepAccess {
        physics: &'static RocketPhysicsState,
        propulsion: &'static RocketPropulsion,
        mission: &'static RocketMissionState,
        autopilot: &'static RocketAutopilot,
        conditions: &'static RocketFlightConditions,
        specific_force: &'static SpecificForceAcceleration,
        aero: &'static AerodynamicForces,
        thermal: &'static ThermalState,
        rcs: &'static RocketRcs,
        entry_burn: &'static EntryBurnState,
        geometry: &'static RocketGeometry,
        scorecard: &'static LandingScorecard,
        deck_target: &'static crate::infrastructure::bevy_adapters::rocket::components::DroneShipLandingTarget,
    }

    #[derive(Clone, Copy)]
    struct RecoveryTickSnapshot {
        position_m: DVec3,
        orientation: DQuat,
        angular_rate_radps: f64,
        mass_kg: f64,
        propellant_kg: f64,
        throttle: f32,
        mission: RocketMissionState,
        mode: AutopilotMode,
        target_landing_position_m: DVec3,
        conditions: RocketFlightConditions,
        specific_force_g: f64,
        aero_force_n: f64,
        heat_flux_w_m2: f64,
        rcs_used_kg: f64,
        entry_started: bool,
        entry_complete: bool,
        entry_plan: EntryBurnPlan,
        landing_sequence: LandingBurnSequence,
        lower_extent_y_m: f64,
        scorecard_recorded: bool,
        scorecard_vertical_mps: f64,
        scorecard_lateral_mps: f64,
        scorecard_tilt_deg: f64,
        scorecard_distance_m: f64,
        scorecard_over_water: bool,
        deck_contact: bool,
    }

    #[derive(Clone, Copy)]
    struct EntryBurnSample {
        time_s: f64,
        altitude_km: f64,
        airspeed_mps: f64,
        alignment_deg: f64,
        propellant_kg: f64,
    }

    struct RecoverySweepMeasurement {
        scenario_id: String,
        steps: u64,
        deck_lat_deg: f64,
        deck_lon_deg: f64,
        separation_time_s: Option<f64>,
        initial_propellant_kg: f64,
        initial_rcs_used_kg: f64,
        final_time_s: f64,
        outcome: &'static str,
        final_mission_code: u8,
        contact_time_s: Option<f64>,
        touchdown_vertical_speed_mps: f64,
        touchdown_lateral_speed_mps: f64,
        touchdown_tilt_deg: f64,
        touchdown_angular_rate_radps: f64,
        touchdown_deck_contact: bool,
        touchdown_over_water: bool,
        target_distance_m: f64,
        touchdown_latitude_deg: Option<f64>,
        touchdown_longitude_deg: Option<f64>,
        final_propellant_kg: f64,
        final_mass_kg: f64,
        final_rcs_used_kg: f64,
        rcs_at_entry_ignition_kg: Option<f64>,
        rcs_at_entry_cutoff_kg: Option<f64>,
        rcs_at_powered_descent_kg: Option<f64>,
        rcs_at_landing_kg: Option<f64>,
        coast_rcs_kg: Option<f64>,
        entry_burn_ignition: Option<EntryBurnSample>,
        entry_burn_cutoff: Option<EntryBurnSample>,
        entry_burn_dv_mps: Option<f64>,
        entry_burn_propellant_kg: Option<f64>,
        entry_gate_eligible_time_s: Option<f64>,
        alignment_wait_s: Option<f64>,
        peak_q_pa: f64,
        peak_q_time_s: Option<f64>,
        peak_q_altitude_km: f64,
        peak_q_mach: f64,
        peak_g: f64,
        peak_g_time_s: Option<f64>,
        peak_g_altitude_km: f64,
        peak_aero_g: f64,
        peak_heat_w_m2: f64,
        peak_heat_time_s: Option<f64>,
        peak_heat_altitude_km: f64,
        max_altitude_km: f64,
        alignment_hold_seen: bool,
        alignment_hold_duration_s: f64,
        alignment_hold_propellant_kg: f64,
        alignment_hold_max_lateral_error_m: f64,
        alignment_hold_min_altitude_m: Option<f64>,
        lateral_error_at_30m_m: Option<f64>,
        propellant_at_30m_kg: Option<f64>,
        landing_burn_start_t_s: Option<f64>,
        landing_burn_start_altitude_m: Option<f64>,
        landing_burn_start_propellant_kg: Option<f64>,
        terminal_transition_t_s: Option<f64>,
        terminal_transition_altitude_m: Option<f64>,
        terminal_transition_propellant_kg: Option<f64>,
    }

    impl RecoverySweepMeasurement {
        fn new(scenario_id: String, steps: u64, deck_lat_deg: f64, deck_lon_deg: f64) -> Self {
            Self {
                scenario_id,
                steps,
                deck_lat_deg,
                deck_lon_deg,
                separation_time_s: None,
                initial_propellant_kg: 0.0,
                initial_rcs_used_kg: 0.0,
                final_time_s: 0.0,
                outcome: "no_contact",
                final_mission_code: 0,
                contact_time_s: None,
                touchdown_vertical_speed_mps: 0.0,
                touchdown_lateral_speed_mps: 0.0,
                touchdown_tilt_deg: 0.0,
                touchdown_angular_rate_radps: 0.0,
                touchdown_deck_contact: false,
                touchdown_over_water: false,
                target_distance_m: 0.0,
                touchdown_latitude_deg: None,
                touchdown_longitude_deg: None,
                final_propellant_kg: 0.0,
                final_mass_kg: 0.0,
                final_rcs_used_kg: 0.0,
                rcs_at_entry_ignition_kg: None,
                rcs_at_entry_cutoff_kg: None,
                rcs_at_powered_descent_kg: None,
                rcs_at_landing_kg: None,
                coast_rcs_kg: None,
                entry_burn_ignition: None,
                entry_burn_cutoff: None,
                entry_burn_dv_mps: None,
                entry_burn_propellant_kg: None,
                entry_gate_eligible_time_s: None,
                alignment_wait_s: None,
                peak_q_pa: 0.0,
                peak_q_time_s: None,
                peak_q_altitude_km: 0.0,
                peak_q_mach: 0.0,
                peak_g: 0.0,
                peak_g_time_s: None,
                peak_g_altitude_km: 0.0,
                peak_aero_g: 0.0,
                peak_heat_w_m2: 0.0,
                peak_heat_time_s: None,
                peak_heat_altitude_km: 0.0,
                max_altitude_km: 0.0,
                alignment_hold_seen: false,
                alignment_hold_duration_s: 0.0,
                alignment_hold_propellant_kg: 0.0,
                alignment_hold_max_lateral_error_m: 0.0,
                alignment_hold_min_altitude_m: None,
                lateral_error_at_30m_m: None,
                propellant_at_30m_kg: None,
                landing_burn_start_t_s: None,
                landing_burn_start_altitude_m: None,
                landing_burn_start_propellant_kg: None,
                terminal_transition_t_s: None,
                terminal_transition_altitude_m: None,
                terminal_transition_propellant_kg: None,
            }
        }

        fn format_line(&self) -> String {
            fn opt(value: Option<f64>) -> String {
                value.map_or_else(|| "none".to_string(), |value| format!("{value:.6}"))
            }
            let ignition = self.entry_burn_ignition;
            let cutoff = self.entry_burn_cutoff;
            let mut line = String::from("CAPTURE_RESULT");
            let _ = write!(
                line,
                " scenario={} steps={} deck_lat_deg={:.9} deck_lon_deg={:.9}",
                self.scenario_id, self.steps, self.deck_lat_deg, self.deck_lon_deg
            );
            let _ = write!(
                line,
                " outcome={} final_mission_code={} separation_t_s={} final_t_s={:.6}",
                self.outcome,
                self.final_mission_code,
                opt(self.separation_time_s),
                self.final_time_s
            );
            let _ = write!(
                line,
                " initial_propellant_kg={:.6} final_propellant_kg={:.6} final_mass_kg={:.6}",
                self.initial_propellant_kg, self.final_propellant_kg, self.final_mass_kg
            );
            let _ = write!(
                line,
                " contact_t_s={} touchdown_vertical_mps={:.6} touchdown_lateral_mps={:.6} touchdown_tilt_deg={:.6} touchdown_angular_rate_radps={:.6} touchdown_deck_contact={} touchdown_over_water={} target_distance_m={:.6} touchdown_lat_deg={} touchdown_lon_deg={}",
                opt(self.contact_time_s),
                self.touchdown_vertical_speed_mps,
                self.touchdown_lateral_speed_mps,
                self.touchdown_tilt_deg,
                self.touchdown_angular_rate_radps,
                self.touchdown_deck_contact,
                self.touchdown_over_water,
                self.target_distance_m,
                opt(self.touchdown_latitude_deg),
                opt(self.touchdown_longitude_deg),
            );
            let _ = write!(
                line,
                " rcs_used_kg={:.6} rcs_at_entry_ignition_kg={} rcs_at_entry_cutoff_kg={} rcs_at_powered_descent_kg={} rcs_at_landing_kg={} coast_rcs_kg={}",
                self.final_rcs_used_kg,
                opt(self.rcs_at_entry_ignition_kg),
                opt(self.rcs_at_entry_cutoff_kg),
                opt(self.rcs_at_powered_descent_kg),
                opt(self.rcs_at_landing_kg),
                opt(self.coast_rcs_kg),
            );
            let _ = write!(
                line,
                " entry_ignition_t_s={} entry_ignition_altitude_km={} entry_ignition_airspeed_mps={} entry_ignition_alignment_deg={} entry_ignition_propellant_kg={}",
                opt(ignition.map(|sample| sample.time_s)),
                opt(ignition.map(|sample| sample.altitude_km)),
                opt(ignition.map(|sample| sample.airspeed_mps)),
                opt(ignition.map(|sample| sample.alignment_deg)),
                opt(ignition.map(|sample| sample.propellant_kg)),
            );
            let _ = write!(
                line,
                " entry_cutoff_t_s={} entry_cutoff_altitude_km={} entry_cutoff_airspeed_mps={} entry_cutoff_alignment_deg={} entry_cutoff_propellant_kg={} entry_burn_dv_mps={} entry_burn_propellant_kg={}",
                opt(cutoff.map(|sample| sample.time_s)),
                opt(cutoff.map(|sample| sample.altitude_km)),
                opt(cutoff.map(|sample| sample.airspeed_mps)),
                opt(cutoff.map(|sample| sample.alignment_deg)),
                opt(cutoff.map(|sample| sample.propellant_kg)),
                opt(self.entry_burn_dv_mps),
                opt(self.entry_burn_propellant_kg),
            );
            let _ = write!(
                line,
                " entry_gate_eligible_t_s={} alignment_wait_s={} peak_q_pa={:.6} peak_q_t_s={} peak_q_altitude_km={:.6} peak_q_mach={:.6} peak_g={:.6} peak_g_t_s={} peak_g_altitude_km={:.6} peak_aero_g={:.6} peak_heat_w_m2={:.6} peak_heat_t_s={} peak_heat_altitude_km={:.6} max_altitude_km={:.6}",
                opt(self.entry_gate_eligible_time_s),
                opt(self.alignment_wait_s),
                self.peak_q_pa,
                opt(self.peak_q_time_s),
                self.peak_q_altitude_km,
                self.peak_q_mach,
                self.peak_g,
                opt(self.peak_g_time_s),
                self.peak_g_altitude_km,
                self.peak_aero_g,
                self.peak_heat_w_m2,
                opt(self.peak_heat_time_s),
                self.peak_heat_altitude_km,
                self.max_altitude_km,
            );
            let _ = write!(
                line,
                " alignment_hold_seen={} alignment_hold_duration_s={:.6} alignment_hold_propellant_kg={:.6} alignment_hold_max_lateral_error_m={:.6} alignment_hold_min_altitude_m={} lateral_error_at_30m_m={} propellant_at_30m_kg={} landing_burn_start_t_s={} landing_burn_start_altitude_m={} landing_burn_start_propellant_kg={} terminal_transition_t_s={} terminal_transition_altitude_m={} terminal_transition_propellant_kg={}",
                self.alignment_hold_seen,
                self.alignment_hold_duration_s,
                self.alignment_hold_propellant_kg,
                self.alignment_hold_max_lateral_error_m,
                opt(self.alignment_hold_min_altitude_m),
                opt(self.lateral_error_at_30m_m),
                opt(self.propellant_at_30m_kg),
                opt(self.landing_burn_start_t_s),
                opt(self.landing_burn_start_altitude_m),
                opt(self.landing_burn_start_propellant_kg),
                opt(self.terminal_transition_t_s),
                opt(self.terminal_transition_altitude_m),
                opt(self.terminal_transition_propellant_kg),
            );
            line
        }
    }

    fn retrograde_alignment_deg(orientation: DQuat, air_relative_velocity_mps: DVec3) -> f64 {
        if !air_relative_velocity_mps.is_finite() || air_relative_velocity_mps.length() <= 1.0 {
            return 180.0;
        }
        let direction = -air_relative_velocity_mps.normalize();
        let thrust_axis = orientation * DVec3::Y;
        if thrust_axis.is_finite() && thrust_axis.length_squared() > 1.0e-24 {
            thrust_axis
                .normalize()
                .angle_between(direction)
                .to_degrees()
        } else {
            180.0
        }
    }

    fn terrain_lat_lon_of_inertial_position(
        world: &World,
        position_m: DVec3,
    ) -> Option<(f64, f64)> {
        let snapshot = world.get_resource::<EphemerisSnapshot>()?;
        let orientation = snapshot.orientation_for_catalog_body("Earth")?;
        let body_fixed = planet_inertial_to_body_fixed(position_m, orientation);
        Some(body_fixed_to_terrain_lat_lon(body_fixed))
    }

    fn apply_capture_sweep_plan_overrides(app: &mut App) {
        fn parse_f64(name: &str) -> Option<f64> {
            std::env::var(name)
                .ok()
                .map(|value| value.parse::<f64>().expect("numeric override"))
        }
        fn parse_u32(name: &str) -> Option<u32> {
            std::env::var(name)
                .ok()
                .map(|value| value.parse::<u32>().expect("integer override"))
        }
        let mut query = app
            .world_mut()
            .query_filtered::<&mut EntryBurnState, With<RecoveringStage>>();
        for mut entry_burn in query.iter_mut(app.world_mut()) {
            let mut plan = entry_burn.plan;
            if let Some(value) = parse_f64("CAPTURE_SWEEP_ENTRY_START_KM") {
                plan.start_altitude_m = value * 1_000.0;
            }
            if let Some(value) = parse_f64("CAPTURE_SWEEP_ENTRY_END_KM") {
                plan.end_altitude_m = value * 1_000.0;
            }
            if let Some(value) = parse_u32("CAPTURE_SWEEP_ENTRY_ENGINES") {
                plan.engines = value;
            }
            if let Some(value) = parse_u32("CAPTURE_SWEEP_LANDING_ENGINES") {
                plan.landing_engines = value;
            }
            if let Some(value) = parse_u32("CAPTURE_SWEEP_LANDING_BURN_ENGINES") {
                plan.landing_burn_engines = value;
            }
            if let Some(value) = parse_f64("CAPTURE_SWEEP_LANDING_SWITCH_MPS") {
                plan.landing_burn_switch_speed_mps = value;
            }
            if let Some(value) = parse_f64("CAPTURE_SWEEP_LANDING_SWITCH_ALT_M") {
                plan.landing_burn_switch_altitude_m = value;
            }
            if let Some(value) = parse_f64("CAPTURE_SWEEP_MIN_SPEED_MPS") {
                plan.min_speed_mps = value;
            }
            entry_burn.plan = plan;
        }
    }

    fn run_recovery_sweep_node(
        scenario: HeadlessScenario,
    ) -> Result<RecoverySweepMeasurement, String> {
        let deck = scenario
            .recovery_deck
            .ok_or_else(|| "capture sweep requires a recovery deck".to_string())?;
        let (mut app, _) = build_headless_app(&scenario)?;
        let trace_enabled = std::env::var("CAPTURE_SWEEP_TRACE").ok().as_deref() == Some("1");
        let earth_radius_m =
            crate::domain::services::planet_factory::PlanetFactory::create_by_name("Earth")
                .ok_or_else(|| "Earth must exist in the celestial catalog".to_string())?
                .radius_km as f64
                * 1_000.0;
        let mut measurement = RecoverySweepMeasurement::new(
            scenario.scenario_id.clone(),
            scenario.fixed_steps,
            deck.latitude_deg,
            deck.longitude_deg,
        );
        let mut previous_entry_started = false;
        let mut previous_entry_complete = false;
        let mut previous_mode: Option<AutopilotMode> = None;
        let mut contact_captured = false;
        let mut alignment_hold_active = false;
        let mut alignment_hold_start_t = 0.0;
        let mut alignment_hold_start_propellant_kg = 0.0;
        let mut crossing_30m_captured = false;
        let mut last_time_s = 0.0;
        let mut last_propellant_kg = 0.0;
        let mut recovery_query = app
            .world_mut()
            .query_filtered::<RecoverySweepAccess, With<RecoveringStage>>();

        for _ in 0..scenario.fixed_steps {
            app.world_mut().run_schedule(FixedUpdate);
            if measurement.separation_time_s.is_none() {
                apply_capture_sweep_plan_overrides(&mut app);
            }
            let time_s = app.world().resource::<SimulationTime>().sim_time_s;
            let snapshot =
                recovery_query
                    .iter(app.world())
                    .next()
                    .map(|access| RecoveryTickSnapshot {
                        position_m: access.physics.dynamics.position_m,
                        orientation: access.physics.dynamics.orientation,
                        angular_rate_radps: access.physics.dynamics.angular_velocity_radps.length(),
                        mass_kg: access.physics.dynamics.mass_kg,
                        propellant_kg: access.propulsion.propellant_remaining_kg.iter().sum(),
                        throttle: access.propulsion.throttle,
                        mission: *access.mission,
                        mode: access.autopilot.mode,
                        target_landing_position_m: access.autopilot.target_landing_position_m,
                        conditions: *access.conditions,
                        specific_force_g: access.specific_force.value.length()
                            / STANDARD_GRAVITY_MPS2,
                        aero_force_n: access.aero.force_body.length(),
                        heat_flux_w_m2: access.thermal.total_heat_flux_w_m2,
                        rcs_used_kg: access.rcs.propellant_used_kg,
                        entry_started: access.entry_burn.sequence.started,
                        entry_complete: access.entry_burn.sequence.complete,
                        entry_plan: access.entry_burn.plan,
                        landing_sequence: access.autopilot.landing_burn_sequence,
                        lower_extent_y_m: f64::from(access.geometry.lower_extent_y_m),
                        scorecard_recorded: access.scorecard.recorded,
                        scorecard_vertical_mps: access.scorecard.touchdown_vertical_speed_mps,
                        scorecard_lateral_mps: access.scorecard.touchdown_lateral_speed_mps,
                        scorecard_tilt_deg: access.scorecard.touchdown_tilt_deg,
                        scorecard_distance_m: access.scorecard.distance_to_target_m,
                        scorecard_over_water: access.scorecard.over_water,
                        deck_contact: access.deck_target.deck_contact,
                    });
            let Some(snapshot) = snapshot else {
                continue;
            };
            last_time_s = time_s;
            last_propellant_kg = snapshot.propellant_kg;
            let radius_m = snapshot.position_m.length();
            let up_dir = if radius_m > 1.0 {
                snapshot.position_m / radius_m
            } else {
                DVec3::ZERO
            };
            let altitude_m = (radius_m - earth_radius_m).max(0.0);
            let altitude_km = altitude_m / 1_000.0;
            let air_velocity_mps = snapshot.conditions.atmosphere_relative_velocity_mps;
            let airspeed_mps = snapshot.conditions.airspeed_mps;
            let alignment_deg = retrograde_alignment_deg(snapshot.orientation, air_velocity_mps);
            let entry_mode = matches!(
                snapshot.mode,
                AutopilotMode::EntryDescent | AutopilotMode::Reentry
            );

            if measurement.separation_time_s.is_none() {
                measurement.separation_time_s = Some(time_s);
                measurement.initial_propellant_kg = snapshot.propellant_kg;
                measurement.initial_rcs_used_kg = snapshot.rcs_used_kg;
            }
            measurement.max_altitude_km = measurement.max_altitude_km.max(altitude_km);
            let after_separation_tick = measurement
                .separation_time_s
                .is_some_and(|separation_time_s| time_s > separation_time_s);

            if entry_mode && after_separation_tick {
                if snapshot.conditions.dynamic_pressure_pa > measurement.peak_q_pa {
                    measurement.peak_q_pa = snapshot.conditions.dynamic_pressure_pa;
                    measurement.peak_q_time_s = Some(time_s);
                    measurement.peak_q_altitude_km = altitude_km;
                    measurement.peak_q_mach = snapshot.conditions.mach_number;
                }
                if snapshot.specific_force_g > measurement.peak_g {
                    measurement.peak_g = snapshot.specific_force_g;
                    measurement.peak_g_time_s = Some(time_s);
                    measurement.peak_g_altitude_km = altitude_km;
                }
                let aero_g = if snapshot.mass_kg > 0.0 {
                    snapshot.aero_force_n / (snapshot.mass_kg * STANDARD_GRAVITY_MPS2)
                } else {
                    0.0
                };
                measurement.peak_aero_g = measurement.peak_aero_g.max(aero_g);
                if snapshot.heat_flux_w_m2 > measurement.peak_heat_w_m2 {
                    measurement.peak_heat_w_m2 = snapshot.heat_flux_w_m2;
                    measurement.peak_heat_time_s = Some(time_s);
                    measurement.peak_heat_altitude_km = altitude_km;
                }
            }

            if entry_mode
                && !snapshot.entry_started
                && !snapshot.entry_complete
                && measurement.entry_gate_eligible_time_s.is_none()
            {
                let radial_speed_mps = air_velocity_mps.dot(up_dir);
                if altitude_m <= snapshot.entry_plan.start_altitude_m
                    && radial_speed_mps < 0.0
                    && airspeed_mps >= snapshot.entry_plan.min_speed_mps
                {
                    measurement.entry_gate_eligible_time_s = Some(time_s);
                }
            }
            if snapshot.entry_started && !previous_entry_started {
                let sample = EntryBurnSample {
                    time_s,
                    altitude_km,
                    airspeed_mps,
                    alignment_deg,
                    propellant_kg: snapshot.propellant_kg,
                };
                measurement.entry_burn_ignition = Some(sample);
                measurement.rcs_at_entry_ignition_kg = Some(snapshot.rcs_used_kg);
                measurement.coast_rcs_kg =
                    Some((snapshot.rcs_used_kg - measurement.initial_rcs_used_kg).max(0.0));
                if let Some(eligible_time_s) = measurement.entry_gate_eligible_time_s {
                    measurement.alignment_wait_s = Some((time_s - eligible_time_s).max(0.0));
                }
            }
            if snapshot.entry_complete && !previous_entry_complete {
                let sample = EntryBurnSample {
                    time_s,
                    altitude_km,
                    airspeed_mps,
                    alignment_deg,
                    propellant_kg: snapshot.propellant_kg,
                };
                measurement.entry_burn_cutoff = Some(sample);
                measurement.rcs_at_entry_cutoff_kg = Some(snapshot.rcs_used_kg);
                if let Some(ignition) = measurement.entry_burn_ignition {
                    measurement.entry_burn_dv_mps =
                        Some((ignition.airspeed_mps - sample.airspeed_mps).max(0.0));
                    measurement.entry_burn_propellant_kg =
                        Some((ignition.propellant_kg - sample.propellant_kg).max(0.0));
                }
            }

            if snapshot.mode == AutopilotMode::PoweredDescent
                && previous_mode != Some(AutopilotMode::PoweredDescent)
            {
                measurement.rcs_at_powered_descent_kg = Some(snapshot.rcs_used_kg);
            }
            if snapshot.mode == AutopilotMode::Landing
                && previous_mode != Some(AutopilotMode::Landing)
            {
                measurement.rcs_at_landing_kg = Some(snapshot.rcs_used_kg);
            }

            let terminal_mode = matches!(
                snapshot.mode,
                AutopilotMode::PoweredDescent | AutopilotMode::Landing
            );
            let has_target = snapshot.target_landing_position_m.length_squared() > 1.0;
            let deck_altitude_m = if has_target {
                let target = snapshot.target_landing_position_m;
                let contact_position_m = snapshot.position_m
                    + snapshot.orientation * DVec3::Y * snapshot.lower_extent_y_m;
                (contact_position_m - target)
                    .dot(target.normalize())
                    .max(0.0)
            } else {
                0.0
            };
            let lateral_error_m = if has_target && up_dir.length_squared() > 0.5 {
                let offset = snapshot.target_landing_position_m - snapshot.position_m;
                (offset - up_dir * offset.dot(up_dir)).length()
            } else {
                0.0
            };
            let terminal_gate_active = terminal_mode
                && !snapshot.scorecard_recorded
                && snapshot.landing_sequence == LandingBurnSequence::Terminal;
            if terminal_gate_active && !crossing_30m_captured && deck_altitude_m <= 30.0 {
                crossing_30m_captured = true;
                measurement.lateral_error_at_30m_m = Some(lateral_error_m);
                measurement.propellant_at_30m_kg = Some(snapshot.propellant_kg);
            }
            let alignment_hold_now =
                terminal_gate_active && lateral_error_m > 25.0 && deck_altitude_m < 30.0;
            if alignment_hold_now {
                measurement.alignment_hold_seen = true;
                measurement.alignment_hold_max_lateral_error_m = measurement
                    .alignment_hold_max_lateral_error_m
                    .max(lateral_error_m);
                measurement.alignment_hold_min_altitude_m = Some(
                    measurement
                        .alignment_hold_min_altitude_m
                        .map_or(deck_altitude_m, |minimum| minimum.min(deck_altitude_m)),
                );
            }
            if alignment_hold_now && !alignment_hold_active {
                alignment_hold_active = true;
                alignment_hold_start_t = time_s;
                alignment_hold_start_propellant_kg = snapshot.propellant_kg;
            } else if !alignment_hold_now && alignment_hold_active {
                alignment_hold_active = false;
                measurement.alignment_hold_duration_s += (time_s - alignment_hold_start_t).max(0.0);
                measurement.alignment_hold_propellant_kg +=
                    (alignment_hold_start_propellant_kg - snapshot.propellant_kg).max(0.0);
            }

            if terminal_mode
                && measurement.landing_burn_start_t_s.is_none()
                && snapshot.throttle > 0.0
            {
                let contact_position_m = snapshot.position_m
                    + snapshot.orientation * DVec3::Y * snapshot.lower_extent_y_m;
                let altitude_above_target_m = if has_target {
                    (contact_position_m - snapshot.target_landing_position_m)
                        .dot(snapshot.target_landing_position_m.normalize())
                } else {
                    altitude_m
                };
                measurement.landing_burn_start_t_s = Some(time_s);
                measurement.landing_burn_start_altitude_m = Some(altitude_above_target_m);
                measurement.landing_burn_start_propellant_kg = Some(snapshot.propellant_kg);
            }
            if terminal_mode
                && snapshot.landing_sequence == LandingBurnSequence::Terminal
                && measurement.terminal_transition_t_s.is_none()
            {
                let contact_position_m = snapshot.position_m
                    + snapshot.orientation * DVec3::Y * snapshot.lower_extent_y_m;
                let altitude_above_target_m = if has_target {
                    (contact_position_m - snapshot.target_landing_position_m)
                        .dot(snapshot.target_landing_position_m.normalize())
                } else {
                    altitude_m
                };
                measurement.terminal_transition_t_s = Some(time_s);
                measurement.terminal_transition_altitude_m = Some(altitude_above_target_m);
                measurement.terminal_transition_propellant_kg = Some(snapshot.propellant_kg);
            }
            if trace_enabled
                && terminal_mode
                && !snapshot.scorecard_recorded
                && has_target
                && (deck_altitude_m < 40.0 || lateral_error_m > 25.0)
            {
                let contact_position_m = snapshot.position_m
                    + snapshot.orientation * DVec3::Y * snapshot.lower_extent_y_m;
                let target_normal = snapshot.target_landing_position_m.normalize();
                let relative_m = contact_position_m - snapshot.target_landing_position_m;
                let deck_altitude_signed_m = relative_m.dot(target_normal);
                let relative_m = relative_m.reject_from(target_normal);
                println!(
                    "CAPTURE_TRACE scenario={} t={:.6} mode={:?} seq={:?} alt={:.3} deck_lat={:.3} lat_err={:.3} prop={:.3} throttle={:.3} vy={:.3} vlat={:.3} hold={}",
                    measurement.scenario_id,
                    time_s,
                    snapshot.mode,
                    snapshot.landing_sequence,
                    deck_altitude_signed_m,
                    relative_m.length(),
                    lateral_error_m,
                    snapshot.propellant_kg,
                    snapshot.throttle,
                    snapshot
                        .conditions
                        .atmosphere_relative_velocity_mps
                        .dot(up_dir),
                    snapshot
                        .conditions
                        .atmosphere_relative_velocity_mps
                        .cross(up_dir)
                        .length(),
                    alignment_hold_now,
                );
            }

            if snapshot.scorecard_recorded && !contact_captured {
                contact_captured = true;
                measurement.contact_time_s = Some(time_s);
                measurement.touchdown_vertical_speed_mps = snapshot.scorecard_vertical_mps;
                measurement.touchdown_lateral_speed_mps = snapshot.scorecard_lateral_mps;
                measurement.touchdown_tilt_deg = snapshot.scorecard_tilt_deg;
                measurement.touchdown_angular_rate_radps = snapshot.angular_rate_radps;
                measurement.touchdown_deck_contact = snapshot.deck_contact;
                measurement.touchdown_over_water = snapshot.scorecard_over_water;
                measurement.target_distance_m = snapshot.scorecard_distance_m;
                measurement.outcome = if matches!(snapshot.mission, RocketMissionState::Landed) {
                    "landed"
                } else if snapshot.scorecard_over_water {
                    "water_crash"
                } else {
                    "crash"
                };
                if let Some((latitude_deg, longitude_deg)) =
                    terrain_lat_lon_of_inertial_position(app.world(), snapshot.position_m)
                {
                    measurement.touchdown_latitude_deg = Some(latitude_deg);
                    measurement.touchdown_longitude_deg = Some(longitude_deg);
                }
            }

            previous_entry_started = snapshot.entry_started;
            previous_entry_complete = snapshot.entry_complete;
            previous_mode = Some(snapshot.mode);
        }

        if alignment_hold_active {
            measurement.alignment_hold_duration_s +=
                (last_time_s - alignment_hold_start_t).max(0.0);
            measurement.alignment_hold_propellant_kg +=
                (alignment_hold_start_propellant_kg - last_propellant_kg).max(0.0);
        }
        measurement.final_time_s = last_time_s;

        let final_snapshot = recovery_query.iter(app.world()).next().map(|access| {
            (
                access.mission.0.code(),
                *access.mission == RocketMissionState::Landed,
                access
                    .propulsion
                    .propellant_remaining_kg
                    .iter()
                    .sum::<f64>(),
                access.physics.dynamics.mass_kg,
                access.rcs.propellant_used_kg,
                access.scorecard.recorded,
                access.scorecard.over_water,
            )
        });
        if let Some((
            mission_code,
            mission_landed,
            propellant_kg,
            mass_kg,
            rcs_used_kg,
            recorded,
            over_water,
        )) = final_snapshot
        {
            measurement.final_mission_code = mission_code;
            measurement.final_propellant_kg = propellant_kg;
            measurement.final_mass_kg = mass_kg;
            measurement.final_rcs_used_kg = rcs_used_kg;
            if !contact_captured && recorded {
                measurement.outcome = if mission_landed {
                    "landed"
                } else if over_water {
                    "water_crash"
                } else {
                    "crash"
                };
            }
        }
        Ok(measurement)
    }

    #[test]
    #[ignore = "manual capture-envelope sweep; set CAPTURE_SWEEP_DECK_LAT and CAPTURE_SWEEP_DECK_LON"]
    fn measure_recovery_capture_node() {
        if !cfg!(feature = "dem") {
            panic!("capture sweep requires --features dem and the Earth terrain payload");
        }
        let latitude_deg = std::env::var("CAPTURE_SWEEP_DECK_LAT")
            .expect("set CAPTURE_SWEEP_DECK_LAT")
            .parse::<f64>()
            .expect("CAPTURE_SWEEP_DECK_LAT must be degrees");
        let longitude_deg = std::env::var("CAPTURE_SWEEP_DECK_LON")
            .expect("set CAPTURE_SWEEP_DECK_LON")
            .parse::<f64>()
            .expect("CAPTURE_SWEEP_DECK_LON must be degrees");
        let scenario_id = std::env::var("CAPTURE_SWEEP_SCENARIO")
            .unwrap_or_else(|_| "capture-envelope".to_string());
        let fixed_steps = std::env::var("CAPTURE_SWEEP_STEPS")
            .ok()
            .map(|value| {
                value
                    .parse::<u64>()
                    .expect("CAPTURE_SWEEP_STEPS must be an unsigned integer")
            })
            .unwrap_or(42_000);
        let scenario = HeadlessScenario {
            scenario_id,
            launch_site: PredefinedLaunchSite::Starbase,
            recovery_deck: Some(
                RecoveryDeckCoordinates::try_new(latitude_deg, longitude_deg)
                    .expect("capture sweep deck coordinate"),
            ),
            fixed_steps,
            ..HeadlessScenario::default()
        };
        let measurement =
            run_recovery_sweep_node(scenario).expect("capture sweep node flight completes");
        println!("{}", measurement.format_line());
    }
    fn circular_orbit_state(
        radius_m: f64,
        speed_mps: f64,
        inclination_rad: f64,
        reference_normal: DVec3,
        reference_x: DVec3,
    ) -> (DVec3, DVec3) {
        let position_m = reference_x * radius_m;
        let orbit_normal = (reference_normal * inclination_rad.cos()
            - reference_normal.cross(reference_x) * inclination_rad.sin())
        .normalize();
        let velocity_mps = orbit_normal.cross(position_m).normalize() * speed_mps;
        (position_m, velocity_mps)
    }

    fn insertion_test_app(
        position_m: DVec3,
        velocity_mps: DVec3,
        orientation: DQuat,
        target_inclination_rad: f64,
    ) -> App {
        let scenario = HeadlessScenario {
            launch_site: PredefinedLaunchSite::Starbase,
            fixed_steps: 0,
            ..HeadlessScenario::default()
        };
        let (mut app, _) = build_headless_app(&scenario).expect("headless insertion app builds");
        let entity = {
            let world = app.world_mut();
            let mut query = world.query_filtered::<Entity, With<RocketPhysicsState>>();
            query.single(world).expect("one rocket")
        };
        let world = app.world_mut();
        let mut rocket = world
            .get_mut::<RocketPhysicsState>(entity)
            .expect("rocket physics state");
        rocket.dynamics.position_m = position_m;
        rocket.dynamics.velocity_mps = velocity_mps;
        rocket.dynamics.orientation = orientation;
        rocket.dynamics.angular_velocity_radps = DVec3::ZERO;
        rocket.dynamics.angular_acceleration_radps2 = DVec3::ZERO;
        world
            .get_mut::<GroundRest>(entity)
            .expect("ground rest")
            .active = false;
        *world
            .get_mut::<RocketMissionState>(entity)
            .expect("mission state") = RocketMissionState::Orbit;
        let mut autopilot = world.get_mut::<RocketAutopilot>(entity).expect("autopilot");
        autopilot.mode = AutopilotMode::OrbitInsertion;
        autopilot.integral = DVec3::ZERO;
        autopilot.target_orbit.target_apoapsis_altitude_m = 200_000.0;
        autopilot.target_orbit.target_periapsis_altitude_m = 200_000.0;
        autopilot.target_orbit.target_inclination_rad = target_inclination_rad;
        app
    }

    #[test]
    fn off_nominal_insertion_plane_burn_reaches_target_inclination() {
        let earth = crate::domain::services::planet_factory::PlanetFactory::create_by_name("Earth")
            .expect("Earth exists");
        let base_radius_m = earth.radius_km as f64 * 1_000.0;
        let scenario = HeadlessScenario {
            launch_site: PredefinedLaunchSite::Starbase,
            fixed_steps: 0,
            ..HeadlessScenario::default()
        };
        let (probe_app, _) = build_headless_app(&scenario).expect("probe app builds");
        let snapshot = probe_app.world().resource::<EphemerisSnapshot>();
        let orientation = snapshot
            .orientation_for_catalog_body("Earth")
            .expect("Earth orientation")
            .clone();
        let mu_m3_s2 = snapshot
            .gravitational_parameter_for_catalog_body("Earth")
            .expect("Earth mu");
        let reference_normal = planet_inertial_rotation_axis(&orientation);
        let reference_x = inertial_equatorial_reference_x_axis(&orientation);
        let radius_m = base_radius_m + 200_000.0;
        let speed_mps = (mu_m3_s2 / radius_m).sqrt();
        let target_inclination_rad = 25.845_79_f64.to_radians();
        let initial_inclination_rad = target_inclination_rad - 0.5_f64.to_radians();
        let (position_m, velocity_mps) = circular_orbit_state(
            radius_m,
            speed_mps,
            initial_inclination_rad,
            reference_normal,
            reference_x,
        );
        let command = plane_change_guidance(
            position_m,
            velocity_mps,
            reference_normal,
            reference_x,
            target_inclination_rad,
            0.002,
            0.02,
        )
        .expect("0.5 degree plane error needs a trim");
        assert!(command.at_node, "fixture must start at an ascending node");
        let mut app = insertion_test_app(
            position_m,
            velocity_mps,
            attitude_from_direction(command.burn_direction),
            target_inclination_rad,
        );
        for _ in 0..1_200 {
            app.world_mut().run_schedule(FixedUpdate);
        }
        let (final_inclination_rad, final_apoapsis_m, final_periapsis_m, final_mode, final_mass_kg) = {
            let world = app.world_mut();
            let elements = *world
                .query_filtered::<&OrbitalElements, PrimaryVehicle>()
                .single(world)
                .expect("primary orbital elements");
            let final_mode = world
                .query::<&RocketAutopilot>()
                .single(world)
                .expect("autopilot")
                .mode;
            let final_mass_kg = world
                .query_filtered::<&RocketPhysicsState, PrimaryVehicle>()
                .single(world)
                .expect("primary rocket")
                .dynamics
                .mass_kg;
            (
                elements.inclination_rad,
                elements.apoapsis_m,
                elements.periapsis_m,
                final_mode,
                final_mass_kg,
            )
        };
        let remaining_plane_error_rad = (final_inclination_rad - target_inclination_rad).abs();
        assert!(
            remaining_plane_error_rad <= 0.0025,
            "plane burn ended {:.4} deg from target inclination (started 0.5 deg off)",
            remaining_plane_error_rad.to_degrees()
        );
        assert_ne!(final_mode, AutopilotMode::OrbitInsertion);
        assert!(
            (final_apoapsis_m - radius_m).abs() < 25_000.0
                && (final_periapsis_m - radius_m).abs() < 25_000.0,
            "normal plane burn disturbed apsides: {:.1} x {:.1} km",
            final_apoapsis_m / 1_000.0,
            final_periapsis_m / 1_000.0
        );
        println!(
            "OFF_NOMINAL_INSERTION final_inclination_deg={:.6} target_inclination_deg={:.6} remaining_plane_error_deg={:.6} apoapsis_km={:.3} periapsis_km={:.3} final_mass_kg={:.3}",
            final_inclination_rad.to_degrees(),
            target_inclination_rad.to_degrees(),
            remaining_plane_error_rad.to_degrees(),
            final_apoapsis_m / 1_000.0,
            final_periapsis_m / 1_000.0,
            final_mass_kg
        );
    }

    #[test]
    fn trimmed_insertion_apsides_preserve_the_100m_target_deadband() {
        let earth = crate::domain::services::planet_factory::PlanetFactory::create_by_name("Earth")
            .expect("Earth exists");
        let base_radius_m = earth.radius_km as f64 * 1_000.0;
        let scenario = HeadlessScenario {
            launch_site: PredefinedLaunchSite::Starbase,
            fixed_steps: 0,
            ..HeadlessScenario::default()
        };
        let (probe_app, _) = build_headless_app(&scenario).expect("probe app builds");
        let snapshot = probe_app.world().resource::<EphemerisSnapshot>();
        let orientation = snapshot
            .orientation_for_catalog_body("Earth")
            .expect("Earth orientation")
            .clone();
        let mu_m3_s2 = snapshot
            .gravitational_parameter_for_catalog_body("Earth")
            .expect("Earth mu");
        let reference_normal = planet_inertial_rotation_axis(&orientation);
        let reference_x = inertial_equatorial_reference_x_axis(&orientation);
        let target_inclination_rad = 25.845_79_f64.to_radians();
        let apoapsis_radius_m = base_radius_m + 200_000.0;
        let periapsis_radius_m = base_radius_m + 160_000.0;
        let semi_major_axis_m = 0.5 * (apoapsis_radius_m + periapsis_radius_m);
        let apoapsis_speed_mps =
            (mu_m3_s2 * (2.0 / apoapsis_radius_m - 1.0 / semi_major_axis_m)).sqrt();
        let (position_m, velocity_mps) = circular_orbit_state(
            apoapsis_radius_m,
            apoapsis_speed_mps,
            target_inclination_rad,
            reference_normal,
            reference_x,
        );
        let mut app = insertion_test_app(
            position_m,
            velocity_mps,
            attitude_from_direction(velocity_mps.normalize()),
            target_inclination_rad,
        );
        for _ in 0..2_000 {
            app.world_mut().run_schedule(FixedUpdate);
        }
        let (final_apoapsis_m, final_periapsis_m, final_plane_error_rad) = {
            let world = app.world_mut();
            let elements = *world
                .query_filtered::<&OrbitalElements, PrimaryVehicle>()
                .single(world)
                .expect("primary orbital elements");
            (
                elements.apoapsis_m,
                elements.periapsis_m,
                (elements.inclination_rad - target_inclination_rad).abs(),
            )
        };
        let target_periapsis_m = base_radius_m + 200_000.0;
        let target_apoapsis_m = base_radius_m + 200_000.0;
        let periapsis_error_m = final_periapsis_m - target_periapsis_m;
        let apoapsis_error_m = final_apoapsis_m - target_apoapsis_m;
        assert!(
            (-150.0..=5_000.0).contains(&periapsis_error_m),
            "trim stopped at periapsis error {periapsis_error_m:.3} m"
        );
        assert!(
            apoapsis_error_m.abs() <= 5_000.0,
            "trim left apoapsis error {apoapsis_error_m:.3} m"
        );
        println!(
            "TRIMMED_INSERTION apoapsis_km={:.3} periapsis_km={:.3} apoapsis_error_m={:.3} periapsis_error_m={:.3} remaining_plane_error_deg={:.6}",
            final_apoapsis_m / 1_000.0,
            final_periapsis_m / 1_000.0,
            apoapsis_error_m,
            periapsis_error_m,
            final_plane_error_rad.to_degrees()
        );
    }
    /// Manual flight verification for a launch that targets a different orbital
    /// plane than the minimum-inclination due-east track. It runs the real
    /// fixed pipeline from launch through separation, ascent cutoff, coast,
    /// circularization, and insertion completion, then reports the achieved
    /// inclination and apsides. Kept ignored because a full launch-to-orbit
    /// flight is several thousand seconds of fixed simulation.
    #[test]
    #[ignore = "manual full launch-to-orbit verification; set OFF_NOMINAL_TARGET_INCLINATION_DEG"]
    fn measure_off_nominal_launch_to_orbit() {
        if !cfg!(feature = "dem") {
            panic!("launch-to-orbit verification requires --features dem and the Earth terrain payload");
        }
        let target_inclination_deg = std::env::var("OFF_NOMINAL_TARGET_INCLINATION_DEG")
            .ok()
            .map(|value| {
                value
                    .parse::<f64>()
                    .expect("OFF_NOMINAL_TARGET_INCLINATION_DEG must be degrees")
            })
            .unwrap_or(28.5);
        let max_steps = std::env::var("OFF_NOMINAL_MAX_STEPS")
            .ok()
            .map(|value| {
                value
                    .parse::<u64>()
                    .expect("OFF_NOMINAL_MAX_STEPS must be an unsigned integer")
            })
            .unwrap_or(64 * 2_500);
        let scenario_id = std::env::var("OFF_NOMINAL_SCENARIO")
            .unwrap_or_else(|_| "off-nominal-launch-to-orbit".to_string());
        let trace_enabled = std::env::var("OFF_NOMINAL_TRACE").ok().as_deref() == Some("1");
        let target_inclination_rad = target_inclination_deg.to_radians();
        let scenario = HeadlessScenario {
            scenario_id: scenario_id.clone(),
            launch_site: PredefinedLaunchSite::Starbase,
            fixed_steps: 0,
            ..HeadlessScenario::default()
        };
        let (mut app, _) = build_headless_app(&scenario).expect("headless scenario builds");
        {
            let world = app.world_mut();
            let mut autopilot_query =
                world.query_filtered::<&mut RocketAutopilot, PrimaryVehicle>();
            let mut autopilot = autopilot_query
                .single_mut(world)
                .expect("one primary autopilot");
            autopilot.target_orbit.target_inclination_rad = target_inclination_rad;
            autopilot.target_orbit.target_apoapsis_altitude_m = 200_000.0;
            autopilot.target_orbit.target_periapsis_altitude_m = 200_000.0;
        }

        const STANDARD_GRAVITY_MPS2: f64 = 9.80665;
        let mut insertion_entry: Option<(u64, f64, f64, f64)> = None;
        let mut peak_q_pa = 0.0_f64;
        let mut peak_g = 0.0_f64;
        let mut peak_heat_w_m2 = 0.0_f64;
        let mut final_step = 0_u64;
        let mut final_time_s = 0.0_f64;
        let mut final_autopilot_mode = AutopilotMode::Off;
        let mut final_mission = RocketMissionState::PreLaunch;
        let mut final_elements = OrbitalElements::default();
        let mut final_mass_kg = 0.0_f64;
        let mut final_propellant_kg = 0.0_f64;
        let mut completed = false;

        for step in 1..=max_steps {
            app.world_mut().run_schedule(FixedUpdate);
            let world = app.world_mut();
            let elements = *world
                .query_filtered::<&OrbitalElements, PrimaryVehicle>()
                .single(world)
                .expect("primary orbital elements");
            let (autopilot_mode, plane_burn_active) = {
                let autopilot = world
                    .query_filtered::<&RocketAutopilot, PrimaryVehicle>()
                    .single(world)
                    .expect("primary autopilot");
                (autopilot.mode, autopilot.insertion_plane_burn_active)
            };
            let (mass_kg, position_m, velocity_mps, orientation) = {
                let physics = world
                    .query_filtered::<&RocketPhysicsState, PrimaryVehicle>()
                    .single(world)
                    .expect("primary rocket physics");
                (
                    physics.dynamics.mass_kg,
                    physics.dynamics.position_m,
                    physics.dynamics.velocity_mps,
                    physics.dynamics.orientation,
                )
            };
            let (
                propellant_kg,
                core_burning,
                throttle,
                active_stage,
                time_since_separation_s,
                ullage_settle_time_s,
                engine_status,
            ) = {
                let propulsion = world
                    .query_filtered::<&RocketPropulsion, PrimaryVehicle>()
                    .single(world)
                    .expect("primary propulsion");
                let engine_status = if trace_enabled {
                    propulsion.active_core_stage().map_or_else(
                        || "none".to_string(),
                        |stage| {
                            stage
                                .stage()
                                .engines
                                .iter()
                                .map(|engine| {
                                    format!(
                                        "{:?}:{}/{}",
                                        engine.state, engine.ignition_count, engine.max_ignitions
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(",")
                        },
                    )
                } else {
                    String::new()
                };
                (
                    propulsion.propellant_remaining_kg.iter().sum::<f64>(),
                    propulsion
                        .active_core_stage()
                        .is_some_and(|stage| stage.has_running_engines()),
                    propulsion.throttle,
                    propulsion.active_stage,
                    propulsion.time_since_separation_s,
                    propulsion.ullage_settle_time_s,
                    engine_status,
                )
            };
            let mission = *world
                .query_filtered::<&RocketMissionState, PrimaryVehicle>()
                .single(world)
                .expect("primary mission");
            let dynamic_pressure_pa = world
                .query_filtered::<&RocketFlightConditions, PrimaryVehicle>()
                .single(world)
                .expect("primary flight conditions")
                .dynamic_pressure_pa;
            let g_load = world
                .query_filtered::<&SpecificForceAcceleration, PrimaryVehicle>()
                .single(world)
                .expect("primary specific force")
                .value
                .length()
                / STANDARD_GRAVITY_MPS2;
            let heat_w_m2 = world
                .query_filtered::<&ThermalState, PrimaryVehicle>()
                .single(world)
                .expect("primary thermal state")
                .total_heat_flux_w_m2;
            let time_s = world.resource::<SimulationTime>().sim_time_s;
            peak_q_pa = peak_q_pa.max(dynamic_pressure_pa);
            peak_g = peak_g.max(g_load);
            peak_heat_w_m2 = peak_heat_w_m2.max(heat_w_m2);
            if insertion_entry.is_none() && autopilot_mode == AutopilotMode::OrbitInsertion {
                insertion_entry = Some((
                    step,
                    time_s,
                    elements.inclination_rad.to_degrees(),
                    elements.apoapsis_m / 1_000.0,
                ));
            }
            final_step = step;
            final_time_s = time_s;
            final_autopilot_mode = autopilot_mode;
            final_mission = mission;
            final_elements = elements;
            final_mass_kg = mass_kg;
            final_propellant_kg = propellant_kg;
            if trace_enabled && insertion_entry.is_some() && step % 64 == 0 {
                let plane = world
                    .resource::<EphemerisSnapshot>()
                    .orientation_for_catalog_body("Earth")
                    .and_then(|orientation_snapshot| {
                        let rotation_axis = planet_inertial_rotation_axis(orientation_snapshot);
                        let reference_x_axis =
                            inertial_equatorial_reference_x_axis(orientation_snapshot);
                        plane_change_guidance(
                            position_m,
                            velocity_mps,
                            rotation_axis,
                            reference_x_axis,
                            target_inclination_rad,
                            0.002,
                            0.05,
                        )
                    });
                let alignment_deg = plane.map(|command| {
                    (orientation * DVec3::Y)
                        .angle_between(command.burn_direction)
                        .to_degrees()
                });
                println!(
                    "OFF_TRACE t={:.3} mode={:?} alt_km={:.1} speed={:.1} apo_km={:.3} peri_km={:.3} ecc={:.5} inc={:.5} prop={:.1} throttle={:.3} core={} stage={} tsep={:.3} ullage={:.3} engines={} plane_active={} plane_at_node={} plane_dv={:.1} align_deg={}",
                    time_s,
                    autopilot_mode,
                    (position_m.length() - 6_371_000.0) / 1_000.0,
                    velocity_mps.length(),
                    elements.apoapsis_m / 1_000.0,
                    elements.periapsis_m / 1_000.0,
                    elements.eccentricity,
                    elements.inclination_rad.to_degrees(),
                    propellant_kg,
                    throttle,
                    core_burning,
                    active_stage,
                    time_since_separation_s,
                    ullage_settle_time_s,
                    engine_status,
                    plane_burn_active,
                    plane.is_some_and(|command| command.at_node),
                    plane.map_or(0.0, |command| command.delta_v_mps),
                    alignment_deg.map_or_else(
                        || "none".to_string(),
                        |value| format!("{:.3}", value)
                    ),
                );
            }
            if insertion_entry.is_some()
                && autopilot_mode == AutopilotMode::Off
                && mission == RocketMissionState::Orbit
                && !core_burning
            {
                completed = true;
                break;
            }
        }

        let inclination_error_rad = (final_elements.inclination_rad - target_inclination_rad).abs();
        let (insertion_step, insertion_time_s, insertion_inclination_deg, insertion_apoapsis_km) =
            insertion_entry.expect("ascent must enter orbit insertion");
        println!(
            "OFF_NOMINAL_LAUNCH_TO_ORBIT scenario={} target_inclination_deg={:.6} insertion_step={} insertion_t_s={:.6} insertion_inclination_deg={:.6} insertion_apoapsis_km={:.3} completed={} final_step={} final_time_s={:.6} final_autopilot_mode={:?} final_mission={:?} final_inclination_deg={:.6} inclination_error_deg={:.6} inclination_error_rad={:.9} apoapsis_km={:.3} periapsis_km={:.3} eccentricity={:.9} final_mass_kg={:.3} final_propellant_kg={:.3} peak_q_pa={:.1} peak_g={:.3} peak_heat_w_m2={:.1}",
            scenario_id,
            target_inclination_deg,
            insertion_step,
            insertion_time_s,
            insertion_inclination_deg,
            insertion_apoapsis_km,
            completed,
            final_step,
            final_time_s,
            final_autopilot_mode,
            final_mission,
            final_elements.inclination_rad.to_degrees(),
            inclination_error_rad.to_degrees(),
            inclination_error_rad,
            final_elements.apoapsis_m / 1_000.0,
            final_elements.periapsis_m / 1_000.0,
            final_elements.eccentricity,
            final_mass_kg,
            final_propellant_kg,
            peak_q_pa,
            peak_g,
            peak_heat_w_m2
        );
        assert!(completed, "launch-to-orbit insertion did not complete");
        assert_eq!(final_autopilot_mode, AutopilotMode::Off);
        assert_eq!(final_mission, RocketMissionState::Orbit);
        assert!(
            inclination_error_rad <= 0.0025,
            "insertion ended {:.4} deg from target inclination",
            inclination_error_rad.to_degrees()
        );
        let target_radius_m = 6_371_000.0 + 200_000.0;
        assert!(
            (final_elements.apoapsis_m - target_radius_m).abs() <= 25_000.0
                && (final_elements.periapsis_m - target_radius_m).abs() <= 25_000.0,
            "insertion ended at {:.1} x {:.1} km",
            final_elements.apoapsis_m / 1_000.0,
            final_elements.periapsis_m / 1_000.0
        );
    }
}
