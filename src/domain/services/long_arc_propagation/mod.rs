//! Read-only contract for scientific long-arc trajectory propagation.
//!
//! This service is intentionally separate from the fixed rocket pipeline. It
//! predicts unpowered planet-centered inertial motion from an owned f64 state;
//! it never accepts ECS data or mutates authoritative flight, contact, or
//! propulsion state.
//!
//! The implementation is split into cohesive submodules: [`model`] (request,
//! result, provenance, errors, and the acceleration-model contract) and
//! [`integrator`] (the adaptive DOP853 integrator).

mod integrator;
mod model;

pub use model::{
    LongArcAccelerationModel, LongArcCheckpoint, LongArcIntegrationMethod,
    LongArcIntegrationSettings, LongArcPropagationError, LongArcPropagationProvenance,
    LongArcPropagationRequest, LongArcPropagationResult, LongArcReferenceFrame,
    LongArcScenarioErrorBudget, LongArcState, LongArcValidationScenario, TwoBodyAccelerationModel,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::math::DVec3;
    use crate::domain::services::ephemeris::{NaifBodyId, TdbEpoch};
    use crate::domain::services::gravity::{
        differential_gravitational_acceleration_from_mu, earth_j2_acceleration,
        gravitational_acceleration_from_mu, EarthJ2GravityModel, ForceModelConfig, ForceModelTier,
    };

    const EARTH_MU_M3_S2: f64 = 3.986_004_355_070_227e14;
    const MOON_MU_M3_S2: f64 = 4.904_869_5e12;
    const SUN_MU_M3_S2: f64 = 1.327_124_400_18e20;

    fn earth_j2_model() -> EarthJ2GravityModel {
        EarthJ2GravityModel {
            model_id: "EGM2008".to_string(),
            reference_radius_m: 6_378_136.3,
            j2: 1.082_626_173_852_222_7e-3,
        }
    }

    struct ZeroAccelerationModel;

    impl LongArcAccelerationModel for ZeroAccelerationModel {
        fn acceleration_mps2(
            &self,
            _: TdbEpoch,
            _: LongArcState,
            _: LongArcReferenceFrame,
            _: ForceModelConfig,
        ) -> Result<DVec3, LongArcPropagationError> {
            Ok(DVec3::ZERO)
        }
    }

    fn request() -> LongArcPropagationRequest {
        LongArcPropagationRequest::new(
            LongArcState::new(
                DVec3::new(6_778_136.3, 0.0, 0.0),
                DVec3::new(0.0, 0.0, 7_668.6),
            ),
            TdbEpoch::j2000(),
            NaifBodyId::EARTH,
            LongArcReferenceFrame::PlanetCenteredIcrfJ2000,
            ForceModelConfig::new(ForceModelTier::EarthMoonSun),
            LongArcIntegrationSettings::default(),
            7_200.0,
            vec![0.0, 900.0, 3_600.0, 7_200.0],
        )
        .expect("valid long-arc request")
    }

    #[test]
    fn request_records_the_scientific_state_and_result_provenance() {
        let request = request();
        let provenance = request.provenance();

        assert_eq!(
            request.reference_frame(),
            LongArcReferenceFrame::PlanetCenteredIcrfJ2000
        );
        assert_eq!(provenance.reference_frame, request.reference_frame());
        assert_eq!(
            provenance.reference_frame.key(),
            "planet-centred-icrf-j2000"
        );
        assert_eq!(provenance.start_epoch, TdbEpoch::j2000());
        assert_eq!(provenance.central_body, NaifBodyId::EARTH);
        assert_eq!(provenance.force_model.tier(), ForceModelTier::EarthMoonSun);
        assert_eq!(
            provenance.settings.method,
            LongArcIntegrationMethod::DormandPrince853
        );
        assert!(
            (request
                .epoch_at_offset_s(3_600.0)
                .unwrap()
                .seconds_since_j2000()
                - 3_600.0)
                .abs()
                < 1.0e-4
        );
    }

    #[test]
    fn two_body_propagation_records_and_accepts_both_inertial_frames() {
        let mut request = request();
        request.force_model = ForceModelConfig::new(ForceModelTier::TwoBody);
        let two_body =
            TwoBodyAccelerationModel::new(3.986_004_355_070_227e14).expect("valid Earth GM");

        let icrf = request.propagate_with(&two_body).expect("ICRF propagation");
        let reflected = LongArcPropagationRequest {
            reference_frame: LongArcReferenceFrame::PlanetCenteredSolarInertialReflected,
            ..request.clone()
        };
        let reflected_result = reflected
            .propagate_with(&two_body)
            .expect("reflected-frame propagation");

        // The central two-body model is invariant under the orthogonal frame
        // map, so the coordinates evolve identically. What changes is the
        // recorded frame that a pole- or third-body-dependent model receives.
        assert_eq!(icrf.final_state, reflected_result.final_state);
        assert_eq!(
            icrf.provenance.reference_frame,
            LongArcReferenceFrame::PlanetCenteredIcrfJ2000
        );
        assert_eq!(
            reflected_result.provenance.reference_frame,
            LongArcReferenceFrame::PlanetCenteredSolarInertialReflected
        );
        assert_eq!(
            reflected.reference_frame().key(),
            "planet-centred-solar-inertial-reflected"
        );
    }

    #[test]
    fn invalid_state_settings_and_checkpoints_are_rejected_before_propagation() {
        let mut invalid_state = request();
        invalid_state.initial_state.position_m = DVec3::NAN;
        assert_eq!(
            invalid_state.validate(),
            Err(LongArcPropagationError::NonFiniteInitialState)
        );

        let mut invalid_settings = request();
        invalid_settings.settings.minimum_step_s = 120.0;
        assert_eq!(
            invalid_settings.validate(),
            Err(LongArcPropagationError::InvalidIntegrationSettings)
        );

        let invalid_checkpoint = LongArcPropagationRequest::new(
            request().initial_state,
            TdbEpoch::j2000(),
            NaifBodyId::EARTH,
            LongArcReferenceFrame::PlanetCenteredIcrfJ2000,
            ForceModelConfig::default(),
            LongArcIntegrationSettings::default(),
            60.0,
            vec![30.0, 30.0],
        );
        assert_eq!(
            invalid_checkpoint,
            Err(LongArcPropagationError::UnorderedCheckpoints { index: 1 })
        );
    }

    /// State on a conic in the perifocal (XY) plane at true anomaly `nu`.
    fn conic_state_from_true_anomaly(
        mu_m3_s2: f64,
        semi_latus_rectum_m: f64,
        eccentricity: f64,
        true_anomaly_rad: f64,
    ) -> LongArcState {
        let radius_m = semi_latus_rectum_m / (1.0 + eccentricity * true_anomaly_rad.cos());
        let scale = (mu_m3_s2 / semi_latus_rectum_m).sqrt();
        LongArcState::new(
            DVec3::new(
                radius_m * true_anomaly_rad.cos(),
                radius_m * true_anomaly_rad.sin(),
                0.0,
            ),
            DVec3::new(
                -scale * true_anomaly_rad.sin(),
                scale * (eccentricity + true_anomaly_rad.cos()),
                0.0,
            ),
        )
    }

    fn solve_kepler_ellipse(mean_anomaly_rad: f64, eccentricity: f64) -> f64 {
        let mean_anomaly_rad = mean_anomaly_rad.rem_euclid(std::f64::consts::TAU);
        let mut eccentric_anomaly = if eccentricity < 0.8 {
            mean_anomaly_rad
        } else {
            std::f64::consts::PI
        };
        for _ in 0..100 {
            let residual =
                eccentric_anomaly - eccentricity * eccentric_anomaly.sin() - mean_anomaly_rad;
            let derivative = 1.0 - eccentricity * eccentric_anomaly.cos();
            let delta = residual / derivative;
            eccentric_anomaly -= delta;
            if delta.abs() < 1.0e-14 {
                break;
            }
        }
        eccentric_anomaly
    }

    fn solve_kepler_hyperbola(mean_anomaly_rad: f64, eccentricity: f64) -> f64 {
        let mut hyperbolic_anomaly = (mean_anomaly_rad / eccentricity).asinh();
        for _ in 0..200 {
            let residual =
                eccentricity * hyperbolic_anomaly.sinh() - hyperbolic_anomaly - mean_anomaly_rad;
            let derivative = eccentricity * hyperbolic_anomaly.cosh() - 1.0;
            let delta = residual / derivative;
            hyperbolic_anomaly -= delta;
            if delta.abs() < 1.0e-13 * (1.0 + hyperbolic_anomaly.abs()) {
                break;
            }
        }
        hyperbolic_anomaly
    }

    fn solve_barker(barker_parameter: f64) -> f64 {
        let mut anomaly = (3.0 * barker_parameter).cbrt();
        for _ in 0..100 {
            let residual = anomaly.powi(3) / 3.0 + anomaly - barker_parameter;
            let derivative = anomaly * anomaly + 1.0;
            let delta = residual / derivative;
            anomaly -= delta;
            if delta.abs() < 1.0e-14 {
                break;
            }
        }
        anomaly
    }

    /// Closed-form two-body state after `dt_s` from a conic at `true_anomaly_rad`.
    /// Elliptic motion uses Kepler's equation, hyperbolic motion uses
    /// `M = e·sinh(H) − H`, and parabolic motion uses Barker's equation.
    fn analytic_kepler_state(
        mu_m3_s2: f64,
        periapsis_m: f64,
        eccentricity: f64,
        true_anomaly_rad: f64,
        dt_s: f64,
    ) -> LongArcState {
        let semi_latus_rectum_m = periapsis_m * (1.0 + eccentricity);
        let final_true_anomaly_rad = if eccentricity < 1.0 - 1.0e-12 {
            let semi_major_axis_m = periapsis_m / (1.0 - eccentricity);
            let mean_motion_rad_s = (mu_m3_s2 / semi_major_axis_m.powi(3)).sqrt();
            let eccentric_anomaly_0 = 2.0
                * (((1.0 - eccentricity).sqrt() * (true_anomaly_rad * 0.5).sin())
                    .atan2((1.0 + eccentricity).sqrt() * (true_anomaly_rad * 0.5).cos()));
            let mean_anomaly_0 = eccentric_anomaly_0 - eccentricity * eccentric_anomaly_0.sin();
            let mean_anomaly = mean_anomaly_0 + mean_motion_rad_s * dt_s;
            let eccentric_anomaly = solve_kepler_ellipse(mean_anomaly, eccentricity);
            2.0 * (((1.0 + eccentricity).sqrt() * (eccentric_anomaly * 0.5).sin())
                .atan2((1.0 - eccentricity).sqrt() * (eccentric_anomaly * 0.5).cos()))
        } else if eccentricity > 1.0 + 1.0e-12 {
            let semi_major_axis_m = periapsis_m / (1.0 - eccentricity);
            let mean_motion_rad_s = (mu_m3_s2 / (-semi_major_axis_m).powi(3)).sqrt();
            let hyperbolic_anomaly_0 = 2.0
                * ((((eccentricity - 1.0) / (eccentricity + 1.0)).sqrt()
                    * (true_anomaly_rad * 0.5).tan())
                .atanh());
            let mean_anomaly_0 = eccentricity * hyperbolic_anomaly_0.sinh() - hyperbolic_anomaly_0;
            let mean_anomaly = mean_anomaly_0 + mean_motion_rad_s * dt_s;
            let hyperbolic_anomaly = solve_kepler_hyperbola(mean_anomaly, eccentricity);
            2.0 * (((eccentricity + 1.0).sqrt() * (hyperbolic_anomaly * 0.5).sinh())
                .atan2((eccentricity - 1.0).sqrt() * (hyperbolic_anomaly * 0.5).cosh()))
        } else {
            let parabola_scale = (semi_latus_rectum_m.powi(3) / mu_m3_s2).sqrt();
            let d_0 = (true_anomaly_rad * 0.5).tan();
            let time_0_s = 0.5 * parabola_scale * (d_0 + d_0.powi(3) / 3.0);
            let barker_parameter = 2.0 * (time_0_s + dt_s) / parabola_scale;
            2.0 * solve_barker(barker_parameter).atan()
        };
        conic_state_from_true_anomaly(
            mu_m3_s2,
            semi_latus_rectum_m,
            eccentricity,
            final_true_anomaly_rad,
        )
    }

    fn assert_two_body_matches_analytic_kepler(
        eccentricity: f64,
        periapsis_m: f64,
        true_anomaly_deg: f64,
        dt_s: f64,
        position_budget_m: f64,
    ) {
        let semi_latus_rectum_m = periapsis_m * (1.0 + eccentricity);
        let initial_state = conic_state_from_true_anomaly(
            EARTH_MU_M3_S2,
            semi_latus_rectum_m,
            eccentricity,
            true_anomaly_deg.to_radians(),
        );
        let request = LongArcPropagationRequest::new(
            initial_state,
            TdbEpoch::j2000(),
            NaifBodyId::EARTH,
            LongArcReferenceFrame::PlanetCenteredIcrfJ2000,
            ForceModelConfig::new(ForceModelTier::TwoBody),
            LongArcIntegrationSettings {
                relative_tolerance: 1.0e-12,
                absolute_position_tolerance_m: 1.0e-6,
                absolute_velocity_tolerance_mps: 1.0e-9,
                maximum_step_s: 30.0,
                ..LongArcIntegrationSettings::default()
            },
            dt_s,
            vec![dt_s],
        )
        .expect("valid analytic comparison request");
        let model = TwoBodyAccelerationModel::new(EARTH_MU_M3_S2).expect("valid Earth GM");
        let result = request
            .propagate_with(&model)
            .expect("analytic comparison propagation should complete");
        let expected = analytic_kepler_state(
            EARTH_MU_M3_S2,
            periapsis_m,
            eccentricity,
            true_anomaly_deg.to_radians(),
            dt_s,
        );
        let actual = result.final_state;
        let position_residual_m = actual.position_m.distance(expected.position_m);
        let velocity_residual_mps = actual.velocity_mps.distance(expected.velocity_mps);
        assert!(
            position_residual_m < position_budget_m,
            "e={eccentricity} dt={dt_s}s position residual {position_residual_m} m exceeds {position_budget_m} m"
        );
        assert!(
            velocity_residual_mps < 1.0e-2 * position_budget_m.max(1.0),
            "e={eccentricity} dt={dt_s}s velocity residual {velocity_residual_mps} m/s is too large"
        );
    }

    #[test]
    fn high_eccentricity_two_body_coast_matches_the_closed_form_kepler_state() {
        assert_two_body_matches_analytic_kepler(0.9, 7_000_000.0, 45.0, 21_600.0, 5.0);
    }

    #[test]
    fn hyperbolic_two_body_coast_matches_the_closed_form_kepler_state() {
        assert_two_body_matches_analytic_kepler(2.0, 7_000_000.0, 60.0, 14_400.0, 20.0);
    }

    #[test]
    fn parabolic_two_body_coast_matches_barkers_closed_form_solution() {
        assert_two_body_matches_analytic_kepler(1.0, 7_000_000.0, 60.0, 7_200.0, 5.0);
    }

    #[test]
    fn periapsis_passage_matches_the_closed_form_kepler_state() {
        // e=0.9 with a 7000 km periapsis: start 90 degrees before periapsis and
        // integrate through the fastest part of the orbit, where a fixed step
        // would lose accuracy.
        assert_two_body_matches_analytic_kepler(0.9, 7_000_000.0, 270.0, 3_448.0, 5.0);
    }

    #[test]
    fn dop853_two_body_coast_is_deterministic_and_records_exact_checkpoints() {
        let radius_m = 6_778_136.3;
        let circular_speed_mps = (EARTH_MU_M3_S2 / radius_m).sqrt();
        let period_s = std::f64::consts::TAU * (radius_m.powi(3) / EARTH_MU_M3_S2).sqrt();
        let request = LongArcPropagationRequest::new(
            LongArcState::new(DVec3::X * radius_m, DVec3::Y * circular_speed_mps),
            TdbEpoch::j2000(),
            NaifBodyId::EARTH,
            LongArcReferenceFrame::PlanetCenteredIcrfJ2000,
            ForceModelConfig::new(ForceModelTier::TwoBody),
            LongArcIntegrationSettings {
                relative_tolerance: 1.0e-11,
                maximum_step_s: 120.0,
                ..Default::default()
            },
            period_s,
            vec![period_s * 0.25, period_s],
        )
        .unwrap();
        let two_body = TwoBodyAccelerationModel::new(EARTH_MU_M3_S2).unwrap();

        let first = request.propagate_with(&two_body).unwrap();
        let second = request.propagate_with(&two_body).unwrap();

        assert_eq!(first, second);
        assert_eq!(first.checkpoints.len(), 2);
        assert_eq!(first.checkpoints[0].offset_s, period_s * 0.25);
        assert_eq!(first.checkpoints[1].offset_s, period_s);
        assert!(
            first
                .final_state
                .position_m
                .distance(request.initial_state.position_m)
                < 1.0e-2,
            "one-period position residual was {} m",
            first
                .final_state
                .position_m
                .distance(request.initial_state.position_m)
        );
        assert!(
            first
                .final_state
                .velocity_mps
                .distance(request.initial_state.velocity_mps)
                < 1.0e-5,
            "one-period velocity residual was {} m/s",
            first
                .final_state
                .velocity_mps
                .distance(request.initial_state.velocity_mps)
        );
        assert!(first.accepted_steps > 0);
    }

    #[test]
    fn propagation_stops_at_the_declared_work_bound_without_mutating_the_request() {
        let mut request = request();
        request.horizon_s = 100.0;
        request.checkpoint_offsets_s.clear();
        request.settings.maximum_step_s = 1.0;
        request.settings.maximum_steps = 1;
        let original_state = request.initial_state;

        assert_eq!(
            request.propagate_with(&ZeroAccelerationModel),
            Err(LongArcPropagationError::StepLimitExceeded)
        );
        assert_eq!(request.initial_state, original_state);
    }

    impl LongArcValidationScenario {
        fn test_request(self) -> LongArcPropagationRequest {
            let budget = self.error_budget();
            let radius_m = 6_778_136.3;
            let circular_speed_mps = (EARTH_MU_M3_S2 / radius_m).sqrt();
            let initial_state = match self {
                LongArcValidationScenario::Leo => {
                    LongArcState::new(DVec3::X * radius_m, DVec3::Y * circular_speed_mps)
                }
                LongArcValidationScenario::EarthJ2Precession => {
                    let inclination_rad = 98.0_f64.to_radians();
                    LongArcState::new(
                        DVec3::X * radius_m,
                        DVec3::new(
                            0.0,
                            circular_speed_mps * inclination_rad.cos(),
                            circular_speed_mps * inclination_rad.sin(),
                        ),
                    )
                }
                LongArcValidationScenario::LunarTransfer => LongArcState::new(
                    DVec3::X * radius_m,
                    DVec3::Y * (EARTH_MU_M3_S2 * (2.0 / radius_m - 1.0 / 195_000_000.0)).sqrt(),
                ),
                LongArcValidationScenario::EarthEscape => LongArcState::new(
                    DVec3::X * radius_m,
                    DVec3::Y * (2.0 * EARTH_MU_M3_S2 / radius_m).sqrt() * 1.01,
                ),
            };

            LongArcPropagationRequest::new(
                initial_state,
                TdbEpoch::j2000(),
                NaifBodyId::EARTH,
                LongArcReferenceFrame::PlanetCenteredIcrfJ2000,
                ForceModelConfig::new(budget.force_model),
                LongArcIntegrationSettings::default(),
                budget.maximum_horizon_s,
                vec![
                    budget.maximum_horizon_s * 0.25,
                    budget.maximum_horizon_s * 0.5,
                    budget.maximum_horizon_s * 0.75,
                    budget.maximum_horizon_s,
                ],
            )
            .expect("valid scenario request")
        }
    }

    struct ScenarioAccelerationModel {
        scenario: LongArcValidationScenario,
    }

    impl ScenarioAccelerationModel {
        const fn new(scenario: LongArcValidationScenario) -> Self {
            Self { scenario }
        }
    }

    impl LongArcAccelerationModel for ScenarioAccelerationModel {
        fn acceleration_mps2(
            &self,
            epoch: TdbEpoch,
            state: LongArcState,
            reference_frame: LongArcReferenceFrame,
            force_model: ForceModelConfig,
        ) -> Result<DVec3, LongArcPropagationError> {
            debug_assert_eq!(
                reference_frame,
                LongArcReferenceFrame::PlanetCenteredIcrfJ2000,
                "the synthetic J2 fixture uses the ICRF pole"
            );
            let scenario = self.scenario;
            if force_model.tier() != scenario.error_budget().force_model {
                return Err(LongArcPropagationError::ForceModelMismatch {
                    expected: scenario.error_budget().force_model,
                    actual: force_model.tier(),
                });
            }
            let point_mass =
                gravitational_acceleration_from_mu(EARTH_MU_M3_S2, state.position_m, DVec3::ZERO);
            Ok(match scenario {
                LongArcValidationScenario::Leo | LongArcValidationScenario::EarthEscape => {
                    point_mass
                }
                LongArcValidationScenario::EarthJ2Precession => {
                    point_mass
                        + earth_j2_acceleration(
                            EARTH_MU_M3_S2,
                            state.position_m,
                            DVec3::Z,
                            &earth_j2_model(),
                        )
                }
                LongArcValidationScenario::LunarTransfer => {
                    // This deterministic circular Moon fixture exercises same-epoch
                    // third-body integration. External DE440 checkpoints arrive in
                    // the separate scientific-validation suite.
                    let moon_period_s = 27.321_661 * 86_400.0;
                    let moon_angle_rad =
                        std::f64::consts::TAU * epoch.seconds_since_j2000() / moon_period_s;
                    let moon_position_m = DVec3::new(
                        384_400_000.0 * moon_angle_rad.cos(),
                        384_400_000.0 * moon_angle_rad.sin(),
                        20_000_000.0 * moon_angle_rad.sin(),
                    );
                    point_mass
                        + differential_gravitational_acceleration_from_mu(
                            MOON_MU_M3_S2,
                            state.position_m,
                            DVec3::ZERO,
                            moon_position_m,
                        )
                        + differential_gravitational_acceleration_from_mu(
                            SUN_MU_M3_S2,
                            state.position_m,
                            DVec3::ZERO,
                            DVec3::new(-149_597_870_700.0, 0.0, 0.0),
                        )
                }
            })
        }
    }

    fn assert_scenario_error_budget(scenario: LongArcValidationScenario) {
        let request = scenario.test_request();
        let acceleration_model = ScenarioAccelerationModel::new(scenario);
        let reference_request = LongArcPropagationRequest {
            settings: LongArcIntegrationSettings {
                relative_tolerance: 1.0e-13,
                absolute_position_tolerance_m: 1.0e-6,
                absolute_velocity_tolerance_mps: 1.0e-9,
                maximum_step_s: 5.0,
                minimum_step_s: 1.0e-5,
                maximum_steps: 1_000_000,
                ..request.settings
            },
            ..request.clone()
        };
        let actual = request
            .propagate_with(&acceleration_model)
            .expect("scenario propagation should complete");
        let reference = reference_request
            .propagate_with(&acceleration_model)
            .expect("stricter reference propagation should complete");
        let budget = scenario.error_budget();

        for (actual_checkpoint, reference_checkpoint) in
            actual.checkpoints.iter().zip(reference.checkpoints.iter())
        {
            let position_residual_m = actual_checkpoint
                .state
                .position_m
                .distance(reference_checkpoint.state.position_m);
            let velocity_residual_mps = actual_checkpoint
                .state
                .velocity_mps
                .distance(reference_checkpoint.state.velocity_mps);
            assert!(
                position_residual_m <= budget.maximum_position_residual_m,
                "{scenario:?} position residual at {} s was {position_residual_m} m; budget {} m",
                actual_checkpoint.offset_s,
                budget.maximum_position_residual_m,
            );
            assert!(
                velocity_residual_mps <= budget.maximum_velocity_residual_mps,
                "{scenario:?} velocity residual at {} s was {velocity_residual_mps} m/s; budget {} m/s",
                actual_checkpoint.offset_s,
                budget.maximum_velocity_residual_mps,
            );
        }
    }

    #[test]
    fn leo_checkpoints_meet_the_published_numerical_budget() {
        assert_scenario_error_budget(LongArcValidationScenario::Leo);
    }

    #[test]
    fn j2_precessing_checkpoints_meet_the_published_numerical_budget() {
        assert_scenario_error_budget(LongArcValidationScenario::EarthJ2Precession);
    }

    #[test]
    fn lunar_transfer_checkpoints_meet_the_published_numerical_budget() {
        assert_scenario_error_budget(LongArcValidationScenario::LunarTransfer);
    }

    #[test]
    fn escape_checkpoints_meet_the_published_numerical_budget() {
        assert_scenario_error_budget(LongArcValidationScenario::EarthEscape);
    }
}
