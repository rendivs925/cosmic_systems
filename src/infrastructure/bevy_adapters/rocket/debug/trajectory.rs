//! Orbital-trajectory prediction cache and drawing.

use super::super::components::*;
use super::RocketDebugConfig;
use super::RocketDebugGizmos;
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use bevy::math::DVec3;
use bevy::prelude::*;

/// Samples along one full orbit for the trajectory polyline.
const TRAJECTORY_SAMPLE_COUNT: usize = 128;

/// Recompute only when this changes (stage switch, thrust toggle, or km-level
/// apoapsis/periapsis drift), not every frame.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TrajectoryStateKey {
    active_stage: usize,
    thrusting: bool,
    apoapsis_km: i64,
    periapsis_km: i64,
    raan_bits: u64,
    arg_periapsis_bits: u64,
    reference_normal_bits: [u64; 3],
    reference_x_axis_bits: [u64; 3],
}

impl TrajectoryStateKey {
    fn new(propulsion: &RocketPropulsion, orbital: &OrbitalElements) -> Self {
        Self {
            active_stage: propulsion.active_stage,
            thrusting: propulsion.throttle.clamp(0.0, 1.0) > 0.0,
            apoapsis_km: (orbital.apoapsis_m / 1000.0) as i64,
            periapsis_km: (orbital.periapsis_m / 1000.0) as i64,
            raan_bits: orbital.longitude_ascending_node_rad.to_bits(),
            arg_periapsis_bits: orbital.argument_of_periapsis_rad.to_bits(),
            reference_normal_bits: dvec3_bits(orbital.reference_normal),
            reference_x_axis_bits: dvec3_bits(orbital.reference_x_axis),
        }
    }
}

fn dvec3_bits(value: DVec3) -> [u64; 3] {
    [value.x.to_bits(), value.y.to_bits(), value.z.to_bits()]
}

/// Cached trajectory points in planet-centered meters, plus the state key that
/// produced them. Drawn offset by the live planet transform each frame.
#[derive(Resource, Default)]
pub(super) struct TrajectoryCache {
    key: Option<TrajectoryStateKey>,
    /// Planet-centered sample positions (meters) forming the orbit polyline.
    points_planet_frame: Vec<DVec3>,
}

/// Rebuild the trajectory polyline only when orbital state meaningfully
/// changes; otherwise reuse cached samples (drawn against the live planet
/// transform). Avoids per-frame Kepler propagation during coast flight.
pub(super) fn update_trajectory_cache(
    config: Res<RocketDebugConfig>,
    rocket_query: Query<(&RocketPropulsion, &OrbitalElements)>,
    mut cache: ResMut<TrajectoryCache>,
) {
    if !config.show_trajectory {
        return;
    }

    let Some((propulsion, orbital)) = rocket_query.iter().next() else {
        return;
    };

    let period = orbital.orbital_period_s;
    // Skip hyperbolic/escape or degenerate orbits.
    if !period.is_finite() || period <= 0.0 || period > 86400.0 * 365.0 {
        cache.points_planet_frame.clear();
        return;
    }

    let key = TrajectoryStateKey::new(propulsion, orbital);
    if cache.key.as_ref() == Some(&key) && !cache.points_planet_frame.is_empty() {
        return;
    }

    cache.points_planet_frame = sample_trajectory(orbital);
    cache.key = Some(key);
}

/// Sample one full osculating ellipse in the project planet-centered frame.
///
/// The element angles are expressed in the right-handed basis whose +Z is the
/// physical rotation axis and whose +X is the fixed inertial RAAN reference.
/// The project's reflected map sends that basis to
/// `(reference_x, normal × reference_x, −normal)` in planet-frame meters.
fn sample_trajectory(orbital: &OrbitalElements) -> Vec<DVec3> {
    let steps = TRAJECTORY_SAMPLE_COUNT;
    let e = orbital.eccentricity.clamp(0.0, 0.999);
    let a = orbital.semi_major_axis_m;
    let normal = orbital.reference_normal;
    let reference_x = orbital.reference_x_axis;
    if normal.length_squared() < 0.5 || reference_x.length_squared() < 0.5 {
        return Vec::new();
    }

    // Precompute the perifocal-to-inertial rotation terms once.
    let cos_raan = orbital.longitude_ascending_node_rad.cos();
    let sin_raan = orbital.longitude_ascending_node_rad.sin();
    let cos_inc = orbital.inclination_rad.cos();
    let sin_inc = orbital.inclination_rad.sin();
    let cos_arg = orbital.argument_of_periapsis_rad.cos();
    let sin_arg = orbital.argument_of_periapsis_rad.sin();
    let x_basis = reference_x;
    let y_basis = normal.cross(reference_x);
    let z_basis = -normal;

    let mut points = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let mean_anomaly =
            orbital.mean_anomaly_rad + 2.0 * std::f64::consts::PI * i as f64 / steps as f64;

        // Newton iteration for Kepler's equation: M = E - e·sin(E).
        let mut eccentric = mean_anomaly;
        for _ in 0..8 {
            eccentric -=
                (eccentric - e * eccentric.sin() - mean_anomaly) / (1.0 - e * eccentric.cos());
        }

        // True anomaly and radius from the conic equation.
        let cos_e = eccentric.cos();
        let sin_e = eccentric.sin();
        let cos_nu = (cos_e - e) / (1.0 - e * cos_e);
        let sin_nu = (1.0 - e * e).sqrt() * sin_e / (1.0 - e * cos_e);
        let r = a * (1.0 - e * cos_e);

        // Perifocal coordinates. The ω rotation is applied once by the
        // perifocal-to-element matrix below, not again before it.
        let u = r * cos_nu;
        let v = r * sin_nu;

        let x = (cos_raan * cos_arg - sin_raan * sin_arg * cos_inc) * u
            + (-cos_raan * sin_arg - sin_raan * cos_arg * cos_inc) * v;
        let y = (sin_raan * cos_arg + cos_raan * sin_arg * cos_inc) * u
            + (-sin_raan * sin_arg + cos_raan * cos_arg * cos_inc) * v;
        let z = sin_arg * sin_inc * u + cos_arg * sin_inc * v;

        points.push(x_basis * x + y_basis * y + z_basis * z);
    }
    points
}

pub(super) fn draw_orbital_trajectory(
    planet_query: Query<(&PlanetComponent, &Transform)>,
    cache: Res<TrajectoryCache>,
    mut gizmos: Gizmos<RocketDebugGizmos>,
) {
    if cache.points_planet_frame.len() < 2 {
        return;
    }

    let Some((_, planet_transform)) = planet_query.iter().next() else {
        return;
    };
    let planet_pos = planet_transform.translation.as_dvec3();

    let to_world = |p: DVec3| (planet_pos + p).as_vec3();

    // Polyline via linestrip (one primitive for the whole orbit).
    gizmos.linestrip(
        cache.points_planet_frame.iter().map(|p| to_world(*p)),
        Color::srgb(0.5, 0.5, 1.0),
    );

    // Apoapsis (green) / periapsis (red) from cached extremes.
    if let (Some(ap), Some(pe)) = (
        cache
            .points_planet_frame
            .iter()
            .max_by(|a, b| a.length().total_cmp(&b.length())),
        cache
            .points_planet_frame
            .iter()
            .min_by(|a, b| a.length().total_cmp(&b.length())),
    ) {
        gizmos.sphere(to_world(*ap), 3.0, Color::srgb(0.0, 1.0, 0.0));
        gizmos.sphere(to_world(*pe), 3.0, Color::srgb(1.0, 0.0, 0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::math::DQuat;
    use crate::domain::services::reference_frames::icrf_j2000_to_solar_inertial;

    #[test]
    fn sampled_orbit_uses_the_element_reference_frame() {
        // Elements about the physical rotation axis with a fixed inertial
        // phase origin. The old reconstruction used world +Z and applied ω
        // twice, which put the periapsis in the wrong direction.
        let normal = -icrf_j2000_to_solar_inertial(DVec3::Z);
        let reference_x = icrf_j2000_to_solar_inertial(DVec3::X);
        let orbital = OrbitalElements {
            semi_major_axis_m: 7.0e6,
            eccentricity: 0.5,
            inclination_rad: 30.0_f64.to_radians(),
            longitude_ascending_node_rad: 40.0_f64.to_radians(),
            argument_of_periapsis_rad: 70.0_f64.to_radians(),
            true_anomaly_rad: 0.0,
            mean_anomaly_rad: 0.0,
            orbital_period_s: 1.0,
            apoapsis_m: 10.5e6,
            periapsis_m: 3.5e6,
            reference_normal: normal,
            reference_x_axis: reference_x,
        };
        let points = sample_trajectory(&orbital);
        assert_eq!(points.len(), TRAJECTORY_SAMPLE_COUNT + 1);
        assert!((points[0].length() - orbital.periapsis_m).abs() < 1.0e-6);
        assert!(points
            .iter()
            .all(|point| point.length() >= orbital.periapsis_m - 1.0e-6));

        let rotation = DQuat::from_rotation_z(orbital.longitude_ascending_node_rad)
            * DQuat::from_rotation_x(orbital.inclination_rad)
            * DQuat::from_rotation_z(orbital.argument_of_periapsis_rad);
        let expected_in_element_frame = rotation * DVec3::X;
        let expected = reference_x * expected_in_element_frame.x
            + normal.cross(reference_x) * expected_in_element_frame.y
            - normal * expected_in_element_frame.z;
        assert!(
            (points[0].normalize() - expected.normalize()).length() < 1.0e-9,
            "periapsis direction does not match the element reference frame"
        );
    }
}
