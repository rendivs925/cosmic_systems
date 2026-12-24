//! Ideal staged delta-v from the remaining attached vehicle inventory.
//!
//! The single-stage rocket equation is only correct while one stage is
//! burning. A multi-stage vehicle's remaining capability is the sum of one
//! Tsiolkovsky term per stage, using that stage's own vacuum specific impulse
//! and the mass that is still attached when the stage starts and ends. Parallel
//! boosters burn concurrently with the active core stage, so they are treated
//! as one phase with a thrust/mass-flow weighted effective specific impulse.
//!
//! This is an **ideal vacuum** budget: it excludes gravity, drag and steering
//! losses. Telemetry must label it as such.

use super::{stage_available_thrust_body, STANDARD_GRAVITY_MPS2};
use crate::domain::entities::rocket::{ParallelBoosters, RocketStage};

/// One attached vehicle's remaining staged delta-v inputs.
#[derive(Debug, Clone, Copy)]
pub struct StagedDeltaVInput<'a> {
    pub stages: &'a [RocketStage],
    pub propellant_remaining_kg: &'a [f64],
    pub active_stage: usize,
    pub attached_payload_kg: f32,
    pub boosters: Option<&'a ParallelBoosters>,
    pub booster_propellant_remaining_kg: &'a [f64],
    /// Active-core engine subset, used by recovery burns. `None` means the
    /// complete stage, which is the ascent configuration.
    pub active_engine_count: Option<u32>,
}

impl StagedDeltaVInput<'_> {
    /// Ideal vacuum delta-v still available to the currently attached vehicle.
    ///
    /// The calculation is deterministic and consumes only the live inventory:
    /// no configured propellant is assumed once a tank is empty.
    pub fn calculate(self) -> f64 {
        if self.stages.get(self.active_stage).is_none() {
            return 0.0;
        }
        let payload_kg = f64::from(self.attached_payload_kg);
        if !payload_kg.is_finite() || payload_kg < 0.0 {
            return 0.0;
        }
        for (index, stage) in self.stages.iter().enumerate().skip(self.active_stage) {
            let dry_mass_kg = f64::from(stage.dry_mass_kg);
            let propellant_kg = self
                .propellant_remaining_kg
                .get(index)
                .copied()
                .unwrap_or(0.0);
            if !dry_mass_kg.is_finite()
                || dry_mass_kg < 0.0
                || !propellant_kg.is_finite()
                || propellant_kg < 0.0
            {
                return 0.0;
            }
        }
        if let Some(boosters) = self.boosters {
            let dry_mass_kg = f64::from(boosters.stage.dry_mass_kg);
            let count = boosters.count();
            if !dry_mass_kg.is_finite()
                || dry_mass_kg < 0.0
                || self.booster_propellant_remaining_kg.len() < count
                || self
                    .booster_propellant_remaining_kg
                    .iter()
                    .take(count)
                    .any(|value| !value.is_finite() || *value < 0.0)
            {
                return 0.0;
            }
        }
        let mut mass_kg = self.attached_mass_kg();
        if !mass_kg.is_finite() || mass_kg <= 0.0 {
            return 0.0;
        }
        let mut dv_mps = 0.0;

        let mut stage_index = self.active_stage;
        let mut core_propellant_kg = self
            .propellant_remaining_kg
            .get(stage_index)
            .copied()
            .unwrap_or(0.0)
            .max(0.0);

        let mut booster_propellant_kg: f64 = self
            .booster_propellant_remaining_kg
            .iter()
            .take(self.boosters.map_or(0, ParallelBoosters::count))
            .map(|value| (*value).max(0.0))
            .sum();
        let mut boosters = self.boosters;

        while stage_index < self.stages.len() {
            // Shed groups that are already empty before computing a burn. A
            // zero-propellant group otherwise produces a zero-length phase and
            // would stop the calculation instead of advancing to the next one.
            if booster_propellant_kg <= 0.0 {
                if let Some(attached) = boosters {
                    mass_kg = (mass_kg
                        - f64::from(attached.stage.dry_mass_kg) * attached.count() as f64)
                        .max(f64::MIN_POSITIVE);
                }
                boosters = None;
            }
            if core_propellant_kg <= 0.0 {
                let stage = &self.stages[stage_index];
                mass_kg = (mass_kg - f64::from(stage.dry_mass_kg)).max(f64::MIN_POSITIVE);
                stage_index += 1;
                if stage_index >= self.stages.len() {
                    break;
                }
                core_propellant_kg = self
                    .propellant_remaining_kg
                    .get(stage_index)
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0);
                continue;
            }

            let stage = &self.stages[stage_index];
            let stage_engine_count = if stage_index == self.active_stage {
                self.active_engine_count
            } else {
                None
            };
            let (core_thrust_n, core_mdot_kg_s) =
                stage_vacuum_thrust_mdot(stage, stage_engine_count);

            let (booster_thrust_n, booster_mdot_kg_s) = boosters.map_or((0.0, 0.0), |boosters| {
                let (thrust_n, mdot_kg_s) = stage_vacuum_thrust_mdot(&boosters.stage, None);
                (
                    thrust_n * boosters.count() as f64,
                    mdot_kg_s * boosters.count() as f64,
                )
            });

            let total_mdot_kg_s = core_mdot_kg_s + booster_mdot_kg_s;
            if total_mdot_kg_s <= 0.0 || mass_kg <= 0.0 {
                break;
            }

            // Burn until the first group empties. A stage with no propellant
            // contributes no phase: shed it before the next iteration.
            let core_burn_s = if core_mdot_kg_s > 0.0 {
                core_propellant_kg / core_mdot_kg_s
            } else {
                f64::INFINITY
            };
            let booster_burn_s = if booster_mdot_kg_s > 0.0 {
                booster_propellant_kg / booster_mdot_kg_s
            } else {
                f64::INFINITY
            };
            let burn_s = core_burn_s.min(booster_burn_s);
            if !burn_s.is_finite() || burn_s <= 0.0 {
                // No burnable propellant in either group; shed an empty core
                // stage and continue, or stop when nothing is left to shed.
                if core_propellant_kg <= 0.0 && stage_index + 1 < self.stages.len() {
                    mass_kg -= f64::from(stage.dry_mass_kg);
                    stage_index += 1;
                    core_propellant_kg = self
                        .propellant_remaining_kg
                        .get(stage_index)
                        .copied()
                        .unwrap_or(0.0)
                        .max(0.0);
                    continue;
                }
                break;
            }

            let burned_kg = total_mdot_kg_s * burn_s;
            if !burned_kg.is_finite() {
                break;
            }
            let mass_after_kg = (mass_kg - burned_kg).max(f64::MIN_POSITIVE);
            // Effective Isp of the concurrent phase: T_total / (mdot_total g0).
            let effective_isp_s =
                (core_thrust_n + booster_thrust_n) / (total_mdot_kg_s * STANDARD_GRAVITY_MPS2);
            if effective_isp_s.is_finite()
                && effective_isp_s > 0.0
                && mass_after_kg > 0.0
                && mass_kg > mass_after_kg
            {
                dv_mps += effective_isp_s * STANDARD_GRAVITY_MPS2 * (mass_kg / mass_after_kg).ln();
            }
            mass_kg = mass_after_kg;

            core_propellant_kg = (core_propellant_kg - core_mdot_kg_s * burn_s).max(0.0);
            booster_propellant_kg = (booster_propellant_kg - booster_mdot_kg_s * burn_s).max(0.0);

            if booster_propellant_kg <= 0.0 {
                if let Some(attached) = boosters {
                    // Boosters are jettisoned; their dry structure leaves the
                    // attached mass before the next phase.
                    mass_kg = (mass_kg
                        - f64::from(attached.stage.dry_mass_kg) * attached.count() as f64)
                        .max(f64::MIN_POSITIVE);
                }
                boosters = None;
            }

            if core_propellant_kg <= 0.0 {
                mass_kg = (mass_kg - f64::from(stage.dry_mass_kg)).max(f64::MIN_POSITIVE);
                stage_index += 1;
                core_propellant_kg = self
                    .propellant_remaining_kg
                    .get(stage_index)
                    .copied()
                    .unwrap_or(0.0)
                    .max(0.0);
                if stage_index >= self.stages.len() {
                    break;
                }
            }
        }

        if dv_mps.is_finite() && dv_mps > 0.0 {
            dv_mps
        } else {
            0.0
        }
    }

    /// Total mass still attached: active and future stages, payload, and
    /// attached boosters. This is the `m0` of the first remaining phase.
    fn attached_mass_kg(&self) -> f64 {
        let serial_kg: f64 = self
            .stages
            .iter()
            .enumerate()
            .skip(self.active_stage)
            .map(|(index, stage)| {
                f64::from(stage.dry_mass_kg)
                    + self
                        .propellant_remaining_kg
                        .get(index)
                        .copied()
                        .unwrap_or(0.0)
                        .max(0.0)
            })
            .sum();
        let booster_kg = self.boosters.map_or(0.0, |boosters| {
            f64::from(boosters.stage.dry_mass_kg) * boosters.count() as f64
                + self
                    .booster_propellant_remaining_kg
                    .iter()
                    .take(boosters.count())
                    .map(|value| (*value).max(0.0))
                    .sum::<f64>()
        });
        serial_kg + f64::from(self.attached_payload_kg).max(0.0) + booster_kg
    }
}

/// Vacuum thrust and mass flow from the engines that can still start.
fn stage_vacuum_thrust_mdot(stage: &RocketStage, active_count: Option<u32>) -> (f64, f64) {
    let count = active_count
        .map(|count| count as usize)
        .unwrap_or(stage.engines.len())
        .min(stage.engines.len());
    let engines = &stage.engines[..count];
    let (thrust_body, mass_flow_kg_s) = stage_available_thrust_body(engines, 1.0, 0.0);
    (thrust_body.length(), mass_flow_kg_s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::entities::rocket::{
        EngineState, Rocket, RocketEngine, RocketStage, ThrustReference,
    };

    fn engine(isp_vacuum_s: f32, rated_thrust_kn: f32) -> RocketEngine {
        RocketEngine {
            position_m: bevy::math::Vec3::ZERO,
            thrust_axis: bevy::math::Vec3::Y,
            isp_sea_level: isp_vacuum_s,
            isp_vacuum: isp_vacuum_s,
            gimbal_range_deg: 0.0,
            rated_thrust_kn,
            thrust_reference: ThrustReference::Vacuum,
            throttle_min: 0.0,
            throttle_max: 1.0,
            max_ignitions: 3,
            ignition_count: 0,
            state: EngineState::Off,
        }
    }

    fn stage(
        dry_mass_kg: f32,
        propellant_mass_kg: f32,
        isp_vacuum_s: f32,
        rated_thrust_kn: f32,
    ) -> RocketStage {
        RocketStage {
            name: "test".into(),
            diameter_m: 1.0,
            height_m: 10.0,
            dry_mass_kg,
            propellant_mass_kg,
            recovery_propellant_reserve_kg: None,
            landing_gear: None,
            grid_fins: None,
            fairing_dry_mass_kg: None,
            engines: vec![engine(isp_vacuum_s, rated_thrust_kn)],
        }
    }

    #[test]
    fn single_stage_matches_tsiolkovsky() {
        let stage = stage(1_000.0, 9_000.0, 300.0, 100.0);
        let dv = StagedDeltaVInput {
            stages: std::slice::from_ref(&stage),
            propellant_remaining_kg: &[9_000.0],
            active_stage: 0,
            attached_payload_kg: 0.0,
            boosters: None,
            booster_propellant_remaining_kg: &[],
            active_engine_count: None,
        }
        .calculate();
        let expected = 300.0 * STANDARD_GRAVITY_MPS2 * (10_000.0_f64 / 1_000.0).ln();
        assert!((dv - expected).abs() < 1e-6, "dv={dv} expected={expected}");
    }

    #[test]
    fn staged_delta_v_ignores_engines_without_ignition_budget() {
        let mut exhausted = stage(1_000.0, 9_000.0, 300.0, 100.0);
        exhausted.engines[0].state = EngineState::Off;
        exhausted.engines[0].ignition_count = exhausted.engines[0].max_ignitions;
        let dv = StagedDeltaVInput {
            stages: std::slice::from_ref(&exhausted),
            propellant_remaining_kg: &[9_000.0],
            active_stage: 0,
            attached_payload_kg: 0.0,
            boosters: None,
            booster_propellant_remaining_kg: &[],
            active_engine_count: None,
        }
        .calculate();
        assert_eq!(dv, 0.0);
        exhausted.engines[0].state = EngineState::Running;
        let running_dv = StagedDeltaVInput {
            stages: std::slice::from_ref(&exhausted),
            propellant_remaining_kg: &[9_000.0],
            active_stage: 0,
            attached_payload_kg: 0.0,
            boosters: None,
            booster_propellant_remaining_kg: &[],
            active_engine_count: None,
        }
        .calculate();
        assert!(running_dv > 0.0);
    }

    #[test]
    fn two_stage_budget_matches_per_stage_closed_form() {
        let rocket = Rocket::falcon9_test_fixture();
        let propellant: Vec<f64> = rocket
            .stages
            .iter()
            .map(|stage| f64::from(stage.propellant_mass_kg))
            .collect();
        let payload = rocket.stages[1].fairing_dry_mass_kg.unwrap_or(0.0);
        let dv = StagedDeltaVInput {
            stages: &rocket.stages,
            propellant_remaining_kg: &propellant,
            active_stage: 0,
            attached_payload_kg: payload,
            boosters: None,
            booster_propellant_remaining_kg: &[],
            active_engine_count: None,
        }
        .calculate();

        let g0 = STANDARD_GRAVITY_MPS2;
        let stage1 = &rocket.stages[0];
        let stage2 = &rocket.stages[1];
        let m_full = rocket.total_mass_kg() as f64 + f64::from(payload);
        let m_after_stage1 = m_full - f64::from(stage1.propellant_mass_kg);
        let m_stage2_start = f64::from(stage2.dry_mass_kg)
            + f64::from(stage2.propellant_mass_kg)
            + f64::from(payload);
        let m_stage2_dry = f64::from(stage2.dry_mass_kg) + f64::from(payload);
        let expected = f64::from(stage1.engines[0].isp_vacuum)
            * g0
            * (m_full / m_after_stage1).ln()
            + f64::from(stage2.engines[0].isp_vacuum) * g0 * (m_stage2_start / m_stage2_dry).ln();
        assert!((dv - expected).abs() < 1e-6, "dv={dv} expected={expected}");
        assert!(
            (dv - 14_300.0).abs() < 600.0,
            "budget {dv} not near 14.3 km/s"
        );
    }

    #[test]
    fn staged_delta_v_drops_after_stage_separation() {
        let rocket = Rocket::falcon9_test_fixture();
        let payload = rocket.stages[1].fairing_dry_mass_kg.unwrap_or(0.0);
        let before = StagedDeltaVInput {
            stages: &rocket.stages,
            propellant_remaining_kg: &[411_000.0, 107_000.0],
            active_stage: 0,
            attached_payload_kg: payload,
            boosters: None,
            booster_propellant_remaining_kg: &[],
            active_engine_count: None,
        }
        .calculate();
        let after = StagedDeltaVInput {
            stages: &rocket.stages,
            propellant_remaining_kg: &[0.0, 107_000.0],
            active_stage: 1,
            attached_payload_kg: payload,
            boosters: None,
            booster_propellant_remaining_kg: &[],
            active_engine_count: None,
        }
        .calculate();
        assert!(after < before);
        let stage2 = &rocket.stages[1];
        let expected = f64::from(stage2.engines[0].isp_vacuum)
            * STANDARD_GRAVITY_MPS2
            * ((f64::from(stage2.dry_mass_kg)
                + f64::from(stage2.propellant_mass_kg)
                + f64::from(payload))
                / (f64::from(stage2.dry_mass_kg) + f64::from(payload)))
            .ln();
        assert!((after - expected).abs() < 1e-6);
    }
}
