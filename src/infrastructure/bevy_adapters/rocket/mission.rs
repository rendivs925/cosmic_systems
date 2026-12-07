//! Rocket-mode mission runtime: the active mission attempt, its measurements,
//! terminal outcome and reward application.
//!
//! The pure rules live in `domain::game::{mission_catalog, mission_evaluation,
//! mission_run}`. This adapter owns the Bevy resource, reads authoritative
//! telemetry/orbital/contact state, and writes the HUD-facing evaluation plus
//! one outcome message. It never writes flight physics.

use super::components::{OrbitalElements, RocketMissionState, RocketPhysicsState, RocketTelemetry};
use super::events::MissionOutcomeEvent;
use crate::application::mission_catalog::load_default_mission_catalog;
use crate::domain::game::mission::{
    MissionId, MissionRecord, MissionStatus, OrbitSummary, RecoverySummary,
};
use crate::domain::game::mission_catalog::MissionCatalog;
use crate::domain::game::mission_evaluation::MissionEvaluation;
use crate::domain::game::mission_run::{MissionRun, MissionRunStatus};
use crate::domain::game::profile::PlayerProfile;
use bevy::prelude::*;
use std::collections::BTreeSet;

/// Bevy resource holding the current mission attempt and the player's
/// completed-mission/unlocked-part state. Persistence and mission selection are
/// separate concerns; this resource is the runtime authority they will read.
#[derive(Resource, Default)]
pub struct RocketMissionRuntime {
    catalog: Option<MissionCatalog>,
    profile: PlayerProfile,
    active: Option<MissionRun>,
    last_evaluation: Option<MissionEvaluation>,
    last_record: Option<MissionRecord>,
}

impl RocketMissionRuntime {
    /// Runtime with a catalog, immediately starting the first unlocked mission.
    pub fn with_catalog(catalog: MissionCatalog) -> Self {
        let mut runtime = Self {
            catalog: Some(catalog),
            ..Default::default()
        };
        runtime.start_next_mission();
        runtime
    }

    pub fn catalog(&self) -> Option<&MissionCatalog> {
        self.catalog.as_ref()
    }

    pub fn profile(&self) -> &PlayerProfile {
        &self.profile
    }

    pub fn active_run(&self) -> Option<&MissionRun> {
        self.active.as_ref()
    }

    pub fn last_evaluation(&self) -> Option<&MissionEvaluation> {
        self.last_evaluation.as_ref()
    }

    /// Most recent terminal record, retained for the debrief screen.
    pub fn last_record(&self) -> Option<&MissionRecord> {
        self.last_record.as_ref()
    }

    /// Completed missions recorded in this session. Failed attempts are not
    /// pushed here, so `MissionCatalog` cannot treat them as prerequisites.
    pub fn completed_missions(&self) -> &[MissionRecord] {
        &self.profile.completed_missions
    }

    /// Start the first catalog mission that is unlocked and not completed.
    /// Returns `false` when no catalog is loaded or every mission is done.
    pub fn start_next_mission(&mut self) -> bool {
        let Some(catalog) = &self.catalog else {
            return false;
        };
        let completed: BTreeSet<MissionId> = self
            .profile
            .completed_missions
            .iter()
            .filter(|record| record.status == MissionStatus::Completed)
            .map(|record| record.mission.clone())
            .collect();
        let Some(mission) = catalog
            .available(&completed)
            .find(|mission| !completed.contains(&mission.id))
            .cloned()
        else {
            return false;
        };
        self.active = Some(MissionRun::start(mission));
        self.last_evaluation = None;
        true
    }

    /// Restart the active mission definition, or start the next one if the
    /// last attempt completed.
    pub fn restart(&mut self) -> bool {
        let completed = self
            .active
            .as_ref()
            .is_some_and(|run| run.status() == MissionRunStatus::Completed);
        if completed {
            return self.start_next_mission();
        }
        let Some(mission) = self.active.as_ref().map(|run| run.mission().clone()) else {
            return self.start_next_mission();
        };
        self.active = Some(MissionRun::start(mission));
        self.last_evaluation = None;
        true
    }

    /// Record the authoritative payload deployment. Public so the payload
    /// deployment action added in task 5.4 feeds the same run.
    pub fn record_payload_deployed(&mut self) {
        if let Some(run) = self.active.as_mut() {
            run.record_payload_deployed();
        }
    }

    fn finish_terminal_run(&mut self) -> Option<MissionRecord> {
        let run = self.active.as_ref()?;
        let record = run.record()?;
        if record.status == MissionStatus::Completed && !self.profile.has_completed(&record.mission)
        {
            let reward = run.mission().reward.clone();
            self.profile.unlocked_parts.extend(reward.unlocked_parts);
            self.profile.completed_missions.push(record.clone());
        }
        self.last_record = Some(record.clone());
        Some(record)
    }
}

/// Load the shipped mission catalog and start the first mission. A missing or
/// invalid catalog is logged and leaves the runtime inactive rather than
/// aborting the flight mode.
pub fn init_mission_runtime(mut runtime: ResMut<RocketMissionRuntime>) {
    match load_default_mission_catalog() {
        Ok(catalog) => {
            *runtime = RocketMissionRuntime::with_catalog(catalog);
        }
        Err(error) => {
            bevy::log::warn!("Mission catalog unavailable: {error}");
        }
    }
}

/// Feed authoritative state into the active mission and conclude it once.
///
/// Recovery uses the telemetry scorecard, which is written by ground contact;
/// a crash fails the attempt. A relaunch resets the terminal attempt when the
/// vehicle returns to `PreLaunch`.
pub fn update_mission_system(
    mut runtime: ResMut<RocketMissionRuntime>,
    telemetry: Res<RocketTelemetry>,
    orbital_elements: Query<&OrbitalElements>,
    rocket_entities: Query<Entity, With<RocketPhysicsState>>,
    mut outcome_writer: MessageWriter<MissionOutcomeEvent>,
) {
    let Some(run) = runtime.active.as_ref() else {
        return;
    };

    if run.status().is_terminal() {
        if telemetry.mission_phase == RocketMissionState::PreLaunch {
            runtime.restart();
        }
        return;
    }

    let Some(run) = runtime.active.as_mut() else {
        return;
    };
    run.set_flight_time(telemetry.time_since_liftoff_s);
    run.record_altitude(telemetry.altitude_msl_m);

    if telemetry.mission_phase == RocketMissionState::Orbit {
        if let Some(elements) = orbital_elements.iter().next() {
            run.record_orbit(Some(OrbitSummary {
                apoapsis_m: elements.apoapsis_m,
                periapsis_m: elements.periapsis_m,
                period_s: elements.orbital_period_s,
            }));
        }
    }

    if telemetry.touchdown_recorded {
        run.record_recovery(RecoverySummary {
            touchdown_speed_mps: telemetry.touchdown_vertical_speed_mps,
            tilt_deg: telemetry.touchdown_tilt_deg,
            on_land: !telemetry.over_water,
        });
    }

    let evaluation = if telemetry.mission_phase == RocketMissionState::Crashed {
        run.fail();
        None
    } else {
        Some(run.evaluate())
    };

    let status = run.status();
    if !status.is_terminal() {
        if let Some(evaluation) = evaluation {
            runtime.last_evaluation = Some(evaluation);
        }
        return;
    }

    let Some(record) = runtime.finish_terminal_run() else {
        return;
    };
    if let Some(rocket) = rocket_entities.iter().next() {
        outcome_writer.write(MissionOutcomeEvent {
            rocket,
            mission: record.mission.clone(),
            completed: record.status == MissionStatus::Completed,
            score: record.score,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::game::mission::{MissionDef, Objective, Reward};
    use crate::domain::game::parts::PartId;
    use bevy::ecs::message::Messages;

    fn mission(id: &str) -> MissionDef {
        MissionDef {
            id: MissionId::new(id).unwrap(),
            name: id.to_string(),
            prerequisite: None,
            allowed_parts: vec![PartId::new("tank_small").unwrap()],
            objectives: vec![Objective::ReachAltitude {
                min_altitude_m: 100_000.0,
            }],
            reward: Reward {
                unlocked_parts: vec![PartId::new("separator_1").unwrap()],
                score: 100,
            },
        }
    }

    fn app_with_runtime(catalog: MissionCatalog) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(RocketTelemetry::default());
        app.insert_resource(RocketMissionRuntime::with_catalog(catalog));
        app.add_message::<MissionOutcomeEvent>();
        app.add_systems(Update, update_mission_system);
        app
    }

    fn rocket_entity(app: &mut App) -> Entity {
        use crate::domain::services::rocket_dynamics::RocketDynamicsState;
        use bevy::math::{DMat3, DQuat, DVec3};
        app.world_mut()
            .spawn(RocketPhysicsState {
                dynamics: RocketDynamicsState::new(
                    DVec3::ZERO,
                    DVec3::ZERO,
                    DQuat::IDENTITY,
                    500.0,
                    DMat3::IDENTITY,
                    DVec3::ZERO,
                ),
            })
            .id()
    }

    #[test]
    fn reaching_space_completes_the_mission_and_applies_its_reward() {
        let catalog = MissionCatalog::new(vec![mission("reach_space")]).unwrap();
        let mut app = app_with_runtime(catalog);
        rocket_entity(&mut app);

        {
            let mut telemetry = app.world_mut().resource_mut::<RocketTelemetry>();
            telemetry.mission_phase = RocketMissionState::Ascent;
            telemetry.altitude_msl_m = 110_000.0;
            telemetry.time_since_liftoff_s = 95.0;
        }
        app.update();

        let runtime = app.world().resource::<RocketMissionRuntime>();
        assert_eq!(
            runtime.active_run().unwrap().status(),
            MissionRunStatus::Completed
        );
        assert_eq!(runtime.completed_missions().len(), 1);
        assert!(runtime
            .profile()
            .is_unlocked(&PartId::new("separator_1").unwrap()));
        let record = runtime.last_record().unwrap();
        assert_eq!(record.max_altitude_m, 110_000.0);
        assert_eq!(record.score, 100);

        let messages: Vec<_> = app
            .world()
            .resource::<Messages<MissionOutcomeEvent>>()
            .iter_current_update_messages()
            .cloned()
            .collect();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].completed);
        assert_eq!(messages[0].score, 100);
    }

    #[test]
    fn a_crash_fails_the_attempt_without_unlocking_rewards() {
        let catalog = MissionCatalog::new(vec![mission("reach_space")]).unwrap();
        let mut app = app_with_runtime(catalog);

        {
            let mut telemetry = app.world_mut().resource_mut::<RocketTelemetry>();
            telemetry.mission_phase = RocketMissionState::Crashed;
            telemetry.altitude_msl_m = 12_000.0;
        }
        app.update();

        let runtime = app.world().resource::<RocketMissionRuntime>();
        assert_eq!(
            runtime.active_run().unwrap().status(),
            MissionRunStatus::Failed
        );
        assert!(runtime.completed_missions().is_empty());
        assert!(!runtime
            .profile()
            .is_unlocked(&PartId::new("separator_1").unwrap()));
        assert_eq!(runtime.last_record().unwrap().score, 0);
    }

    #[test]
    fn returning_to_prelaunch_restarts_a_terminal_mission() {
        let catalog = MissionCatalog::new(vec![mission("reach_space")]).unwrap();
        let mut app = app_with_runtime(catalog);
        {
            let mut telemetry = app.world_mut().resource_mut::<RocketTelemetry>();
            telemetry.mission_phase = RocketMissionState::Crashed;
        }
        app.update();
        assert_eq!(
            app.world()
                .resource::<RocketMissionRuntime>()
                .active_run()
                .unwrap()
                .status(),
            MissionRunStatus::Failed
        );

        app.world_mut()
            .resource_mut::<RocketTelemetry>()
            .mission_phase = RocketMissionState::PreLaunch;
        app.update();

        let runtime = app.world().resource::<RocketMissionRuntime>();
        assert_eq!(
            runtime.active_run().unwrap().status(),
            MissionRunStatus::Active
        );
        assert_eq!(runtime.active_run().unwrap().flight_time_s(), 0.0);
    }
}
