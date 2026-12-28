// Rocket telemetry computation - encapsulated, trait-based design.

use super::components::*;
use super::events::{
    CommsBlackoutEvent, CrashEvent, EngineCutoffEvent, EngineIgnitionEvent, FairingSeparatedEvent,
    LiftoffEvent, MissionPhaseChangedEvent, SplashdownDetectedEvent, StageSeparatedEvent,
    TouchdownEvent,
};
use super::gravity_orbit::ActiveForceModel;
use crate::domain::entities::rocket::EngineState;
use crate::domain::services::aerodynamics::{total_angle_of_attack, total_sideslip};
use crate::domain::services::regression::RocketStateSample;
use crate::domain::services::rocket_propulsion::{
    stage_thrust_body, StagedDeltaVInput, STANDARD_GRAVITY_MPS2,
};
use crate::domain::services::simulation_artifact::{
    SimulationEventType, SimulationTelemetryEvent, SimulationTelemetryFrame,
};
use crate::domain::services::simulation_time::SimulationTime;
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use bevy::ecs::query::QueryData;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;

mod export;
mod feed;
mod recorder;

pub use export::{flight_recorder_csv, handle_flight_recorder_export_system, FLIGHT_EXPORT_DIR};
pub use feed::{
    mission_outcome_feed_system, rocket_event_feed_system, EventFeedLine, RocketEventFeed,
    EVENT_FEED_HISTORY, EVENT_FEED_VISIBLE_S,
};
pub(crate) use recorder::build_flight_log_entry;
pub use recorder::{
    handle_flight_recorder_input_system, FlightEventRecord, FlightLogEntry, FlightRecorder,
    FlightRecorderAction, MAX_RECORDED_EVENTS,
};

/// Presentation-free fixed-tick recorder. The artifact-consuming composition
/// (headless) registers [`record_simulation_telemetry_system`] and drains
/// `frames`; [`record_simulation_events_system`] fills the authoritative event
/// timeline for any composition that records events.
#[derive(Resource, Debug, Default)]
pub struct SimulationTelemetryRecorder {
    pub frames: Vec<SimulationTelemetryFrame>,
    pub events: Vec<SimulationTelemetryEvent>,
}

#[allow(clippy::too_many_arguments)]
pub fn record_simulation_events_system(
    time: Res<SimulationTime>,
    mut recorder: ResMut<SimulationTelemetryRecorder>,
    mut stages: MessageReader<StageSeparatedEvent>,
    mut fairings: MessageReader<FairingSeparatedEvent>,
    mut splashdowns: MessageReader<SplashdownDetectedEvent>,
    mut blackouts: MessageReader<CommsBlackoutEvent>,
    mut ignitions: MessageReader<EngineIgnitionEvent>,
    mut cutoffs: MessageReader<EngineCutoffEvent>,
    mut liftoffs: MessageReader<LiftoffEvent>,
    mut touchdowns: MessageReader<TouchdownEvent>,
    mut crashes: MessageReader<CrashEvent>,
    mut mission_phases: MessageReader<MissionPhaseChangedEvent>,
) {
    let event_time = time.sim_time_s;
    for event in ignitions.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "ignition".into(),
            detail: format!(
                "stage={} engines_started={}",
                event.stage_index, event.engines_started
            ),
            event_type: Some(SimulationEventType::Ignition),
        });
    }
    for event in cutoffs.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "cutoff".into(),
            detail: format!(
                "stage={} engines_stopped={}",
                event.stage_index, event.engines_stopped
            ),
            event_type: Some(SimulationEventType::Cutoff),
        });
    }
    for event in liftoffs.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "liftoff".into(),
            detail: format!(
                "upward_thrust_n={} weight_n={}",
                event.upward_thrust_n, event.weight_n
            ),
            event_type: Some(SimulationEventType::Liftoff),
        });
    }
    for event in touchdowns.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "touchdown".into(),
            detail: format!(
                "vertical_speed_mps={} lateral_mps={} tilt_deg={} slope_deg={}",
                event.vertical_speed_mps, event.lateral_speed_mps, event.tilt_deg, event.slope_deg
            ),
            event_type: Some(SimulationEventType::Touchdown),
        });
    }
    for event in crashes.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "crash".into(),
            detail: format!(
                "vertical_speed_mps={} tilt_deg={} terrain_lat_lon_deg={:?} lateral_speed_mps={} target_distance_m={}",
                event.vertical_speed_mps,
                event.tilt_deg,
                event.terrain_lat_lon_deg,
                event.lateral_speed_mps,
                event.target_distance_m
            ),
            event_type: Some(SimulationEventType::Crash),
        });
    }
    for event in mission_phases.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "mission_phase".into(),
            detail: format!("previous={:?} current={:?}", event.previous, event.current),
            event_type: Some(SimulationEventType::MissionPhaseChange),
        });
    }
    for event in stages.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "stage_separation".into(),
            detail: format!("shed_mass_kg={}", event.shed_mass_kg),
            event_type: Some(SimulationEventType::StageSeparation),
        });
    }
    for event in fairings.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "fairing_separation".into(),
            detail: format!("fairing_mass_kg={}", event.fairing_mass_kg),
            event_type: Some(SimulationEventType::FairingSeparation),
        });
    }
    for event in splashdowns.read() {
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "splashdown".into(),
            detail: format!(
                "vertical_speed_mps={} displaced_volume_m3={} buoyancy_force_n={} entry_drag_force_n={} positively_buoyant={} equilibrium_submerged_fraction={} terminal_sink_speed_mps={}",
                event.touchdown_vertical_speed_mps,
                event.impact.displaced_volume_m3,
                event.impact.buoyancy_force_n,
                event.impact.entry_drag_force_n,
                event.impact.positively_buoyant,
                event.impact.equilibrium_submerged_fraction,
                event.impact.terminal_sink_speed_mps
            ),
            event_type: Some(SimulationEventType::Splashdown),
        });
    }
    for event in blackouts.read() {
        let event_type = if event.blackout_active {
            SimulationEventType::BlackoutStarted
        } else {
            SimulationEventType::BlackoutEnded
        };
        recorder.events.push(SimulationTelemetryEvent {
            simulation_time_s: event_time,
            kind: "blackout".into(),
            detail: format!("active={}", event.blackout_active),
            event_type: Some(event_type),
        });
    }
}

fn telemetry_mission_code(mission: RocketMissionState) -> u8 {
    mission.0.code()
}

/// Authoritative primary-vehicle state needed for one telemetry frame. One
/// access definition keeps the interactive recorder and the headless artifact
/// from drifting apart.
#[derive(QueryData)]
pub struct SimulationTelemetryAccess {
    pub physics: &'static RocketPhysicsState,
    pub mission: &'static RocketMissionState,
    pub binding: &'static RocketPlanetBinding,
    pub propulsion: &'static RocketPropulsion,
    pub conditions: &'static RocketFlightConditions,
    pub collision: &'static TerrainCollisionState,
    pub thermal: &'static ThermalState,
    pub applied: Option<&'static AppliedPropulsionState>,
}

/// Build one presentation-free frame from a completed fixed-tick sample. This
/// is the single frame model shared by interactive and headless composition
/// (AGENTS.md section 16): the caller owns the frame, so there is no second
/// derivation of the same channels.
pub fn build_simulation_telemetry_frame(
    simulation_time_s: f64,
    epoch_tdb_seconds_since_j2000: f64,
    gravitational_parameter_m3_s2: Option<f64>,
    access: &SimulationTelemetryAccessItem,
) -> SimulationTelemetryFrame {
    let dynamics = &access.physics.dynamics;
    SimulationTelemetryFrame {
        simulation_time_s,
        epoch_tdb_seconds_since_j2000,
        state: RocketStateSample::new(
            [
                dynamics.position_m.x,
                dynamics.position_m.y,
                dynamics.position_m.z,
            ],
            [
                dynamics.velocity_mps.x,
                dynamics.velocity_mps.y,
                dynamics.velocity_mps.z,
            ],
            [
                dynamics.orientation.x,
                dynamics.orientation.y,
                dynamics.orientation.z,
                dynamics.orientation.w,
            ],
            [
                dynamics.angular_velocity_radps.x,
                dynamics.angular_velocity_radps.y,
                dynamics.angular_velocity_radps.z,
            ],
            dynamics.mass_kg,
            telemetry_mission_code(*access.mission),
        ),
        active_stage: access.propulsion.active_stage as u32,
        propellant_remaining_kg: access
            .propulsion
            .propellant_remaining_kg
            .iter()
            .copied()
            .sum(),
        throttle_unit: f64::from(access.propulsion.throttle),
        mach_number: access.conditions.mach_number,
        dynamic_pressure_pa: access.conditions.dynamic_pressure_pa,
        atmospheric_density_kg_m3: access.conditions.density_kg_m3,
        terrain_altitude_m: access.collision.radar_altitude_m,
        ground_contact: !matches!(
            access.collision.ground_contact,
            crate::domain::services::terrain_collision::GroundContact::None
        ),
        angle_of_attack_rad: total_angle_of_attack(
            dynamics.orientation.inverse() * access.conditions.atmosphere_relative_velocity_mps,
        ),
        total_heat_flux_w_m2: Some(access.thermal.total_heat_flux_w_m2),
        gravitational_parameter_m3_s2,
        applied_thrust_n: access.applied.map(|value| value.thrust_n),
        active_engine_count: access.applied.map(|value| value.active_engine_count),
    }
}

const MAX_SHARED_TELEMETRY_FRAMES: usize = 20_000;

/// Capture one authoritative primary-vehicle frame after fixed integration.
pub fn record_simulation_telemetry_system(
    sim_time: Res<SimulationTime>,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    mut recorder: ResMut<SimulationTelemetryRecorder>,
    query: Query<SimulationTelemetryAccess, PrimaryVehicle>,
) {
    let Ok(access) = query.single() else {
        return;
    };
    if recorder.frames.len() == MAX_SHARED_TELEMETRY_FRAMES {
        recorder.frames.remove(0);
    }
    let frame = build_simulation_telemetry_frame(
        sim_time.sim_time_s,
        sim_time
            .tdb_epoch()
            .map_or(f64::NAN, |epoch| epoch.seconds_since_j2000()),
        ephemeris_snapshot
            .gravitational_parameter_for_catalog_body(access.binding.planet_name.as_str()),
        &access,
    );
    recorder.frames.push(frame);
}

/// Context containing all data needed for telemetry computation.
#[derive(Debug, Clone)]
pub struct TelemetryContext<'a> {
    pub sim_time: f64,
    pub dt: f64,
    pub planet_mu_m3_s2: f64,
    pub planet_radius_m: f64,
    pub position_m: DVec3,
    pub velocity_mps: DVec3,
    pub orientation: DQuat,
    pub angular_velocity_radps: DVec3,
    pub mass_kg: f64,
    pub propulsion: &'a RocketPropulsion,
    /// Latest guidance/player command. Optional so isolated domain fixtures do
    /// not need to construct a command component; production always supplies
    /// it.
    pub commands: Option<&'a RocketCommands>,
    pub mission_state: &'a RocketMissionState,
    pub autopilot: &'a RocketAutopilot,
    pub orbital: &'a OrbitalElements,
    pub conditions: &'a RocketFlightConditions,
    pub comms: &'a CommsState,
    pub aero_forces: &'a AerodynamicForces,
    /// Completed-tick accelerometer sample. Is optional for isolated domain
    /// telemetry fixtures that do not run the fixed integration adapter.
    pub specific_force: Option<&'a SpecificForceAcceleration>,
    pub thermal: &'a ThermalState,
    pub ablation: &'a AblationState,
    pub parachute: &'a ParachuteState,
    pub collision: &'a TerrainCollisionState,
    pub force_model: crate::domain::services::gravity::ForceModelConfig,
}

#[derive(Debug, Clone, Copy)]
struct TelemetryThrust {
    body_force_n: DVec3,
    isp_vacuum_s: f64,
}

#[derive(Debug, Clone, Copy)]
struct TelemetryMassProperties {
    propellant_fraction: f64,
    active_stage_propellant_kg: f64,
    active_stage_propellant_fraction: f64,
    active_stage_initial_propellant_kg: f64,
    total_propellant_kg: f64,
}

impl<'a> TelemetryContext<'a> {
    /// Compute derived values used by multiple telemetry fields.
    fn derived(&self) -> DerivedTelemetry {
        let radius = self.position_m.length();
        if radius < 1.0 {
            return DerivedTelemetry::default();
        }

        let up_dir = self.position_m / radius;
        // MSL is AGL plus the local orthometric surface elevation. The terrain
        // authority supplies that offset, including the local geoid undulation;
        // subtracting only the catalog mean radius would report ellipsoidal
        // height above a sphere, not height above sea level.
        let altitude_msl_m =
            (self.collision.com_altitude_agl_m + self.collision.surface_elevation_msl_m).max(0.0);
        let relative_velocity = self.conditions.atmosphere_relative_velocity_mps;
        // The atmosphere is co-rotating (no wind model), so the air-relative
        // and ground-relative speeds coincide. The inertial speed is
        // deliberately a separate channel: in orbit it differs by the surface
        // rotation (up to ~465 m/s at the equator).
        let ground_speed = self.conditions.airspeed_mps;
        let airspeed = self.conditions.airspeed_mps;
        let inertial_speed = self.velocity_mps.length();
        let vertical_speed = relative_velocity.dot(up_dir);
        let horizontal_speed = (ground_speed * ground_speed - vertical_speed * vertical_speed)
            .max(0.0)
            .sqrt();

        let mach = self.conditions.mach_number;
        let q = self.conditions.dynamic_pressure_pa;

        let gravity_accel = self.planet_mu_m3_s2 / (radius * radius);
        let weight = self.mass_kg * gravity_accel;

        let thrust = self.compute_thrust(self.conditions.ambient_pressure_pa);
        let total_thrust_n = thrust.body_force_n.length();
        let tw_ratio = if weight > 0.0 {
            total_thrust_n / weight
        } else {
            0.0
        };

        // Sensed load factor is the completed fixed tick's non-gravitational
        // specific force. This includes every accumulated force mechanism,
        // such as thrust, aerodynamics, parachutes, and retro-propulsion. An
        // isolated domain fixture falls back to its available thrust/aero data.
        let sensed_force_world =
            self.orientation * (thrust.body_force_n + self.aero_forces.force_body);
        let g_load = self.specific_force.map_or_else(
            || sensed_force_world.length() / (self.mass_kg * STANDARD_GRAVITY_MPS2),
            |specific_force| specific_force.value.length() / STANDARD_GRAVITY_MPS2,
        );

        let body_velocity = self.orientation.inverse() * relative_velocity;
        // The total flow angle is the physical AoA/sideslip. Undefined at zero
        // airspeed; report NaN rather than a fabricated zero.
        let aoa = total_angle_of_attack(body_velocity).map_or(f64::NAN, |angle| angle.to_degrees());
        let aos = total_sideslip(body_velocity).map_or(f64::NAN, |angle| angle.to_degrees());

        let ang_vel = self.angular_velocity_radps;
        let roll_rate = ang_vel.y.to_degrees();
        let pitch_rate = ang_vel.x.to_degrees();
        let yaw_rate = ang_vel.z.to_degrees();

        // Bank angle: roll relative to the local horizontal frame (north-up-east).
        // In the local frame: up = radial, north = perpendicular to up and velocity,
        // east = up × north. Bank is the angle of body X axis projected onto
        // the horizontal plane, relative to north.
        let body_x = self.orientation * DVec3::X;
        let body_x_horizontal = body_x - body_x.dot(up_dir) * up_dir;
        // Compute local north: perpendicular to up and velocity (or arbitrary if speed ~0).
        let north = if body_velocity.length_squared() > 1e-6 {
            up_dir.cross(body_velocity).normalize_or_zero()
        } else {
            // At rest on pad, use an arbitrary but consistent north (perpendicular to up).
            if up_dir.z.abs() < 0.9 {
                up_dir.cross(DVec3::Z).normalize_or_zero()
            } else {
                up_dir.cross(DVec3::X).normalize_or_zero()
            }
        };
        let bank = if body_x_horizontal.length_squared() > 1e-6 && north.length_squared() > 1e-6 {
            // Angle between body X horizontal and local north, signed by east component.
            let angle = body_x_horizontal.angle_between(north).to_degrees();
            // Sign: positive = right wing down (body X east of north).
            let east = up_dir.cross(north);
            if body_x_horizontal.dot(east) < 0.0 {
                -angle
            } else {
                angle
            }
        } else {
            0.0
        };

        let mass_properties = self.compute_mass_properties();

        let delta_v = StagedDeltaVInput {
            stages: &self.propulsion.vehicle.stages,
            propellant_remaining_kg: &self.propulsion.propellant_remaining_kg,
            active_stage: self.propulsion.active_stage,
            attached_payload_kg: self.propulsion.attached_payload_kg,
            boosters: self.propulsion.vehicle.parallel_boosters.as_ref(),
            booster_propellant_remaining_kg: self
                .propulsion
                .attached_booster_inventory()
                .unwrap_or_default(),
            active_engine_count: None,
        }
        .calculate();

        // Signed height above the launch-pad plane. The autopilot target is the
        // pad (or recovery deck) in the planet-centered inertial frame; its
        // radial direction is the local pad normal.
        let altitude_launch_site_m =
            if self.autopilot.target_landing_position_m.length_squared() > 1.0 {
                (self.position_m - self.autopilot.target_landing_position_m)
                    .dot(self.autopilot.target_landing_position_m.normalize())
            } else {
                f64::NAN
            };
        let throttle_commanded = self
            .commands
            .map_or(self.propulsion.throttle, |commands| commands.throttle_cmd);

        // Blackout authority is the CommsState component written by
        // compute_plasma_blackout; telemetry only mirrors it here.
        let plasma_blackout = self.comms.in_blackout;

        DerivedTelemetry {
            altitude_msl_m,
            altitude_launch_site_m,
            inertial_speed,
            ground_speed,
            airspeed,
            vertical_speed,
            horizontal_speed,
            mach,
            q,
            total_thrust_n,
            isp_vac: thrust.isp_vacuum_s,
            tw_ratio,
            g_load,
            propellant_fraction: mass_properties.propellant_fraction,
            active_stage_propellant_kg: mass_properties.active_stage_propellant_kg,
            active_stage_propellant_fraction: mass_properties.active_stage_propellant_fraction,
            active_stage_initial_propellant_kg: mass_properties.active_stage_initial_propellant_kg,
            total_propellant_kg: mass_properties.total_propellant_kg,
            delta_v,
            throttle_commanded,
            aoa,
            aos,
            roll_rate,
            pitch_rate,
            yaw_rate,
            bank,
            plasma_blackout,
        }
    }

    fn compute_thrust(&self, ambient_pressure_pa: f64) -> TelemetryThrust {
        let throttle = self.propulsion.throttle.clamp(0.0, 1.0);
        if throttle <= 0.0 {
            return TelemetryThrust {
                body_force_n: DVec3::ZERO,
                isp_vacuum_s: 0.0,
            };
        }
        let active_core_stage = self.propulsion.running_core_stage();
        let mut thrust_body = active_core_stage.map_or(DVec3::ZERO, |(stage, core_throttle)| {
            stage_thrust_body(&stage.stage().engines, core_throttle, ambient_pressure_pa).0
        });
        if let Some((boosters, inventory)) = self.propulsion.attached_boosters() {
            for propellant_kg in inventory {
                if *propellant_kg > 0.0 {
                    thrust_body +=
                        stage_thrust_body(&boosters.stage.engines, throttle, ambient_pressure_pa).0;
                }
            }
        }
        let isp_vac = active_core_stage
            .and_then(|(stage, _)| {
                stage
                    .stage()
                    .engines
                    .iter()
                    .find(|engine| engine.state == EngineState::Running)
                    .map(|engine| engine.isp_vacuum as f64)
            })
            .or_else(|| {
                self.propulsion
                    .attached_boosters()
                    .and_then(|(boosters, _)| {
                        boosters
                            .stage
                            .engines
                            .iter()
                            .find(|engine| engine.state == EngineState::Running)
                            .map(|engine| engine.isp_vacuum as f64)
                    })
            })
            .unwrap_or(0.0);
        TelemetryThrust {
            body_force_n: thrust_body,
            isp_vacuum_s: isp_vac,
        }
    }

    fn compute_mass_properties(&self) -> TelemetryMassProperties {
        let total_propellant_initial: f64 = self
            .propulsion
            .vehicle
            .stages
            .iter()
            .map(|s| s.propellant_mass_kg as f64)
            .sum::<f64>()
            + self
                .propulsion
                .vehicle
                .parallel_boosters
                .as_ref()
                .map_or(0.0, |boosters| {
                    boosters.stage.propellant_mass_kg as f64 * boosters.count() as f64
                });
        let total_propellant_remaining: f64 =
            self.propulsion.propellant_remaining_kg.iter().sum::<f64>()
                + self
                    .propulsion
                    .attached_booster_inventory()
                    .unwrap_or_default()
                    .iter()
                    .sum::<f64>();
        let propellant_fraction = if total_propellant_initial > 0.0 {
            total_propellant_remaining / total_propellant_initial
        } else {
            0.0
        };
        // The active stage is the tank actually draining this burn. Its
        // configured load may have been partly reserved, but the fraction of
        // the catalogued load is the meaningful "fuel gauge" reading.
        let active_stage = self.propulsion.active_stage;
        let active_stage_propellant_kg = self
            .propulsion
            .propellant_remaining_kg
            .get(active_stage)
            .copied()
            .unwrap_or(0.0);
        let active_stage_initial_propellant_kg = self
            .propulsion
            .vehicle
            .stages
            .get(active_stage)
            .map(|stage| stage.propellant_mass_kg as f64)
            .unwrap_or(0.0);
        let active_stage_propellant_fraction = if active_stage_initial_propellant_kg > 0.0 {
            (active_stage_propellant_kg / active_stage_initial_propellant_kg).clamp(0.0, 1.0)
        } else {
            0.0
        };
        TelemetryMassProperties {
            propellant_fraction,
            active_stage_propellant_kg,
            active_stage_propellant_fraction,
            active_stage_initial_propellant_kg,
            total_propellant_kg: total_propellant_remaining,
        }
    }
}

/// Pre-computed derived telemetry values to avoid duplication.
#[derive(Debug, Clone, Default)]
struct DerivedTelemetry {
    altitude_msl_m: f64,
    altitude_launch_site_m: f64,
    inertial_speed: f64,
    ground_speed: f64,
    airspeed: f64,
    vertical_speed: f64,
    horizontal_speed: f64,
    mach: f64,
    q: f64,
    total_thrust_n: f64,
    isp_vac: f64,
    tw_ratio: f64,
    g_load: f64,
    propellant_fraction: f64,
    active_stage_propellant_kg: f64,
    active_stage_propellant_fraction: f64,
    active_stage_initial_propellant_kg: f64,
    total_propellant_kg: f64,
    delta_v: f64,
    throttle_commanded: f32,
    aoa: f64,
    aos: f64,
    roll_rate: f64,
    pitch_rate: f64,
    yaw_rate: f64,
    bank: f64,
    plasma_blackout: bool,
}

/// Compute telemetry from context into RocketTelemetry.
/// Pure function - no side effects, easy to test.
pub fn compute_telemetry_from_context<'a>(ctx: &TelemetryContext<'a>) -> RocketTelemetry {
    let d = ctx.derived();
    // Orbital elements are only meaningful once the vehicle has left the pad;
    // before that the authoritative `OrbitalElements` still holds its default.
    let prelaunch = *ctx.mission_state == RocketMissionState::PreLaunch;

    RocketTelemetry {
        force_model: ctx.force_model.validation_report(),
        altitude_agl_m: ctx.collision.com_altitude_agl_m,
        altitude_msl_m: d.altitude_msl_m,
        altitude_launch_site_m: d.altitude_launch_site_m,
        inertial_speed_mps: d.inertial_speed,
        ground_speed_mps: d.ground_speed,
        airspeed_mps: d.airspeed,
        velocity_total_mps: d.ground_speed,
        velocity_vertical_mps: d.vertical_speed,
        velocity_horizontal_mps: d.horizontal_speed,
        mach_number: d.mach,
        dynamic_pressure_pa: d.q,
        g_load: d.g_load,
        apoapsis_altitude_m: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.apoapsis_m - ctx.planet_radius_m
        },
        periapsis_altitude_m: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.periapsis_m - ctx.planet_radius_m
        },
        orbital_semi_major_axis_m: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.semi_major_axis_m
        },
        orbital_eccentricity: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.eccentricity
        },
        orbital_inclination_deg: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.inclination_rad.to_degrees()
        },
        orbital_raan_deg: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.longitude_ascending_node_rad.to_degrees()
        },
        orbital_arg_periapsis_deg: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.argument_of_periapsis_rad.to_degrees()
        },
        orbital_true_anomaly_deg: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.true_anomaly_rad.to_degrees()
        },
        orbital_period_s: if prelaunch {
            f64::NAN
        } else {
            ctx.orbital.orbital_period_s
        },
        target_apoapsis_altitude_m: ctx.autopilot.target_orbit.target_apoapsis_altitude_m,
        target_periapsis_altitude_m: ctx.autopilot.target_orbit.target_periapsis_altitude_m,
        target_inclination_deg: ctx
            .autopilot
            .target_orbit
            .target_inclination_rad
            .to_degrees(),
        tw_ratio: d.tw_ratio,
        delta_v_remaining_mps: d.delta_v,
        propellant_fraction: d.propellant_fraction,
        active_stage_propellant_kg: d.active_stage_propellant_kg,
        active_stage_propellant_fraction: d.active_stage_propellant_fraction,
        active_stage_initial_propellant_kg: d.active_stage_initial_propellant_kg,
        total_propellant_kg: d.total_propellant_kg,
        active_stage: ctx.propulsion.active_stage,
        mission_phase: *ctx.mission_state,
        total_thrust_n: d.total_thrust_n,
        mass_kg: ctx.mass_kg,
        isp_vacuum_s: d.isp_vac,
        angle_of_attack_deg: d.aoa,
        sideslip_angle_deg: d.aos,
        bank_angle_deg: d.bank,
        roll_rate_dps: d.roll_rate,
        pitch_rate_dps: d.pitch_rate,
        yaw_rate_dps: d.yaw_rate,
        throttle: ctx.propulsion.throttle,
        throttle_commanded: d.throttle_commanded,
        gimbal_pitch_deg: ctx.propulsion.gimbal_pitch_rad.to_degrees(),
        gimbal_yaw_deg: ctx.propulsion.gimbal_yaw_rad.to_degrees(),
        radar_altitude_m: ctx.collision.radar_altitude_m,
        terrain_slope_deg: ctx.collision.slope_deg,
        ground_contact: ctx.collision.ground_contact,
        convective_heat_flux_w_m2: ctx.thermal.convective_heat_flux_w_m2,
        radiative_heat_flux_w_m2: ctx.thermal.radiative_heat_flux_w_m2,
        total_heat_flux_w_m2: ctx.thermal.total_heat_flux_w_m2,
        nose_radius_m: ctx.ablation.nose_radius_m,
        tps_thickness_remaining_m: ctx.ablation.tps_thickness_remaining_m,
        plasma_blackout: d.plasma_blackout,
        drogue_deployed: ctx.parachute.deployment.drogue_deployed,
        main_deployed: ctx.parachute.deployment.main_deployed,
        over_water: ctx.collision.over_water,
        time_since_liftoff_s: ctx.autopilot.time_since_liftoff_s,
        touchdown_recorded: false,
        touchdown_vertical_speed_mps: 0.0,
        touchdown_lateral_speed_mps: 0.0,
        touchdown_tilt_deg: 0.0,
        touchdown_slope_deg: 0.0,
        touchdown_distance_to_target_m: 0.0,
        leg_compression_peak_m: 0.0,
        toppling: false,
    }
}

/// System: compute rocket telemetry and write to resource.
#[expect(
    clippy::type_complexity,
    clippy::too_many_arguments,
    reason = "Telemetry derives values from cohesive authoritative rocket components."
)]
pub fn compute_rocket_telemetry_system(
    sim_time: Res<SimulationTime>,
    force_model: Res<ActiveForceModel>,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    planet_query: Query<&PlanetComponent>,
    mut telemetry: ResMut<RocketTelemetry>,
    rocket_query: Query<
        (
            Entity,
            &RocketPlanetBinding,
            &RocketPhysicsState,
            &RocketPropulsion,
            Option<&RocketCommands>,
            &RocketMissionState,
            &RocketAutopilot,
            &OrbitalElements,
            &RocketFlightConditions,
            &CommsState,
            &ThermalState,
            &AblationState,
            &ParachuteState,
            &TerrainCollisionState,
        ),
        PrimaryVehicle,
    >,
    force_query: Query<(&AerodynamicForces, Option<&SpecificForceAcceleration>)>,
    // Phase 14 extras, read-only and disjoint from the tuple above.
    lifecycle_query: Query<(&LandingScorecard, &TipOverState), PrimaryVehicle>,
) {
    let dt = sim_time.fixed_timestep();
    let current_time = sim_time.sim_time_s;

    for (
        entity,
        binding,
        rocket,
        propulsion,
        commands,
        mission_state,
        autopilot,
        orbital,
        conditions,
        comms,
        thermal,
        ablation,
        parachute,
        collision,
    ) in rocket_query.iter()
    {
        let Ok((aero, specific_force)) = force_query.get(entity) else {
            continue;
        };
        let Some(planet) = planet_query
            .iter()
            .find(|p| p.matches_body(&binding.planet_name))
        else {
            continue;
        };
        let Some(planet_mu_m3_s2) =
            ephemeris_snapshot.gravitational_parameter_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };

        let ctx = TelemetryContext {
            sim_time: current_time,
            dt,
            planet_mu_m3_s2,
            planet_radius_m: planet.domain_planet.radius_km as f64 * 1000.0,
            position_m: rocket.dynamics.position_m,
            velocity_mps: rocket.dynamics.velocity_mps,
            orientation: rocket.dynamics.orientation,
            angular_velocity_radps: rocket.dynamics.angular_velocity_radps,
            mass_kg: rocket.dynamics.mass_kg,
            propulsion,
            commands,
            mission_state,
            autopilot,
            orbital,
            conditions,
            comms,
            aero_forces: aero,
            specific_force,
            thermal,
            ablation,
            parachute,
            collision,
            force_model: force_model.0,
        };

        *telemetry = compute_telemetry_from_context(&ctx);
    }

    // Overlay the Phase 14 lifecycle extras (scorecard + tip-over). The
    // primary telemetry tuple is already at the query-size cap, so these
    // read-only components ride in a second query; with a single primary
    // vehicle the merge is exact.
    for (scorecard, tip_over) in lifecycle_query.iter() {
        if !scorecard.recorded {
            continue;
        }
        telemetry.touchdown_recorded = true;
        telemetry.touchdown_vertical_speed_mps = scorecard.touchdown_vertical_speed_mps;
        telemetry.touchdown_lateral_speed_mps = scorecard.touchdown_lateral_speed_mps;
        telemetry.touchdown_tilt_deg = scorecard.touchdown_tilt_deg;
        telemetry.touchdown_slope_deg = scorecard.touchdown_slope_deg;
        telemetry.touchdown_distance_to_target_m = scorecard.distance_to_target_m;
        telemetry.leg_compression_peak_m = scorecard.leg_compression_peak_m;
        telemetry.toppling = tip_over.is_toppling();
    }
}

/// System: record flight data at intervals.
/// The rocket state is split across two read-only queries because Bevy query
/// tuples cap at 15 items; joining on Entity keeps it one logical record.
#[expect(
    clippy::type_complexity,
    reason = "Flight recording queries the complete authoritative rocket state."
)]
pub fn record_flight_data_system(
    sim_time: Res<SimulationTime>,
    force_model: Res<ActiveForceModel>,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    planet_query: Query<&PlanetComponent>,
    mut rocket_query: Query<(
        Entity,
        &RocketPlanetBinding,
        &RocketPhysicsState,
        &RocketPropulsion,
        Option<&RocketCommands>,
        &RocketMissionState,
        &RocketAutopilot,
        &OrbitalElements,
        &RocketFlightConditions,
        &CommsState,
        &AerodynamicForces,
        Option<&SpecificForceAcceleration>,
        &ThermalState,
        &AblationState,
    )>,
    recovery_query: Query<(&ParachuteState, &TerrainCollisionState)>,
    mut recorder_query: Query<&mut FlightRecorder>,
) {
    let current_time = sim_time.sim_time_s;
    let dt = sim_time.fixed_timestep();

    for (
        entity,
        binding,
        rocket,
        propulsion,
        commands,
        mission_state,
        autopilot,
        orbital,
        conditions,
        comms,
        aero,
        specific_force,
        thermal,
        ablation,
    ) in rocket_query.iter_mut()
    {
        if !recorder_query
            .get_mut(entity)
            .map(|r| r.should_record(current_time))
            .unwrap_or(false)
        {
            continue;
        }
        let Ok((parachute, collision)) = recovery_query.get(entity) else {
            continue;
        };

        let Some(planet) = planet_query
            .iter()
            .find(|p| p.matches_body(&binding.planet_name))
        else {
            continue;
        };
        let Some(planet_mu_m3_s2) =
            ephemeris_snapshot.gravitational_parameter_for_catalog_body(&planet.domain_planet.name)
        else {
            continue;
        };

        let ctx = TelemetryContext {
            sim_time: current_time,
            dt,
            planet_mu_m3_s2,
            planet_radius_m: planet.domain_planet.radius_km as f64 * 1000.0,
            position_m: rocket.dynamics.position_m,
            velocity_mps: rocket.dynamics.velocity_mps,
            orientation: rocket.dynamics.orientation,
            angular_velocity_radps: rocket.dynamics.angular_velocity_radps,
            mass_kg: rocket.dynamics.mass_kg,
            propulsion,
            commands,
            mission_state,
            autopilot,
            orbital,
            conditions,
            comms,
            aero_forces: aero,
            specific_force,
            thermal,
            ablation,
            parachute,
            collision,
            force_model: force_model.0,
        };

        let entry = build_flight_log_entry(&ctx, current_time);
        if let Ok(mut recorder) = recorder_query.get_mut(entity) {
            recorder.record(entry, current_time);
        }
    }
}

#[cfg(test)]
mod export_tests {
    use super::*;
    use crate::domain::entities::rocket::RocketMissionState;

    /// A minimal recorder entry at t=0 and t=1 s.
    fn sample_entry(time_s: f64) -> FlightLogEntry {
        FlightLogEntry {
            time_s,
            position_m: DVec3::ZERO,
            velocity_mps: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg: 1_000.0,
            altitude_agl_m: 100.0 * time_s,
            altitude_msl_m: 100.0 * time_s,
            velocity_total_mps: 50.0,
            mach_number: 0.15,
            dynamic_pressure_pa: 700.0,
            g_load: 1.2,
            total_thrust_n: 20_000.0,
            throttle: 0.8,
            mission_phase: RocketMissionState::Ascent.into(),
            active_stage: 0,
            propellant_fraction: 0.5,
            apoapsis_altitude_m: 200_000.0,
            periapsis_altitude_m: -6_370_000.0,
            convective_heat_flux_w_m2: 0.0,
            plasma_blackout: false,
            drogue_deployed: false,
            main_deployed: false,
        }
    }

    #[test]
    fn csv_contains_header_rows_and_events() {
        let mut recorder = FlightRecorder::new(16, 0.5);
        recorder.record(sample_entry(0.0), 0.0);
        recorder.record(sample_entry(1.0), 1.0);
        recorder.note_event(0.75, "STAGE SEPARATED (-500 kg)".into());

        let csv = flight_recorder_csv("Test Rocket", &recorder);
        let lines: Vec<&str> = csv.lines().collect();

        // Header + two entries + one event line.
        assert_eq!(lines.len(), 4, "unexpected line count: {csv:?}");
        assert!(lines[0].starts_with("vehicle,time_s"));
        assert!(lines[1].starts_with("Test Rocket,0,"), "{}", lines[1]);
        assert!(lines[2].starts_with("Test Rocket,1,"));
        assert!(lines[3].starts_with("#event,0.75,Test Rocket,STAGE SEPARATED"));
    }
}

#[cfg(test)]
mod g_load_tests {
    use super::*;
    use crate::domain::entities::rocket::{Rocket, RocketEngine, RocketStage, ThrustReference};
    use crate::domain::services::atmosphere::{
        AtmosphereSource, EarthAtmosphere, FlightConditions,
    };
    use crate::domain::services::gravity::gravitational_parameter;

    const MASS_KG: f64 = 1_000.0;
    const EARTH_MASS_KG: f64 = 5.97237e24;
    const EARTH_RADIUS_M: f64 = 6_371_000.0;

    /// One-engine vehicle whose thrust axis is body +Y.
    fn single_engine_vehicle(rated_thrust_kn: f32) -> Rocket {
        Rocket {
            name: "G-Load Test".into(),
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

    fn telemetry(ctx: &TelemetryContext) -> RocketTelemetry {
        compute_telemetry_from_context(ctx)
    }

    /// Regression (Phase 17): g_load must be the sensed load factor
    /// |thrust + aero| / (m·g0), NOT speed/g0 — the old formula had units of
    /// seconds and read ~785 "g" during an orbital coast.
    #[test]
    fn hover_at_one_g_reads_one_g() {
        // 9.807 kN on 1000 kg with identity orientation: exactly 1 g.
        let vehicle = single_engine_vehicle(STANDARD_GRAVITY_MPS2 as f32);
        // Old formula would report ~713 "g" here while hovering.
        let speed_mps = 7_000.0;
        let propulsion = RocketPropulsion {
            vehicle: vehicle.clone(),
            active_stage: 0,
            propellant_remaining_kg: vec![600.0],
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 1.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 0.0,
            ullage_settle_time_s: 0.0,
            separations_count: 0,
            attached_payload_kg: 0.0,
        };
        let mission_state = RocketMissionState::default();
        let autopilot = RocketAutopilot::default();
        let orbital = OrbitalElements::default();
        let earth_atmosphere = EarthAtmosphere;
        let conditions = RocketFlightConditions::from_sample(FlightConditions::from_atmosphere(
            0.0,
            earth_atmosphere.properties(0.0),
            DVec3::ZERO,
        ));
        let comms = CommsState::default();
        let aero_forces = AerodynamicForces {
            force_body: DVec3::ZERO,
            center_of_pressure_body: DVec3::ZERO,
        };
        let specific_force = SpecificForceAcceleration {
            value: DVec3::new(0.0, 9.80665, 0.0),
        };
        let thermal = ThermalState::default();
        let ablation = AblationState::default();
        let parachute = ParachuteState::default();
        let collision = TerrainCollisionState::default();

        // Hovering just above the equator at low altitude.
        let position = DVec3::new(EARTH_RADIUS_M, 0.0, 0.0);
        // Velocity purely horizontal so it does not contribute to sensed force.
        let velocity = DVec3::new(0.0, 0.0, speed_mps);

        let t = telemetry(&TelemetryContext {
            sim_time: 0.0,
            dt: 1.0 / 60.0,
            planet_mu_m3_s2: gravitational_parameter(EARTH_MASS_KG),
            planet_radius_m: EARTH_RADIUS_M,
            position_m: position,
            velocity_mps: velocity,
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg: MASS_KG,
            propulsion: &propulsion,
            commands: None,
            mission_state: &mission_state,
            autopilot: &autopilot,
            orbital: &orbital,
            conditions: &conditions,
            comms: &comms,
            aero_forces: &aero_forces,
            specific_force: Some(&specific_force),
            thermal: &thermal,
            ablation: &ablation,
            parachute: &parachute,
            collision: &collision,
            force_model: crate::domain::services::gravity::ForceModelConfig::default(),
        });

        assert_eq!(
            t.force_model,
            crate::domain::services::gravity::ForceModelConfig::default().validation_report()
        );
        assert!(
            (t.g_load - 1.0).abs() < 1e-6,
            "hovering at weight must read 1 g, got {}",
            t.g_load
        );
    }

    #[test]
    fn propellant_fraction_reflects_partial_consumption() {
        let vehicle = single_engine_vehicle(9.807);
        let propulsion = RocketPropulsion {
            vehicle,
            active_stage: 0,
            // Half of the configured 600 kg stage load remains.
            propellant_remaining_kg: vec![300.0],
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 0.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 0.0,
            ullage_settle_time_s: 0.0,
            separations_count: 0,
            attached_payload_kg: 0.0,
        };
        let mission_state = RocketMissionState::default();
        let autopilot = RocketAutopilot::default();
        let orbital = OrbitalElements::default();
        let conditions = RocketFlightConditions::default();
        let comms = CommsState::default();
        let aero_forces = AerodynamicForces::default();
        let thermal = ThermalState::default();
        let ablation = AblationState::default();
        let parachute = ParachuteState::default();
        let collision = TerrainCollisionState::default();

        let t = telemetry(&TelemetryContext {
            sim_time: 0.0,
            dt: 1.0 / 60.0,
            planet_mu_m3_s2: gravitational_parameter(EARTH_MASS_KG),
            planet_radius_m: EARTH_RADIUS_M,
            position_m: DVec3::new(EARTH_RADIUS_M + 100_000.0, 0.0, 0.0),
            velocity_mps: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg: MASS_KG,
            propulsion: &propulsion,
            commands: None,
            mission_state: &mission_state,
            autopilot: &autopilot,
            orbital: &orbital,
            conditions: &conditions,
            comms: &comms,
            aero_forces: &aero_forces,
            specific_force: None,
            thermal: &thermal,
            ablation: &ablation,
            parachute: &parachute,
            collision: &collision,
            force_model: crate::domain::services::gravity::ForceModelConfig::default(),
        });

        assert!(
            (t.propellant_fraction - 0.5).abs() < 1e-9,
            "half a stage load must read 50%, got {}",
            t.propellant_fraction
        );
        assert!((t.active_stage_propellant_fraction - 0.5).abs() < 1e-9);
        assert!((t.active_stage_propellant_kg - 300.0).abs() < 1e-9);
        assert!((t.active_stage_initial_propellant_kg - 600.0).abs() < 1e-9);
        assert!((t.total_propellant_kg - 300.0).abs() < 1e-9);
    }

    #[test]
    fn orbital_coast_in_vacuum_reads_zero_g() {
        let vehicle = single_engine_vehicle(9.807);
        let speed_mps = 7_790.0;
        let propulsion = RocketPropulsion {
            vehicle: vehicle.clone(),
            active_stage: 0,
            propellant_remaining_kg: vec![600.0],
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 0.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 0.0,
            ullage_settle_time_s: 0.0,
            separations_count: 0,
            attached_payload_kg: 0.0,
        };
        let mission_state = RocketMissionState::default();
        let autopilot = RocketAutopilot::default();
        let orbital = OrbitalElements::default();
        let conditions = RocketFlightConditions::default();
        let comms = CommsState::default();
        let aero_forces = AerodynamicForces {
            force_body: DVec3::ZERO,
            center_of_pressure_body: DVec3::ZERO,
        };
        let specific_force = SpecificForceAcceleration::default();
        let thermal = ThermalState::default();
        let ablation = AblationState::default();
        let parachute = ParachuteState::default();
        let collision = TerrainCollisionState::default();

        let t = telemetry(&TelemetryContext {
            sim_time: 0.0,
            dt: 1.0 / 60.0,
            planet_mu_m3_s2: gravitational_parameter(EARTH_MASS_KG),
            planet_radius_m: EARTH_RADIUS_M,
            position_m: DVec3::new(EARTH_RADIUS_M + 400_000.0, 0.0, 0.0),
            velocity_mps: DVec3::new(0.0, 0.0, speed_mps),
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg: MASS_KG,
            propulsion: &propulsion,
            commands: None,
            mission_state: &mission_state,
            autopilot: &autopilot,
            orbital: &orbital,
            conditions: &conditions,
            comms: &comms,
            aero_forces: &aero_forces,
            specific_force: Some(&specific_force),
            thermal: &thermal,
            ablation: &ablation,
            parachute: &parachute,
            collision: &collision,
            force_model: crate::domain::services::gravity::ForceModelConfig::default(),
        });

        assert!(
            t.g_load.abs() < 1e-12,
            "coasting in vacuum must read 0 g, got {}",
            t.g_load
        );
    }

    #[test]
    fn speed_channels_keep_inertial_and_ground_frames_distinct() {
        let vehicle = single_engine_vehicle(0.0);
        let propulsion = RocketPropulsion {
            vehicle,
            active_stage: 0,
            propellant_remaining_kg: vec![600.0],
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 0.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 0.0,
            ullage_settle_time_s: 0.0,
            separations_count: 0,
            attached_payload_kg: 0.0,
        };
        let mission_state = RocketMissionState::default();
        let autopilot = RocketAutopilot::default();
        let orbital = OrbitalElements::default();
        // Co-rotating atmosphere at rest relative to the surface: airspeed 0,
        // while the inertial state carries the surface-rotation velocity.
        let conditions = RocketFlightConditions::from_sample(FlightConditions::from_atmosphere(
            0.0,
            EarthAtmosphere.properties(0.0),
            DVec3::ZERO,
        ));
        let comms = CommsState::default();
        let aero_forces = AerodynamicForces::default();
        let thermal = ThermalState::default();
        let ablation = AblationState::default();
        let parachute = ParachuteState::default();
        let collision = TerrainCollisionState {
            com_altitude_agl_m: 1_000.0,
            surface_elevation_msl_m: 3.0,
            ..Default::default()
        };
        let t = telemetry(&TelemetryContext {
            sim_time: 0.0,
            dt: 1.0 / 60.0,
            planet_mu_m3_s2: gravitational_parameter(EARTH_MASS_KG),
            planet_radius_m: EARTH_RADIUS_M,
            position_m: DVec3::new(EARTH_RADIUS_M + 997.0, 0.0, 0.0),
            velocity_mps: DVec3::new(0.0, 0.0, 465.0),
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg: MASS_KG,
            propulsion: &propulsion,
            commands: None,
            mission_state: &mission_state,
            autopilot: &autopilot,
            orbital: &orbital,
            conditions: &conditions,
            comms: &comms,
            aero_forces: &aero_forces,
            specific_force: None,
            thermal: &thermal,
            ablation: &ablation,
            parachute: &parachute,
            collision: &collision,
            force_model: crate::domain::services::gravity::ForceModelConfig::default(),
        });

        assert!((t.inertial_speed_mps - 465.0).abs() < 1e-9);
        assert!(t.ground_speed_mps.abs() < 1e-9);
        assert!(t.airspeed_mps.abs() < 1e-9);
        // MSL = AGL + local orthometric surface elevation.
        assert!((t.altitude_agl_m - 1_000.0).abs() < 1e-9);
        assert!((t.altitude_msl_m - 1_003.0).abs() < 1e-9);
        assert!((t.radar_altitude_m - 0.0).abs() < 1e-9);
    }

    #[test]
    fn telemetry_delta_v_uses_the_staged_budget() {
        let vehicle = Rocket::falcon9_test_fixture();
        let payload = vehicle.stages[1].fairing_dry_mass_kg.unwrap_or(0.0);
        let propellant_remaining_kg: Vec<f64> = vehicle
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();
        let mass_kg = vehicle.total_dry_mass_kg() as f64
            + vehicle.total_propellant_mass_kg() as f64
            + f64::from(payload);
        let propulsion = RocketPropulsion {
            vehicle,
            active_stage: 0,
            propellant_remaining_kg,
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 0.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 0.0,
            ullage_settle_time_s: 0.0,
            separations_count: 0,
            attached_payload_kg: payload,
        };
        let mission_state = RocketMissionState::PreLaunch;
        let autopilot = RocketAutopilot::default();
        let orbital = OrbitalElements::default();
        let conditions = RocketFlightConditions::default();
        let comms = CommsState::default();
        let aero_forces = AerodynamicForces::default();
        let thermal = ThermalState::default();
        let ablation = AblationState::default();
        let parachute = ParachuteState::default();
        let collision = TerrainCollisionState::default();
        let t = telemetry(&TelemetryContext {
            sim_time: 0.0,
            dt: 1.0 / 64.0,
            planet_mu_m3_s2: gravitational_parameter(EARTH_MASS_KG),
            planet_radius_m: EARTH_RADIUS_M,
            position_m: DVec3::new(EARTH_RADIUS_M, 0.0, 0.0),
            velocity_mps: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg,
            propulsion: &propulsion,
            commands: None,
            mission_state: &mission_state,
            autopilot: &autopilot,
            orbital: &orbital,
            conditions: &conditions,
            comms: &comms,
            aero_forces: &aero_forces,
            specific_force: None,
            thermal: &thermal,
            ablation: &ablation,
            parachute: &parachute,
            collision: &collision,
            force_model: crate::domain::services::gravity::ForceModelConfig::default(),
        });

        assert!(
            (t.delta_v_remaining_mps - 14_300.0).abs() < 600.0,
            "staged delta-v {} is not the ~14.3 km/s budget",
            t.delta_v_remaining_mps
        );
    }

    #[test]
    fn zero_airspeed_leaves_flow_angles_undefined() {
        let vehicle = single_engine_vehicle(0.0);
        let propulsion = RocketPropulsion {
            vehicle,
            active_stage: 0,
            propellant_remaining_kg: vec![600.0],
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 0.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 0.0,
            ullage_settle_time_s: 0.0,
            separations_count: 0,
            attached_payload_kg: 0.0,
        };
        let mission_state = RocketMissionState::default();
        let autopilot = RocketAutopilot::default();
        let orbital = OrbitalElements::default();
        let conditions = RocketFlightConditions::from_sample(FlightConditions::from_atmosphere(
            0.0,
            EarthAtmosphere.properties(0.0),
            DVec3::ZERO,
        ));
        let comms = CommsState::default();
        let aero_forces = AerodynamicForces::default();
        let thermal = ThermalState::default();
        let ablation = AblationState::default();
        let parachute = ParachuteState::default();
        let collision = TerrainCollisionState::default();
        let t = telemetry(&TelemetryContext {
            sim_time: 0.0,
            dt: 1.0 / 60.0,
            planet_mu_m3_s2: gravitational_parameter(EARTH_MASS_KG),
            planet_radius_m: EARTH_RADIUS_M,
            position_m: DVec3::new(EARTH_RADIUS_M, 0.0, 0.0),
            velocity_mps: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg: MASS_KG,
            propulsion: &propulsion,
            commands: None,
            mission_state: &mission_state,
            autopilot: &autopilot,
            orbital: &orbital,
            conditions: &conditions,
            comms: &comms,
            aero_forces: &aero_forces,
            specific_force: None,
            thermal: &thermal,
            ablation: &ablation,
            parachute: &parachute,
            collision: &collision,
            force_model: crate::domain::services::gravity::ForceModelConfig::default(),
        });

        assert!(t.angle_of_attack_deg.is_nan());
        assert!(t.sideslip_angle_deg.is_nan());
    }

    #[test]
    fn dry_mass_uses_authoritative_wet_mass_after_ablation() {
        let vehicle = single_engine_vehicle(0.0);
        let propulsion = RocketPropulsion {
            vehicle,
            active_stage: 0,
            propellant_remaining_kg: vec![600.0],
            booster_attachment: BoosterAttachmentState::Detached,
            throttle: 0.0,
            gimbal_pitch_rad: 0.0,
            gimbal_yaw_rad: 0.0,
            time_since_separation_s: 0.0,
            ullage_settle_time_s: 0.0,
            separations_count: 0,
            attached_payload_kg: 0.0,
        };
        let mission_state = RocketMissionState::default();
        let autopilot = RocketAutopilot::default();
        let orbital = OrbitalElements::default();
        let conditions = RocketFlightConditions::default();
        let comms = CommsState::default();
        let aero_forces = AerodynamicForces::default();
        let thermal = ThermalState::default();
        let ablation = AblationState {
            mass_loss_kg: 50.0,
            ..Default::default()
        };
        let parachute = ParachuteState::default();
        let collision = TerrainCollisionState::default();
        // The 950 kg authoritative wet mass already includes 50 kg of TPS
        // ablation from the nominal 400 kg dry and 600 kg propellant masses.
        let context = TelemetryContext {
            sim_time: 0.0,
            dt: 1.0 / 60.0,
            planet_mu_m3_s2: 1.0,
            planet_radius_m: 1.0,
            position_m: DVec3::X,
            velocity_mps: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            angular_velocity_radps: DVec3::ZERO,
            mass_kg: 950.0,
            propulsion: &propulsion,
            commands: None,
            mission_state: &mission_state,
            autopilot: &autopilot,
            orbital: &orbital,
            conditions: &conditions,
            comms: &comms,
            aero_forces: &aero_forces,
            specific_force: None,
            thermal: &thermal,
            ablation: &ablation,
            parachute: &parachute,
            collision: &collision,
            force_model: crate::domain::services::gravity::ForceModelConfig::default(),
        };

        let mass_properties = context.compute_mass_properties();

        assert!((context.mass_kg - mass_properties.total_propellant_kg - 350.0).abs() < 1e-9);
    }
}
