//! Collision terrain for the rocket (AGENTS.md section 24).
//!
//! Collision is a second consumer of the shared [`TerrainSource`] (a coarser
//! LOD than the render mesh, refined near the rocket). It provides radar
//! altitude, surface normal, slope, and ground contact (landing/crash)
//! detection. There is no full-planet physics mesh: heights are sampled on
//! demand from the source.

use crate::domain::math::DVec3;
use crate::domain::services::reference_frames::body_fixed_to_terrain_lat_lon;
use crate::domain::services::terrain_source::{SurfaceClass, TerrainSource};

/// A surface sample at a latitude/longitude.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceSample {
    pub height_m: f64,
    pub normal: DVec3,
    pub slope_deg: f64,
}

/// Sample the surface height and normal at lat/lon (degrees) on a planet of
/// mean radius `planet_radius_m`.
pub fn sample_surface(
    source: &dyn TerrainSource,
    latitude_deg: f64,
    longitude_deg: f64,
    planet_radius_m: f64,
) -> SurfaceSample {
    if !latitude_deg.is_finite()
        || !longitude_deg.is_finite()
        || !planet_radius_m.is_finite()
        || planet_radius_m <= 0.0
    {
        return SurfaceSample {
            height_m: 0.0,
            normal: DVec3::ZERO,
            slope_deg: 0.0,
        };
    }
    let (latitude_deg, longitude_deg) = canonical_terrain_lat_lon(latitude_deg, longitude_deg);
    let height_m = source.height_m(latitude_deg, longitude_deg);
    let normal = surface_normal(source, latitude_deg, longitude_deg, planet_radius_m);
    let radial = radial_direction(latitude_deg, longitude_deg);
    let slope = normal.dot(radial).clamp(-1.0, 1.0).acos().to_degrees();
    SurfaceSample {
        height_m: if height_m.is_finite() { height_m } else { 0.0 },
        normal,
        slope_deg: if slope.is_finite() { slope } else { 0.0 },
    }
}

/// The radial (up) unit vector at lat/lon (degrees).
pub fn radial_direction(latitude_deg: f64, longitude_deg: f64) -> DVec3 {
    if !latitude_deg.is_finite() || !longitude_deg.is_finite() {
        return DVec3::ZERO;
    }
    let (latitude_deg, longitude_deg) = canonical_terrain_lat_lon(latitude_deg, longitude_deg);
    let lat = latitude_deg.to_radians();
    let lon = longitude_deg.to_radians();
    let direction = DVec3::new(lat.cos() * lon.cos(), lat.sin(), lat.cos() * lon.sin());
    if direction.is_finite() {
        direction
    } else {
        DVec3::ZERO
    }
}

/// Surface normal from central differences of the authoritative height field,
/// at canonical terrain latitude/longitude.
pub fn surface_normal(
    source: &dyn TerrainSource,
    latitude_deg: f64,
    longitude_deg: f64,
    planet_radius_m: f64,
) -> DVec3 {
    // A fixed physical footprint keeps the normal precision consistent across
    // bodies while resolving pad-scale relief from the shared source.
    const SAMPLE_DISTANCE_M: f64 = 5.0;
    if !latitude_deg.is_finite() || !longitude_deg.is_finite() {
        return DVec3::ZERO;
    }
    let (latitude_deg, longitude_deg) = canonical_terrain_lat_lon(latitude_deg, longitude_deg);
    let radial = radial_direction(latitude_deg, longitude_deg);
    if !planet_radius_m.is_finite() || planet_radius_m <= 0.0 {
        return radial;
    }
    let step_deg = (SAMPLE_DISTANCE_M / planet_radius_m).to_degrees();

    let at = |la_deg: f64, lo_deg: f64| -> DVec3 {
        let (la_deg, lo_deg) = canonical_terrain_lat_lon(la_deg, lo_deg);
        let height_m = source.height_m(la_deg, lo_deg);
        if !height_m.is_finite() {
            return DVec3::ZERO;
        }
        radial_direction(la_deg, lo_deg) * (planet_radius_m + height_m)
    };
    let dlat =
        at(latitude_deg + step_deg, longitude_deg) - at(latitude_deg - step_deg, longitude_deg);
    let dlon =
        at(latitude_deg, longitude_deg + step_deg) - at(latitude_deg, longitude_deg - step_deg);
    let normal = dlat.cross(dlon).normalize_or_zero();
    if !normal.is_finite() || normal.length_squared() < 1e-12 {
        return radial;
    }
    // Orient outward (away from the planet center).
    if normal.dot(radial) < 0.0 {
        -normal
    } else {
        normal
    }
}

/// Canonical terrain coordinates use latitude in `[-90, 90]` and longitude in
/// `[-180, 180)`. Crossing a pole reflects latitude and advances longitude by
/// 180 degrees so finite-difference probes remain on the same surface.
fn canonical_terrain_lat_lon(latitude_deg: f64, longitude_deg: f64) -> (f64, f64) {
    let wrapped_latitude_deg = (latitude_deg + 90.0).rem_euclid(360.0) - 90.0;
    let (latitude_deg, longitude_deg) = if wrapped_latitude_deg > 90.0 {
        (180.0 - wrapped_latitude_deg, longitude_deg + 180.0)
    } else {
        (wrapped_latitude_deg, longitude_deg)
    };
    (
        latitude_deg,
        (longitude_deg + 180.0).rem_euclid(360.0) - 180.0,
    )
}

/// Radar altitude above the terrain along the radial direction for a
/// planet-centered body-fixed position. TerrainSource coordinates are fixed to
/// the rotating body, so callers must convert inertial simulation state first.
pub fn radar_altitude_m(
    source: &dyn TerrainSource,
    position_body_fixed_m: DVec3,
    planet_radius_m: f64,
) -> f64 {
    if !position_body_fixed_m.is_finite() || !planet_radius_m.is_finite() || planet_radius_m <= 0.0
    {
        return 0.0;
    }
    let r = position_body_fixed_m.length();
    if r < 1e-6 || !r.is_finite() {
        return 0.0;
    }
    let dir = position_body_fixed_m / r;
    let (lat, lon) = body_fixed_to_terrain_lat_lon(dir);
    let surface_height_m = source.height_m(lat, lon);
    if !surface_height_m.is_finite() {
        return 0.0;
    }
    let surface_radius = planet_radius_m + surface_height_m;
    let altitude_m = r - surface_radius;
    if altitude_m.is_finite() {
        altitude_m.max(0.0)
    } else {
        0.0
    }
}

/// The surface a vehicle can actually strike.
///
/// [`TerrainSource::height_m`] is signed: over an ocean it returns the **sea
/// floor**, kilometres below the rendered sea-level surface. A vehicle crossing
/// the water surface cannot continue to the floor first, so impact, radar
/// altitude and contact normals must use the sea-level datum wherever the
/// terrain source classifies the surface as ocean. Bathymetry stays in the
/// terrain source; it is simply not the collidable surface. Classification is
/// the source's own authority, not a height comparison, because a graded coastal
/// pad can sit within a metre of the datum but is a built platform, not water.
///
/// `sea_level_height_m` is the source's own datum, not zero: on Earth it is the
/// local EGM2008 undulation, so comparing against zero would misclassify a graded
/// coastal pad and move a launch pad by tens of metres.
pub fn contact_surface_height_m(
    terrain_height_m: f64,
    sea_level_height_m: f64,
    open_water: bool,
) -> f64 {
    let height_m = if open_water {
        sea_level_height_m
    } else {
        terrain_height_m
    };
    if height_m.is_finite() {
        height_m
    } else {
        0.0
    }
}

/// Altitude above the **collidable** surface for a planet-centered body-fixed
/// position: terrain on land, the sea-level datum over an ocean. Use this for
/// impact, radar altitude and despawn decisions; [`radar_altitude_m`] remains
/// the raw terrain-relative measure for bathymetry and render checks.
pub fn contact_altitude_m(
    source: &dyn TerrainSource,
    position_body_fixed_m: DVec3,
    planet_radius_m: f64,
    has_ocean: bool,
) -> f64 {
    if !position_body_fixed_m.is_finite() || !planet_radius_m.is_finite() || planet_radius_m <= 0.0
    {
        return 0.0;
    }
    let r = position_body_fixed_m.length();
    if r < 1e-6 || !r.is_finite() {
        return 0.0;
    }
    let dir = position_body_fixed_m / r;
    let (lat, lon) = body_fixed_to_terrain_lat_lon(dir);
    let terrain_height_m = source.height_m(lat, lon);
    let sea_level_height_m = source.sea_level_height_m(lat, lon);
    let open_water = has_ocean && source.surface_class(lat, lon) == SurfaceClass::Ocean;
    let selected_height_m = if open_water {
        sea_level_height_m
    } else {
        terrain_height_m
    };
    if !selected_height_m.is_finite() {
        return 0.0;
    }
    let surface_height_m =
        contact_surface_height_m(terrain_height_m, sea_level_height_m, open_water);
    let surface_radius = planet_radius_m + surface_height_m;
    let altitude_m = r - surface_radius;
    if altitude_m.is_finite() {
        altitude_m.max(0.0)
    } else {
        0.0
    }
}

/// Largest spacing used when sweeping a fast segment against the terrain.
pub const CONTACT_SWEEP_STEP_M: f64 = 25.0;
/// Above this segment length the two endpoints are assumed to be unrelated
/// (spawn, relaunch, teleport) and no sweep is attempted.
pub const CONTACT_SWEEP_MAX_LENGTH_M: f64 = 2_000.0;
/// Hard cap on sweep samples so a malformed state cannot stall a fixed tick.
pub const CONTACT_SWEEP_MAX_STEPS: usize = 80;

/// First body-fixed point on a fast segment whose collidable surface altitude
/// is zero or negative, or `None` when the whole segment stays above ground.
///
/// The fixed-step integrator evaluates contact only at the post-integration
/// point. At 7 km/s and 1/64 s that point moves ~109 m, so a thin ridge can be
/// crossed between samples. This bounded chord sweep detects the first sample
/// at or below the surface and lets the caller resolve contact there. It is a
/// safety net, not a replacement for the detailed point sample.
pub fn first_contact_crossing_m(
    source: &dyn TerrainSource,
    previous_body_fixed_m: DVec3,
    current_body_fixed_m: DVec3,
    planet_radius_m: f64,
    has_ocean: bool,
) -> Option<DVec3> {
    let segment = current_body_fixed_m - previous_body_fixed_m;
    let length_m = segment.length();
    if !length_m.is_finite()
        || length_m <= CONTACT_SWEEP_STEP_M
        || length_m > CONTACT_SWEEP_MAX_LENGTH_M
        || !planet_radius_m.is_finite()
        || planet_radius_m <= 0.0
    {
        return None;
    }
    let steps =
        ((length_m / CONTACT_SWEEP_STEP_M).ceil() as usize).clamp(1, CONTACT_SWEEP_MAX_STEPS);
    for index in 1..=steps {
        let point = previous_body_fixed_m + segment * (index as f64 / steps as f64);
        if contact_altitude_m(source, point, planet_radius_m, has_ocean) <= 0.0 {
            return Some(point);
        }
    }
    None
}

/// Ground contact outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GroundContact {
    #[default]
    None,
    Landed,
    Crash,
}

// ---------------------------------------------------------------------------
// Multi-criteria touchdown evaluation
// ---------------------------------------------------------------------------

/// Exponential tangential damping rate while resting (1/s). Applied as
/// `v_t *= exp(-rate*dt)`, so it is deterministic and frame-rate independent.
pub const REST_TANGENTIAL_DAMPING_PER_S: f64 = 12.0;

/// Acceptance limits for a touchdown. Every limit must pass for a landing; any
/// violation is a crash.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchdownCriteria {
    /// Maximum into-ground normal speed at contact (m/s).
    pub max_vertical_speed_mps: f64,
    /// Maximum speed along the tangent plane at contact (m/s).
    pub max_lateral_speed_mps: f64,
    /// Maximum local terrain slope under the vehicle (degrees).
    pub max_slope_deg: f64,
    /// Maximum tilt of the vehicle's longitudinal axis from the surface
    /// normal (degrees).
    pub max_tilt_deg: f64,
    /// Maximum body angular rate at contact, rad/s.
    ///
    /// Contact-point speed alone is not enough to accept a landing: a tumbling
    /// body can present a point that is momentarily almost stationary while the
    /// vehicle is rotating several rad/s. A controlled touchdown is not
    /// rotating, so a high rate is a crash regardless of the sampled point.
    pub max_angular_rate_radps: f64,
}

impl Default for TouchdownCriteria {
    fn default() -> Self {
        Self {
            // Preserves the historical vertical-speed boundary (5 m/s).
            max_vertical_speed_mps: 5.0,
            // No gear is modeled: nothing absorbs lateral drift.
            max_lateral_speed_mps: 3.0,
            max_slope_deg: 10.0,
            max_tilt_deg: 15.0,
            // A booster settles within a few degrees per second at most.
            max_angular_rate_radps: 0.5,
        }
    }
}

/// Surface-relative velocity components against the local ground plane.
///
/// `velocity_mps` must already be relative to the rotating surface. Callers
/// with planet-centered inertial velocity must first subtract
/// `surface_velocity_in_planet_inertial`; vertical/lateral then describe the
/// decomposition against the local surface normal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VelocityComponents {
    /// Component along the surface normal (+ = moving away from the ground).
    pub normal_mps: f64,
    /// Magnitude of the component within the tangent plane.
    pub lateral_mps: f64,
}

/// Decompose a velocity into surface-normal and tangent-plane parts.
pub fn decompose_velocity(velocity_mps: DVec3, surface_normal: DVec3) -> VelocityComponents {
    if !velocity_mps.is_finite()
        || !surface_normal.is_finite()
        || surface_normal.length_squared() <= 1e-12
    {
        return VelocityComponents {
            normal_mps: 0.0,
            lateral_mps: 0.0,
        };
    }
    let n = surface_normal.normalize_or_zero();
    let normal_mps = velocity_mps.dot(n);
    let lateral = velocity_mps - n * normal_mps;
    let lateral_mps = lateral.length();
    if normal_mps.is_finite() && lateral_mps.is_finite() {
        VelocityComponents {
            normal_mps,
            lateral_mps,
        }
    } else {
        VelocityComponents {
            normal_mps: 0.0,
            lateral_mps: 0.0,
        }
    }
}

/// Evaluate a touchdown against [`TouchdownCriteria`]. `descent_speed_mps`
/// is the into-ground normal speed (>= 0); `angular_rate_radps` is the body
/// rotation rate at contact.
pub fn evaluate_touchdown(
    descent_speed_mps: f64,
    lateral_speed_mps: f64,
    slope_deg: f64,
    tilt_deg: f64,
    angular_rate_radps: f64,
    criteria: &TouchdownCriteria,
) -> GroundContact {
    // Every rejection below is a `>` test, so a NaN measurement or limit would
    // pass all comparisons and report a landing. Unknown state is a crash.
    if !descent_speed_mps.is_finite()
        || !lateral_speed_mps.is_finite()
        || !slope_deg.is_finite()
        || !tilt_deg.is_finite()
        || !angular_rate_radps.is_finite()
        || !criteria.max_vertical_speed_mps.is_finite()
        || !criteria.max_lateral_speed_mps.is_finite()
        || !criteria.max_slope_deg.is_finite()
        || !criteria.max_tilt_deg.is_finite()
        || !criteria.max_angular_rate_radps.is_finite()
    {
        return GroundContact::Crash;
    }
    if descent_speed_mps > criteria.max_vertical_speed_mps
        || lateral_speed_mps > criteria.max_lateral_speed_mps
        || slope_deg > criteria.max_slope_deg
        || tilt_deg > criteria.max_tilt_deg
        || angular_rate_radps > criteria.max_angular_rate_radps
    {
        return GroundContact::Crash;
    }
    GroundContact::Landed
}

// ---------------------------------------------------------------------------
// Resting-contact resolution
// ---------------------------------------------------------------------------

/// State after enforcing the resting-contact constraint for one step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContactResolution {
    pub position_m: DVec3,
    pub velocity_mps: DVec3,
}

/// Enforce rest on terrain for one fixed step:
///
/// - penetration is prevented by clamping the radial position out to the
///   sampled surface (`surface_radius_m` = mean planet radius + terrain
///   height at the sub-vehicle point),
/// - normal velocity is removed entirely — the ground absorbs motion into
///   *and* numerical drift away from the surface; leaving rest happens only
///   through [`liftoff_from_rest`],
/// - tangential velocity decays exponentially (simple damping, deliberately
///   not a Coulomb friction model — AGENTS.md section 10 scope).
///
/// `surface_normal` must point away from the ground.
pub fn resolve_resting_contact(
    position_m: DVec3,
    velocity_mps: DVec3,
    surface_radius_m: f64,
    surface_normal: DVec3,
    dt_s: f64,
) -> ContactResolution {
    let unchanged = ContactResolution {
        position_m: if position_m.is_finite() {
            position_m
        } else {
            DVec3::ZERO
        },
        velocity_mps: if velocity_mps.is_finite() {
            velocity_mps
        } else {
            DVec3::ZERO
        },
    };
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || position_m.length_squared() <= 1e-12
        || !surface_radius_m.is_finite()
        || surface_radius_m <= 0.0
        || !surface_normal.is_finite()
        || surface_normal.length_squared() <= 1e-12
        || !dt_s.is_finite()
        || dt_s < 0.0
    {
        return unchanged;
    }
    let radial_dir = position_m.normalize_or_zero();
    let position_m = if position_m.length() < surface_radius_m {
        radial_dir * surface_radius_m
    } else {
        position_m
    };
    let n = surface_normal.normalize_or_zero();
    let normal_mps = velocity_mps.dot(n);
    let mut tangential = velocity_mps - n * normal_mps;
    tangential *= (-REST_TANGENTIAL_DAMPING_PER_S * dt_s).exp();
    if !position_m.is_finite() || !tangential.is_finite() {
        return unchanged;
    }
    ContactResolution {
        position_m,
        velocity_mps: tangential,
    }
}

/// A grounded vehicle breaks rest only when available thrust exceeds its
/// weight (strict TWR > 1); anything less cannot overcome the contact.
pub fn liftoff_from_rest(thrust_n: f64, weight_n: f64) -> bool {
    if !thrust_n.is_finite() || !weight_n.is_finite() || thrust_n < 0.0 || weight_n < 0.0 {
        return false;
    }
    thrust_n > weight_n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::math::DVec3;
    use crate::domain::services::terrain_source::ElevationBounds;
    use crate::domain::services::terrain_source::{ProceduralTerrainSource, TerrainSource};

    const EARTH_RADIUS_M: f64 = 6_371_000.0;

    fn source() -> ProceduralTerrainSource {
        ProceduralTerrainSource::new(7, 1_000.0, 500.0, 0)
    }

    #[test]
    fn radar_altitude_is_radial_above_surface() {
        let s = source();
        // Position on the surface at representative radial terrain coordinates
        // plus 5 km altitude.
        let (lat, lon) = (28.4_f64, -80.65_f64);
        let h = s.height_m(lat, lon);
        let r = EARTH_RADIUS_M + h + 5_000.0;
        let pos = radial_direction(lat, lon) * r;
        let altitude = radar_altitude_m(&s, pos, EARTH_RADIUS_M);
        assert!(
            (altitude - 5_000.0).abs() < 1.0,
            "radar altitude {altitude} should be ~5000 m, terrain h={h}"
        );
    }

    #[test]
    fn normal_points_away_and_slope_is_small_on_gentle_terrain() {
        let s = source();
        let sample = sample_surface(&s, 10.0, 20.0, EARTH_RADIUS_M);
        let radial = radial_direction(10.0, 20.0);
        assert!(sample.normal.dot(radial) > 0.0, "normal must point outward");
        assert!(sample.slope_deg < 90.0);
    }

    #[test]
    fn crater_rim_raises_above_bowl() {
        // A deep crater raises a lip near its outer edge.
        let bowl = ProceduralTerrainSource::crater_height(10.0, 10.0, 10.0, 10.0, 3.0, 2_000.0);
        let rim = ProceduralTerrainSource::crater_height(12.8, 10.0, 10.0, 10.0, 3.0, 2_000.0);
        assert!((bowl + 2_000.0).abs() < 1e-6, "bowl should be -depth");
        assert!(rim > bowl, "rim {rim} must sit above the bowl {bowl}");
        assert!(rim > 0.0, "outer rim should be elevated, got {rim}");
        // Outside the crater there is no contribution.
        assert_eq!(
            ProceduralTerrainSource::crater_height(40.0, 10.0, 10.0, 10.0, 3.0, 2_000.0),
            0.0
        );
    }

    #[test]
    fn valid_vertical_touchdown_is_a_landing() {
        let criteria = TouchdownCriteria::default();
        assert_eq!(
            evaluate_touchdown(2.0, 1.0, 4.0, 5.0, 0.0, &criteria),
            GroundContact::Landed
        );
    }

    #[test]
    fn excessive_lateral_speed_crashes() {
        let criteria = TouchdownCriteria::default();
        assert_eq!(
            evaluate_touchdown(0.5, 30.0, 2.0, 3.0, 0.0, &criteria),
            GroundContact::Crash
        );
    }

    #[test]
    fn excessive_descent_speed_crashes() {
        let criteria = TouchdownCriteria::default();
        // Preserves the old hard-impact boundary.
        assert_eq!(
            evaluate_touchdown(50.0, 0.5, 2.0, 3.0, 0.0, &criteria),
            GroundContact::Crash
        );
        // The old 5–15 m/s "between" band was already a crash.
        assert_eq!(
            evaluate_touchdown(10.0, 0.5, 2.0, 3.0, 0.0, &criteria),
            GroundContact::Crash
        );
    }

    #[test]
    fn excessive_slope_crashes() {
        let criteria = TouchdownCriteria::default();
        assert_eq!(
            evaluate_touchdown(1.0, 1.0, 45.0, 3.0, 0.0, &criteria),
            GroundContact::Crash
        );
    }

    #[test]
    fn excessive_tilt_crashes() {
        let criteria = TouchdownCriteria::default();
        assert_eq!(
            evaluate_touchdown(1.0, 1.0, 3.0, 60.0, 0.0, &criteria),
            GroundContact::Crash
        );
    }

    #[test]
    fn valid_slope_landing_within_limits() {
        let criteria = TouchdownCriteria::default();
        // Slope and tilt inside limits, speeds gentle: a legal hillside landing.
        assert_eq!(
            evaluate_touchdown(2.0, 2.0, 8.0, 12.0, 0.0, &criteria),
            GroundContact::Landed
        );
    }

    #[test]
    fn a_tumbling_body_cannot_be_landed_by_a_slow_contact_point() {
        let criteria = TouchdownCriteria::default();
        // A point on a tumbling body can be almost stationary while the vehicle
        // rotates several rad/s. Speeds look legal; the rotation must still crash.
        assert_eq!(
            evaluate_touchdown(0.15, 2.9, 5.0, 0.9, 5.0, &criteria),
            GroundContact::Crash
        );
        assert_eq!(
            evaluate_touchdown(0.15, 2.9, 5.0, 0.9, 0.0, &criteria),
            GroundContact::Landed
        );
    }

    #[test]
    fn non_finite_touchdown_inputs_crash() {
        let criteria = TouchdownCriteria::default();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                evaluate_touchdown(bad, 0.0, 0.0, 0.0, 0.0, &criteria),
                GroundContact::Crash
            );
            assert_eq!(
                evaluate_touchdown(0.0, bad, 0.0, 0.0, 0.0, &criteria),
                GroundContact::Crash
            );
            assert_eq!(
                evaluate_touchdown(0.0, 0.0, bad, 0.0, 0.0, &criteria),
                GroundContact::Crash
            );
            assert_eq!(
                evaluate_touchdown(0.0, 0.0, 0.0, bad, 0.0, &criteria),
                GroundContact::Crash
            );
            assert_eq!(
                evaluate_touchdown(0.0, 0.0, 0.0, 0.0, bad, &criteria),
                GroundContact::Crash
            );
        }
        // Invalid acceptance limits must not silently accept any state.
        for mutate in [
            (|c: &mut TouchdownCriteria| c.max_vertical_speed_mps = f64::NAN)
                as fn(&mut TouchdownCriteria),
            |c: &mut TouchdownCriteria| c.max_lateral_speed_mps = f64::INFINITY,
            |c: &mut TouchdownCriteria| c.max_slope_deg = f64::NAN,
            |c: &mut TouchdownCriteria| c.max_tilt_deg = f64::NEG_INFINITY,
            |c: &mut TouchdownCriteria| c.max_angular_rate_radps = f64::NAN,
        ] {
            let mut invalid = criteria;
            mutate(&mut invalid);
            assert_eq!(
                evaluate_touchdown(0.0, 0.0, 0.0, 0.0, 0.0, &invalid),
                GroundContact::Crash
            );
        }
    }

    #[test]
    fn resting_contact_removes_normal_velocity_and_damps_slide() {
        let dt = 1.0 / 64.0;
        let surface_radius_m = 100.0;
        let normal = DVec3::Y;
        // Slightly above surface, sinking at 1 m/s, sliding sideways at 2 m/s.
        let position = DVec3::new(0.0, surface_radius_m + 0.05, 0.0);
        let velocity = DVec3::new(2.0, -1.0, 0.0);

        let res = resolve_resting_contact(position, velocity, surface_radius_m, normal, dt);

        // Normal motion fully absorbed; tangential decayed, not zeroed.
        assert!(res.velocity_mps.dot(normal).abs() < 1e-12);
        let expected_tangential = 2.0 * (-REST_TANGENTIAL_DAMPING_PER_S * dt).exp();
        assert!((res.velocity_mps.x - expected_tangential).abs() < 1e-9);
        assert_eq!(res.velocity_mps.z, 0.0);
        // No penetration clamp needed when above the surface.
        assert!((res.position_m.y - position.y).abs() < 1e-12);
    }

    #[test]
    fn liftoff_requires_thrust_above_weight() {
        assert!(liftoff_from_rest(120_000.0, 100_000.0));
        assert!(!liftoff_from_rest(99_000.0, 100_000.0));
        // Exactly balanced cannot break the contact (strict inequality).
        assert!(!liftoff_from_rest(100_000.0, 100_000.0));
    }

    #[test]
    fn penetration_is_clamped_to_surface() {
        let surface_radius_m = 100.0;
        let normal = DVec3::Y;
        // Deep under the surface along a tilted radial direction.
        let position = DVec3::new(30.0, 30.0, 40.0);
        let velocity = DVec3::ZERO;

        let res = resolve_resting_contact(position, velocity, surface_radius_m, normal, 1.0 / 64.0);

        let expected = position.normalize_or_zero() * surface_radius_m;
        assert!((res.position_m - expected).length() < 1e-9);
        assert!((res.position_m.length() - surface_radius_m).abs() < 1e-9);
        assert!(res.velocity_mps == DVec3::ZERO);
    }

    #[test]
    fn collision_matches_render_source_height() {
        let s = source();
        let (lat, lon) = (33.0, -110.0);
        let render_height = s.height_m(lat, lon);
        let sample = sample_surface(&s, lat, lon, EARTH_RADIUS_M);
        // Collision samples the same TerrainSource → identical height.
        assert!((sample.height_m - render_height).abs() < 1e-9);
    }

    #[test]
    fn direction_to_lat_lon_round_trips() {
        let dir = DVec3::new(0.5, 0.3, 0.81).normalize();
        let (lat, lon) = body_fixed_to_terrain_lat_lon(dir);
        let back = radial_direction(lat, lon);
        assert!((back - dir).length() < 1e-9);
    }

    #[derive(Debug)]
    struct CanonicalCoordinatesOnly;

    impl TerrainSource for CanonicalCoordinatesOnly {
        fn height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
            assert!((-90.0..=90.0).contains(&latitude_deg));
            assert!((-180.0..180.0).contains(&longitude_deg));
            0.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(0.0, 0.0)
        }
    }

    #[test]
    fn ocean_surface_stops_a_vehicle_above_the_sea_floor() {
        // Signed terrain over an ocean is bathymetry; the vehicle strikes the
        // sea-level datum, not the floor kilometres below it.
        let sea_floor_m = -3_390.0;
        let sea_level_m = -27.2;
        assert_eq!(
            contact_surface_height_m(sea_floor_m, sea_level_m, true),
            sea_level_m
        );
        assert_eq!(
            contact_surface_height_m(sea_floor_m, sea_level_m, false),
            sea_floor_m
        );
        // A graded coastal pad sits 3 m above its own datum; the datum is not
        // zero, so it must stay land even though it is below mean radius.
        assert_eq!(contact_surface_height_m(3.0, -29.7, false), 3.0);
        assert_eq!(contact_surface_height_m(-26.7, -29.7, false), -26.7);
    }

    #[derive(Debug)]
    struct Ridge;

    impl TerrainSource for Ridge {
        fn height_m(&self, _latitude_deg: f64, longitude_deg: f64) -> f64 {
            if longitude_deg.abs() < 0.000_2 {
                5_000.0
            } else {
                0.0
            }
        }

        fn elevation_bounds_m(&self) -> crate::domain::services::terrain_source::ElevationBounds {
            crate::domain::services::terrain_source::ElevationBounds::new(0.0, 5_000.0)
        }
    }

    #[test]
    fn swept_segment_finds_a_ridge_between_two_airborne_samples() {
        let source = Ridge;
        let radius_m = EARTH_RADIUS_M + 1_000.0;
        let previous = radial_direction(0.0, -0.001) * radius_m;
        let current = radial_direction(0.0, 0.001) * radius_m;
        // Both endpoints are 1 km above the terrain; the chord crosses the
        // 5 km ridge at the midpoint. A point-only contact test would miss it.
        assert!(contact_altitude_m(&source, previous, EARTH_RADIUS_M, false) > 0.0);
        assert!(contact_altitude_m(&source, current, EARTH_RADIUS_M, false) > 0.0);
        assert!(
            first_contact_crossing_m(&source, previous, current, EARTH_RADIUS_M, false).is_some()
        );
    }

    #[test]
    fn swept_segment_ignores_a_clear_path_and_unrelated_teleports() {
        let source = Ridge;
        let radius_m = EARTH_RADIUS_M + 1_000.0;
        let previous = radial_direction(0.0, 1.0) * radius_m;
        let current = radial_direction(0.0, 1.001) * radius_m;
        assert!(
            first_contact_crossing_m(&source, previous, current, EARTH_RADIUS_M, false).is_none()
        );
        // A teleport-length segment is not swept.
        let far = radial_direction(0.0, 100.0) * radius_m;
        assert!(first_contact_crossing_m(&source, previous, far, EARTH_RADIUS_M, false).is_none());
    }

    #[test]
    fn surface_normal_uses_central_canonical_samples_across_the_longitude_seam() {
        let source = CanonicalCoordinatesOnly;
        let sample = sample_surface(&source, 10.0, 179.999_99, EARTH_RADIUS_M);
        let radial = radial_direction(10.0, 179.999_99);

        assert!((sample.normal.length() - 1.0).abs() < 1e-12);
        assert!(sample.normal.dot(radial) > 1.0 - 1e-12);
    }
    #[derive(Debug)]
    struct NonFiniteTerrain;

    impl TerrainSource for NonFiniteTerrain {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            f64::NAN
        }

        fn elevation_bounds_m(&self) -> crate::domain::services::terrain_source::ElevationBounds {
            crate::domain::services::terrain_source::ElevationBounds::new(0.0, 0.0)
        }
    }

    #[test]
    fn non_finite_terrain_contact_inputs_fail_closed() {
        let source = source();
        let radius_m = EARTH_RADIUS_M;
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(radial_direction(bad, 0.0), DVec3::ZERO);
            assert_eq!(radial_direction(0.0, bad), DVec3::ZERO);
            let sample = sample_surface(&source, bad, 0.0, radius_m);
            assert_eq!(sample.height_m, 0.0);
            assert_eq!(sample.normal, DVec3::ZERO);
            assert_eq!(sample.slope_deg, 0.0);
            assert_eq!(surface_normal(&source, bad, 0.0, radius_m), DVec3::ZERO);
            assert_eq!(sample_surface(&source, 0.0, 0.0, bad).normal, DVec3::ZERO);
            assert_eq!(contact_surface_height_m(bad, 10.0, false), 0.0);
            assert_eq!(contact_surface_height_m(10.0, bad, true), 0.0);
            assert_eq!(
                radar_altitude_m(&source, DVec3::new(bad, 0.0, 0.0), radius_m),
                0.0
            );
            assert_eq!(
                contact_altitude_m(&source, DVec3::new(bad, 0.0, 0.0), radius_m, true),
                0.0
            );
            let altitude_position = radial_direction(0.0, 0.0) * (radius_m + 5_000.0);
            assert_eq!(radar_altitude_m(&source, altitude_position, bad), 0.0);
            assert_eq!(
                contact_altitude_m(&source, altitude_position, bad, false),
                0.0
            );
        }
        // A terrain source returning non-finite height fails closed to surface
        // contact rather than inventing an altitude.
        let position = radial_direction(0.0, 0.0) * (radius_m + 5_000.0);
        assert_eq!(radar_altitude_m(&NonFiniteTerrain, position, radius_m), 0.0);
        assert_eq!(
            contact_altitude_m(&NonFiniteTerrain, position, radius_m, false),
            0.0
        );

        // Velocity decomposition rejects corrupt vectors/zero normals.
        for (velocity, normal) in [
            (DVec3::NAN, DVec3::Y),
            (DVec3::new(0.0, -1.0, 0.0), DVec3::NAN),
            (DVec3::new(0.0, -1.0, 0.0), DVec3::ZERO),
        ] {
            let components = decompose_velocity(velocity, normal);
            assert_eq!(components.normal_mps, 0.0);
            assert_eq!(components.lateral_mps, 0.0);
        }

        // Resting-contact resolution leaves valid inputs unchanged when the
        // radius, normal, or dt is invalid, and replaces non-finite vectors
        // with zero without emitting NaN.
        let valid_position = DVec3::new(0.0, 100.05, 0.0);
        let valid_velocity = DVec3::new(2.0, -1.0, 0.0);
        let unchanged = ContactResolution {
            position_m: valid_position,
            velocity_mps: valid_velocity,
        };
        for (surface_radius, normal, dt) in [
            (f64::NAN, DVec3::Y, 1.0 / 64.0),
            (0.0, DVec3::Y, 1.0 / 64.0),
            (-1.0, DVec3::Y, 1.0 / 64.0),
            (100.0, DVec3::NAN, 1.0 / 64.0),
            (100.0, DVec3::ZERO, 1.0 / 64.0),
            (100.0, DVec3::Y, f64::NAN),
            (100.0, DVec3::Y, -1.0),
        ] {
            let resolved =
                resolve_resting_contact(valid_position, valid_velocity, surface_radius, normal, dt);
            assert!(resolved.position_m.is_finite());
            assert!(resolved.velocity_mps.is_finite());
            assert_eq!(resolved.position_m, unchanged.position_m);
            assert_eq!(resolved.velocity_mps, unchanged.velocity_mps);
        }
        for bad_position in [DVec3::NAN, DVec3::ZERO] {
            let resolved =
                resolve_resting_contact(bad_position, valid_velocity, 100.0, DVec3::Y, 1.0 / 64.0);
            assert_eq!(resolved.position_m, DVec3::ZERO);
            assert_eq!(resolved.velocity_mps, valid_velocity);
        }
        let bad_velocity =
            resolve_resting_contact(valid_position, DVec3::NAN, 100.0, DVec3::Y, 1.0 / 64.0);
        assert_eq!(bad_velocity.position_m, valid_position);
        assert_eq!(bad_velocity.velocity_mps, DVec3::ZERO);

        // Liftoff comparison rejects non-finite/negative thrust or weight.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(!liftoff_from_rest(bad, 100_000.0));
            assert!(!liftoff_from_rest(100_000.0, bad));
        }
        assert!(liftoff_from_rest(120_000.0, 100_000.0));
    }
}
