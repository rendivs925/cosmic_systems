//! Pure mission objective evaluation against a flight-state snapshot.
//!
//! Objective predicates themselves are data ([`Objective`]); this module is the
//! single evaluator that turns authoritative flight, orbital, payload and
//! recovery measurements into pass/fail results. It carries no Bevy state, does
//! no IO, and is deterministic, so it can be unit-tested and reused by the HUD,
//! debrief and headless harness.
//!
//! Adapters own the mapping from ECS components and domain events into
//! [`MissionSnapshot`]; this module never reads a component or a message.

use super::mission::{MissionDef, MissionId, Objective, OrbitSummary, RecoverySummary};

/// Authoritative measurements an objective may reference.
///
/// `max_altitude_m` is the highest finite altitude observed during the flight;
/// the remaining fields are the latest authoritative orbit, deployment and
/// terrain-contact outcomes. Absent values mean "not yet achieved", not
/// "unknown".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MissionSnapshot {
    pub max_altitude_m: f64,
    pub orbit: Option<OrbitSummary>,
    pub payload_deployed: bool,
    pub recovery: Option<RecoverySummary>,
}

impl MissionSnapshot {
    /// Track a new altitude sample. Non-finite samples are ignored so NaN or
    /// infinity from a transient integration state cannot satisfy an objective.
    pub fn record_altitude(&mut self, altitude_m: f64) {
        if !altitude_m.is_finite() {
            return;
        }
        if !self.max_altitude_m.is_finite() || altitude_m > self.max_altitude_m {
            self.max_altitude_m = altitude_m;
        }
    }

    /// Record the first authoritative recovery outcome. Later contacts do not
    /// overwrite the landing that concluded the flight.
    pub fn record_recovery(&mut self, recovery: RecoverySummary) {
        if self.recovery.is_none() {
            self.recovery = Some(recovery);
        }
    }
}

/// Pass/fail result for one objective at the moment of evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectiveOutcome {
    Satisfied,
    Unsatisfied,
}

impl ObjectiveOutcome {
    pub fn is_satisfied(self) -> bool {
        matches!(self, Self::Satisfied)
    }
}

/// One objective and its evaluated outcome.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectiveEvaluation {
    pub objective: Objective,
    pub outcome: ObjectiveOutcome,
}

/// Evaluation of a whole mission definition.
#[derive(Debug, Clone, PartialEq)]
pub struct MissionEvaluation {
    pub mission: MissionId,
    pub objectives: Vec<ObjectiveEvaluation>,
}

impl MissionEvaluation {
    /// A mission is complete when every objective is satisfied. The catalog
    /// rejects empty objective lists, so an empty evaluation is never complete.
    pub fn complete(&self) -> bool {
        !self.objectives.is_empty() && self.objectives.iter().all(|o| o.outcome.is_satisfied())
    }

    /// Objectives still outstanding, in definition order.
    pub fn remaining(&self) -> impl Iterator<Item = &ObjectiveEvaluation> {
        self.objectives
            .iter()
            .filter(|objective| !objective.outcome.is_satisfied())
    }
}

/// Evaluate one mission against the snapshot.
pub fn evaluate_mission(mission: &MissionDef, snapshot: &MissionSnapshot) -> MissionEvaluation {
    MissionEvaluation {
        mission: mission.id.clone(),
        objectives: mission
            .objectives
            .iter()
            .map(|objective| ObjectiveEvaluation {
                objective: *objective,
                outcome: evaluate_objective(*objective, snapshot),
            })
            .collect(),
    }
}

/// Evaluate one objective. Non-finite inputs never satisfy an objective.
pub fn evaluate_objective(objective: Objective, snapshot: &MissionSnapshot) -> ObjectiveOutcome {
    let satisfied = match objective {
        Objective::ReachAltitude { min_altitude_m } => {
            finite(snapshot.max_altitude_m) && snapshot.max_altitude_m >= min_altitude_m
        }
        Objective::AchieveOrbit {
            min_periapsis_m,
            max_apoapsis_m,
            min_orbital_period_s,
        } => snapshot.orbit.is_some_and(|orbit| {
            orbit_in_band(orbit, min_periapsis_m, max_apoapsis_m)
                && finite(orbit.period_s)
                && orbit.period_s >= min_orbital_period_s
        }),
        Objective::DeployPayload {
            min_periapsis_m,
            max_apoapsis_m,
        } => {
            snapshot.payload_deployed
                && snapshot
                    .orbit
                    .is_some_and(|orbit| orbit_in_band(orbit, min_periapsis_m, max_apoapsis_m))
        }
        Objective::RecoverCapsule {
            max_descent_mps,
            max_tilt_deg,
        } => snapshot.recovery.is_some_and(|recovery| {
            finite(recovery.touchdown_speed_mps)
                && recovery.touchdown_speed_mps.abs() <= max_descent_mps
                && finite(recovery.tilt_deg)
                && recovery.tilt_deg.abs() <= max_tilt_deg
        }),
    };
    if satisfied {
        ObjectiveOutcome::Satisfied
    } else {
        ObjectiveOutcome::Unsatisfied
    }
}

fn orbit_in_band(orbit: OrbitSummary, min_periapsis_m: f64, max_apoapsis_m: f64) -> bool {
    finite(orbit.periapsis_m)
        && finite(orbit.apoapsis_m)
        && orbit.periapsis_m >= min_periapsis_m
        && orbit.apoapsis_m <= max_apoapsis_m
}

fn finite(value: f64) -> bool {
    value.is_finite()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::game::mission::Reward;

    fn orbit(periapsis_m: f64, apoapsis_m: f64, period_s: f64) -> OrbitSummary {
        OrbitSummary {
            apoapsis_m,
            periapsis_m,
            period_s,
        }
    }

    fn recovery(touchdown_speed_mps: f64, tilt_deg: f64) -> RecoverySummary {
        RecoverySummary {
            touchdown_speed_mps,
            tilt_deg,
            on_land: false,
        }
    }

    fn mission(objectives: Vec<Objective>) -> MissionDef {
        MissionDef {
            id: MissionId::new("reach_space").unwrap(),
            name: "Reach Space".to_string(),
            prerequisite: None,
            allowed_parts: Vec::new(),
            objectives,
            reward: Reward {
                unlocked_parts: Vec::new(),
                score: 100,
            },
        }
    }

    #[test]
    fn reach_altitude_uses_the_highest_finite_observation() {
        let objective = Objective::ReachAltitude {
            min_altitude_m: 100_000.0,
        };
        let mut snapshot = MissionSnapshot::default();
        snapshot.record_altitude(50_000.0);
        assert_eq!(
            evaluate_objective(objective, &snapshot),
            ObjectiveOutcome::Unsatisfied
        );
        snapshot.record_altitude(120_000.0);
        assert_eq!(
            evaluate_objective(objective, &snapshot),
            ObjectiveOutcome::Satisfied
        );
        snapshot.record_altitude(20_000.0);
        assert_eq!(
            evaluate_objective(objective, &snapshot),
            ObjectiveOutcome::Satisfied,
            "descending again must not undo a reached altitude"
        );
    }

    #[test]
    fn non_finite_observations_never_satisfy_an_objective() {
        let objective = Objective::ReachAltitude {
            min_altitude_m: 100_000.0,
        };
        let mut snapshot = MissionSnapshot::default();
        snapshot.record_altitude(f64::NAN);
        snapshot.record_altitude(f64::INFINITY);
        assert!(!snapshot.max_altitude_m.is_infinite());
        assert_eq!(
            evaluate_objective(objective, &snapshot),
            ObjectiveOutcome::Unsatisfied
        );

        let corrupt = MissionSnapshot {
            max_altitude_m: f64::NAN,
            ..Default::default()
        };
        assert_eq!(
            evaluate_objective(objective, &corrupt),
            ObjectiveOutcome::Unsatisfied
        );
    }

    #[test]
    fn orbit_objective_checks_band_and_period_inclusively() {
        let objective = Objective::AchieveOrbit {
            min_periapsis_m: 160_000.0,
            max_apoapsis_m: 260_000.0,
            min_orbital_period_s: 5_200.0,
        };
        let satisfied = MissionSnapshot {
            orbit: Some(orbit(160_000.0, 260_000.0, 5_200.0)),
            ..Default::default()
        };
        assert_eq!(
            evaluate_objective(objective, &satisfied),
            ObjectiveOutcome::Satisfied
        );

        for failing in [
            orbit(159_999.0, 250_000.0, 5_300.0),
            orbit(170_000.0, 260_001.0, 5_300.0),
            orbit(170_000.0, 250_000.0, 5_199.0),
            orbit(f64::NAN, 250_000.0, 5_300.0),
        ] {
            let snapshot = MissionSnapshot {
                orbit: Some(failing),
                ..Default::default()
            };
            assert_eq!(
                evaluate_objective(objective, &snapshot),
                ObjectiveOutcome::Unsatisfied
            );
        }
        assert_eq!(
            evaluate_objective(objective, &MissionSnapshot::default()),
            ObjectiveOutcome::Unsatisfied
        );
    }

    #[test]
    fn deploy_payload_requires_an_accepted_orbit() {
        let objective = Objective::DeployPayload {
            min_periapsis_m: 160_000.0,
            max_apoapsis_m: 260_000.0,
        };
        let deployed_out_of_band = MissionSnapshot {
            orbit: Some(orbit(120_000.0, 400_000.0, 5_400.0)),
            payload_deployed: true,
            ..Default::default()
        };
        assert_eq!(
            evaluate_objective(objective, &deployed_out_of_band),
            ObjectiveOutcome::Unsatisfied
        );

        let staged_only = MissionSnapshot {
            orbit: Some(orbit(200_000.0, 240_000.0, 5_400.0)),
            payload_deployed: false,
            ..Default::default()
        };
        assert_eq!(
            evaluate_objective(objective, &staged_only),
            ObjectiveOutcome::Unsatisfied
        );

        let deployed = MissionSnapshot {
            payload_deployed: true,
            ..staged_only
        };
        assert_eq!(
            evaluate_objective(objective, &deployed),
            ObjectiveOutcome::Satisfied
        );
    }

    #[test]
    fn recovery_objective_accepts_signed_speed_within_limits_only() {
        let objective = Objective::RecoverCapsule {
            max_descent_mps: 15.0,
            max_tilt_deg: 25.0,
        };

        let mut snapshot = MissionSnapshot {
            recovery: Some(recovery(14.9, 24.9)),
            ..Default::default()
        };
        assert_eq!(
            evaluate_objective(objective, &snapshot),
            ObjectiveOutcome::Satisfied
        );

        snapshot.record_recovery(recovery(99.0, 80.0));
        assert_eq!(
            evaluate_objective(objective, &snapshot),
            ObjectiveOutcome::Satisfied,
            "the first recovery outcome is the one that concluded the flight"
        );

        for failing in [recovery(15.1, 10.0), recovery(10.0, 25.1)] {
            let snapshot = MissionSnapshot {
                recovery: Some(failing),
                ..Default::default()
            };
            assert_eq!(
                evaluate_objective(objective, &snapshot),
                ObjectiveOutcome::Unsatisfied
            );
        }

        let signed = MissionSnapshot {
            recovery: Some(recovery(-12.0, 5.0)),
            ..Default::default()
        };
        assert_eq!(
            evaluate_objective(objective, &signed),
            ObjectiveOutcome::Satisfied,
            "touchdown speed is accepted with either sign and compared by magnitude"
        );
    }

    #[test]
    fn a_mission_is_complete_only_when_every_objective_is_satisfied() {
        let def = mission(vec![
            Objective::AchieveOrbit {
                min_periapsis_m: 160_000.0,
                max_apoapsis_m: 260_000.0,
                min_orbital_period_s: 5_200.0,
            },
            Objective::DeployPayload {
                min_periapsis_m: 160_000.0,
                max_apoapsis_m: 260_000.0,
            },
        ]);
        let partial = MissionSnapshot {
            orbit: Some(orbit(200_000.0, 240_000.0, 5_400.0)),
            payload_deployed: false,
            ..Default::default()
        };
        let evaluation = evaluate_mission(&def, &partial);
        assert_eq!(evaluation.mission.as_str(), "reach_space");
        assert_eq!(evaluation.remaining().count(), 1);
        assert!(!evaluation.complete());

        let complete = MissionSnapshot {
            payload_deployed: true,
            ..partial
        };
        let evaluation = evaluate_mission(&def, &complete);
        assert!(evaluation.complete());
        assert_eq!(evaluation.remaining().count(), 0);
    }
}
