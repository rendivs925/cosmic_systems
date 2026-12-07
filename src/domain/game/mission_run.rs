//! Pure mission-run state: one active mission, its measurements, terminal
//! status and debrief record.
//!
//! The run owns no Bevy state and performs no IO. Adapters feed it authoritative
//! measurements and read back an evaluation, a status and the final
//! [`MissionRecord`]. Objective rules themselves live in
//! [`mission_evaluation`](super::mission_evaluation).

use super::mission::{
    MissionDef, MissionId, MissionRecord, MissionStatus, OrbitSummary, RecoverySummary,
};
use super::mission_evaluation::{evaluate_mission, MissionEvaluation, MissionSnapshot};

/// Lifecycle of one attempt at a mission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissionRunStatus {
    Active,
    Completed,
    Failed,
}

impl MissionRunStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Active)
    }
}

/// One in-progress or finished mission attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct MissionRun {
    mission: MissionDef,
    snapshot: MissionSnapshot,
    flight_time_s: f64,
    status: MissionRunStatus,
}

impl MissionRun {
    pub fn start(mission: MissionDef) -> Self {
        Self {
            mission,
            snapshot: MissionSnapshot::default(),
            flight_time_s: 0.0,
            status: MissionRunStatus::Active,
        }
    }

    pub fn mission(&self) -> &MissionDef {
        &self.mission
    }

    pub fn id(&self) -> &MissionId {
        &self.mission.id
    }

    pub fn snapshot(&self) -> &MissionSnapshot {
        &self.snapshot
    }

    pub fn flight_time_s(&self) -> f64 {
        self.flight_time_s
    }

    pub fn status(&self) -> MissionRunStatus {
        self.status
    }

    /// Record elapsed flight time. Non-finite or negative values are ignored so
    /// a paused/rewound clock cannot corrupt the debrief record.
    pub fn set_flight_time(&mut self, flight_time_s: f64) {
        if flight_time_s.is_finite() && flight_time_s >= 0.0 {
            self.flight_time_s = flight_time_s;
        }
    }

    /// Track the highest finite altitude observed during this attempt.
    pub fn record_altitude(&mut self, altitude_m: f64) {
        self.snapshot.record_altitude(altitude_m);
    }

    /// Record the latest authoritative orbit. Orbit elements are only
    /// meaningful once bound; adapters pass `None` before that.
    pub fn record_orbit(&mut self, orbit: Option<OrbitSummary>) {
        self.snapshot.orbit = orbit;
    }

    /// Mark the payload as deployed. Deployment is irreversible within a run.
    pub fn record_payload_deployed(&mut self) {
        self.snapshot.payload_deployed = true;
    }

    /// Record the first recovery outcome; later contacts do not overwrite it.
    pub fn record_recovery(&mut self, recovery: RecoverySummary) {
        self.snapshot.record_recovery(recovery);
    }

    /// Evaluate the mission. A run that satisfies every objective transitions
    /// to `Completed` exactly once; terminal runs keep their status and return
    /// the latest evaluation.
    pub fn evaluate(&mut self) -> MissionEvaluation {
        if self.status == MissionRunStatus::Active {
            let evaluation = evaluate_mission(&self.mission, &self.snapshot);
            if evaluation.complete() {
                self.status = MissionRunStatus::Completed;
            }
            return evaluation;
        }
        evaluate_mission(&self.mission, &self.snapshot)
    }

    /// Conclude an active run as failed (crash, unrecoverable state, or an
    /// operator abort). Terminal runs are unchanged.
    pub fn fail(&mut self) {
        if self.status == MissionRunStatus::Active {
            self.status = MissionRunStatus::Failed;
        }
    }

    /// Build the persisted debrief record once the run is terminal. Returns
    /// `None` while the attempt is still active.
    pub fn record(&self) -> Option<MissionRecord> {
        if !self.status.is_terminal() {
            return None;
        }
        Some(MissionRecord {
            mission: self.mission.id.clone(),
            status: if self.status == MissionRunStatus::Completed {
                MissionStatus::Completed
            } else {
                MissionStatus::Failed
            },
            flight_time_s: self.flight_time_s,
            max_altitude_m: self.snapshot.max_altitude_m,
            achieved_orbit: self.snapshot.orbit,
            payload_deployed: self.snapshot.payload_deployed,
            recovery: self.snapshot.recovery,
            score: if self.status == MissionRunStatus::Completed {
                self.mission.reward.score
            } else {
                0
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::mission::{Objective, Reward};
    use super::super::parts::PartId;
    use super::*;

    fn mission(objectives: Vec<Objective>) -> MissionDef {
        MissionDef {
            id: MissionId::new("reach_space").unwrap(),
            name: "Reach Space".to_string(),
            prerequisite: None,
            allowed_parts: vec![PartId::new("tank_small").unwrap()],
            objectives,
            reward: Reward {
                unlocked_parts: vec![PartId::new("separator_1").unwrap()],
                score: 100,
            },
        }
    }

    fn altitude_mission() -> MissionDef {
        mission(vec![Objective::ReachAltitude {
            min_altitude_m: 100_000.0,
        }])
    }

    fn orbit(periapsis_m: f64, apoapsis_m: f64, period_s: f64) -> OrbitSummary {
        OrbitSummary {
            apoapsis_m,
            periapsis_m,
            period_s,
        }
    }

    #[test]
    fn reaching_the_objective_completes_once_and_builds_a_score_record() {
        let mut run = MissionRun::start(altitude_mission());
        run.set_flight_time(90.0);
        run.record_altitude(120_000.0);

        let evaluation = run.evaluate();
        assert!(evaluation.complete());
        assert_eq!(run.status(), MissionRunStatus::Completed);

        let record = run.record().expect("terminal run has a record");
        assert_eq!(record.status, MissionStatus::Completed);
        assert_eq!(record.flight_time_s, 90.0);
        assert_eq!(record.max_altitude_m, 120_000.0);
        assert_eq!(record.score, 100);
        assert_eq!(record.mission.as_str(), "reach_space");
    }

    #[test]
    fn an_active_run_has_no_record_and_a_failure_scores_zero() {
        let mut run = MissionRun::start(altitude_mission());
        run.set_flight_time(10.0);
        run.record_altitude(1_000.0);
        assert!(!run.evaluate().complete());
        assert!(run.record().is_none());

        run.fail();
        assert_eq!(run.status(), MissionRunStatus::Failed);
        let record = run.record().expect("failed run has a record");
        assert_eq!(record.status, MissionStatus::Failed);
        assert_eq!(record.score, 0);
        assert_eq!(record.max_altitude_m, 1_000.0);
    }

    #[test]
    fn terminal_runs_are_not_reopened() {
        let mut run = MissionRun::start(altitude_mission());
        run.fail();
        run.record_altitude(200_000.0);
        run.evaluate();
        assert_eq!(run.status(), MissionRunStatus::Failed);
        assert_eq!(run.record().unwrap().score, 0);

        let mut completed = MissionRun::start(altitude_mission());
        completed.record_altitude(100_000.0);
        completed.evaluate();
        completed.fail();
        assert_eq!(completed.status(), MissionRunStatus::Completed);
        assert_eq!(completed.record().unwrap().score, 100);
    }

    #[test]
    fn invalid_flight_time_is_ignored_and_recovery_keeps_the_first_contact() {
        let mut run = MissionRun::start(mission(vec![Objective::RecoverCapsule {
            max_descent_mps: 15.0,
            max_tilt_deg: 25.0,
        }]));
        run.set_flight_time(f64::NAN);
        run.set_flight_time(-5.0);
        assert_eq!(run.flight_time_s(), 0.0);
        run.set_flight_time(42.0);

        run.record_recovery(RecoverySummary {
            touchdown_speed_mps: 12.0,
            tilt_deg: 5.0,
            on_land: false,
        });
        run.record_recovery(RecoverySummary {
            touchdown_speed_mps: 80.0,
            tilt_deg: 70.0,
            on_land: true,
        });
        assert!(run.evaluate().complete());
        let record = run.record().unwrap();
        assert_eq!(record.recovery.unwrap().touchdown_speed_mps, 12.0);
        assert_eq!(record.flight_time_s, 42.0);
    }

    #[test]
    fn orbit_and_payload_measurements_reach_the_record() {
        let mut run = MissionRun::start(mission(vec![
            Objective::AchieveOrbit {
                min_periapsis_m: 160_000.0,
                max_apoapsis_m: 260_000.0,
                min_orbital_period_s: 5_200.0,
            },
            Objective::DeployPayload {
                min_periapsis_m: 160_000.0,
                max_apoapsis_m: 260_000.0,
            },
        ]));
        let achieved = orbit(200_000.0, 240_000.0, 5_400.0);
        run.record_orbit(Some(achieved));
        assert!(!run.evaluate().complete());
        run.record_payload_deployed();
        assert!(run.evaluate().complete());

        let record = run.record().unwrap();
        assert_eq!(record.achieved_orbit, Some(achieved));
        assert!(record.payload_deployed);
    }
}
