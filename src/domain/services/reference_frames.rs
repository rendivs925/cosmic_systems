//! Authoritative reference-frame conversions for flight.
//!
//! Every subsystem that needs a frame conversion (gravity, aero, terrain,
//! camera) MUST use this module rather than re-implementing coordinate math
//! (AGENTS.md sections 14 and 51).
//!
//! # Frame conventions
//!
//! - **Solar-inertial physical**: the same origin and axes, expressed as f64
//!   meters and meters-per-second. Primary-body ephemerides cross into this
//!   frame directly from ICRF/J2000 before any vehicle force model consumes
//!   them.
//! - **Planet-centered inertial**: origin at a planet's center, axes parallel
//!   to solar-inertial, real meters (f64).
//! - **Terrain body-fixed**: +Y toward geographic north, +X toward lon 0, and
//!   +Z toward lon +90°. An explicit frame conversion maps it to IAU (+Z north,
//!   +Y east) before applying a kernel orientation.
//! - **IAU body-fixed**: supplied by [`BodyOrientation`] in ICRF/J2000. It is
//!   the authoritative physical orientation for high-fidelity consumers.
//! - **Local tangent**: East-North-Up (ENU) triad at a geodetic reference
//!   point, real meters.
//! - **Rocket-body**: the vehicle's own orientation (`DQuat`).
//!
//! Positions and velocities in every domain frame use f64 SI units. The
//! presentation adapter owns meter-to-display conversion.
//!
//! # Fixed J2000 mean-ecliptic convention
//!
//! [`icrf_j2000_to_solar_inertial`] rotates ICRF/J2000 equatorial axes by the
//! fixed IAU 1976 J2000 mean obliquity (84381.448 arcsec) and then swaps the
//! last two axes. It does not apply ICRF frame bias (~0.02 arcsec, about 15 km
//! at 1 AU), precession, or nutation: the destination is a fixed J2000
//! mean-ecliptic convention, not the true ecliptic of date (which additionally
//! precesses by roughly 50 arcsec per year). Every project frame and ephemeris
//! consumer uses this same fixed mapping, so flight and presentation are
//! internally consistent. External mean-of-date or true-of-date ecliptic
//! comparisons use the sourced IAU 2006/2000A converters
//! [`icrf_to_mean_ecliptic_of_date`] and [`icrf_to_true_ecliptic_of_date`]
//! (or their inverses) before mapping into the project's reflected axes; the
//! fixed flight convention is deliberately unchanged.
//!
//! # Terrain radial height versus ellipsoidal geodetic height
//!
//! Terrain heights and runtime launch-site altitudes are radial offsets from
//! the catalog mean sphere, so [`terrain_site_to_body_fixed`] places them along
//! the terrain-radial direction. [`geodetic_to_body_fixed`] instead follows the
//! reference ellipsoid normal for an ellipsoidal height. At the same geodetic
//! latitude the two placements differ horizontally with altitude: on WGS-84
//! the normal is up to ~0.19° from the radial direction (near 45° geodetic
//! latitude), giving ~33 m of horizontal separation at 10 km altitude. That is
//! intentional for the radial cube-sphere terrain model; geodetic products
//! such as launch-site validation must use [`geodetic_to_body_fixed`].
//!
//! # Rendering handedness
//!
//! [`icrf_j2000_to_solar_inertial`] is an improper orthogonal transform
//! (determinant −1), so the project's physical frames are a reflected image of
//! ICRF. Physics is self-consistent, but a standard right-handed Bevy camera
//! (`Transform::looking_at` builds `right = up × back`) produces a mirrored
//! screen image of the reflected scene. Presentation corrects this once at the
//! render boundary: `rendering::display_flip` reflects every Core3d view
//! horizontally after tonemapping and before UI compositing and upscaling;
//! Core2d UI is never flipped. Never "fix" it by changing scientific state,
//! mesh winding, or individual objects.

use crate::domain::entities::planet::Planet;
use crate::domain::math::{DMat3, DQuat, DVec3};
use crate::domain::services::body_orientation::BodyOrientation;
#[cfg(test)]
use crate::domain::services::ephemeris::TdbEpoch;
use crate::domain::services::ephemeris::{BodyState, NaifBodyId, J2000_JULIAN_DATE_TDB};
use crate::domain::units::AU_IN_METERS;
use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
use crate::domain::value_objects::launch_site_coordinates::LaunchSiteCoordinates;
use sofars::coords::ecm06;
use sofars::pnp::pn06a;

/// Reasons two scientific body states cannot form a physical relative state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelativeStateError {
    NonBarycentricInput,
    EpochMismatch,
    NonFiniteState,
}

/// Derive a target state relative to another body from two SSB-centered states.
/// Position and velocity are subtracted at one exact TDB epoch, preserving the
/// inertial axes and f64 SI units required by flight and rendering boundaries.
pub fn barycentric_to_relative_state(
    target_barycentric: BodyState,
    center_barycentric: BodyState,
) -> Result<BodyState, RelativeStateError> {
    if target_barycentric.center != NaifBodyId::SOLAR_SYSTEM_BARYCENTER
        || center_barycentric.center != NaifBodyId::SOLAR_SYSTEM_BARYCENTER
    {
        return Err(RelativeStateError::NonBarycentricInput);
    }
    if target_barycentric.epoch != center_barycentric.epoch {
        return Err(RelativeStateError::EpochMismatch);
    }
    if !target_barycentric.position_m.is_finite()
        || !target_barycentric.velocity_mps.is_finite()
        || !center_barycentric.position_m.is_finite()
        || !center_barycentric.velocity_mps.is_finite()
    {
        return Err(RelativeStateError::NonFiniteState);
    }
    let position_m = target_barycentric.position_m - center_barycentric.position_m;
    let velocity_mps = target_barycentric.velocity_mps - center_barycentric.velocity_mps;
    if !position_m.is_finite() || !velocity_mps.is_finite() {
        return Err(RelativeStateError::NonFiniteState);
    }

    Ok(BodyState {
        target: target_barycentric.target,
        center: center_barycentric.target,
        epoch: target_barycentric.epoch,
        position_m,
        velocity_mps,
    })
}

/// J2000 mean obliquity (IAU 1976, 84381.448 arcsec), in radians. This is the
/// fixed ICRF-equatorial to J2000-mean-ecliptic rotation used by the existing
/// solar-map/flight inertial convention, whose axes are +X, +ecliptic-north,
/// +ecliptic-Y. It deliberately omits frame bias, precession and nutation; see
/// the module's fixed J2000 convention notes.
const J2000_OBLIQUITY_RAD: f64 = 84_381.448_f64.to_radians() / 3_600.0;

/// Transform an ICRF/J2000 vector into the project's solar-inertial axes.
///
/// The source is right-handed ICRF equatorial (+X, +Y, +Z). The destination
/// orders its axes as (+X, +ecliptic north, +ecliptic Y); the final axis swap
/// makes this an improper orthogonal transform with determinant -1, not a
/// rotation. This function is intentionally unit-preserving and applies
/// equally to polar vectors such as positions and velocities.
pub fn icrf_j2000_to_solar_inertial(vector_icrf: DVec3) -> DVec3 {
    let sin_obliquity = J2000_OBLIQUITY_RAD.sin();
    let cos_obliquity = J2000_OBLIQUITY_RAD.cos();
    let ecliptic_y = cos_obliquity * vector_icrf.y + sin_obliquity * vector_icrf.z;
    let ecliptic_z = -sin_obliquity * vector_icrf.y + cos_obliquity * vector_icrf.z;
    DVec3::new(vector_icrf.x, ecliptic_z, ecliptic_y)
}

/// Transform the project's reflected solar-inertial axes back into ICRF/J2000.
/// This is the inverse of [`icrf_j2000_to_solar_inertial`].
pub fn solar_inertial_to_icrf_j2000(vector_solar: DVec3) -> DVec3 {
    let sin_obliquity = J2000_OBLIQUITY_RAD.sin();
    let cos_obliquity = J2000_OBLIQUITY_RAD.cos();
    let icrf_y = -sin_obliquity * vector_solar.y + cos_obliquity * vector_solar.z;
    let icrf_z = cos_obliquity * vector_solar.y + sin_obliquity * vector_solar.z;
    DVec3::new(vector_solar.x, icrf_y, icrf_z)
}

/// Derive a target's heliocentric state in the project's solar-inertial axes
/// from two same-epoch SSB ICRF states. Positions remain meters and velocities
/// remain meters per second.
pub fn barycentric_to_solar_inertial_state(
    target_barycentric: BodyState,
    sun_barycentric: BodyState,
) -> Result<BodyState, RelativeStateError> {
    let relative = barycentric_to_relative_state(target_barycentric, sun_barycentric)?;
    let position_m = icrf_j2000_to_solar_inertial(relative.position_m);
    let velocity_mps = icrf_j2000_to_solar_inertial(relative.velocity_mps);
    if !position_m.is_finite() || !velocity_mps.is_finite() {
        return Err(RelativeStateError::NonFiniteState);
    }
    Ok(BodyState {
        position_m,
        velocity_mps,
        ..relative
    })
}

/// Apply a SOFA row-major rotation matrix to a vector.
fn apply_sofars_rotation(matrix: &[[f64; 3]; 3], vector: DVec3) -> DVec3 {
    DVec3::new(
        matrix[0][0] * vector.x + matrix[0][1] * vector.y + matrix[0][2] * vector.z,
        matrix[1][0] * vector.x + matrix[1][1] * vector.y + matrix[1][2] * vector.z,
        matrix[2][0] * vector.x + matrix[2][1] * vector.y + matrix[2][2] * vector.z,
    )
}

/// Apply the transpose (inverse) of a SOFA row-major rotation matrix.
fn apply_sofars_rotation_transpose(matrix: &[[f64; 3]; 3], vector: DVec3) -> DVec3 {
    DVec3::new(
        matrix[0][0] * vector.x + matrix[1][0] * vector.y + matrix[2][0] * vector.z,
        matrix[0][1] * vector.x + matrix[1][1] * vector.y + matrix[2][1] * vector.z,
        matrix[0][2] * vector.x + matrix[1][2] * vector.y + matrix[2][2] * vector.z,
    )
}

/// Split a TT Julian date around J2000 for SOFA's two-part date inputs.
fn split_tt_julian_date(julian_date_tt: f64) -> (f64, f64) {
    (
        J2000_JULIAN_DATE_TDB,
        julian_date_tt - J2000_JULIAN_DATE_TDB,
    )
}

/// Rotate an equatorial-of-date vector to ecliptic-of-date axes by the
/// obliquity of date.
fn equatorial_to_ecliptic(vector_equatorial: DVec3, obliquity_rad: f64) -> DVec3 {
    let sin_obliquity = obliquity_rad.sin();
    let cos_obliquity = obliquity_rad.cos();
    DVec3::new(
        vector_equatorial.x,
        cos_obliquity * vector_equatorial.y + sin_obliquity * vector_equatorial.z,
        -sin_obliquity * vector_equatorial.y + cos_obliquity * vector_equatorial.z,
    )
}

/// Inverse of [`equatorial_to_ecliptic`].
fn ecliptic_to_equatorial(vector_ecliptic: DVec3, obliquity_rad: f64) -> DVec3 {
    let sin_obliquity = obliquity_rad.sin();
    let cos_obliquity = obliquity_rad.cos();
    DVec3::new(
        vector_ecliptic.x,
        cos_obliquity * vector_ecliptic.y - sin_obliquity * vector_ecliptic.z,
        sin_obliquity * vector_ecliptic.y + cos_obliquity * vector_ecliptic.z,
    )
}

/// Convert an ICRF vector to IAU 2006 mean ecliptic coordinates of date
/// (frame bias, precession, and mean obliquity; no nutation), in standard
/// right-handed axes (`+X` mean equinox of date, `+Y` completes the triad,
/// `+Z` mean ecliptic north).
///
/// This uses SOFA's `iauEcm06` for external comparisons against mean-of-date
/// ecliptic products. It is not the project's fixed J2000 solar-inertial map
/// ([`icrf_j2000_to_solar_inertial`]), whose convention and flight axes are
/// unchanged. Non-finite inputs or outputs fail closed to zero.
pub fn icrf_to_mean_ecliptic_of_date(vector_icrf: DVec3, julian_date_tt: f64) -> DVec3 {
    if !vector_icrf.is_finite() || !julian_date_tt.is_finite() {
        return DVec3::ZERO;
    }
    let (date1, date2) = split_tt_julian_date(julian_date_tt);
    let rotation = ecm06(date1, date2);
    let converted = apply_sofars_rotation(&rotation, vector_icrf);
    if converted.is_finite() {
        converted
    } else {
        DVec3::ZERO
    }
}

/// Convert IAU 2006 mean ecliptic coordinates of date back to ICRF. This is the
/// inverse of [`icrf_to_mean_ecliptic_of_date`]; non-finite inputs or outputs
/// fail closed to zero.
pub fn mean_ecliptic_of_date_to_icrf(vector_ecliptic: DVec3, julian_date_tt: f64) -> DVec3 {
    if !vector_ecliptic.is_finite() || !julian_date_tt.is_finite() {
        return DVec3::ZERO;
    }
    let (date1, date2) = split_tt_julian_date(julian_date_tt);
    let rotation = ecm06(date1, date2);
    let converted = apply_sofars_rotation_transpose(&rotation, vector_ecliptic);
    if converted.is_finite() {
        converted
    } else {
        DVec3::ZERO
    }
}

/// Convert an ICRF vector to IAU 2006/2000A true ecliptic coordinates of date
/// (frame bias, precession, nutation, and true obliquity), in standard
/// right-handed axes (`+X` true equinox of date, `+Y` completes the triad,
/// `+Z` true ecliptic north).
///
/// This composes SOFA's `iauPn06a` bias-precession-nutation matrix with the
/// returned mean obliquity and nutation in obliquity. Use it for external
/// true-of-date comparisons, then map the resulting ICRF vector through
/// [`icrf_j2000_to_solar_inertial`] if project solar-inertial axes are needed.
/// Non-finite inputs or outputs fail closed to zero.
pub fn icrf_to_true_ecliptic_of_date(vector_icrf: DVec3, julian_date_tt: f64) -> DVec3 {
    if !vector_icrf.is_finite() || !julian_date_tt.is_finite() {
        return DVec3::ZERO;
    }
    let (date1, date2) = split_tt_julian_date(julian_date_tt);
    let (_, nutation_obliquity_rad, mean_obliquity_rad, _, _, _, _, bias_precession_nutation) =
        pn06a(date1, date2);
    let true_equatorial = apply_sofars_rotation(&bias_precession_nutation, vector_icrf);
    let true_ecliptic =
        equatorial_to_ecliptic(true_equatorial, mean_obliquity_rad + nutation_obliquity_rad);
    if true_ecliptic.is_finite() {
        true_ecliptic
    } else {
        DVec3::ZERO
    }
}

/// Convert IAU 2006/2000A true ecliptic coordinates of date back to ICRF. This
/// is the inverse of [`icrf_to_true_ecliptic_of_date`]; non-finite inputs or
/// outputs fail closed to zero.
pub fn true_ecliptic_of_date_to_icrf(vector_ecliptic: DVec3, julian_date_tt: f64) -> DVec3 {
    if !vector_ecliptic.is_finite() || !julian_date_tt.is_finite() {
        return DVec3::ZERO;
    }
    let (date1, date2) = split_tt_julian_date(julian_date_tt);
    let (_, nutation_obliquity_rad, mean_obliquity_rad, _, _, _, _, bias_precession_nutation) =
        pn06a(date1, date2);
    let true_equatorial =
        ecliptic_to_equatorial(vector_ecliptic, mean_obliquity_rad + nutation_obliquity_rad);
    let converted = apply_sofars_rotation_transpose(&bias_precession_nutation, true_equatorial);
    if converted.is_finite() {
        converted
    } else {
        DVec3::ZERO
    }
}

/// Planet radius in meters for a [`Planet`].
pub fn planet_radius_m(planet: &Planet) -> f64 {
    planet.radius_km as f64 * 1000.0
}

/// WGS-84 semi-major axis, in meters.
pub const WGS84_SEMI_MAJOR_AXIS_M: f64 = 6_378_137.0;
/// WGS-84 inverse flattening.
pub const WGS84_INVERSE_FLATTENING: f64 = 298.257_223_563;
/// WGS-84 semi-minor axis (polar radius), in meters.
pub const WGS84_SEMI_MINOR_AXIS_M: f64 =
    WGS84_SEMI_MAJOR_AXIS_M * (1.0 - 1.0 / WGS84_INVERSE_FLATTENING);

/// Radial distance from the body centre to an oblate ellipsoid along a
/// **geocentric** latitude direction, in meters.
///
/// Terrain sampling is indexed by a body-fixed direction, so its latitude is
/// geocentric (radial), not the ellipsoid-normal geodetic latitude. The
/// intersection of that radial ray with the ellipsoid is
/// `r = 1 / sqrt(cos²φ / a² + sin²φ / b²)`.
pub fn ellipsoid_radius_at_geocentric_latitude_m(
    latitude_deg: f64,
    semi_major_axis_m: f64,
    inverse_flattening: f64,
) -> f64 {
    if !latitude_deg.is_finite()
        || !semi_major_axis_m.is_finite()
        || semi_major_axis_m <= 0.0
        || !inverse_flattening.is_finite()
        || inverse_flattening <= 1.0
    {
        return 0.0;
    }
    let semi_minor_axis_m = semi_major_axis_m * (1.0 - 1.0 / inverse_flattening);
    let latitude_rad = latitude_deg.clamp(-90.0, 90.0).to_radians();
    let cos_latitude = latitude_rad.cos();
    let sin_latitude = latitude_rad.sin();
    let inverse_radius = (cos_latitude * cos_latitude / (semi_major_axis_m * semi_major_axis_m)
        + sin_latitude * sin_latitude / (semi_minor_axis_m * semi_minor_axis_m))
        .sqrt();
    if inverse_radius > 0.0 {
        1.0 / inverse_radius
    } else {
        0.0
    }
}

/// Radial distance to the WGS-84 ellipsoid along a geocentric latitude.
pub fn wgs84_ellipsoid_radius_at_geocentric_latitude_m(latitude_deg: f64) -> f64 {
    ellipsoid_radius_at_geocentric_latitude_m(
        latitude_deg,
        WGS84_SEMI_MAJOR_AXIS_M,
        WGS84_INVERSE_FLATTENING,
    )
}

/// Offset that converts an ellipsoidal height into a datum whose base radius
/// is the catalog mean radius.
///
/// `height_terrain = height_ellipsoidal + offset`, so the world radius is
/// `mean_radius + height_terrain = R_ellipsoid(φ) + height_ellipsoidal`.
pub fn ellipsoid_mean_sphere_offset_m(
    latitude_deg: f64,
    semi_major_axis_m: f64,
    inverse_flattening: f64,
    mean_radius_m: f64,
) -> f64 {
    if !latitude_deg.is_finite()
        || !mean_radius_m.is_finite()
        || mean_radius_m <= 0.0
        || !semi_major_axis_m.is_finite()
        || semi_major_axis_m <= 0.0
        || !inverse_flattening.is_finite()
        || inverse_flattening <= 1.0
    {
        return 0.0;
    }
    ellipsoid_radius_at_geocentric_latitude_m(latitude_deg, semi_major_axis_m, inverse_flattening)
        - mean_radius_m
}

/// WGS-84 form of [`ellipsoid_mean_sphere_offset_m`].
pub fn wgs84_mean_sphere_offset_m(latitude_deg: f64, mean_radius_m: f64) -> f64 {
    ellipsoid_mean_sphere_offset_m(
        latitude_deg,
        WGS84_SEMI_MAJOR_AXIS_M,
        WGS84_INVERSE_FLATTENING,
        mean_radius_m,
    )
}

/// Closed interval of [`ellipsoid_mean_sphere_offset_m`] over all latitudes.
///
/// The maximum is at the equator and the minimum at either pole; the returned
/// interval is used to widen DEM elevation bounds after datum conversion.
pub fn ellipsoid_mean_sphere_offset_bounds_m(
    semi_major_axis_m: f64,
    inverse_flattening: f64,
    mean_radius_m: f64,
) -> (f64, f64) {
    if !mean_radius_m.is_finite()
        || mean_radius_m <= 0.0
        || !semi_major_axis_m.is_finite()
        || semi_major_axis_m <= 0.0
        || !inverse_flattening.is_finite()
        || inverse_flattening <= 1.0
    {
        return (0.0, 0.0);
    }
    let semi_minor_axis_m = semi_major_axis_m * (1.0 - 1.0 / inverse_flattening);
    let equator_m = semi_major_axis_m - mean_radius_m;
    let pole_m = semi_minor_axis_m - mean_radius_m;
    (pole_m.min(equator_m), pole_m.max(equator_m))
}

/// WGS-84 form of [`ellipsoid_mean_sphere_offset_bounds_m`].
pub fn wgs84_mean_sphere_offset_bounds_m(mean_radius_m: f64) -> (f64, f64) {
    ellipsoid_mean_sphere_offset_bounds_m(
        WGS84_SEMI_MAJOR_AXIS_M,
        WGS84_INVERSE_FLATTENING,
        mean_radius_m,
    )
}

/// Geodetic datum selected for a body's fixed surface coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GeodeticDatum {
    Wgs84,
    /// A general oblate ellipsoid with a sourced semi-major axis and inverse
    /// flattening (`1/f`). Use this for non-Earth bodies once their IAU
    /// parameters are pinned; `geodetic_datum` does not invent them.
    Ellipsoid {
        semi_major_axis_m: f64,
        inverse_flattening: f64,
    },
    Spherical {
        radius_m: f64,
    },
}

fn valid_ellipsoid(semi_major_axis_m: f64, inverse_flattening: f64) -> bool {
    semi_major_axis_m.is_finite()
        && semi_major_axis_m > 0.0
        && inverse_flattening.is_finite()
        && inverse_flattening > 1.0
}

fn valid_site_coordinates(site: &LaunchSiteCoordinates) -> bool {
    site.latitude_deg.is_finite()
        && (-90.0..=90.0).contains(&site.latitude_deg)
        && site.longitude_deg.is_finite()
        && site.altitude_m.is_finite()
}

fn valid_sphere_radius(radius_m: f64) -> f64 {
    if radius_m.is_finite() && radius_m > 0.0 {
        radius_m
    } else {
        1.0
    }
}

/// Reasons a body-fixed position cannot be converted to a geodetic site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeodeticConversionError {
    /// The body-fixed position is non-finite or at the planetary centre, where
    /// latitude and longitude are undefined.
    InvalidBodyFixedPosition,
}

impl std::fmt::Display for GeodeticConversionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("body-fixed position is non-finite or at the planetary centre")
    }
}

impl std::error::Error for GeodeticConversionError {}

/// Earth uses WGS-84. Other bodies use their catalog-declared reference
/// ellipsoid when present; bodies without one retain the explicit
/// catalog-radius spherical approximation.
///
/// A spherical datum is not a claim that the body is spherical. Oblate bodies
/// need sourced IAU ellipsoid parameters in `PLANET_CONFIGS` before their
/// launch/site coordinates can be called geodetic.
pub fn geodetic_datum(planet: &Planet) -> GeodeticDatum {
    if planet.name == "Earth" {
        GeodeticDatum::Wgs84
    } else if let Some(ellipsoid) = planet.ellipsoid {
        GeodeticDatum::Ellipsoid {
            semi_major_axis_m: ellipsoid.semi_major_axis_m,
            inverse_flattening: ellipsoid.inverse_flattening,
        }
    } else {
        GeodeticDatum::Spherical {
            radius_m: planet_radius_m(planet),
        }
    }
}

// ---------------------------------------------------------------------------
// Geodetic (lat/lon/alt) <-> planet body-fixed
// ---------------------------------------------------------------------------

/// Map geodetic latitude/longitude/ellipsoidal height to the terrain
/// body-fixed axes in meters for the body's selected datum.
///
/// `site.altitude_m` here is an ellipsoidal height measured along the
/// reference-ellipsoid normal. For a runtime terrain site whose height is a
/// radial offset from the catalog mean sphere, use
/// [`terrain_site_to_body_fixed`] instead; the two differ horizontally with
/// altitude (see the module's radial-height notes).
pub fn geodetic_to_body_fixed(site: &LaunchSiteCoordinates, planet: &Planet) -> DVec3 {
    geodetic_to_body_fixed_in_datum(site, geodetic_datum(planet))
}

/// As [`geodetic_to_body_fixed`], with an explicit datum. This is the entry
/// point for a body whose sourced ellipsoid parameters are not yet wired into
/// [`geodetic_datum`]. Invalid ellipsoid parameters fall back to a sphere of
/// the semi-major axis rather than producing non-finite coordinates.
pub fn geodetic_to_body_fixed_in_datum(
    site: &LaunchSiteCoordinates,
    datum: GeodeticDatum,
) -> DVec3 {
    if !valid_site_coordinates(site) {
        return DVec3::ZERO;
    }
    let lat_rad = site.latitude_deg.to_radians();
    let lon_rad = site.longitude_deg.to_radians();
    let height_m = site.altitude_m;

    let position = match datum {
        GeodeticDatum::Wgs84 => ellipsoid_to_body_fixed(
            lat_rad,
            lon_rad,
            height_m,
            WGS84_SEMI_MAJOR_AXIS_M,
            WGS84_INVERSE_FLATTENING,
        ),
        GeodeticDatum::Ellipsoid {
            semi_major_axis_m,
            inverse_flattening,
        } if valid_ellipsoid(semi_major_axis_m, inverse_flattening) => ellipsoid_to_body_fixed(
            lat_rad,
            lon_rad,
            height_m,
            semi_major_axis_m,
            inverse_flattening,
        ),
        GeodeticDatum::Ellipsoid {
            semi_major_axis_m, ..
        } => {
            let radius_m = if semi_major_axis_m.is_finite() && semi_major_axis_m > 0.0 {
                semi_major_axis_m
            } else {
                1.0
            };
            spherical_to_body_fixed(lat_rad, lon_rad, height_m, radius_m)
        }
        GeodeticDatum::Spherical { radius_m } => {
            spherical_to_body_fixed(lat_rad, lon_rad, height_m, valid_sphere_radius(radius_m))
        }
    };
    if position.is_finite() {
        position
    } else {
        DVec3::ZERO
    }
}

/// Convert a runtime terrain site to body-fixed meters.
///
/// `site.altitude_m` is a radial offset above the catalog mean-radius terrain
/// datum (it includes the catalog ellipsoid-to-mean-sphere term when the body
/// has an ellipsoid). The direction comes from the geodetic latitude/longitude
/// on the body's reference surface. Use this for runtime terrain sites rather
/// than calling [`geodetic_to_body_fixed`] on a terrain-datum altitude, which
/// expects a pure ellipsoidal height.
///
/// The resulting placement is radial, matching the cube-sphere terrain height
/// field, not along the ellipsoid normal. At high altitude above an oblate
/// body the radial and ellipsoid-normal placements separate horizontally (up
/// to ~33 m at 10 km on WGS-84 near 45° geodetic latitude).
pub fn terrain_site_to_body_fixed(site: &LaunchSiteCoordinates, planet: &Planet) -> DVec3 {
    let radius_m = planet_radius_m(planet);
    if !valid_site_coordinates(site) || !radius_m.is_finite() || radius_m <= 0.0 {
        return DVec3::ZERO;
    }
    let longitude_deg = (site.longitude_deg + 180.0).rem_euclid(360.0) - 180.0;
    let surface_site = LaunchSiteCoordinates {
        planet_id: site.planet_id.clone(),
        latitude_deg: site.latitude_deg,
        longitude_deg,
        altitude_m: 0.0,
    };
    let direction = geodetic_to_body_fixed(&surface_site, planet).normalize_or_zero();
    if direction.length_squared() < 0.5 {
        return DVec3::ZERO;
    }
    let position = direction * (radius_m + site.altitude_m);
    if position.is_finite() {
        position
    } else {
        DVec3::ZERO
    }
}

fn ellipsoid_to_body_fixed(
    lat_rad: f64,
    lon_rad: f64,
    height_m: f64,
    semi_major_axis_m: f64,
    inverse_flattening: f64,
) -> DVec3 {
    let flattening = 1.0 / inverse_flattening;
    let eccentricity_squared = flattening * (2.0 - flattening);
    let prime_vertical_radius_m =
        semi_major_axis_m / (1.0 - eccentricity_squared * lat_rad.sin().powi(2)).sqrt();
    let x = (prime_vertical_radius_m + height_m) * lat_rad.cos() * lon_rad.cos();
    let east = (prime_vertical_radius_m + height_m) * lat_rad.cos() * lon_rad.sin();
    let north = (prime_vertical_radius_m * (1.0 - eccentricity_squared) + height_m) * lat_rad.sin();
    // Terrain's established axes are x/lon0, y/north, z/east.
    DVec3::new(x, north, east)
}

fn spherical_to_body_fixed(lat_rad: f64, lon_rad: f64, height_m: f64, radius_m: f64) -> DVec3 {
    let radius_with_height_m = radius_m + height_m;
    DVec3::new(
        radius_with_height_m * lat_rad.cos() * lon_rad.cos(),
        radius_with_height_m * lat_rad.sin(),
        radius_with_height_m * lat_rad.cos() * lon_rad.sin(),
    )
}

/// Convert a geodetic surface location to the radial latitude/longitude used by
/// the cube-sphere terrain source. Terrain heights are measured above a mean
/// radial sphere, while Earth launch sites are expressed on the WGS-84
/// ellipsoid, so their latitudes are not interchangeable.
///
/// The geodetic altitude is intentionally ignored: a terrain coordinate names
/// a point on the body's reference surface, not a point above it.
pub fn geodetic_to_terrain_lat_lon(site: &LaunchSiteCoordinates, planet: &Planet) -> (f64, f64) {
    if !valid_site_coordinates(site) {
        return (0.0, 0.0);
    }
    let longitude_deg = (site.longitude_deg + 180.0).rem_euclid(360.0) - 180.0;
    let surface_site = LaunchSiteCoordinates {
        planet_id: site.planet_id.clone(),
        latitude_deg: site.latitude_deg,
        longitude_deg,
        altitude_m: 0.0,
    };
    body_fixed_to_terrain_lat_lon(geodetic_to_body_fixed(&surface_site, planet))
}

/// Convert a terrain body-fixed direction or position to the radial
/// latitude/longitude consumed by the cube-sphere terrain source.
pub fn body_fixed_to_terrain_lat_lon(body_fixed: DVec3) -> (f64, f64) {
    if !body_fixed.is_finite() || body_fixed.length_squared() <= 1.0e-24 {
        return (0.0, 0.0);
    }
    let direction = body_fixed.normalize_or_zero();
    if !direction.is_finite() || direction.length_squared() < 1.0e-12 {
        return (0.0, 0.0);
    }
    let latitude_deg = direction.y.clamp(-1.0, 1.0).asin().to_degrees();
    let longitude_deg = direction.z.atan2(direction.x).to_degrees();
    if latitude_deg.is_finite() && longitude_deg.is_finite() {
        (latitude_deg, longitude_deg)
    } else {
        (0.0, 0.0)
    }
}

/// Inverse of [`body_fixed_to_terrain_lat_lon`]: the unit body-fixed direction
/// at a terrain latitude/longitude in degrees. This is the single authority for
/// lat/lon-to-direction terrain mapping used by terrain sampling and imagery.
pub fn terrain_lat_lon_to_body_fixed(latitude_deg: f64, longitude_deg: f64) -> DVec3 {
    if !latitude_deg.is_finite() || !longitude_deg.is_finite() {
        return DVec3::ZERO;
    }
    let latitude = latitude_deg.to_radians();
    let longitude = longitude_deg.to_radians();
    let direction = DVec3::new(
        latitude.cos() * longitude.cos(),
        latitude.sin(),
        latitude.cos() * longitude.sin(),
    );
    if direction.is_finite() {
        direction
    } else {
        DVec3::ZERO
    }
}

/// Map a terrain body-fixed position (meters) back to its body's documented
/// geodetic datum.
///
/// Returns [`GeodeticConversionError::InvalidBodyFixedPosition`] for a
/// non-finite position or the planetary centre, where latitude and longitude
/// are undefined rather than fabricating a pole.
pub fn body_fixed_to_geodetic(
    pos_bf: DVec3,
    planet: &Planet,
) -> Result<LaunchSiteCoordinates, GeodeticConversionError> {
    let planet_id = CelestialBodyId::new(planet.name.clone())
        .expect("planet names are validated at catalog construction");
    body_fixed_to_geodetic_in_datum(pos_bf, &planet_id, geodetic_datum(planet))
}

/// As [`body_fixed_to_geodetic`], with an explicit datum. Invalid ellipsoid
/// parameters fall back to a sphere of the semi-major axis, matching
/// [`geodetic_to_body_fixed_in_datum`].
pub fn body_fixed_to_geodetic_in_datum(
    pos_bf: DVec3,
    planet_id: &CelestialBodyId,
    datum: GeodeticDatum,
) -> Result<LaunchSiteCoordinates, GeodeticConversionError> {
    if !pos_bf.is_finite() || pos_bf.length_squared() <= 1.0e-18 {
        return Err(GeodeticConversionError::InvalidBodyFixedPosition);
    }
    let (lat_rad, lon_rad, height_m) = match datum {
        GeodeticDatum::Wgs84 => body_fixed_to_geodetic_ellipsoid(
            pos_bf,
            WGS84_SEMI_MAJOR_AXIS_M,
            WGS84_INVERSE_FLATTENING,
        ),
        GeodeticDatum::Ellipsoid {
            semi_major_axis_m,
            inverse_flattening,
        } if valid_ellipsoid(semi_major_axis_m, inverse_flattening) => {
            body_fixed_to_geodetic_ellipsoid(pos_bf, semi_major_axis_m, inverse_flattening)
        }
        GeodeticDatum::Ellipsoid {
            semi_major_axis_m, ..
        } => {
            let radius_m = if semi_major_axis_m.is_finite() && semi_major_axis_m > 0.0 {
                semi_major_axis_m
            } else {
                1.0
            };
            body_fixed_to_geodetic_sphere(pos_bf, radius_m)
        }
        GeodeticDatum::Spherical { radius_m } => {
            body_fixed_to_geodetic_sphere(pos_bf, valid_sphere_radius(radius_m))
        }
    };
    if !lat_rad.is_finite() || !lon_rad.is_finite() || !height_m.is_finite() {
        return Err(GeodeticConversionError::InvalidBodyFixedPosition);
    }
    Ok(LaunchSiteCoordinates::new(
        planet_id.clone(),
        lat_rad.to_degrees(),
        lon_rad.to_degrees(),
        height_m,
    ))
}

fn body_fixed_to_geodetic_ellipsoid(
    pos_bf: DVec3,
    semi_major_axis_m: f64,
    inverse_flattening: f64,
) -> (f64, f64, f64) {
    let x = pos_bf.x;
    let east = pos_bf.z;
    let north = pos_bf.y;
    let semi_minor_axis_m = semi_major_axis_m * (1.0 - 1.0 / inverse_flattening);
    let eccentricity_squared =
        1.0 - (semi_minor_axis_m * semi_minor_axis_m) / (semi_major_axis_m * semi_major_axis_m);
    let second_eccentricity_squared =
        (semi_major_axis_m.powi(2) - semi_minor_axis_m.powi(2)) / semi_minor_axis_m.powi(2);
    let horizontal_m = x.hypot(east);
    if horizontal_m < 1.0e-9 {
        (
            north.signum() * std::f64::consts::FRAC_PI_2,
            0.0,
            north.abs() - semi_minor_axis_m,
        )
    } else {
        let theta = (north * semi_major_axis_m).atan2(horizontal_m * semi_minor_axis_m);
        let lat_rad = (north
            + second_eccentricity_squared * semi_minor_axis_m * theta.sin().powi(3))
        .atan2(horizontal_m - eccentricity_squared * semi_major_axis_m * theta.cos().powi(3));
        let prime_vertical_radius_m =
            semi_major_axis_m / (1.0 - eccentricity_squared * lat_rad.sin().powi(2)).sqrt();
        (
            lat_rad,
            east.atan2(x),
            horizontal_m / lat_rad.cos() - prime_vertical_radius_m,
        )
    }
}

fn body_fixed_to_geodetic_sphere(pos_bf: DVec3, radius_m: f64) -> (f64, f64, f64) {
    let radius_with_height_m = pos_bf.length();
    if radius_with_height_m <= 0.0 {
        return (0.0, 0.0, -radius_m);
    }
    (
        (pos_bf.y / radius_with_height_m).clamp(-1.0, 1.0).asin(),
        pos_bf.z.atan2(pos_bf.x),
        radius_with_height_m - radius_m,
    )
}

// ---------------------------------------------------------------------------
// Planet body-fixed <-> planet-centered inertial
// ---------------------------------------------------------------------------

/// Convert the terrain/geodetic body-fixed convention (+Y north, +Z east) to
/// IAU body-fixed axes (+Z north, +Y east).
pub fn terrain_body_fixed_to_iau_body_fixed(pos_terrain_bf: DVec3) -> DVec3 {
    DVec3::new(pos_terrain_bf.x, pos_terrain_bf.z, pos_terrain_bf.y)
}

/// Convert IAU body-fixed axes (+Z north, +Y east) to the terrain and
/// geodetic convention (+Y north, +Z east).
pub fn iau_body_fixed_to_terrain_body_fixed(pos_iau_bf: DVec3) -> DVec3 {
    DVec3::new(pos_iau_bf.x, pos_iau_bf.z, pos_iau_bf.y)
}

/// Convert a terrain body-fixed position to the project planet-centered
/// inertial frame through the shared IAU orientation snapshot.
pub fn body_fixed_to_planet_inertial(
    pos_terrain_bf: DVec3,
    orientation: &BodyOrientation,
) -> DVec3 {
    if !pos_terrain_bf.is_finite() || !orientation.body_fixed_to_inertial.is_finite() {
        return DVec3::ZERO;
    }
    let pos_icrf =
        orientation.body_fixed_to_inertial * terrain_body_fixed_to_iau_body_fixed(pos_terrain_bf);
    let pos_solar = icrf_j2000_to_solar_inertial(pos_icrf);
    if pos_solar.is_finite() {
        pos_solar
    } else {
        DVec3::ZERO
    }
}

/// Convert a project planet-centered inertial position to the terrain
/// body-fixed convention through the shared IAU orientation snapshot.
pub fn planet_inertial_to_body_fixed(pos_pci: DVec3, orientation: &BodyOrientation) -> DVec3 {
    if !pos_pci.is_finite() || !orientation.inertial_to_body_fixed.is_finite() {
        return DVec3::ZERO;
    }
    let pos_iau_bf = orientation.inertial_to_body_fixed * solar_inertial_to_icrf_j2000(pos_pci);
    let pos_terrain_bf = iau_body_fixed_to_terrain_body_fixed(pos_iau_bf);
    if pos_terrain_bf.is_finite() {
        pos_terrain_bf
    } else {
        DVec3::ZERO
    }
}

/// Rotation from terrain body-fixed axes into project planet-centered
/// inertial axes. IAU and solar mappings both reflect handedness, so their
/// composition is a proper rotation suitable for `DQuat` presentation use.
pub fn body_fixed_to_planet_inertial_rotation(orientation: &BodyOrientation) -> DQuat {
    if !orientation.body_fixed_to_inertial.is_finite() {
        return DQuat::IDENTITY;
    }
    let x_axis = body_fixed_to_planet_inertial(DVec3::X, orientation);
    let y_axis = body_fixed_to_planet_inertial(DVec3::Y, orientation);
    let z_axis = body_fixed_to_planet_inertial(DVec3::Z, orientation);
    let rotation = DQuat::from_mat3(&DMat3::from_cols(x_axis, y_axis, z_axis));
    if rotation.is_finite() && rotation.length_squared() > 1.0e-12 {
        rotation
    } else {
        DQuat::IDENTITY
    }
}

/// Planetary angular velocity in project planet-centered inertial axes, rad/s.
///
/// The reflected solar mapping turns the IAU angular-velocity pseudovector into
/// its negative, the same mapping [`surface_velocity_in_planet_inertial`] uses.
pub fn planet_inertial_angular_velocity(orientation: &BodyOrientation) -> DVec3 {
    if !orientation.angular_velocity_inertial_rad_s.is_finite() {
        return DVec3::ZERO;
    }
    let omega = -icrf_j2000_to_solar_inertial(orientation.angular_velocity_inertial_rad_s);
    if omega.is_finite() {
        omega
    } else {
        DVec3::ZERO
    }
}

/// Body-fixed to planet-inertial rotation at a presentation time `offset_s`
/// from the snapshot epoch.
///
/// Fixed-step presentation snaps a rotating planet once per physics tick while
/// the vehicle and camera are interpolated between ticks. That mismatch makes a
/// stationary surface slide under the camera at low frame rates. Rotating the
/// snapshot orientation by the body's own angular velocity at render time
/// restores one shared timestamp without evaluating a second ephemeris.
///
/// `offset_s` is negative to evaluate a time before the snapshot; positive is
/// after it. The rotation is rigid about the body's inertial angular velocity,
/// so it preserves the body-fixed frame's own geometry and texture phase.
pub fn body_fixed_to_planet_inertial_rotation_at(
    orientation: &BodyOrientation,
    offset_s: f64,
) -> DQuat {
    let current = body_fixed_to_planet_inertial_rotation(orientation);
    let angular_velocity = planet_inertial_angular_velocity(orientation);
    let speed = angular_velocity.length();
    if !speed.is_finite() || speed <= f64::EPSILON || !offset_s.is_finite() {
        return current;
    }
    DQuat::from_axis_angle(angular_velocity / speed, speed * offset_s) * current
}

/// Velocity of a point fixed to the rotating planetary surface, expressed in
/// project planet-centered inertial axes. The reflected solar mapping requires
/// negating the transformed ICRF angular-velocity pseudovector.
pub fn surface_velocity_in_planet_inertial(pos_pci: DVec3, orientation: &BodyOrientation) -> DVec3 {
    if !pos_pci.is_finite() || !orientation.angular_velocity_inertial_rad_s.is_finite() {
        return DVec3::ZERO;
    }
    let angular_velocity_solar =
        -icrf_j2000_to_solar_inertial(orientation.angular_velocity_inertial_rad_s);
    let velocity = angular_velocity_solar.cross(pos_pci);
    if velocity.is_finite() {
        velocity
    } else {
        DVec3::ZERO
    }
}

/// Geometric north pole in project planet-centered inertial coordinates: the
/// normal of the planet's equatorial plane, and the reference for the local
/// east/north basis. It is **not** the inclination reference; use
/// [`planet_inertial_rotation_axis`] for orbital elements.
pub fn planet_inertial_spin_axis(orientation: &BodyOrientation) -> DVec3 {
    body_fixed_to_planet_inertial_rotation(orientation) * DVec3::Y
}

/// Direction of the body's angular velocity in project planet-centered inertial
/// axes: the physical rotation axis used to measure orbital inclination.
///
/// The reflected solar mapping turns the IAU pole into the **negative** of the
/// rotation axis for a body with prograde IAU rotation. That is why
/// [`surface_velocity_in_planet_inertial`] negates the transformed ICRF angular
/// velocity, and why a local eastward launch here has an orbit normal along
/// `−planet_inertial_spin_axis`. Inclination is defined about the rotation axis
/// by the right-hand rule, so orbital elements and insertion checks must use
/// this vector, while the geometric pole remains the reference for the local
/// east/north basis. Falls back to the geometric pole when the catalog has no
/// usable angular velocity.
pub fn planet_inertial_rotation_axis(orientation: &BodyOrientation) -> DVec3 {
    let omega = orientation.angular_velocity_inertial_rad_s;
    if omega.is_finite() && omega.length_squared() > 0.0 {
        let axis = -icrf_j2000_to_solar_inertial(omega);
        if axis.length_squared() > 0.0 {
            return axis.normalize();
        }
    }
    planet_inertial_spin_axis(orientation)
}

/// Rotating body-fixed phase origin in the planet's equatorial plane. This is
/// the body's prime meridian mapped into inertial space; it is useful for
/// planet-relative phase but is **not** an inertial RAAN reference because it
/// rotates with the body at the planet's spin rate.
pub fn planet_equatorial_reference_x_axis(orientation: &BodyOrientation) -> DVec3 {
    body_fixed_to_planet_inertial_rotation(orientation) * DVec3::X
}

/// Fixed inertial reference direction for right ascension within a planet's
/// equatorial plane.
///
/// This projects the ICRF/J2000 `+X` direction onto the plane normal to the
/// physical rotation axis. It does not rotate with the body, so it is the
/// correct phase origin for inertial RAAN and argument of periapsis. Use
/// [`planet_inertial_rotation_axis`] as the reference normal together with
/// [`crate::domain::services::physics_orbital::orbital_elements_from_state_in_reflected_frame`].
pub fn inertial_equatorial_reference_x_axis(orientation: &BodyOrientation) -> DVec3 {
    let normal = planet_inertial_rotation_axis(orientation);
    for candidate in [DVec3::X, DVec3::Y, DVec3::Z] {
        let projected = candidate - normal * candidate.dot(normal);
        if projected.length_squared() > 1.0e-24 {
            return projected.normalize();
        }
    }
    // The rotation axis would have to be non-finite for every candidate to be
    // parallel. Keep a deterministic fallback without returning a body-fixed,
    // rotating axis (which would make RAAN time-dependent).
    DVec3::X
}

/// Local East-North-Up axes at a planet-centered inertial position.
///
/// The axes are expressed in the project's planet-centered inertial frame:
/// `up` is radial, `east` follows the rotating surface, and `north` points
/// toward the inertial spin axis. This is the sole local-horizontal basis for
/// flight guidance; it intentionally does not use render or body-frame state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanetInertialEnuBasis {
    pub east: DVec3,
    pub north: DVec3,
    pub up: DVec3,
}

/// Reasons a local planet-inertial ENU basis cannot be constructed safely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanetInertialEnuError {
    InvalidPosition,
    InvalidSpinAxis,
    PolarPosition,
}

/// Construct the planet-inertial ENU-like basis at `position_m`.
///
/// The solar-inertial axes are reflected relative to ICRF, so `up × spin`
/// gives the eastward direction used by [`surface_velocity_in_planet_inertial`].
/// At a pole east/north are undefined and this returns an explicit error rather
/// than selecting an arbitrary horizontal direction.
pub fn planet_inertial_enu_basis(
    position_m: DVec3,
    spin_axis: DVec3,
) -> Result<PlanetInertialEnuBasis, PlanetInertialEnuError> {
    if !position_m.is_finite() || position_m.length_squared() <= 1.0e-24 {
        return Err(PlanetInertialEnuError::InvalidPosition);
    }
    if !spin_axis.is_finite() || spin_axis.length_squared() <= 1.0e-24 {
        return Err(PlanetInertialEnuError::InvalidSpinAxis);
    }

    let up = position_m.normalize();
    let spin_axis = spin_axis.normalize();
    let east_unnormalized = up.cross(spin_axis);
    if east_unnormalized.length_squared() <= 1.0e-24 {
        return Err(PlanetInertialEnuError::PolarPosition);
    }
    let east = east_unnormalized.normalize();
    let north = east.cross(up).normalize();

    Ok(PlanetInertialEnuBasis { east, north, up })
}

/// Catalog spin approximation for presentation-only consumers that need
/// arbitrary historical or predicted epochs unavailable in the shared snapshot.
pub fn catalog_body_fixed_to_inertial_rotation(planet: &Planet, time_days: f64) -> DQuat {
    catalog_body_fixed_to_inertial_rotation_from_parameters(
        planet.axial_tilt_deg,
        planet.rotation_period_hours,
        time_days,
    )
}

/// Parameter form of [`catalog_body_fixed_to_inertial_rotation`] for
/// presentation proxies that retain only the body's spin parameters. A
/// negative `rotation_period_hours` is the catalog's retrograde-spin encoding:
/// it reverses the rotation sense rather than being rejected as invalid.
pub fn catalog_body_fixed_to_inertial_rotation_from_parameters(
    axial_tilt_deg: f32,
    rotation_period_hours: f32,
    time_days: f64,
) -> DQuat {
    let spin_rad = if rotation_period_hours.is_finite()
        && rotation_period_hours != 0.0
        && time_days.is_finite()
    {
        let spin = std::f64::consts::TAU * time_days * 24.0 / f64::from(rotation_period_hours);
        if spin.is_finite() {
            spin
        } else {
            0.0
        }
    } else {
        0.0
    };
    let tilt_rad = if axial_tilt_deg.is_finite() {
        f64::from(axial_tilt_deg).to_radians()
    } else {
        0.0
    };
    let tilt_rad = if tilt_rad.is_finite() { tilt_rad } else { 0.0 };
    let rotation = DQuat::from_rotation_z(tilt_rad) * DQuat::from_rotation_y(spin_rad);
    if rotation.is_finite() {
        rotation
    } else {
        DQuat::IDENTITY
    }
}

/// Convert a heliocentric J2000 ecliptic position from astronomical units to
/// the physical solar-inertial frame in meters. The application already maps
/// the ecliptic plane to X/Z and the north ecliptic pole to +Y, so no axis
/// rotation is required at this unit boundary.
pub fn heliocentric_au_to_solar_inertial_m(position_au: DVec3) -> DVec3 {
    position_au * AU_IN_METERS
}

/// Convert a heliocentric J2000 ecliptic velocity from AU/day to the physical
/// solar-inertial frame in meters per second.
pub fn heliocentric_au_per_day_to_solar_inertial_mps(velocity_au_per_day: DVec3) -> DVec3 {
    velocity_au_per_day * (AU_IN_METERS / 86_400.0)
}

// ---------------------------------------------------------------------------
// Local tangent (East-North-Up) frame
// ---------------------------------------------------------------------------

/// Local East-North-Up axes (east, north, up) in the project's **terrain
/// body-fixed** axes for a latitude/longitude.
///
/// The formula is the standard spherical-coordinate ENU triad; the caller's
/// latitude convention selects what `up` means on an ellipsoidal body:
///
/// - Given **terrain-radial (geocentric) latitude**, as produced by
///   [`geodetic_to_terrain_lat_lon`] or [`body_fixed_to_terrain_lat_lon`],
///   `up` is the radial direction from the body centre at that terrain point.
///   Pad headings on the radial terrain model use this convention.
/// - Given **reference-ellipsoid geodetic latitude**, the same vector
///   `(cos φ cos λ, sin φ, cos φ sin λ)` is exactly the ellipsoid's outward
///   normal at that latitude, and `east`/`north` are the geodetic tangent
///   directions. [`body_fixed_to_local_tangent`] uses this convention.
///
/// The ellipsoid normal and the geocentric radial direction of the same
/// surface point differ by up to ~0.19° on WGS-84 near 45°, so one point's
/// basis must not mix the two latitude conventions.
pub fn enu_basis(latitude_deg: f64, longitude_deg: f64) -> (DVec3, DVec3, DVec3) {
    if !latitude_deg.is_finite() || !longitude_deg.is_finite() {
        return (DVec3::ZERO, DVec3::ZERO, DVec3::ZERO);
    }
    let lat_rad = latitude_deg.to_radians();
    let lon_rad = longitude_deg.to_radians();
    let east = DVec3::new(-lon_rad.sin(), 0.0, lon_rad.cos());
    let north = DVec3::new(
        -lat_rad.sin() * lon_rad.cos(),
        lat_rad.cos(),
        -lat_rad.sin() * lon_rad.sin(),
    );
    let up = DVec3::new(
        lat_rad.cos() * lon_rad.cos(),
        lat_rad.sin(),
        lat_rad.cos() * lon_rad.sin(),
    );
    if east.is_finite() && north.is_finite() && up.is_finite() {
        (east, north, up)
    } else {
        (DVec3::ZERO, DVec3::ZERO, DVec3::ZERO)
    }
}

/// Outward unit normal of a radial terrain surface whose sea-level radius is
/// `base_radius_m + radial_height_m(lat, lon)`.
///
/// The terrain convention represents a height field as a radial offset from
/// the mean sphere at terrain-radial latitude/longitude. Where the datum's
/// radial height changes with latitude (WGS-84 ellipsoid offset), the local
/// surface normal is not radial: it follows the slope of that height field.
/// That tilt is small (~0.19° maximum) but matters at metre-scale contact
/// tests such as a floating recovery deck. Non-finite inputs or degenerate
/// gradients fail closed to the radial direction.
pub fn terrain_surface_normal_body_fixed(
    base_radius_m: f64,
    latitude_deg: f64,
    longitude_deg: f64,
    radial_height_m: impl Fn(f64, f64) -> f64,
) -> DVec3 {
    let (east, north, up) = enu_basis(latitude_deg, longitude_deg);
    if up.length_squared() <= 0.5
        || !base_radius_m.is_finite()
        || base_radius_m <= 0.0
        || latitude_deg.abs() >= 89.9
    {
        return up;
    }
    let latitude_rad = latitude_deg.to_radians();
    let step_rad = 1.0e-5_f64;
    let step_deg = step_rad.to_degrees();
    let radius_m = base_radius_m + radial_height_m(latitude_deg, longitude_deg);
    if !radius_m.is_finite() || radius_m <= 0.0 {
        return up;
    }
    let height_north_of_south = radial_height_m(latitude_deg + step_deg, longitude_deg)
        - radial_height_m(latitude_deg - step_deg, longitude_deg);
    let height_east_of_west = radial_height_m(latitude_deg, longitude_deg + step_deg)
        - radial_height_m(latitude_deg, longitude_deg - step_deg);
    if !height_north_of_south.is_finite() || !height_east_of_west.is_finite() {
        return up;
    }
    let cos_latitude = latitude_rad.cos();
    if cos_latitude.abs() <= 1.0e-9 {
        return up;
    }
    let d_h_d_lat = height_north_of_south / (2.0 * step_rad);
    let d_h_d_lon = height_east_of_west / (2.0 * step_rad);
    let normal = up * radius_m - north * d_h_d_lat - east * (d_h_d_lon / cos_latitude);
    if normal.is_finite() && normal.length_squared() > 1.0e-24 {
        normal.normalize()
    } else {
        up
    }
}

/// Convert a body-fixed position to local tangent meters relative to a
/// geodetic origin.
///
/// The basis is the reference-ellipsoid ENU frame: `up` is the outward
/// ellipsoid normal at the origin's geodetic latitude/longitude and
/// `east`/`north` are the geodetic tangent directions. For a spherical-datum
/// body this reduces to the radial spherical ENU frame. The geocentric radial
/// direction of the same ellipsoid point is not the normal (they differ by up
/// to ~0.19° on WGS-84 near 45°); terrain heights are radial offsets, while
/// this helper measures ellipsoid-normal local-tangent offsets. No current
/// flight consumer uses this helper; the launch stand uses the terrain surface
/// normal.
pub fn body_fixed_to_local_tangent(
    pos_bf: DVec3,
    origin: &LaunchSiteCoordinates,
    planet: &Planet,
) -> DVec3 {
    if !pos_bf.is_finite() || !valid_site_coordinates(origin) {
        return DVec3::ZERO;
    }
    let origin_bf = geodetic_to_body_fixed(origin, planet);
    let delta = pos_bf - origin_bf;
    let (east, north, up) = enu_basis(origin.latitude_deg, origin.longitude_deg);
    if !delta.is_finite() || enu_basis_is_zero(east, north, up) {
        return DVec3::ZERO;
    }
    let tangent = DVec3::new(east.dot(delta), north.dot(delta), up.dot(delta));
    if tangent.is_finite() {
        tangent
    } else {
        DVec3::ZERO
    }
}

fn enu_basis_is_zero(east: DVec3, north: DVec3, up: DVec3) -> bool {
    east.length_squared() <= 1.0e-24
        || north.length_squared() <= 1.0e-24
        || up.length_squared() <= 1.0e-24
}

/// Convert local tangent meters relative to a geodetic origin back to a
/// body-fixed position. Inverse of [`body_fixed_to_local_tangent`] in the same
/// reference-ellipsoid ENU frame.
pub fn local_tangent_to_body_fixed(
    enu: DVec3,
    origin: &LaunchSiteCoordinates,
    planet: &Planet,
) -> DVec3 {
    if !enu.is_finite() || !valid_site_coordinates(origin) {
        return DVec3::ZERO;
    }
    let origin_bf = geodetic_to_body_fixed(origin, planet);
    let (east, north, up) = enu_basis(origin.latitude_deg, origin.longitude_deg);
    if enu_basis_is_zero(east, north, up) {
        return DVec3::ZERO;
    }
    let position = origin_bf + east * enu.x + north * enu.y + up * enu.z;
    if position.is_finite() {
        position
    } else {
        DVec3::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::ephemeris::SpiceEphemeris;
    use crate::domain::services::planet_factory::PlanetFactory;

    fn earth() -> Planet {
        PlanetFactory::create_by_name("Earth").unwrap()
    }

    fn ksc() -> LaunchSiteCoordinates {
        LaunchSiteCoordinates::default()
    }

    fn test_orientation() -> BodyOrientation {
        BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "test-orientation".to_string(),
            DQuat::IDENTITY,
            DVec3::Z * (std::f64::consts::TAU / (23.934 * 3_600.0)),
        )
    }

    #[test]
    fn geodetic_round_trips_through_body_fixed() {
        let planet = earth();
        let site = ksc();
        let bf = geodetic_to_body_fixed(&site, &planet);
        let back = body_fixed_to_geodetic(bf, &planet).unwrap();
        assert!((back.latitude_deg - site.latitude_deg).abs() < 1e-4);
        assert!((back.longitude_deg - site.longitude_deg).abs() < 1e-4);
        assert!((back.altitude_m - site.altitude_m).abs() < 0.1);
    }

    #[test]
    fn body_fixed_round_trips_through_inertial() {
        let planet = earth();
        let orientation = test_orientation();
        let site = ksc();
        let bf = geodetic_to_body_fixed(&site, &planet);
        let pci = body_fixed_to_planet_inertial(bf, &orientation);
        let back = planet_inertial_to_body_fixed(pci, &orientation);
        assert!(
            (back - bf).length() < 1e-3,
            "round trip off by {}",
            (back - bf).length()
        );
    }

    #[test]
    fn icrf_j2000_rotation_preserves_length_and_maps_equatorial_y() {
        let converted = icrf_j2000_to_solar_inertial(DVec3::Y);

        assert!((converted.length() - 1.0).abs() < 1.0e-15);
        assert!(converted.x.abs() < 1.0e-15);
        assert!(converted.y < 0.0);
        assert!(converted.z > 0.0);
    }

    #[test]
    fn icrf_to_solar_inertial_is_an_improper_transform() {
        let x = icrf_j2000_to_solar_inertial(DVec3::X);
        let y = icrf_j2000_to_solar_inertial(DVec3::Y);
        let z = icrf_j2000_to_solar_inertial(DVec3::Z);
        let transform = DMat3::from_cols(x, y, z);

        assert!((transform.determinant() + 1.0).abs() < 1.0e-15);
        assert!((x.cross(y) + z).length() < 1.0e-15);
    }

    #[test]
    fn orientation_reference_axes_follow_iau_pole() {
        let orientation = test_orientation();
        let spin_axis = planet_inertial_spin_axis(&orientation);
        let reference_x = planet_equatorial_reference_x_axis(&orientation);

        assert!((spin_axis.length() - 1.0).abs() < 1e-12);
        assert!((reference_x.length() - 1.0).abs() < 1e-12);
        assert!(spin_axis.dot(reference_x).abs() < 1e-12);
        assert!((spin_axis - icrf_j2000_to_solar_inertial(DVec3::Z)).length() < 1e-12);
    }

    #[test]
    fn inertial_equatorial_reference_axis_does_not_rotate_with_the_body() {
        let orientation = BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "rotating-reference-test".to_string(),
            DQuat::from_rotation_z(0.7),
            DVec3::Z * (std::f64::consts::TAU / (23.934 * 3_600.0)),
        );
        let inertial = inertial_equatorial_reference_x_axis(&orientation);
        let body = planet_equatorial_reference_x_axis(&orientation);
        let rotation_axis = planet_inertial_rotation_axis(&orientation);

        assert!(inertial.dot(rotation_axis).abs() < 1.0e-12);
        assert!(inertial.dot(DVec3::X) > 0.999);
        assert!(
            (inertial - body).length() > 0.1,
            "the inertial reference must differ from the rotating prime meridian"
        );
    }

    #[test]
    fn degenerate_equatorial_reference_stays_inertial_when_the_pole_is_icrf_x() {
        // `planet_inertial_rotation_axis` is `-R(omega)`, so omega = -X gives a
        // physical rotation axis along project +X and forces the projection
        // fallback.
        let orientation = BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "degenerate-axis-test".to_string(),
            DQuat::from_rotation_z(0.7),
            -DVec3::X,
        );
        let next = BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "degenerate-axis-test".to_string(),
            DQuat::from_rotation_z(1.9),
            -DVec3::X,
        );

        let reference = inertial_equatorial_reference_x_axis(&orientation);
        let reference_after_spin = inertial_equatorial_reference_x_axis(&next);
        let rotation_axis = planet_inertial_rotation_axis(&orientation);

        assert!((rotation_axis - DVec3::X).length() < 1.0e-12);
        assert!(reference.dot(DVec3::X).abs() < 1.0e-12);
        assert!(
            (reference - reference_after_spin).length() < 1.0e-12,
            "the degenerate fallback must not rotate with the body"
        );
    }

    #[test]
    fn heliocentric_ephemeris_units_convert_to_physical_solar_inertial() {
        let position_m = heliocentric_au_to_solar_inertial_m(DVec3::new(1.0, -2.0, 0.5));
        let velocity_mps = heliocentric_au_per_day_to_solar_inertial_mps(DVec3::X);

        assert_eq!(
            position_m,
            DVec3::new(AU_IN_METERS, -2.0 * AU_IN_METERS, 0.5 * AU_IN_METERS)
        );
        assert!((velocity_mps.x - AU_IN_METERS / 86_400.0).abs() < 1e-9);
        assert_eq!(velocity_mps.y, 0.0);
        assert_eq!(velocity_mps.z, 0.0);
    }

    #[test]
    fn barycentric_states_derive_a_same_epoch_relative_state() {
        let epoch = TdbEpoch::j2000();
        let target = BodyState {
            target: NaifBodyId::EARTH,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::new(10.0, -5.0, 2.0),
            velocity_mps: DVec3::new(3.0, 4.0, -2.0),
        };
        let center = BodyState {
            target: NaifBodyId::SUN,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::new(1.0, -2.0, 8.0),
            velocity_mps: DVec3::new(1.0, -1.0, 0.5),
        };

        let relative = barycentric_to_relative_state(target, center).unwrap();
        assert_eq!(relative.center, NaifBodyId::SUN);
        assert_eq!(relative.position_m, DVec3::new(9.0, -3.0, -6.0));
        assert_eq!(relative.velocity_mps, DVec3::new(2.0, 5.0, -2.5));
    }

    #[test]
    fn third_body_states_subtract_at_one_epoch_before_flight_frame_rotation() {
        let epoch = TdbEpoch::j2000();
        let earth = BodyState {
            target: NaifBodyId::EARTH,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::new(-2.0e10, 1.2e11, 5.1e10),
            velocity_mps: DVec3::new(-29_000.0, -5_000.0, -2_000.0),
        };
        let moon = BodyState {
            target: NaifBodyId::MOON,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: earth.position_m + DVec3::new(3.8e8, -8.0e7, 1.2e8),
            velocity_mps: earth.velocity_mps + DVec3::new(400.0, 800.0, -250.0),
        };
        let sun = BodyState {
            target: NaifBodyId::SUN,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::new(2.0e8, -4.0e8, 1.0e8),
            velocity_mps: DVec3::new(12.0, -8.0, 3.0),
        };

        for third_body in [moon, sun] {
            let relative = barycentric_to_solar_inertial_state(third_body, earth).unwrap();

            assert_eq!(relative.center, NaifBodyId::EARTH);
            assert_eq!(relative.epoch, epoch);
            assert_eq!(
                relative.position_m,
                icrf_j2000_to_solar_inertial(third_body.position_m - earth.position_m)
            );
            assert_eq!(
                relative.velocity_mps,
                icrf_j2000_to_solar_inertial(third_body.velocity_mps - earth.velocity_mps)
            );
        }
    }

    #[test]
    fn relative_state_rejects_mixed_epochs() {
        let target = BodyState {
            target: NaifBodyId::EARTH,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch: TdbEpoch::j2000(),
            position_m: DVec3::ZERO,
            velocity_mps: DVec3::ZERO,
        };
        let center = BodyState {
            target: NaifBodyId::SUN,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch: TdbEpoch::from_seconds_since_j2000(1.0).unwrap(),
            position_m: DVec3::ZERO,
            velocity_mps: DVec3::ZERO,
        };

        assert_eq!(
            barycentric_to_relative_state(target, center),
            Err(RelativeStateError::EpochMismatch)
        );
    }

    #[test]
    fn local_tangent_round_trips() {
        let planet = earth();
        let origin = ksc();
        let site = LaunchSiteCoordinates::new(
            CelestialBodyId::earth(),
            origin.latitude_deg + 0.5,
            origin.longitude_deg + 1.0,
            origin.altitude_m + 1000.0,
        );
        let bf = geodetic_to_body_fixed(&site, &planet);
        let enu = body_fixed_to_local_tangent(bf, &origin, &planet);
        let bf_back = local_tangent_to_body_fixed(enu, &origin, &planet);
        assert!(
            (bf_back - bf).length() < 1e-3,
            "local tangent round trip off by {}",
            (bf_back - bf).length()
        );
        assert!(enu.y > 500.0, "expected positive northing, got {}", enu.y);
    }

    #[test]
    fn geodetic_local_tangent_up_is_the_reference_ellipsoid_normal() {
        let planet = earth();
        let latitude_deg = 45.0;
        let longitude_deg = 12.0;
        let origin =
            LaunchSiteCoordinates::new(CelestialBodyId::earth(), latitude_deg, longitude_deg, 0.0);
        let elevated = LaunchSiteCoordinates::new(
            CelestialBodyId::earth(),
            latitude_deg,
            longitude_deg,
            1_000.0,
        );
        let origin_bf = geodetic_to_body_fixed(&origin, &planet);
        let elevated_bf = geodetic_to_body_fixed(&elevated, &planet);

        // Altitude along the same geodetic normal maps to pure local up.
        let tangent = body_fixed_to_local_tangent(elevated_bf, &origin, &planet);
        assert!(
            tangent.x.abs() < 1e-6 && tangent.y.abs() < 1e-6,
            "ellipsoid-normal altitude leaked into the tangent plane: {tangent:?}"
        );
        assert!(
            (tangent.z - 1_000.0).abs() < 1e-6,
            "expected 1000 m of up, got {}",
            tangent.z
        );
        let reconstructed = local_tangent_to_body_fixed(tangent, &origin, &planet);
        assert!((reconstructed - elevated_bf).length() < 1e-6);

        // Given geodetic latitude, `enu_basis` is this same ellipsoid-normal
        // triad: up is (cos phi cos lambda, sin phi, cos phi sin lambda).
        let (east, north, up) = enu_basis(latitude_deg, longitude_deg);
        let lat = latitude_deg.to_radians();
        let lon = longitude_deg.to_radians();
        let ellipsoid_normal = DVec3::new(lat.cos() * lon.cos(), lat.sin(), lat.cos() * lon.sin());
        assert!((up - ellipsoid_normal).length() < 1e-15);
        assert!(east.dot(north).abs() < 1e-15);
        assert!(east.dot(up).abs() < 1e-15);
        assert!(north.dot(up).abs() < 1e-15);

        // It is not the geocentric radial direction of the surface point.
        let radial = origin_bf.normalize();
        let normal_to_radial_deg = up.dot(radial).clamp(-1.0, 1.0).acos().to_degrees();
        assert!(
            (normal_to_radial_deg - 0.192_42).abs() < 0.001,
            "WGS-84 normal-to-radial angle at 45° was {normal_to_radial_deg}"
        );

        // With a terrain-radial latitude the same formula is radial from the
        // body centre, matching the terrain point direction.
        let (_, _, terrain_up) = enu_basis(30.0, -40.0);
        assert!(
            (terrain_up - terrain_lat_lon_to_body_fixed(30.0, -40.0)).length() < 1e-15,
            "terrain-radial latitude must produce the radial up direction"
        );
    }

    #[test]
    fn ksc_maps_consistently_to_earth_body_fixed() {
        let planet = earth();
        let orientation = test_orientation();
        let site = ksc();
        let bf = geodetic_to_body_fixed(&site, &planet);

        let flattening = 1.0 / WGS84_INVERSE_FLATTENING;
        let semi_minor_axis_m = WGS84_SEMI_MAJOR_AXIS_M * (1.0 - flattening);
        assert!(bf.length() > semi_minor_axis_m, "radius {}", bf.length());
        assert!(bf.length() < WGS84_SEMI_MAJOR_AXIS_M + 10.0);

        // The WGS-84 inverse returns the original geodetic latitude and longitude.
        let back = body_fixed_to_geodetic(bf, &planet).unwrap();
        assert!((back.latitude_deg - site.latitude_deg).abs() < 1e-4);
        assert!((back.longitude_deg - site.longitude_deg).abs() < 1e-4);

        // Kernel orientation moves the site in inertial space but preserves its radius.
        let pci = body_fixed_to_planet_inertial(bf, &orientation);
        assert!((pci - bf).length() > 1.0, "rotation did not move the site");
        assert!(
            (pci.length() - bf.length()).abs() < 1.0,
            "rotation changed the radius"
        );
    }

    #[test]
    fn earth_uses_wgs84_axes_and_polar_radius() {
        let planet = earth();
        let equator = LaunchSiteCoordinates::new(CelestialBodyId::earth(), 0.0, 0.0, 0.0);
        let north_pole = LaunchSiteCoordinates::new(CelestialBodyId::earth(), 90.0, 0.0, 0.0);

        assert_eq!(geodetic_datum(&planet), GeodeticDatum::Wgs84);
        assert!(
            (geodetic_to_body_fixed(&equator, &planet).x - WGS84_SEMI_MAJOR_AXIS_M).abs() < 1e-6
        );
        assert!(
            (geodetic_to_body_fixed(&north_pole, &planet).y
                - WGS84_SEMI_MAJOR_AXIS_M * (1.0 - 1.0 / WGS84_INVERSE_FLATTENING))
                .abs()
                < 1e-6
        );
    }

    #[test]
    fn wgs84_launch_sites_map_to_the_terrain_radial_coordinates() {
        let planet = earth();
        let surface_site = ksc();
        let elevated_site = LaunchSiteCoordinates::new(
            CelestialBodyId::earth(),
            surface_site.latitude_deg,
            surface_site.longitude_deg,
            1_000.0,
        );

        let surface_coordinates = geodetic_to_terrain_lat_lon(&surface_site, &planet);
        let elevated_coordinates = geodetic_to_terrain_lat_lon(&elevated_site, &planet);

        assert!(
            (surface_coordinates.0 - surface_site.latitude_deg).abs() > 0.1,
            "WGS-84 geodetic latitude must not be used directly for radial terrain sampling"
        );
        assert!((surface_coordinates.1 - surface_site.longitude_deg).abs() < 1e-9);
        assert_eq!(surface_coordinates, elevated_coordinates);
        let datum_surface_site = LaunchSiteCoordinates::new(
            surface_site.planet_id.clone(),
            surface_site.latitude_deg,
            surface_site.longitude_deg,
            0.0,
        );
        assert_eq!(
            surface_coordinates,
            body_fixed_to_terrain_lat_lon(geodetic_to_body_fixed(&datum_surface_site, &planet))
        );
    }

    #[test]
    fn non_earth_bodies_without_ellipsoid_retain_spherical_geodesy() {
        // Venus is spherical within the quoted fact-sheet precision.
        let venus = PlanetFactory::create_by_name("Venus").unwrap();
        let site = LaunchSiteCoordinates::new(
            CelestialBodyId::new("Venus".to_string()).unwrap(),
            30.0,
            45.0,
            100.0,
        );
        let position = geodetic_to_body_fixed(&site, &venus);

        assert_eq!(
            geodetic_datum(&venus),
            GeodeticDatum::Spherical {
                radius_m: planet_radius_m(&venus)
            }
        );
        assert!((position.length() - (planet_radius_m(&venus) + 100.0)).abs() < 1e-6);
        let back = body_fixed_to_geodetic(position, &venus).unwrap();
        assert!((back.latitude_deg - site.latitude_deg).abs() < 1e-4);
        assert!((back.longitude_deg - site.longitude_deg).abs() < 1e-4);
        assert!((back.altitude_m - site.altitude_m).abs() < 1e-3);
    }

    #[test]
    fn catalog_ellipsoids_drive_non_earth_geodetic_conversion() {
        let mars = PlanetFactory::create_by_name("Mars").unwrap();
        let datum = geodetic_datum(&mars);
        let GeodeticDatum::Ellipsoid {
            semi_major_axis_m,
            inverse_flattening,
        } = datum
        else {
            panic!("Mars must use its catalog ellipsoid");
        };
        assert!((semi_major_axis_m - 3_396_200.0).abs() < 1.0e-6);
        assert!((inverse_flattening - 1.0 / 0.00589).abs() < 1.0e-6);

        let site = LaunchSiteCoordinates::new(
            CelestialBodyId::new("Mars".to_string()).unwrap(),
            0.0,
            0.0,
            1_000.0,
        );
        let position = geodetic_to_body_fixed(&site, &mars);
        assert!(
            (position.length() - (semi_major_axis_m + 1_000.0)).abs() < 1.0e-6,
            "equatorial Mars radius must be the catalog equatorial radius"
        );
        let back = body_fixed_to_geodetic(position, &mars).unwrap();
        assert!((back.latitude_deg - site.latitude_deg).abs() < 1.0e-4);
        assert!((back.longitude_deg - site.longitude_deg).abs() < 1.0e-4);
        assert!((back.altitude_m - site.altitude_m).abs() < 0.1);

        // Jupiter/Saturn/Uranus/Neptune are also ellipsoid-declared.
        for name in [
            "Mercury", "Mars", "Jupiter", "Saturn", "Uranus", "Neptune", "Moon",
        ] {
            let planet = PlanetFactory::create_by_name(name).unwrap();
            assert!(matches!(
                geodetic_datum(&planet),
                GeodeticDatum::Ellipsoid { .. }
            ));
        }
    }

    #[test]
    fn terrain_surface_normal_tilts_with_the_radial_height_gradient() {
        let base_radius = 6_371_000.0;
        let constant = terrain_surface_normal_body_fixed(base_radius, 25.5, -88.5, |_, _| 0.0);
        let (_, _, radial) = enu_basis(25.5, -88.5);
        assert!((constant - radial).length() < 1e-12);
        // WGS-84-like north-decreasing radial offset tilts the normal poleward.
        let tilted = terrain_surface_normal_body_fixed(base_radius, 25.5, -88.5, |lat, _| {
            -20_000.0 * lat.to_radians().sin().powi(2)
        });
        let (_, north, _) = enu_basis(25.5, -88.5);
        assert!(tilted.dot(north) > 0.0);
        assert!((tilted.length() - 1.0).abs() < 1e-12);
        let (_, south_north, _) = enu_basis(-25.5, -88.5);
        let tilted_south =
            terrain_surface_normal_body_fixed(base_radius, -25.5, -88.5, |lat, _| {
                -20_000.0 * lat.to_radians().sin().powi(2)
            });
        assert!(tilted_south.dot(south_north) < 0.0);
        // Degenerate inputs fail closed to the radial direction.
        assert!(
            (terrain_surface_normal_body_fixed(0.0, 25.5, -88.5, |_, _| 0.0) - radial).length()
                < 1e-12
        );
        assert!(
            terrain_surface_normal_body_fixed(base_radius, 25.5, -88.5, |_, _| f64::NAN)
                .is_finite()
        );
    }

    #[test]
    fn enu_basis_is_orthonormal() {
        let (east, north, up) = enu_basis(28.6084, -80.6043);
        assert!(east.dot(north).abs() < 1e-12);
        assert!(east.dot(up).abs() < 1e-12);
        assert!(north.dot(up).abs() < 1e-12);
        for v in [east, north, up] {
            assert!((v.length() - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn earth_surface_velocity_matches_omega_cross_r() {
        let planet = earth();
        let orientation = test_orientation();
        let pos_pci =
            body_fixed_to_planet_inertial(geodetic_to_body_fixed(&ksc(), &planet), &orientation);
        let velocity = surface_velocity_in_planet_inertial(pos_pci, &orientation);
        let expected = orientation.angular_velocity_inertial_rad_s.length()
            * planet_radius_m(&planet)
            * ksc().latitude_deg.to_radians().cos();
        assert!((velocity.length() - expected).abs() < 1.0);
        assert!(velocity.dot(pos_pci).abs() < 1e-5 * pos_pci.length());
    }

    /// Presentation orientation is the fixed-step snapshot rotated about the
    /// body's own angular velocity. It must agree exactly at the snapshot and
    /// compose back to the identity when the offset is undone.
    #[test]
    fn presentation_rotation_offset_is_a_rigid_time_shift() {
        let orientation = test_orientation();
        let current = body_fixed_to_planet_inertial_rotation(&orientation);
        assert!(
            (body_fixed_to_planet_inertial_rotation_at(&orientation, 0.0) - current).length()
                < 1e-12
        );

        let speed = planet_inertial_angular_velocity(&orientation).length();
        let period_s = std::f64::consts::TAU / speed;
        let offset_s = -period_s * 0.25;
        let at = body_fixed_to_planet_inertial_rotation_at(&orientation, offset_s);
        let expected = DQuat::from_axis_angle(
            planet_inertial_angular_velocity(&orientation) / speed,
            speed * offset_s,
        ) * current;
        assert!(
            (at - expected).length() < 1e-12,
            "presentation rotation must be a rotation about the body's angular velocity"
        );

        let restore = DQuat::from_axis_angle(
            planet_inertial_angular_velocity(&orientation) / speed,
            -speed * offset_s,
        ) * at;
        assert!(
            (restore - current).length() < 1e-10,
            "the opposite time shift must restore the snapshot orientation"
        );
    }

    #[test]
    fn rotation_axis_matches_the_surface_velocity_sense() {
        let planet = earth();
        let orientation = test_orientation();
        let axis = planet_inertial_rotation_axis(&orientation);
        let pole = planet_inertial_spin_axis(&orientation);

        // The reflected solar frame puts a prograde IAU rotation about -pole.
        assert!((axis + pole).length() < 1e-12);
        // Every surface point moves about that axis: v = |omega| * (axis x r).
        let pos_pci =
            body_fixed_to_planet_inertial(geodetic_to_body_fixed(&ksc(), &planet), &orientation);
        let velocity = surface_velocity_in_planet_inertial(pos_pci, &orientation);
        let expected = axis.cross(pos_pci) * orientation.angular_velocity_inertial_rad_s.length();
        assert!(
            (velocity - expected).length() < 1e-9,
            "surface velocity must follow the rotation axis"
        );
    }

    #[test]
    fn inclination_is_measured_about_the_rotation_axis() {
        let planet = earth();
        let orientation = test_orientation();
        let pole = planet_inertial_spin_axis(&orientation);
        let axis = planet_inertial_rotation_axis(&orientation);
        let reference_x = planet_equatorial_reference_x_axis(&orientation);
        let radius_m = planet_radius_m(&planet) + 200_000.0;
        let position = reference_x * radius_m;

        // A circular, equatorial, prograde orbit: v = axis x r.
        let speed = (planet.mass_kg * crate::domain::services::gravity::GRAVITATIONAL_CONSTANT
            / radius_m)
            .sqrt();
        let velocity = axis.cross(position).normalize() * speed;
        let mu = planet.mass_kg * crate::domain::services::gravity::GRAVITATIONAL_CONSTANT;

        use crate::domain::services::physics_orbital::orbital_elements_from_state_in_reference_frame;
        let prograde = orbital_elements_from_state_in_reference_frame(
            position,
            velocity,
            mu,
            axis,
            reference_x,
        );
        let about_pole = orbital_elements_from_state_in_reference_frame(
            position,
            velocity,
            mu,
            pole,
            reference_x,
        );
        assert!(
            prograde.inclination_rad.to_degrees().abs() < 1e-9,
            "prograde equatorial orbit must read 0 deg, got {}",
            prograde.inclination_rad.to_degrees()
        );
        assert!(
            (about_pole.inclination_rad.to_degrees() - 180.0).abs() < 1e-9,
            "the geometric pole is the wrong inclination reference"
        );
    }

    #[test]
    fn inclined_pck_pole_keeps_angular_velocity_in_inertial_axes() {
        // Every pseudovector test above uses an identity body-fixed rotation, so
        // body-fixed and inertial components coincide and a frame mix-up stays
        // invisible. Mars is inclined by 52.9 degrees, which separates them.
        // Values come from the pinned mars_iau2000_v1.tpc override:
        //   BODY499_POLE_RA  = (317.68143, -0.1061, 0)      deg, deg/century
        //   BODY499_POLE_DEC = ( 52.88650, -0.0609, 0)      deg, deg/century
        //   BODY499_PM       = (176.630, 350.89198226)      deg, deg/day
        const POLE_RA_DEG: f64 = 317.681_43;
        const POLE_DEC_DEG: f64 = 52.886_50;
        const SPIN_DEG_PER_DAY: f64 = 350.891_982_26;

        let ephemeris = SpiceEphemeris::load("assets/configs/ephemeris/de440.ron").unwrap();
        let orientation = ephemeris
            .orientation(NaifBodyId::MARS_BARYCENTER, TdbEpoch::j2000())
            .unwrap();

        let ra = POLE_RA_DEG.to_radians();
        let dec = POLE_DEC_DEG.to_radians();
        let pole_icrf = DVec3::new(dec.cos() * ra.cos(), dec.cos() * ra.sin(), dec.sin());

        // The IAU +Z body axis is the pole, so body-fixed -> inertial carries
        // +Z onto the published pole direction. This also proves the override's
        // numbers are in effect, not merely recorded in provenance.
        let pole_from_orientation = orientation.body_fixed_to_inertial * DVec3::Z;
        assert!(
            (pole_from_orientation - pole_icrf).length() < 1.0e-6,
            "Mars body-fixed +Z must map onto the published pole, off by {} rad",
            (pole_from_orientation - pole_icrf).length()
        );

        // Angular velocity is documented as ICRF components, so it must point
        // along the pole rather than along body-fixed +Z.
        let omega = orientation.angular_velocity_inertial_rad_s;
        let expected_rate_rad_s = SPIN_DEG_PER_DAY.to_radians() / 86_400.0;
        assert!(
            (omega.length() - expected_rate_rad_s).abs() < expected_rate_rad_s * 1.0e-6,
            "angular-velocity magnitude {:?} rad/s differs from the IAU2000 rate {:?} rad/s \
             (components {:?})",
            omega.length(),
            expected_rate_rad_s,
            omega.to_array()
        );
        assert!(
            (omega.normalize() - pole_icrf).length() < 1.0e-6,
            "angular velocity must be expressed in inertial axes, not body-fixed axes"
        );

        // Independent of how ANISE derives the derivative, the orientation
        // itself must advance by one sidereal rotation per day. This is the
        // assertion that catches a discarded prime meridian: the pole test and a
        // zero angular velocity can both pass while the planet never turns.
        let next = ephemeris
            .orientation(
                NaifBodyId::MARS_BARYCENTER,
                TdbEpoch::from_seconds_since_j2000(86_400.0).unwrap(),
            )
            .unwrap();
        let meridian_now = orientation.body_fixed_to_inertial * DVec3::X;
        let meridian_next = next.body_fixed_to_inertial * DVec3::X;
        let swept_rad = meridian_now
            .cross(meridian_next)
            .dot(pole_icrf)
            .atan2(meridian_now.dot(meridian_next))
            .rem_euclid(std::f64::consts::TAU);
        assert!(
            (swept_rad - SPIN_DEG_PER_DAY.to_radians()).abs() < 1.0e-4,
            "one day must sweep Mars' prime meridian through {} rad, swept {} rad",
            SPIN_DEG_PER_DAY.to_radians(),
            swept_rad
        );

        // The reflected solar frame turns the pole into the rotation axis's
        // negative; the inclination reference must follow the same rule.
        let rotation_axis = planet_inertial_rotation_axis(&orientation);
        let expected_axis = -icrf_j2000_to_solar_inertial(pole_icrf);
        assert!((rotation_axis - expected_axis).length() < 1.0e-6);
    }

    #[test]
    fn terrain_axes_cross_the_explicit_iau_boundary() {
        let planet = earth();
        let site = ksc();
        let terrain = geodetic_to_body_fixed(&site, &planet);
        let iau = terrain_body_fixed_to_iau_body_fixed(terrain);

        assert_eq!(iau, DVec3::new(terrain.x, terrain.z, terrain.y));
        assert_eq!(iau_body_fixed_to_terrain_body_fixed(iau), terrain);
    }

    #[test]
    fn pck_de440_j2000_preserves_earth_orientation_launch_site_and_sun_azimuth() {
        // Recorded from the manifest-pinned NAIF pck00011.tpc and DE440s.bsp
        // kernels at JD TDB 2451545.0. Task 7 will add independently generated
        // external reference cases; this guards the shared frame boundary now.
        let ephemeris = SpiceEphemeris::load("assets/configs/ephemeris/de440.ron").unwrap();
        let epoch = TdbEpoch::j2000();
        let orientation = ephemeris.orientation(NaifBodyId::EARTH, epoch).unwrap();
        let earth_state = ephemeris
            .state(
                NaifBodyId::EARTH,
                NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
                epoch,
            )
            .unwrap();
        let sun_state = ephemeris
            .state(NaifBodyId::SUN, NaifBodyId::SOLAR_SYSTEM_BARYCENTER, epoch)
            .unwrap();
        let planet = earth();
        let site = ksc();
        let site_bf = geodetic_to_body_fixed(&site, &planet);
        let site_pci = body_fixed_to_planet_inertial(site_bf, &orientation);
        let sun_pci = icrf_j2000_to_solar_inertial(sun_state.position_m - earth_state.position_m);
        let sun_bf = planet_inertial_to_body_fixed(sun_pci.normalize(), &orientation);
        let (east, north, up) = enu_basis(site.latitude_deg, site.longitude_deg);
        let azimuth_deg = east
            .dot(sun_bf)
            .atan2(north.dot(sun_bf))
            .to_degrees()
            .rem_euclid(360.0);
        let altitude_deg = up.dot(sun_bf).asin().to_degrees();
        let prime_meridian_icrf = orientation.body_fixed_to_inertial * DVec3::X;
        let prime_meridian_angle_deg = prime_meridian_icrf
            .y
            .atan2(prime_meridian_icrf.x)
            .to_degrees()
            .rem_euclid(360.0);

        let expected_orientation = DQuat::from_xyzw(
            -1.068_819_057_268_670_1e-15,
            1.277_092_378_309_780_7e-15,
            0.641_804_414_405_553,
            0.766_868_367_876_485_9,
        );
        assert!(
            orientation
                .inertial_to_body_fixed
                .dot(expected_orientation)
                .abs()
                > 1.0 - 1.0e-14
        );
        assert!((prime_meridian_angle_deg - 280.146_995_789_738).abs() < 1.0e-9);

        // Values use the f64 site coordinates (the old expected values came
        // from the previous f32-rounded site record).
        assert!(
            site_bf.distance(DVec3::new(
                910_919.272_777_669,
                3_032_338.223_738_06,
                -5_531_170.824_117_619,
            )) < 1.0e-6
        );
        assert!(
            site_pci.distance(DVec3::new(
                -5_284_177.360_398_231,
                3_526_405.162_354_436,
                -510_525.185_476_143_4,
            )) < 1.0e-6
        );
        assert!((azimuth_deg - 114.049_371_585_521_36).abs() < 1.0e-9);
        assert!((altitude_deg - -4.111_887_476_383_039).abs() < 1.0e-9);

        let round_trip_bf = planet_inertial_to_body_fixed(site_pci, &orientation);
        assert!(round_trip_bf.distance(site_bf) < 1.0e-6);
        let round_trip_site = body_fixed_to_geodetic(round_trip_bf, &planet).unwrap();
        assert!((round_trip_site.latitude_deg - site.latitude_deg).abs() < 1.0e-4);
        assert!((round_trip_site.longitude_deg - site.longitude_deg).abs() < 1e-4);
        assert!((round_trip_site.altitude_m - site.altitude_m).abs() < 0.1);
    }

    #[test]
    fn general_ellipsoid_datum_matches_wgs84_and_round_trips() {
        let planet = earth();
        let site = ksc();
        let wgs84 = geodetic_to_body_fixed(&site, &planet);
        let explicit_datum = GeodeticDatum::Ellipsoid {
            semi_major_axis_m: WGS84_SEMI_MAJOR_AXIS_M,
            inverse_flattening: WGS84_INVERSE_FLATTENING,
        };
        let explicit = geodetic_to_body_fixed_in_datum(&site, explicit_datum);
        assert!((wgs84 - explicit).length() < 1.0e-9);

        let back =
            body_fixed_to_geodetic_in_datum(explicit, &CelestialBodyId::earth(), explicit_datum)
                .unwrap();
        assert!((back.latitude_deg - site.latitude_deg).abs() < 1.0e-4);
        assert!((back.longitude_deg - site.longitude_deg).abs() < 1.0e-4);
        assert!((back.altitude_m - site.altitude_m).abs() < 0.1);

        // Synthetic parameters only: prove the general ellipsoid path without
        // claiming a planetary reference frame.
        let synthetic = GeodeticDatum::Ellipsoid {
            semi_major_axis_m: 6_500_000.0,
            inverse_flattening: 200.0,
        };
        let site = LaunchSiteCoordinates::new(CelestialBodyId::earth(), 35.0, 140.0, 1_200.0);
        let position = geodetic_to_body_fixed_in_datum(&site, synthetic);
        let recovered =
            body_fixed_to_geodetic_in_datum(position, &CelestialBodyId::earth(), synthetic)
                .unwrap();
        assert!((recovered.latitude_deg - site.latitude_deg).abs() < 1.0e-4);
        assert!((recovered.longitude_deg - site.longitude_deg).abs() < 1.0e-4);
        assert!((recovered.altitude_m - site.altitude_m).abs() < 0.1);

        let invalid = GeodeticDatum::Ellipsoid {
            semi_major_axis_m: 6_500_000.0,
            inverse_flattening: 0.5,
        };
        assert!(geodetic_to_body_fixed_in_datum(&site, invalid).is_finite());
    }

    #[test]
    fn catalog_spin_parameter_form_matches_the_planet_form() {
        let planet = earth();
        let time_days = 123.456;
        let from_planet = catalog_body_fixed_to_inertial_rotation(&planet, time_days);
        let from_parameters = catalog_body_fixed_to_inertial_rotation_from_parameters(
            planet.axial_tilt_deg,
            planet.rotation_period_hours,
            time_days,
        );
        assert!((from_planet - from_parameters).length() < 1.0e-15);
    }

    #[test]
    fn catalog_fallback_spin_honours_a_retrograde_negative_period() {
        let time_days = 0.25; // quarter of a 24-hour rotation
        let prograde =
            catalog_body_fixed_to_inertial_rotation_from_parameters(0.0, 24.0, time_days);
        let retrograde =
            catalog_body_fixed_to_inertial_rotation_from_parameters(0.0, -24.0, time_days);
        let expected_prograde = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
        let expected_retrograde = DQuat::from_rotation_y(-std::f64::consts::FRAC_PI_2);
        assert!((prograde - expected_prograde).length() < 1.0e-12);
        assert!(
            (retrograde - expected_retrograde).length() < 1.0e-12,
            "a negative rotation period must spin retrograde, got {retrograde:?}"
        );
        assert!(
            (retrograde - prograde).length() > 0.1,
            "retrograde and prograde spins must differ"
        );
        assert!(
            (catalog_body_fixed_to_inertial_rotation_from_parameters(0.0, 0.0, time_days)
                - DQuat::IDENTITY)
                .length()
                < 1.0e-12
        );
    }

    #[test]
    fn invalid_ellipsoid_offset_latitude_is_zero_and_origin_is_rejected() {
        let mean_radius_m = 6_371_000.0;
        assert_eq!(wgs84_mean_sphere_offset_m(f64::NAN, mean_radius_m), 0.0);
        assert_eq!(
            wgs84_mean_sphere_offset_m(f64::INFINITY, mean_radius_m),
            0.0
        );
        assert_eq!(
            ellipsoid_mean_sphere_offset_m(
                f64::NAN,
                WGS84_SEMI_MAJOR_AXIS_M,
                WGS84_INVERSE_FLATTENING,
                mean_radius_m,
            ),
            0.0
        );
        assert_eq!(
            ellipsoid_mean_sphere_offset_m(0.0, f64::NAN, 298.0, mean_radius_m),
            0.0
        );

        let planet = earth();
        assert!(matches!(
            body_fixed_to_geodetic(DVec3::ZERO, &planet),
            Err(GeodeticConversionError::InvalidBodyFixedPosition)
        ));
        assert!(matches!(
            body_fixed_to_geodetic(DVec3::new(f64::NAN, 0.0, 0.0), &planet),
            Err(GeodeticConversionError::InvalidBodyFixedPosition)
        ));
    }

    #[test]
    fn terrain_site_radius_uses_mean_radius_plus_terrain_offset() {
        let planet = earth();
        let site =
            LaunchSiteCoordinates::new(CelestialBodyId::earth(), 28.5721, -80.6480, 2_235.16);
        let position = terrain_site_to_body_fixed(&site, &planet);
        assert!((position.length() - (planet_radius_m(&planet) + site.altitude_m)).abs() < 1.0e-6);
    }

    #[test]
    fn fixed_j2000_ecliptic_map_round_trips_and_maps_ecliptic_north() {
        let ecliptic_north_icrf =
            DVec3::new(0.0, -J2000_OBLIQUITY_RAD.sin(), J2000_OBLIQUITY_RAD.cos());
        assert!((icrf_j2000_to_solar_inertial(ecliptic_north_icrf) - DVec3::Y).length() < 1.0e-15);
        assert!((solar_inertial_to_icrf_j2000(DVec3::Y) - ecliptic_north_icrf).length() < 1.0e-15);

        let vector_icrf = DVec3::new(1.0e11, -2.0e10, 3.0e10);
        let round_trip = solar_inertial_to_icrf_j2000(icrf_j2000_to_solar_inertial(vector_icrf));
        assert!(
            (round_trip - vector_icrf).length() < 1.0e-4,
            "inverse mismatch {} m at 1 AU scale",
            (round_trip - vector_icrf).length()
        );
    }

    #[test]
    fn terrain_radial_and_ellipsoid_normal_altitudes_separate_horizontally() {
        let planet = earth();
        let geodetic_latitude_deg = 45.0;
        let longitude_deg = 0.0;
        let surface_site = LaunchSiteCoordinates::new(
            CelestialBodyId::earth(),
            geodetic_latitude_deg,
            longitude_deg,
            0.0,
        );
        let surface_bf = geodetic_to_body_fixed(&surface_site, &planet);
        let (terrain_latitude_deg, _) = body_fixed_to_terrain_lat_lon(surface_bf);
        let ellipsoid_radius_m =
            wgs84_ellipsoid_radius_at_geocentric_latitude_m(terrain_latitude_deg);
        let altitude_m = 10_000.0;

        // Terrain places height radially from the mean sphere; the pure
        // geodetic conversion places ellipsoidal height along the WGS-84
        // normal. Build both representing the same altitude above the same
        // ellipsoid surface point.
        let terrain_site = LaunchSiteCoordinates::new(
            CelestialBodyId::earth(),
            geodetic_latitude_deg,
            longitude_deg,
            ellipsoid_radius_m + altitude_m - planet_radius_m(&planet),
        );
        let radial = terrain_site_to_body_fixed(&terrain_site, &planet);
        let normal_site = LaunchSiteCoordinates::new(
            CelestialBodyId::earth(),
            geodetic_latitude_deg,
            longitude_deg,
            altitude_m,
        );
        let normal = geodetic_to_body_fixed(&normal_site, &planet);

        assert!(
            (radial.normalize() - surface_bf.normalize()).length() < 1.0e-15,
            "terrain altitude must only scale the terrain-radial direction"
        );
        let delta = radial - normal;
        let radial_component = delta.dot(radial.normalize());
        let horizontal_m = (delta - radial.normalize() * radial_component).length();
        assert!(
            (horizontal_m - 33.584).abs() < 0.05,
            "radial vs normal horizontal offset at 10 km was {horizontal_m} m"
        );
    }

    #[test]
    fn wgs84_geocentric_radius_and_mean_sphere_offset_are_consistent() {
        let equatorial_radius_m = wgs84_ellipsoid_radius_at_geocentric_latitude_m(0.0);
        let polar_radius_m = wgs84_ellipsoid_radius_at_geocentric_latitude_m(90.0);
        assert!((equatorial_radius_m - WGS84_SEMI_MAJOR_AXIS_M).abs() < 1.0e-6);
        assert!((polar_radius_m - WGS84_SEMI_MINOR_AXIS_M).abs() < 1.0e-6);

        const MEAN_RADIUS_M: f64 = 6_371_000.0;
        // The terrain source samples by body-fixed direction, so the KSC
        // latitude in this function is the geocentric latitude of the WGS-84
        // site, not the geodetic latitude.
        let ksc_latitude_deg = 28.446_918_38;
        let ksc_offset_m = wgs84_mean_sphere_offset_m(ksc_latitude_deg, MEAN_RADIUS_M);
        assert!(
            (ksc_offset_m - 2_265.803_48).abs() < 1.0e-3,
            "KSC mean-sphere offset was {ksc_offset_m} m"
        );

        // A mean-radius terrain height plus this offset is the WGS-84 surface.
        let ellipsoidal_height_m = -30.643_237_5;
        let terrain_height_m = ellipsoidal_height_m + ksc_offset_m;
        assert!(
            (MEAN_RADIUS_M + terrain_height_m
                - (wgs84_ellipsoid_radius_at_geocentric_latitude_m(ksc_latitude_deg)
                    + ellipsoidal_height_m))
                .abs()
                < 1.0e-6
        );

        let (minimum_m, maximum_m) = wgs84_mean_sphere_offset_bounds_m(MEAN_RADIUS_M);
        assert!((maximum_m - 7_137.0).abs() < 1.0e-6);
        assert!((minimum_m + 14_247.685_754_8).abs() < 1.0e-3);
        assert!(minimum_m <= ksc_offset_m && ksc_offset_m <= maximum_m);
    }
    #[test]
    fn non_finite_reference_frame_inputs_fail_closed() {
        let planet = earth();
        let valid_site = ksc();
        let invalid_sites = [
            LaunchSiteCoordinates {
                latitude_deg: f64::NAN,
                ..valid_site.clone()
            },
            LaunchSiteCoordinates {
                longitude_deg: f64::INFINITY,
                ..valid_site.clone()
            },
            LaunchSiteCoordinates {
                altitude_m: f64::NEG_INFINITY,
                ..valid_site.clone()
            },
            LaunchSiteCoordinates {
                latitude_deg: 91.0,
                ..valid_site.clone()
            },
        ];
        for site in invalid_sites {
            assert_eq!(geodetic_to_body_fixed(&site, &planet), DVec3::ZERO);
            assert_eq!(
                geodetic_to_body_fixed_in_datum(&site, GeodeticDatum::Wgs84),
                DVec3::ZERO
            );
            assert_eq!(terrain_site_to_body_fixed(&site, &planet), DVec3::ZERO);
            assert_eq!(geodetic_to_terrain_lat_lon(&site, &planet), (0.0, 0.0));
            assert_eq!(
                body_fixed_to_local_tangent(DVec3::X * 7.0e6, &site, &planet),
                DVec3::ZERO
            );
            assert_eq!(
                local_tangent_to_body_fixed(DVec3::X, &site, &planet),
                DVec3::ZERO
            );
        }

        // Invalid explicit spherical parameters fall back to a finite unit
        // sphere instead of producing NaN coordinates.
        let bad_sphere = GeodeticDatum::Spherical { radius_m: f64::NAN };
        let position = geodetic_to_body_fixed_in_datum(&valid_site, bad_sphere);
        assert!(position.is_finite());
        let back = body_fixed_to_geodetic_in_datum(
            DVec3::new(2.0, 0.0, 0.0),
            &CelestialBodyId::earth(),
            bad_sphere,
        )
        .unwrap();
        assert!(back.latitude_deg.is_finite());
        assert!(back.longitude_deg.is_finite());
        assert!(back.altitude_m.is_finite());

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(terrain_lat_lon_to_body_fixed(bad, 0.0), DVec3::ZERO);
            assert_eq!(terrain_lat_lon_to_body_fixed(0.0, bad), DVec3::ZERO);
            assert_eq!(
                body_fixed_to_terrain_lat_lon(DVec3::new(bad, 0.0, 0.0)),
                (0.0, 0.0)
            );
            assert_eq!(enu_basis(bad, 0.0), (DVec3::ZERO, DVec3::ZERO, DVec3::ZERO));
            assert_eq!(
                body_fixed_to_local_tangent(DVec3::new(bad, 0.0, 0.0), &valid_site, &planet),
                DVec3::ZERO
            );
            assert_eq!(
                local_tangent_to_body_fixed(DVec3::new(bad, 0.0, 0.0), &valid_site, &planet),
                DVec3::ZERO
            );
        }

        // Catalog spin parameters must always produce a finite unit quaternion.
        for rotation in [
            catalog_body_fixed_to_inertial_rotation_from_parameters(f32::NAN, 24.0, 0.25),
            catalog_body_fixed_to_inertial_rotation_from_parameters(f32::INFINITY, 24.0, 0.25),
            catalog_body_fixed_to_inertial_rotation_from_parameters(0.0, 24.0, f64::NAN),
            catalog_body_fixed_to_inertial_rotation_from_parameters(
                0.0,
                f32::MIN_POSITIVE,
                f64::MAX,
            ),
        ] {
            assert!(rotation.is_finite());
            assert!((rotation.length() - 1.0).abs() < 1e-9);
        }
        assert_eq!(
            catalog_body_fixed_to_inertial_rotation_from_parameters(f32::NAN, 24.0, 0.0),
            DQuat::IDENTITY
        );

        // Corrupt orientation/position cannot inject NaN into frame mapping.
        let mut bad_orientation = test_orientation();
        bad_orientation.body_fixed_to_inertial = DQuat::from_xyzw(f64::NAN, 0.0, 0.0, 1.0);
        bad_orientation.inertial_to_body_fixed = DQuat::from_xyzw(f64::NAN, 0.0, 0.0, 1.0);
        bad_orientation.angular_velocity_inertial_rad_s = DVec3::NAN;
        assert_eq!(
            body_fixed_to_planet_inertial(DVec3::X, &bad_orientation),
            DVec3::ZERO
        );
        assert_eq!(
            planet_inertial_to_body_fixed(DVec3::X, &bad_orientation),
            DVec3::ZERO
        );
        assert_eq!(
            body_fixed_to_planet_inertial_rotation(&bad_orientation),
            DQuat::IDENTITY
        );
        assert_eq!(
            planet_inertial_angular_velocity(&bad_orientation),
            DVec3::ZERO
        );
        assert_eq!(
            surface_velocity_in_planet_inertial(DVec3::X, &bad_orientation),
            DVec3::ZERO
        );
        assert!(planet_inertial_spin_axis(&bad_orientation).is_finite());
        assert!(inertial_equatorial_reference_x_axis(&bad_orientation).is_finite());
        assert!(body_fixed_to_planet_inertial_rotation_at(&bad_orientation, 0.5).is_finite());
        let valid_orientation = test_orientation();
        assert_eq!(
            body_fixed_to_planet_inertial(DVec3::NAN, &valid_orientation),
            DVec3::ZERO
        );
        assert_eq!(
            planet_inertial_to_body_fixed(DVec3::NAN, &valid_orientation),
            DVec3::ZERO
        );
        assert_eq!(
            surface_velocity_in_planet_inertial(DVec3::NAN, &valid_orientation),
            DVec3::ZERO
        );

        // Non-finite barycentric states are rejected instead of subtract.
        let epoch = TdbEpoch::j2000();
        let valid_state = BodyState {
            target: NaifBodyId::EARTH,
            center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
            epoch,
            position_m: DVec3::ZERO,
            velocity_mps: DVec3::ZERO,
        };
        let mut bad_state = valid_state;
        bad_state.position_m = DVec3::NAN;
        assert_eq!(
            barycentric_to_relative_state(bad_state, valid_state),
            Err(RelativeStateError::NonFiniteState)
        );
        let mut bad_velocity = valid_state;
        bad_velocity.velocity_mps = DVec3::INFINITY;
        assert_eq!(
            barycentric_to_relative_state(valid_state, bad_velocity),
            Err(RelativeStateError::NonFiniteState)
        );
    }
    #[test]
    fn ecliptic_of_date_conversions_match_sofars_iau2006_reference_values() {
        // SOFA iauEcm06 reference case (coord_test::test_ecm06), columns of
        // the ICRS-to-mean-ecliptic-of-date matrix.
        let mean_date = 2_456_165.5 + 0.401_182_685;
        let expected_mean_columns = [
            DVec3::new(
                0.999_995_242_770_870_1,
                0.308_454_687_690_865_36e-2,
                0.248_851_295_152_740_6e-5,
            ),
            DVec3::new(
                -0.282_906_205_766_304_2e-2,
                0.917_489_187_155_039_3,
                -0.397_750_660_416_119_55,
            ),
            DVec3::new(
                -0.122_916_374_110_001_76e-2,
                0.397_748_761_184_933_8,
                0.917_493_548_823_286_3,
            ),
        ];
        for (input, expected) in [DVec3::X, DVec3::Y, DVec3::Z]
            .into_iter()
            .zip(expected_mean_columns)
        {
            let actual = icrf_to_mean_ecliptic_of_date(input, mean_date);
            assert!(
                (actual - expected).length() < 1.0e-12,
                "mean ecliptic column mismatch: actual {actual:?}, expected {expected:?}"
            );
            let round_trip = mean_ecliptic_of_date_to_icrf(actual, mean_date);
            assert!(
                (round_trip - input).length() < 1.0e-12,
                "mean ecliptic round trip mismatch: {round_trip:?}"
            );
        }

        // SOFA iauPn06a reference case (pnp_test::test_pn06a) composed with its
        // true obliquity (epsa + deps), columns of the ICRS-to-true-ecliptic
        // matrix of date.
        let true_date = 2_400_000.5 + 53_736.0;
        let expected_true_columns = [
            DVec3::new(
                0.999_998_944_048_066_9,
                0.001_453_238_277_220_119_2,
                1.122_782_369_767_381e-6,
            ),
            DVec3::new(
                -0.001_332_881_418_091_916,
                0.917_486_577_741_110_2,
                -0.397_764_507_079_290_73,
            ),
            DVec3::new(
                -0.000_579_076_744_761_204_3,
                0.397_764_085_562_554_8,
                0.917_487_545_913_680_8,
            ),
        ];
        for (input, expected) in [DVec3::X, DVec3::Y, DVec3::Z]
            .into_iter()
            .zip(expected_true_columns)
        {
            let actual = icrf_to_true_ecliptic_of_date(input, true_date);
            assert!(
                (actual - expected).length() < 1.0e-12,
                "true ecliptic column mismatch: actual {actual:?}, expected {expected:?}"
            );
            let round_trip = true_ecliptic_of_date_to_icrf(actual, true_date);
            assert!(
                (round_trip - input).length() < 1.0e-12,
                "true ecliptic round trip mismatch: {round_trip:?}"
            );
        }

        let position_icrf = DVec3::new(1.4e11, -3.2e10, 6.7e9);
        let mean = icrf_to_mean_ecliptic_of_date(position_icrf, mean_date);
        assert!(
            (mean_ecliptic_of_date_to_icrf(mean, mean_date) - position_icrf).length() < 1.0e-2,
            "mean ecliptic AU-scale round trip exceeded 1 cm"
        );
        let true_ecliptic = icrf_to_true_ecliptic_of_date(position_icrf, true_date);
        assert!(
            (true_ecliptic_of_date_to_icrf(true_ecliptic, true_date) - position_icrf).length()
                < 1.0e-2,
            "true ecliptic AU-scale round trip exceeded 1 cm"
        );
    }

    #[test]
    fn ecliptic_of_date_conversions_fail_closed_on_invalid_inputs() {
        for julian_date_tt in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                icrf_to_mean_ecliptic_of_date(DVec3::X, julian_date_tt),
                DVec3::ZERO
            );
            assert_eq!(
                mean_ecliptic_of_date_to_icrf(DVec3::X, julian_date_tt),
                DVec3::ZERO
            );
            assert_eq!(
                icrf_to_true_ecliptic_of_date(DVec3::X, julian_date_tt),
                DVec3::ZERO
            );
            assert_eq!(
                true_ecliptic_of_date_to_icrf(DVec3::X, julian_date_tt),
                DVec3::ZERO
            );
        }

        let invalid_vector = DVec3::new(f64::NAN, 1.0, 0.0);
        assert_eq!(
            icrf_to_mean_ecliptic_of_date(invalid_vector, 2_451_545.0),
            DVec3::ZERO
        );
        assert_eq!(
            mean_ecliptic_of_date_to_icrf(invalid_vector, 2_451_545.0),
            DVec3::ZERO
        );
        assert_eq!(
            icrf_to_true_ecliptic_of_date(invalid_vector, 2_451_545.0),
            DVec3::ZERO
        );
        assert_eq!(
            true_ecliptic_of_date_to_icrf(invalid_vector, 2_451_545.0),
            DVec3::ZERO
        );

        // Extreme finite dates overflow the polynomial model; the conversion
        // must return zero rather than a non-finite vector.
        assert_eq!(
            icrf_to_mean_ecliptic_of_date(DVec3::X, f64::MAX),
            DVec3::ZERO
        );
        assert_eq!(
            icrf_to_true_ecliptic_of_date(DVec3::X, f64::MAX),
            DVec3::ZERO
        );
    }
}
