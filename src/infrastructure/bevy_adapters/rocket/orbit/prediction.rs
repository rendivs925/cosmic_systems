//! Pure orbit-prediction types and the patched-conics sampling API.

use super::super::components::RocketMissionState;
use super::super::gravity_orbit::{force_model_acceleration, force_model_data_error};
use crate::domain::services::ephemeris::{NaifBodyId, TdbEpoch};
use crate::domain::services::gravity::ForceModelConfig;
use crate::domain::services::gravity_harmonics::SphericalHarmonicGravityModel;
use crate::domain::services::long_arc_propagation::{
    LongArcAccelerationModel, LongArcIntegrationSettings, LongArcPropagationError,
    LongArcPropagationRequest, LongArcReferenceFrame, LongArcState,
};
use crate::domain::services::physics_orbital::{
    apsis_endpoints_from_state, conic_periapsis_radius_m, specific_orbital_energy,
};
use crate::domain::services::terrain_collision::GroundContact;
use crate::domain::services::trajectory::{
    predict_patched_conics, predict_patched_conics_until_radius,
    predict_patched_conics_with_impulse, GravityBody, ManeuverImpulse, ManeuverPrediction,
};
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use bevy::math::DVec3;

/// Predicted orbit: planet-centred sample points plus apoapsis/periapsis.
#[derive(Debug, Clone, PartialEq)]
pub struct OrbitPrediction {
    /// Planet-centred inertial sample positions (meters) along the trajectory.
    pub planet_frame_points: Vec<DVec3>,
    /// Seconds since the prediction start for each planet-frame sample. Kept
    /// alongside the line points so body-fixed presentation can account for
    /// planetary rotation without rerunning the predictor.
    pub planet_frame_times_s: Vec<f64>,
    /// Planet-centred apoapsis position, if a bound/apogee was found.
    pub apoapsis: Option<DVec3>,
    /// Planet-centred periapsis position, if a bound/perigee was found.
    pub periapsis: Option<DVec3>,
    /// The planned burn point, when it is reachable within this prediction.
    pub maneuver: Option<ManeuverPrediction>,
}

/// Minimum radar altitude before a projected trajectory is meaningful flight
/// presentation. Near-surface ballistic arcs are not reliable orbit guidance.
pub const MIN_ORBIT_PREDICTION_ALTITUDE_M: f64 = 1_000.0;
const IMPACT_PREDICTION_HORIZON_S: f64 = 1_800.0;
pub(super) const IMPACT_PREDICTION_MAX_STEP_S: f64 = 0.5;

/// Shared presentation policy for the flight-frame orbit line and terrain-map
/// prediction track. This reads contact/lifecycle state but never changes it.
pub fn orbit_prediction_allowed(
    mission: RocketMissionState,
    ground_contact: GroundContact,
    resting: bool,
    radar_altitude_m: f64,
) -> bool {
    !matches!(
        mission,
        RocketMissionState::PreLaunch | RocketMissionState::Landed | RocketMissionState::Crashed
    ) && ground_contact == GroundContact::None
        && !resting
        && radar_altitude_m.is_finite()
        && radar_altitude_m >= MIN_ORBIT_PREDICTION_ALTITUDE_M
}

impl OrbitPrediction {
    pub fn empty() -> Self {
        Self {
            planet_frame_points: Vec::new(),
            planet_frame_times_s: Vec::new(),
            apoapsis: None,
            periapsis: None,
            maneuver: None,
        }
    }
}

/// Propagate the rocket's planet-centred state for roughly one orbital period
/// using patched conics around a single body. Bound orbits use their period;
/// hyperbolic/sub-orbital states use a generous fixed arc. Returns an empty
/// prediction for a nearly-stationary vehicle (e.g. pad hold) or non-finite
/// state.
pub fn predicted_orbit(
    position_m: DVec3,
    velocity_mps: DVec3,
    planet_mu_m3_s2: f64,
    surface_radius_m: f64,
) -> OrbitPrediction {
    predicted_orbit_with_maneuver(
        position_m,
        velocity_mps,
        planet_mu_m3_s2,
        surface_radius_m,
        None,
    )
}

/// Like [`predicted_orbit`], with an optional presentation-only planned impulse.
pub fn predicted_orbit_with_maneuver(
    position_m: DVec3,
    velocity_mps: DVec3,
    planet_mu_m3_s2: f64,
    surface_radius_m: f64,
    maneuver: Option<ManeuverImpulse>,
) -> OrbitPrediction {
    let speed = velocity_mps.length();
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !planet_mu_m3_s2.is_finite()
        || planet_mu_m3_s2 <= 0.0
        || !surface_radius_m.is_finite()
        || surface_radius_m <= 0.0
        || !speed.is_finite()
        || speed < 1.0
        || position_m.length() <= surface_radius_m
        || maneuver.is_some_and(|maneuver| {
            !maneuver.execute_after_s.is_finite()
                || maneuver.execute_after_s < 0.0
                || !maneuver.delta_v_mps.is_finite()
        })
    {
        return OrbitPrediction::empty();
    }

    let mu = planet_mu_m3_s2;
    let r = position_m.length();
    if !mu.is_finite() || mu <= 0.0 || !r.is_finite() {
        return OrbitPrediction::empty();
    }
    let inv_a = 2.0 / r - speed * speed / mu;
    let semi_major = if inv_a > 1e-12 { 1.0 / inv_a } else { f64::NAN };
    let is_bound = semi_major.is_finite() && semi_major > 0.0;

    let reaches_surface =
        trajectory_reaches_surface(position_m, velocity_mps, mu, surface_radius_m);
    let horizon = if reaches_surface {
        IMPACT_PREDICTION_HORIZON_S
    } else if is_bound {
        // One orbital period plus a small margin so the loop closes.
        2.0 * std::f64::consts::PI * (semi_major.powi(3) / mu).sqrt() * 1.05
    } else {
        // Sub-orbital / hyperbolic: a few-hour arc so the view is informative
        // but bounded.
        4.0 * 3600.0
    }
    .min(near_parabolic_horizon_cap_s(position_m, velocity_mps, mu).unwrap_or(f64::INFINITY))
    .max(60.0);
    // Keep short impact-path chords so near-surface ballistic arcs do not
    // collapse into a single straight segment before terrain interception.
    let sample_count = if is_bound { 512.0 } else { 720.0 };
    let step = if reaches_surface {
        (horizon / sample_count).min(IMPACT_PREDICTION_MAX_STEP_S)
    } else {
        (horizon / sample_count).max(0.25)
    };
    if !horizon.is_finite() || !step.is_finite() {
        return OrbitPrediction::empty();
    }

    let body = GravityBody::from_gravitational_parameter("central", DVec3::ZERO, mu);
    let pred = match maneuver {
        Some(maneuver) => match predict_patched_conics_with_impulse(
            &[body],
            position_m,
            velocity_mps,
            horizon,
            step,
            maneuver,
        ) {
            Ok(prediction) => prediction,
            Err(_) => return OrbitPrediction::empty(),
        },
        None if reaches_surface => predict_patched_conics_until_radius(
            &[body],
            position_m,
            velocity_mps,
            horizon,
            step,
            Some(surface_radius_m),
        ),
        None => predict_patched_conics(&[body], position_m, velocity_mps, horizon, step),
    };

    let mut points = Vec::with_capacity(pred.points.len());
    let mut times_s = Vec::with_capacity(pred.points.len());
    points.push(position_m);
    times_s.push(0.0);
    let mut previous_position = position_m;
    let mut previous_time_s = 0.0;
    let mut intersects_surface = false;
    let mut impact_point_index = None;
    for (index, p) in pred.points.iter().enumerate().skip(1) {
        if !p.position_m.is_finite() || !p.time_s.is_finite() || p.time_s < previous_time_s {
            return OrbitPrediction::empty();
        }
        if let Some((impact_position, fraction)) =
            segment_surface_intersection(previous_position, p.position_m, surface_radius_m)
        {
            // Validate every rendered chord, not just sampled endpoints. A
            // coarse propagated arc can otherwise jump from one outside point
            // to another through the planet before its next sample.
            points.push(impact_position);
            times_s.push(previous_time_s + (p.time_s - previous_time_s) * fraction);
            intersects_surface = true;
            impact_point_index = Some(index);
            break;
        }
        points.push(p.position_m);
        times_s.push(p.time_s);
        previous_position = p.position_m;
        previous_time_s = p.time_s;
    }

    if points.len() < 2 {
        return OrbitPrediction::empty();
    }

    let apsis_state = pred
        .maneuver
        .map(|maneuver| (maneuver.position_m, maneuver.post_burn_velocity_mps))
        .unwrap_or((position_m, velocity_mps));
    let apsides = (!intersects_surface)
        .then(|| apsis_endpoints_from_state(apsis_state.0, apsis_state.1, mu))
        .flatten();
    let maneuver = pred.maneuver.filter(|maneuver| {
        impact_point_index
            .map(|impact_index| maneuver.pre_burn_point_index < impact_index)
            .unwrap_or(true)
    });

    OrbitPrediction {
        planet_frame_points: points,
        planet_frame_times_s: times_s,
        apoapsis: apsides.map(|apsides| apsides.apoapsis_position_m),
        periapsis: apsides.map(|apsides| apsides.periapsis_position_m),
        maneuver,
    }
}

/// Long-arc acceleration source for the flight orbit predictor.
///
/// It delegates to [`force_model_acceleration`], the same composition the fixed
/// flight system uses, and rejects a request whose declared frame or tier does
/// not match what it was built for. Perturbing-body positions are the snapshot
/// the flight integration last sampled.
struct SnapshotForceModel<'a> {
    bound_body: NaifBodyId,
    bound_mu_m3_s2: f64,
    force_model: ForceModelConfig,
    snapshot: &'a EphemerisSnapshot,
    harmonics: Option<&'a SphericalHarmonicGravityModel>,
}

impl LongArcAccelerationModel for SnapshotForceModel<'_> {
    fn acceleration_mps2(
        &self,
        _epoch: TdbEpoch,
        state: LongArcState,
        reference_frame: LongArcReferenceFrame,
        force_model: ForceModelConfig,
    ) -> Result<DVec3, LongArcPropagationError> {
        if reference_frame != LongArcReferenceFrame::PlanetCenteredSolarInertialReflected {
            return Err(LongArcPropagationError::SourceUnavailable);
        }
        if force_model.tier() != self.force_model.tier() {
            return Err(LongArcPropagationError::ForceModelMismatch {
                expected: self.force_model.tier(),
                actual: force_model.tier(),
            });
        }
        Ok(force_model_acceleration(
            self.bound_body,
            self.bound_mu_m3_s2,
            state.position_m,
            force_model,
            self.snapshot,
            self.harmonics,
        ))
    }
}

/// Selected force model plus the same-epoch data its terms consume.
///
/// The snapshot and optional harmonic package are borrowed so the predictor
/// evaluates exactly the data the fixed flight model last sampled.
pub struct PredictionForceModel<'a> {
    pub config: ForceModelConfig,
    pub snapshot: &'a EphemerisSnapshot,
    pub harmonics: Option<&'a SphericalHarmonicGravityModel>,
}

/// Force-model-consistent coast prediction for a kernel-mapped bound body.
///
/// This is presentation-only. It receives an owned copy of the current f64
/// state and reports the exact selected force model through the long-arc
/// request; it cannot mutate rocket ECS state or replace the fixed flight
/// pipeline. The acceleration terms are composed by the same
/// [`force_model_acceleration`] function that drives the flight integration.
/// Planned impulses and possible surface impacts deliberately retain the
/// existing patched-conics path until their respective long-arc force and event
/// contracts are implemented.
///
/// Perturbing-body positions come from the snapshot and are held at the start
/// epoch across the arc. The fixed flight model samples the same snapshot once
/// per tick, so this is the same information the predicted state was produced
/// from; it is not a second stage-epoch ephemeris evaluation.
pub fn predicted_force_model_long_arc(
    position_m: DVec3,
    velocity_mps: DVec3,
    planet_mu_m3_s2: f64,
    surface_radius_m: f64,
    central_body: NaifBodyId,
    start_epoch: TdbEpoch,
    force_model: PredictionForceModel<'_>,
) -> Option<OrbitPrediction> {
    let speed = velocity_mps.length();
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !planet_mu_m3_s2.is_finite()
        || planet_mu_m3_s2 <= 0.0
        || !surface_radius_m.is_finite()
        || surface_radius_m <= 0.0
        || !speed.is_finite()
        || speed < 1.0
        || position_m.length() <= surface_radius_m
        || trajectory_reaches_surface(position_m, velocity_mps, planet_mu_m3_s2, surface_radius_m)
        || force_model_data_error(
            force_model.config.tier(),
            force_model.snapshot,
            force_model.harmonics,
        )
        .is_some()
    {
        return None;
    }

    let radius_m = position_m.length();
    let inverse_semi_major_axis = 2.0 / radius_m - speed * speed / planet_mu_m3_s2;
    let semi_major_axis_m =
        (inverse_semi_major_axis > 1.0e-12).then(|| 1.0 / inverse_semi_major_axis);
    let horizon_s = semi_major_axis_m
        .filter(|semi_major_axis_m| semi_major_axis_m.is_finite() && *semi_major_axis_m > 0.0)
        .map(|semi_major_axis_m| {
            std::f64::consts::TAU * (semi_major_axis_m.powi(3) / planet_mu_m3_s2).sqrt() * 1.05
        })
        .unwrap_or(4.0 * 3_600.0)
        .min(
            near_parabolic_horizon_cap_s(position_m, velocity_mps, planet_mu_m3_s2)
                .unwrap_or(f64::INFINITY),
        )
        .max(60.0);
    if !horizon_s.is_finite() {
        return None;
    }

    const SAMPLE_COUNT: usize = 512;
    let checkpoint_offsets_s = (1..=SAMPLE_COUNT)
        .map(|index| horizon_s * index as f64 / SAMPLE_COUNT as f64)
        .collect();
    let request = LongArcPropagationRequest::new(
        LongArcState::new(position_m, velocity_mps),
        start_epoch,
        central_body,
        LongArcReferenceFrame::PlanetCenteredSolarInertialReflected,
        force_model.config,
        LongArcIntegrationSettings::default(),
        horizon_s,
        checkpoint_offsets_s,
    )
    .ok()?;
    let acceleration_model = SnapshotForceModel {
        bound_body: central_body,
        bound_mu_m3_s2: planet_mu_m3_s2,
        force_model: force_model.config,
        snapshot: force_model.snapshot,
        harmonics: force_model.harmonics,
    };
    let result = request.propagate_with(&acceleration_model).ok()?;

    let mut planet_frame_points = Vec::with_capacity(result.checkpoints.len() + 1);
    let mut planet_frame_times_s = Vec::with_capacity(result.checkpoints.len() + 1);
    planet_frame_points.push(position_m);
    planet_frame_times_s.push(0.0);
    for checkpoint in result.checkpoints {
        planet_frame_points.push(checkpoint.state.position_m);
        planet_frame_times_s.push(checkpoint.offset_s);
    }
    let apsides = apsis_endpoints_from_state(position_m, velocity_mps, planet_mu_m3_s2);
    Some(OrbitPrediction {
        planet_frame_points,
        planet_frame_times_s,
        apoapsis: apsides.map(|apsides| apsides.apoapsis_position_m),
        periapsis: apsides.map(|apsides| apsides.periapsis_position_m),
        maneuver: None,
    })
}

/// Display horizon cap for a near-parabolic bound state.
///
/// A conic within 1 % of escape has a period of months to years. Sampling that
/// period with 512 fixed RK4 steps produces multi-day chords that cannot resolve
/// periapsis and can produce a meaningless closed loop. Ten local circular
/// periods at the current radius bound the informative arc instead; ordinary
/// orbits (LEO, GTO, lunar transfer) are shorter than the cap and unchanged.
fn near_parabolic_horizon_cap_s(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu_m3_s2: f64,
) -> Option<f64> {
    let radius_m = position_m.length();
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !mu_m3_s2.is_finite()
        || mu_m3_s2 <= 0.0
        || radius_m <= 0.0
    {
        return None;
    }

    let energy_j_kg = velocity_mps.length_squared() * 0.5 - mu_m3_s2 / radius_m;
    let angular_momentum_squared = position_m.cross(velocity_mps).length_squared();
    let eccentricity_squared =
        1.0 + 2.0 * energy_j_kg * angular_momentum_squared / (mu_m3_s2 * mu_m3_s2);
    let eccentricity = eccentricity_squared.max(0.0).sqrt();
    if !eccentricity.is_finite() || eccentricity <= 0.99 {
        return None;
    }

    Some(10.0 * std::f64::consts::TAU * (radius_m * radius_m * radius_m / mu_m3_s2).sqrt())
}

fn trajectory_reaches_surface(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu: f64,
    surface_radius_m: f64,
) -> bool {
    let radius_m = position_m.length();
    let Some(periapsis_m) = conic_periapsis_radius_m(position_m, velocity_mps, mu) else {
        // Radial state: there is no orbit plane. A sub-escape radial trajectory
        // falls back to the surface; a super-escape one only does so if it is
        // still inbound.
        let escape_speed_mps = (2.0 * mu / radius_m).sqrt();
        let bound = velocity_mps.length() < escape_speed_mps;
        let inbound = position_m.dot(velocity_mps) < 0.0;
        return bound || inbound;
    };

    if periapsis_m > surface_radius_m {
        return false;
    }

    // A bound conic returns to periapsis on every revolution. An open conic
    // reaches its periapsis only while the vehicle is still before it; after
    // periapsis it escapes and cannot impact.
    specific_orbital_energy(position_m, velocity_mps, mu)
        .is_some_and(|energy| energy < 0.0 || position_m.dot(velocity_mps) < 0.0)
}

/// Find the first intersection between an outside trajectory chord and the
/// planet's spherical visual surface. Both endpoints may be outside when a
/// coarse propagator would otherwise draw a chord through the surface.
pub(super) fn segment_surface_intersection(
    start: DVec3,
    end: DVec3,
    radius_m: f64,
) -> Option<(DVec3, f64)> {
    let direction = end - start;
    let a = direction.length_squared();
    if a <= f64::EPSILON {
        return None;
    }
    let b = 2.0 * start.dot(direction);
    let c = start.length_squared() - radius_m * radius_m;
    let discriminant = b * b - 4.0 * a * c;
    if !discriminant.is_finite() || discriminant < 0.0 {
        return None;
    }
    let sqrt_discriminant = discriminant.sqrt();
    let near = (-b - sqrt_discriminant) / (2.0 * a);
    let far = (-b + sqrt_discriminant) / (2.0 * a);
    let fraction = [near, far]
        .into_iter()
        .find(|fraction| fraction.is_finite() && (0.0..=1.0).contains(fraction))?;
    Some((start.lerp(end, fraction), fraction))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::gravity::ForceModelTier;

    const EARTH_MU: f64 = 3.986_004_418e14;
    const EARTH_RADIUS_M: f64 = 6_371_000.0;

    /// State on a conic at true anomaly `nu`, in the project planet-centred
    /// frame. `nu` is negative before periapsis.
    fn conic_state(
        mu_m3_s2: f64,
        periapsis_m: f64,
        eccentricity: f64,
        true_anomaly_rad: f64,
    ) -> (DVec3, DVec3) {
        let semi_latus_rectum_m = periapsis_m * (1.0 + eccentricity);
        let radius_m = semi_latus_rectum_m / (1.0 + eccentricity * true_anomaly_rad.cos());
        let scale = (mu_m3_s2 / semi_latus_rectum_m).sqrt();
        let radial_mps = scale * eccentricity * true_anomaly_rad.sin();
        let tangential_mps = scale * (1.0 + eccentricity * true_anomaly_rad.cos());
        (
            DVec3::new(
                radius_m * true_anomaly_rad.cos(),
                radius_m * true_anomaly_rad.sin(),
                0.0,
            ),
            DVec3::new(
                radial_mps * true_anomaly_rad.cos() - tangential_mps * true_anomaly_rad.sin(),
                radial_mps * true_anomaly_rad.sin() + tangential_mps * true_anomaly_rad.cos(),
                0.0,
            ),
        )
    }

    #[test]
    fn open_conic_surface_classification_uses_the_conic_periapsis() {
        let periapsis_m = 5_000_000.0;

        let (r, v) = conic_state(EARTH_MU, periapsis_m, 2.0, (-60.0_f64).to_radians());
        assert!(
            trajectory_reaches_surface(r, v, EARTH_MU, EARTH_RADIUS_M),
            "an inbound hyperbolic pass with a sub-surface periapsis must impact"
        );

        let (r, v) = conic_state(EARTH_MU, periapsis_m, 2.0, 60.0_f64.to_radians());
        assert!(
            !trajectory_reaches_surface(r, v, EARTH_MU, EARTH_RADIUS_M),
            "the same conic after periapsis is escaping and cannot impact"
        );

        let (r, v) = conic_state(EARTH_MU, periapsis_m, 1.0, (-60.0_f64).to_radians());
        assert!(
            trajectory_reaches_surface(r, v, EARTH_MU, EARTH_RADIUS_M),
            "an inbound parabolic pass with a sub-surface periapsis must impact"
        );

        // Bound conic: returns to periapsis on every revolution.
        let (r, v) = conic_state(EARTH_MU, 6_300_000.0, 0.2, 90.0_f64.to_radians());
        assert!(trajectory_reaches_surface(r, v, EARTH_MU, EARTH_RADIUS_M));

        // Bound conic whose periapsis clears the surface.
        let (r, v) = conic_state(EARTH_MU, 6_900_000.0, 0.1, 90.0_f64.to_radians());
        assert!(!trajectory_reaches_surface(r, v, EARTH_MU, EARTH_RADIUS_M));
    }

    #[test]
    fn radial_surface_classification_distinguishes_inbound_escape() {
        let position_m = DVec3::X * 8_000_000.0;
        let inbound = -DVec3::X * 12_000.0;
        let outbound = DVec3::X * 12_000.0;
        let sub_escape_outbound = DVec3::X * 8_000.0;

        assert!(trajectory_reaches_surface(
            position_m,
            inbound,
            EARTH_MU,
            EARTH_RADIUS_M
        ));
        assert!(!trajectory_reaches_surface(
            position_m,
            outbound,
            EARTH_MU,
            EARTH_RADIUS_M
        ));
        assert!(
            trajectory_reaches_surface(position_m, sub_escape_outbound, EARTH_MU, EARTH_RADIUS_M),
            "a bound radial state falls back even while rising"
        );
    }

    #[test]
    fn j2_long_arc_prediction_differs_from_the_two_body_arc() {
        let mu_m3_s2 = EARTH_MU;
        let radius_m = EARTH_RADIUS_M + 400_000.0;
        let position_m = DVec3::X * radius_m;
        let circular_speed_mps = (mu_m3_s2 / radius_m).sqrt();
        let inclination_rad = 28.5_f64.to_radians();
        let velocity_mps = DVec3::new(
            0.0,
            circular_speed_mps * inclination_rad.cos(),
            circular_speed_mps * inclination_rad.sin(),
        );
        let epoch = TdbEpoch::j2000();
        let orientation = crate::domain::services::body_orientation::BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            epoch,
            "prediction-j2-test".to_string(),
            bevy::math::DQuat::IDENTITY,
            DVec3::Z,
        );
        let snapshot = crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
            Vec::new(),
            vec![orientation],
            vec![(NaifBodyId::EARTH, mu_m3_s2)],
        )
        .with_earth_j2_model(crate::domain::services::gravity::EarthJ2GravityModel {
            model_id: "EGM2008".to_string(),
            reference_radius_m: 6_378_136.3,
            j2: 1.082_626_173_852_222_7e-3,
        });

        let two_body = predicted_force_model_long_arc(
            position_m,
            velocity_mps,
            mu_m3_s2,
            EARTH_RADIUS_M,
            NaifBodyId::EARTH,
            epoch,
            PredictionForceModel {
                config: ForceModelConfig::new(ForceModelTier::TwoBody),
                snapshot: &snapshot,
                harmonics: None,
            },
        )
        .expect("the circular coast has a two-body arc");
        let j2_arc = predicted_force_model_long_arc(
            position_m,
            velocity_mps,
            mu_m3_s2,
            EARTH_RADIUS_M,
            NaifBodyId::EARTH,
            epoch,
            PredictionForceModel {
                config: ForceModelConfig::new(ForceModelTier::EarthJ2),
                snapshot: &snapshot,
                harmonics: None,
            },
        )
        .expect("the same coast has a J2 arc");

        assert_eq!(
            two_body.planet_frame_points.len(),
            j2_arc.planet_frame_points.len()
        );
        let maximum_separation_m = two_body
            .planet_frame_points
            .iter()
            .zip(&j2_arc.planet_frame_points)
            .map(|(two_body_m, j2_m)| two_body_m.distance(*j2_m))
            .fold(0.0_f64, f64::max);
        assert!(
            maximum_separation_m > 1_000.0,
            "one orbit of 400 km, 28.5 deg J2 drift must separate the arcs by more than a kilometre, got {maximum_separation_m} m"
        );
    }

    #[test]
    fn long_arc_model_rejects_a_mismatched_force_tier() {
        let snapshot =
            crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot::from_states_with_gravitational_parameters(
                Vec::new(),
                vec![(NaifBodyId::EARTH, EARTH_MU)],
            );
        let model = SnapshotForceModel {
            bound_body: NaifBodyId::EARTH,
            bound_mu_m3_s2: EARTH_MU,
            force_model: ForceModelConfig::new(ForceModelTier::EarthJ2),
            snapshot: &snapshot,
            harmonics: None,
        };
        let error = model
            .acceleration_mps2(
                TdbEpoch::j2000(),
                LongArcState::new(DVec3::X * 7_000_000.0, DVec3::ZERO),
                LongArcReferenceFrame::PlanetCenteredSolarInertialReflected,
                ForceModelConfig::new(ForceModelTier::TwoBody),
            )
            .expect_err("a request for another tier must not be silently integrated");
        assert!(matches!(
            error,
            LongArcPropagationError::ForceModelMismatch {
                expected: ForceModelTier::EarthJ2,
                actual: ForceModelTier::TwoBody,
            }
        ));
    }

    #[test]
    fn long_arc_prediction_defers_when_the_selected_force_model_lacks_data() {
        let snapshot =
            crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot::from_states_with_gravitational_parameters(
                Vec::new(),
                vec![(NaifBodyId::EARTH, EARTH_MU)],
            );
        let radius_m = EARTH_RADIUS_M + 400_000.0;
        let prediction = predicted_force_model_long_arc(
            DVec3::X * radius_m,
            DVec3::Y * (EARTH_MU / radius_m).sqrt(),
            EARTH_MU,
            EARTH_RADIUS_M,
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            PredictionForceModel {
                config: ForceModelConfig::new(ForceModelTier::EarthJ2),
                snapshot: &snapshot,
                harmonics: None,
            },
        );
        assert!(
            prediction.is_none(),
            "a J2 request without a J2 model must fall back rather than integrate a different model"
        );
    }

    #[test]
    fn hyperbolic_impact_prediction_is_not_a_through_planet_long_arc() {
        let snapshot = crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot::from_states_with_gravitational_parameters(
            Vec::new(),
            vec![(NaifBodyId::EARTH, EARTH_MU)],
        );
        let (r, v) = conic_state(EARTH_MU, 5_000_000.0, 2.0, (-60.0_f64).to_radians());
        assert!(
            predicted_force_model_long_arc(
                r,
                v,
                EARTH_MU,
                EARTH_RADIUS_M,
                NaifBodyId::EARTH,
                TdbEpoch::j2000(),
                PredictionForceModel {
                    config: ForceModelConfig::new(ForceModelTier::TwoBody),
                    snapshot: &snapshot,
                    harmonics: None,
                },
            )
            .is_none(),
            "the long-arc presentation must defer an impacting open conic to the clipping path"
        );
    }

    #[test]
    fn near_escape_prediction_horizon_is_bounded() {
        let radius_m = EARTH_RADIUS_M + 400_000.0;
        let escape_speed_mps = (2.0 * EARTH_MU / radius_m).sqrt();
        let prediction = predicted_orbit(
            DVec3::X * radius_m,
            DVec3::Y * (0.9999 * escape_speed_mps),
            EARTH_MU,
            EARTH_RADIUS_M,
        );

        assert!(!prediction.planet_frame_points.is_empty());
        let local_period_s = std::f64::consts::TAU * (radius_m.powi(3) / EARTH_MU).sqrt();
        let last_time_s = *prediction
            .planet_frame_times_s
            .last()
            .expect("a non-empty prediction has a time");
        assert!(
            last_time_s <= 10.0 * local_period_s + 1.0,
            "near-escape horizon {last_time_s} s must be capped at ten local periods"
        );
        let maximum_step_s = prediction
            .planet_frame_times_s
            .windows(2)
            .map(|window| window[1] - window[0])
            .fold(0.0_f64, f64::max);
        assert!(
            maximum_step_s < 1_000.0,
            "near-escape sampling step {maximum_step_s} s must stay sub-kilosecond"
        );
    }
}
