//! Orbital elements derived from state vectors and the shared two-body
//! transfer/speed math used by guidance and flight systems.

use crate::domain::math::DVec3;

/// Orbital elements computed from state vectors in the reference frame
/// selected by the extractor (see the explicit reference-frame functions).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StateVectorOrbitalElements {
    pub semi_major_axis_m: f64,
    pub eccentricity: f64,
    pub inclination_rad: f64,
    pub longitude_ascending_node_rad: f64,
    pub argument_of_periapsis_rad: f64,
    pub true_anomaly_rad: f64,
    pub mean_anomaly_rad: f64,
    pub orbital_period_s: f64,
    pub apoapsis_m: f64,
    pub periapsis_m: f64,
}

/// Below this eccentricity, an ellipse has no useful unique apsis direction.
pub const APSIS_ECCENTRICITY_EPSILON: f64 = 1e-6;

/// Relative node magnitude below which an orbit is treated as equatorial.
///
/// `|k × h|` is `|h|·sin(i)`, so this is a sine-of-inclination tolerance. A
/// smaller node direction is floating-point noise and its RAAN is undefined.
const DEGENERATE_NODE_RATIO: f64 = 1.0e-10;

/// Nominal Earth orbit constraints evaluated from an authoritative f64 state
/// vector. Altitudes are above the bound body's reference radius in meters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LowEarthOrbitTarget {
    pub target_apoapsis_altitude_m: f64,
    pub target_periapsis_altitude_m: f64,
    pub altitude_tolerance_m: f64,
    pub maximum_eccentricity: f64,
    pub target_inclination_rad: f64,
    pub inclination_tolerance_rad: f64,
    pub minimum_safe_periapsis_altitude_m: f64,
}

impl Default for LowEarthOrbitTarget {
    fn default() -> Self {
        Self {
            target_apoapsis_altitude_m: 200_000.0,
            target_periapsis_altitude_m: 200_000.0,
            altitude_tolerance_m: 25_000.0,
            maximum_eccentricity: 0.02,
            // Neutral reference inclination for tests and non-launch uses. The
            // flight spawn overrides it with the active launch-site latitude.
            target_inclination_rad: 28.5_f64.to_radians(),
            inclination_tolerance_rad: 2.0_f64.to_radians(),
            minimum_safe_periapsis_altitude_m: 160_000.0,
        }
    }
}

impl LowEarthOrbitTarget {
    /// Returns whether a bound osculating state satisfies the target's safety
    /// and geometry constraints. This never relies on cached ECS telemetry.
    pub fn matches_state(
        self,
        position_m: DVec3,
        velocity_mps: DVec3,
        mu: f64,
        body_radius_m: f64,
    ) -> bool {
        self.matches_state_in_reference_frame(
            position_m,
            velocity_mps,
            mu,
            body_radius_m,
            DVec3::Z,
            DVec3::X,
        )
    }

    /// Evaluate the target against elements measured in an explicit inertial
    /// reference plane. Planet-centered flight uses the body's equatorial
    /// plane, while solar-map elements retain the conventional +Z plane.
    pub fn matches_state_in_reference_frame(
        self,
        position_m: DVec3,
        velocity_mps: DVec3,
        mu: f64,
        body_radius_m: f64,
        reference_normal: DVec3,
        reference_x_axis: DVec3,
    ) -> bool {
        if !self.is_valid() || !body_radius_m.is_finite() || body_radius_m <= 0.0 {
            return false;
        }

        let Some(specific_energy) = specific_orbital_energy(position_m, velocity_mps, mu) else {
            return false;
        };
        if specific_energy >= 0.0 {
            return false;
        }

        let elements = orbital_elements_from_state_in_reference_frame(
            position_m,
            velocity_mps,
            mu,
            reference_normal,
            reference_x_axis,
        );
        let apoapsis_altitude_m = elements.apoapsis_m - body_radius_m;
        let periapsis_altitude_m = elements.periapsis_m - body_radius_m;
        if !apoapsis_altitude_m.is_finite()
            || !periapsis_altitude_m.is_finite()
            || !elements.eccentricity.is_finite()
            || !elements.inclination_rad.is_finite()
        {
            return false;
        }

        (apoapsis_altitude_m - self.target_apoapsis_altitude_m).abs() <= self.altitude_tolerance_m
            && (periapsis_altitude_m - self.target_periapsis_altitude_m).abs()
                <= self.altitude_tolerance_m
            && periapsis_altitude_m >= self.minimum_safe_periapsis_altitude_m
            && elements.eccentricity <= self.maximum_eccentricity
            && (elements.inclination_rad - self.target_inclination_rad).abs()
                <= self.inclination_tolerance_rad
    }

    fn is_valid(self) -> bool {
        self.target_apoapsis_altitude_m.is_finite()
            && self.target_periapsis_altitude_m.is_finite()
            && self.altitude_tolerance_m.is_finite()
            && self.maximum_eccentricity.is_finite()
            && self.target_inclination_rad.is_finite()
            && self.inclination_tolerance_rad.is_finite()
            && self.minimum_safe_periapsis_altitude_m.is_finite()
            && self.target_apoapsis_altitude_m >= self.target_periapsis_altitude_m
            && self.target_periapsis_altitude_m >= self.minimum_safe_periapsis_altitude_m
            && self.altitude_tolerance_m >= 0.0
            && (0.0..1.0).contains(&self.maximum_eccentricity)
            && (0.0..=std::f64::consts::PI).contains(&self.target_inclination_rad)
            && self.inclination_tolerance_rad >= 0.0
    }
}

/// Exact f64 positions of the apsides of a bound two-body orbit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ApsisEndpoints {
    pub apoapsis_position_m: DVec3,
    pub periapsis_position_m: DVec3,
}

/// Specific orbital energy in J/kg for a planet-centered inertial state.
pub fn specific_orbital_energy(position_m: DVec3, velocity_mps: DVec3, mu: f64) -> Option<f64> {
    let radius_m = position_m.length();
    if !radius_m.is_finite()
        || radius_m <= 0.0
        || !velocity_mps.is_finite()
        || !mu.is_finite()
        || mu <= 0.0
    {
        return None;
    }

    Some(velocity_mps.length_squared() * 0.5 - mu / radius_m)
}

/// Periapsis radius of any conic from a planet-centred inertial state, meters.
///
/// `r_p = p/(1+e)` with `p = h²/μ` is defined for elliptic, parabolic and
/// hyperbolic motion. This is the single conic-periapsis authority used by the
/// element extractor, apsis markers and surface-impact classification; using
/// the current radius would report a false, moving periapsis for an open orbit.
///
/// Returns `None` for a radial state (`h = 0`) or invalid inputs. A radial
/// state has no orbit plane, so callers that classify surface impacts must
/// apply their own inbound/escape rule.
pub fn conic_periapsis_radius_m(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu_m3_s2: f64,
) -> Option<f64> {
    let radius_m = position_m.length();
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || radius_m <= 0.0
        || !mu_m3_s2.is_finite()
        || mu_m3_s2 <= 0.0
    {
        return None;
    }

    let angular_momentum = position_m.cross(velocity_mps);
    let angular_momentum_magnitude = angular_momentum.length();
    if !angular_momentum_magnitude.is_finite() || angular_momentum_magnitude <= 0.0 {
        return None;
    }

    let eccentricity_vector =
        velocity_mps.cross(angular_momentum) / mu_m3_s2 - position_m / radius_m;
    let eccentricity = eccentricity_vector.length();
    if !eccentricity.is_finite() {
        return None;
    }

    let semi_latus_rectum_m = angular_momentum_magnitude * angular_momentum_magnitude / mu_m3_s2;
    let periapsis_m = semi_latus_rectum_m / (1.0 + eccentricity);
    (periapsis_m.is_finite() && periapsis_m >= 0.0).then_some(periapsis_m)
}

/// Derive the exact apsis positions of a bound, non-circular osculating orbit.
/// The returned vectors remain in the caller's planet-centered inertial frame.
pub fn apsis_endpoints_from_state(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu: f64,
) -> Option<ApsisEndpoints> {
    let radius_m = position_m.length();

    let angular_momentum = position_m.cross(velocity_mps);
    if angular_momentum.length_squared() <= f64::EPSILON {
        return None;
    }
    let specific_energy = specific_orbital_energy(position_m, velocity_mps, mu)?;
    if specific_energy >= 0.0 {
        return None;
    }

    let eccentricity_vector = velocity_mps.cross(angular_momentum) / mu - position_m / radius_m;
    let eccentricity = eccentricity_vector.length();
    if !eccentricity.is_finite() || eccentricity <= APSIS_ECCENTRICITY_EPSILON {
        return None;
    }

    let semi_major_axis_m = -mu / (2.0 * specific_energy);
    if !semi_major_axis_m.is_finite() || semi_major_axis_m <= 0.0 {
        return None;
    }
    // The semi-latus-rectum form is the shared conic authority and avoids the
    // `a·(1−e)` cancellation as an orbit approaches e = 1.
    let periapsis_radius_m = conic_periapsis_radius_m(position_m, velocity_mps, mu)?;
    if periapsis_radius_m <= 0.0 {
        return None;
    }
    let apoapsis_radius_m = semi_major_axis_m * (1.0 + eccentricity);
    if !apoapsis_radius_m.is_finite() {
        return None;
    }

    let periapsis_direction = eccentricity_vector / eccentricity;
    Some(ApsisEndpoints {
        apoapsis_position_m: -periapsis_direction * apoapsis_radius_m,
        periapsis_position_m: periapsis_direction * periapsis_radius_m,
    })
}

/// Compute orbital elements from position and velocity vectors in a
/// **standard right-handed ecliptic convention**, where `+Z` is the reference
/// normal and `+X` is zero longitude.
///
/// This is not the project flight frame: the solar-inertial frame uses `+Y` as
/// ecliptic north and is reflected. Flight consumers must use
/// [`orbital_elements_from_state_in_reflected_frame`] with the body's rotation
/// axis and a fixed inertial reference direction. This default is retained for
/// callers that genuinely hold right-handed ecliptic states and read only
/// frame-independent scalars.
pub fn orbital_elements_from_state(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu: f64,
) -> StateVectorOrbitalElements {
    orbital_elements_from_state_in_right_handed_ecliptic_frame(position_m, velocity_mps, mu)
}

/// Explicitly named form of [`orbital_elements_from_state`] for callers that
/// hold right-handed ecliptic state vectors (`+Z` normal, `+X` zero longitude).
pub fn orbital_elements_from_state_in_right_handed_ecliptic_frame(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu: f64,
) -> StateVectorOrbitalElements {
    orbital_elements_from_state_in_reference_frame(position_m, velocity_mps, mu, DVec3::Z, DVec3::X)
}

/// Compute osculating orbital elements in an explicit right-handed inertial
/// reference frame. `reference_normal` is the reference plane normal and
/// `reference_x_axis` defines zero longitude within that plane.
///
/// At the equatorial singularity (i = 0° or 180°) the ascending node is
/// undefined, so RAAN is returned as zero and the argument of periapsis is the
/// longitude of periapsis measured from `reference_x_axis`. A circular
/// equatorial orbit reports its argument of latitude as the true anomaly. The
/// pair is chosen so the element set still reconstructs the state.
pub fn orbital_elements_from_state_in_reference_frame(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu: f64,
    reference_normal: DVec3,
    reference_x_axis: DVec3,
) -> StateVectorOrbitalElements {
    orbital_elements_from_state_in_frame(
        position_m,
        velocity_mps,
        mu,
        reference_normal,
        reference_x_axis,
        ElementFrameHandedness::RightHanded,
    )
}

/// Compute osculating orbital elements from a state expressed in the project's
/// reflected planet-centred inertial frame.
///
/// The ICRF/J2000 to solar-inertial map has determinant −1, so `r × v` is the
/// negative of the physical angular momentum. That makes the ordinary node
/// `normal × h` the physical descending node. This entry point flips the node
/// back to the physical ascending node while keeping the cross-product
/// inclination and true-anomaly sense. Pass the physical rotation axis as
/// `reference_normal` and a fixed inertial in-plane direction as
/// `reference_x_axis`; the rotating body-fixed prime meridian is not an
/// inertial RAAN reference.
pub fn orbital_elements_from_state_in_reflected_frame(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu: f64,
    reference_normal: DVec3,
    reference_x_axis: DVec3,
) -> StateVectorOrbitalElements {
    orbital_elements_from_state_in_frame(
        position_m,
        velocity_mps,
        mu,
        reference_normal,
        reference_x_axis,
        ElementFrameHandedness::Reflected,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ElementFrameHandedness {
    RightHanded,
    Reflected,
}

fn invalid_orbital_elements() -> StateVectorOrbitalElements {
    StateVectorOrbitalElements {
        semi_major_axis_m: 0.0,
        eccentricity: 0.0,
        inclination_rad: 0.0,
        longitude_ascending_node_rad: 0.0,
        argument_of_periapsis_rad: 0.0,
        true_anomaly_rad: 0.0,
        mean_anomaly_rad: 0.0,
        orbital_period_s: 0.0,
        apoapsis_m: 0.0,
        periapsis_m: 0.0,
    }
}

fn orbital_elements_from_state_in_frame(
    position_m: DVec3,
    velocity_mps: DVec3,
    mu: f64,
    reference_normal: DVec3,
    reference_x_axis: DVec3,
    handedness: ElementFrameHandedness,
) -> StateVectorOrbitalElements {
    let r = position_m;
    let v = velocity_mps;
    let r_mag = r.length();
    let v_sq = v.length_squared();
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !mu.is_finite()
        || mu <= 0.0
        || !r_mag.is_finite()
        || r_mag <= 0.0
        || !v_sq.is_finite()
        || !reference_normal.is_finite()
        || !reference_x_axis.is_finite()
    {
        return invalid_orbital_elements();
    }
    let reference_normal = reference_normal.normalize_or_zero();
    let reference_x_axis = (reference_x_axis
        - reference_normal * reference_x_axis.dot(reference_normal))
    .normalize_or_zero();

    // Specific angular momentum: h = r × v
    let h = r.cross(v);
    let h_mag = h.length();

    // Node vector. A right-handed frame uses n = k × h. In the project's
    // reflected frame h is the negative of the physical angular momentum, so
    // the physical ascending node is n = h × k instead.
    let node = match handedness {
        ElementFrameHandedness::RightHanded => reference_normal.cross(h),
        ElementFrameHandedness::Reflected => h.cross(reference_normal),
    };
    let n_mag = node.length();

    // Specific orbital energy: ε = v²/2 - μ/r
    let energy = v_sq / 2.0 - mu / r_mag;

    // Semi-major axis: a = -μ / (2ε). The parabolic boundary is decided by the
    // energy relative to the local μ/r scale, not by an absolute J/kg value:
    // a roundoff-sized energy at e = 1 must not become a finite garbage axis.
    let energy_scale = mu / r_mag;
    let semi_major_axis = if energy.abs() <= 1.0e-12 * energy_scale {
        f64::INFINITY // Parabolic within floating-point resolution
    } else {
        -mu / (2.0 * energy)
    };

    // Eccentricity vector: e = (v × h)/μ - r/|r|
    let e_vec = v.cross(h) / mu - r / r_mag;
    let eccentricity = e_vec.length();

    // Inclination: i = atan2(|h × k|, h·k). The atan2 form stays conditioned at
    // 0° and 180°, where `acos(h·k/|h|)` loses about half the mantissa.
    let inclination = if h_mag > 1e-12 {
        let cosine = (h.dot(reference_normal) / h_mag).clamp(-1.0, 1.0);
        let sine = h.cross(reference_normal).length() / h_mag;
        sine.atan2(cosine)
    } else {
        0.0
    };

    // A node shorter than this fraction of |h| is the equatorial singularity:
    // the node direction and RAAN are undefined. Quote the longitude of
    // periapsis instead, measured from the fixed reference x-axis, so the
    // element set still reconstructs the state at i = 0° and i = 180°.
    let node_defined = n_mag > DEGENERATE_NODE_RATIO * h_mag;

    // Longitude of ascending node is measured from the supplied in-plane axis.
    let longitude_ascending_node = if node_defined {
        positive_angle(reference_x_axis, node, reference_normal)
    } else {
        0.0
    };

    // Argument of periapsis is measured from the ascending node around h.
    let argument_of_periapsis = if eccentricity > 1e-12 {
        if node_defined {
            positive_angle(node, e_vec, h)
        } else {
            positive_angle(reference_x_axis, e_vec, h)
        }
    } else {
        0.0
    };

    // True anomaly is measured from periapsis around h.
    let true_anomaly = if eccentricity > 1e-12 {
        positive_angle(e_vec, r, h)
    } else if node_defined {
        // Circular inclined orbit: angle from the ascending node.
        positive_angle(node, r, h)
    } else {
        // Circular equatorial orbit: angle from the fixed reference x-axis.
        positive_angle(reference_x_axis, r, h)
    };

    // Mean anomaly. Elliptic motion uses Kepler's equation through the
    // eccentric anomaly. Hyperbolic motion uses M = e·sinh(H) − H. A parabolic
    // orbit has no periodic mean motion; use Barker's time-like anomaly
    // D + D³/3, the conventional finite value for an open-conic display.
    let mean_anomaly = if eccentricity < 1.0 {
        let cos_e = (eccentricity + true_anomaly.cos()) / (1.0 + eccentricity * true_anomaly.cos());
        let eccentric_anomaly = cos_e.clamp(-1.0, 1.0).acos();
        if true_anomaly > std::f64::consts::PI {
            2.0 * std::f64::consts::PI
                - (eccentric_anomaly - eccentricity * eccentric_anomaly.sin())
        } else {
            eccentric_anomaly - eccentricity * eccentric_anomaly.sin()
        }
    } else if eccentricity > 1.0 + 1.0e-12 {
        let signed_true_anomaly = if true_anomaly > std::f64::consts::PI {
            true_anomaly - std::f64::consts::TAU
        } else {
            true_anomaly
        };
        let atanh_argument = ((eccentricity - 1.0) / (eccentricity + 1.0)).sqrt()
            * (signed_true_anomaly * 0.5).tan();
        if atanh_argument.abs() >= 1.0 {
            f64::INFINITY.copysign(signed_true_anomaly)
        } else {
            let hyperbolic_anomaly = 2.0 * atanh_argument.atanh();
            eccentricity * hyperbolic_anomaly.sinh() - hyperbolic_anomaly
        }
    } else {
        let signed_true_anomaly = if true_anomaly > std::f64::consts::PI {
            true_anomaly - std::f64::consts::TAU
        } else {
            true_anomaly
        };
        let d = (signed_true_anomaly * 0.5).tan();
        if d.is_finite() {
            d + d.powi(3) / 3.0
        } else {
            d
        }
    };

    // Orbital period: T = 2π√(a³/μ)
    let orbital_period = if semi_major_axis.is_finite() && semi_major_axis > 0.0 {
        2.0 * std::f64::consts::PI * (semi_major_axis.powi(3) / mu).sqrt()
    } else {
        f64::INFINITY
    };

    // Apoapsis and periapsis for any conic. The semi-latus rectum
    // `p = h²/μ` gives the periapsis `r_p = p/(1+e)` for elliptic,
    // parabolic and hyperbolic states; using the current radius for an open
    // orbit would report a false periapsis that changes every tick.
    let (apoapsis, periapsis) = if mu.is_finite() && mu > 0.0 && h_mag > 0.0 {
        let semi_latus_rectum_m = h_mag * h_mag / mu;
        let periapsis_m = semi_latus_rectum_m / (1.0 + eccentricity);
        let apoapsis_m = if eccentricity < 1.0 && semi_major_axis.is_finite() {
            semi_major_axis * (1.0 + eccentricity)
        } else {
            f64::INFINITY
        };
        (apoapsis_m, periapsis_m.max(0.0))
    } else {
        (f64::INFINITY, r_mag)
    };

    StateVectorOrbitalElements {
        semi_major_axis_m: semi_major_axis,
        eccentricity,
        inclination_rad: inclination,
        longitude_ascending_node_rad: longitude_ascending_node,
        argument_of_periapsis_rad: argument_of_periapsis,
        true_anomaly_rad: true_anomaly,
        mean_anomaly_rad: mean_anomaly,
        orbital_period_s: orbital_period,
        apoapsis_m: apoapsis,
        periapsis_m: periapsis,
    }
}

fn positive_angle(from: DVec3, to: DVec3, normal: DVec3) -> f64 {
    let from = from.normalize_or_zero();
    let to = to.normalize_or_zero();
    let normal = normal.normalize_or_zero();
    if from == DVec3::ZERO || to == DVec3::ZERO || normal == DVec3::ZERO {
        return 0.0;
    }
    normal
        .dot(from.cross(to))
        .atan2(from.dot(to))
        .rem_euclid(std::f64::consts::TAU)
}

/// Vis-viva orbital speed on an ellipse with semi-major axis `a_m` at radius
/// `r_m`, m/s. The single authority for transfer speed math.
pub fn vis_viva_speed_mps(mu_m3_s2: f64, r_m: f64, a_m: f64) -> f64 {
    if !mu_m3_s2.is_finite()
        || mu_m3_s2 <= 0.0
        || !r_m.is_finite()
        || r_m <= 0.0
        || !a_m.is_finite()
        || a_m <= 0.0
    {
        return 0.0;
    }
    let radicand = mu_m3_s2 * (2.0 / r_m - 1.0 / a_m);
    if !radicand.is_finite() || radicand < 0.0 {
        return 0.0;
    }
    let speed = radicand.sqrt();
    if speed.is_finite() {
        speed
    } else {
        0.0
    }
}

/// Circular-orbit speed at radius `r_m` around a body with gravitational
/// parameter `mu_m3_s2`, m/s.
pub fn circular_speed_mps(mu_m3_s2: f64, r_m: f64) -> f64 {
    if !mu_m3_s2.is_finite() || mu_m3_s2 <= 0.0 || !r_m.is_finite() || r_m <= 0.0 {
        return 0.0;
    }
    let speed = (mu_m3_s2 / r_m).sqrt();
    if speed.is_finite() {
        speed
    } else {
        0.0
    }
}

/// Tangential speed change along the current velocity direction required to
/// circularize at the current radius. A positive value accelerates, a negative
/// value decelerates; this scalar does not remove the radial component.
pub fn circularize_burn_dv(position_m: DVec3, velocity_mps: DVec3, mu: f64) -> (f64, f64) {
    let r = position_m.length();
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || !mu.is_finite()
        || mu <= 0.0
        || !r.is_finite()
        || r <= 0.0
    {
        return (0.0, if r.is_finite() && r > 0.0 { r } else { 0.0 });
    }
    let tangential_speed_mps = position_m.cross(velocity_mps).length() / r;
    if !tangential_speed_mps.is_finite() {
        return (0.0, r);
    }
    let dv = circular_speed_mps(mu, r) - tangential_speed_mps;
    if dv.is_finite() {
        (dv, r)
    } else {
        (0.0, r)
    }
}

/// Hohmann transfer delta-v from current circular orbit at r1 to target circular orbit at r2.
/// Returns (delta_v1, delta_v2) for the two burns.
pub fn hohmann_transfer_dv(r1: f64, r2: f64, mu: f64) -> (f64, f64) {
    if !r1.is_finite() || r1 <= 0.0 || !r2.is_finite() || r2 <= 0.0 || !mu.is_finite() || mu <= 0.0
    {
        return (0.0, 0.0);
    }
    let a_transfer = (r1 + r2) / 2.0;
    let dv1 = (vis_viva_speed_mps(mu, r1, a_transfer) - circular_speed_mps(mu, r1)).abs();
    let dv2 = (circular_speed_mps(mu, r2) - vis_viva_speed_mps(mu, r2, a_transfer)).abs();
    if dv1.is_finite() && dv2.is_finite() {
        (dv1, dv2)
    } else {
        (0.0, 0.0)
    }
}

/// Plane change delta-v given current velocity and desired inclination change.
pub fn plane_change_dv(velocity_mps: f64, inclination_change_rad: f64) -> f64 {
    if !velocity_mps.is_finite()
        || velocity_mps < 0.0
        || !inclination_change_rad.is_finite()
        || inclination_change_rad < 0.0
    {
        return 0.0;
    }
    let dv = 2.0 * velocity_mps * (inclination_change_rad / 2.0).sin();
    if dv.is_finite() {
        dv
    } else {
        0.0
    }
}

#[cfg(test)]
mod conic_tests {
    use super::*;

    const EARTH_MU: f64 = 3.986_004_418e14;

    /// Position and velocity on a conic at true anomaly `nu`, in the perifocal
    /// plane. The state is not at an apsis, so the test exercises the general
    /// `r_p = p/(1+e)` path rather than trivially returning the current radius.
    fn conic_state(
        mu: f64,
        periapsis_m: f64,
        eccentricity: f64,
        true_anomaly_rad: f64,
    ) -> (DVec3, DVec3) {
        let semi_latus_rectum_m = periapsis_m * (1.0 + eccentricity);
        let radius_m = semi_latus_rectum_m / (1.0 + eccentricity * true_anomaly_rad.cos());
        let scale = (mu / semi_latus_rectum_m).sqrt();
        let radial_mps = scale * eccentricity * true_anomaly_rad.sin();
        let tangential_mps = scale * (1.0 + eccentricity * true_anomaly_rad.cos());
        let position = DVec3::new(
            radius_m * true_anomaly_rad.cos(),
            radius_m * true_anomaly_rad.sin(),
            0.0,
        );
        let velocity = DVec3::new(
            radial_mps * true_anomaly_rad.cos() - tangential_mps * true_anomaly_rad.sin(),
            radial_mps * true_anomaly_rad.sin() + tangential_mps * true_anomaly_rad.cos(),
            0.0,
        );
        (position, velocity)
    }

    #[test]
    fn hyperbolic_periapsis_uses_the_conic_not_the_current_radius() {
        let periapsis_m = 6_671_000.0;
        let (position, velocity) = conic_state(EARTH_MU, periapsis_m, 2.0, 60.0_f64.to_radians());
        assert!(
            position.length() > periapsis_m * 1.4,
            "test state must not sit at the periapsis"
        );
        let elements = orbital_elements_from_state(position, velocity, EARTH_MU);

        assert!(elements.eccentricity > 1.0);
        assert!(elements.apoapsis_m.is_infinite());
        assert!(
            (elements.periapsis_m - periapsis_m).abs() < 1.0,
            "hyperbolic periapsis {} should be {periapsis_m}",
            elements.periapsis_m
        );
    }

    #[test]
    fn parabolic_periapsis_uses_the_conic_not_the_current_radius() {
        let periapsis_m = 6_671_000.0;
        let (position, velocity) = conic_state(EARTH_MU, periapsis_m, 1.0, 60.0_f64.to_radians());
        assert!(
            position.length() > periapsis_m * 1.2,
            "test state must not sit at the periapsis"
        );
        let elements = orbital_elements_from_state(position, velocity, EARTH_MU);

        assert!((elements.eccentricity - 1.0).abs() < 1e-9);
        assert!(elements.apoapsis_m.is_infinite());
        assert!(
            elements.semi_major_axis_m.is_infinite(),
            "parabolic semi-major axis must be infinite, got {}",
            elements.semi_major_axis_m
        );
        assert!(elements.orbital_period_s.is_infinite());
        assert!(
            (elements.periapsis_m - periapsis_m).abs() < 1.0,
            "parabolic periapsis {} should be {periapsis_m}",
            elements.periapsis_m
        );
    }

    #[test]
    fn hyperbolic_mean_anomaly_uses_the_hyperbolic_anomaly() {
        let periapsis_m = 6_671_000.0;
        let (position, velocity) = conic_state(EARTH_MU, periapsis_m, 2.0, 60.0_f64.to_radians());
        let elements = orbital_elements_from_state(position, velocity, EARTH_MU);

        // M = e·sinh(H) − H with tanh(H/2) = sqrt((e−1)/(e+1))·tan(ν/2).
        assert!((elements.mean_anomaly_rad - 0.806_852_819_440_054_7).abs() < 1.0e-12);
    }

    #[test]
    fn parabolic_mean_anomaly_uses_barkers_equation() {
        let periapsis_m = 6_671_000.0;
        let (position, velocity) = conic_state(EARTH_MU, periapsis_m, 1.0, 60.0_f64.to_radians());
        let elements = orbital_elements_from_state(position, velocity, EARTH_MU);

        // Barker's time-like anomaly D + D³/3 with D = tan(ν/2).
        assert!((elements.mean_anomaly_rad - 0.641_500_299_099_584_2).abs() < 1.0e-12);
    }

    #[test]
    fn hyperbolic_mean_anomaly_is_signed_before_periapsis() {
        let periapsis_m = 6_671_000.0;
        let (position, velocity) = conic_state(EARTH_MU, periapsis_m, 2.0, 300.0_f64.to_radians());
        let elements = orbital_elements_from_state(position, velocity, EARTH_MU);

        assert!((elements.mean_anomaly_rad + 0.806_852_819_440_054).abs() < 1.0e-12);
    }

    /// Rebuild a state vector from osculating elements in the same
    /// `+Z`-normal, `+X`-zero-longitude convention the extractor uses.
    fn state_from_elements(elements: &StateVectorOrbitalElements, mu: f64) -> (DVec3, DVec3) {
        use crate::domain::math::DQuat;

        let eccentricity = elements.eccentricity;
        let semi_latus_rectum_m = elements.periapsis_m * (1.0 + eccentricity);
        let radius_m = semi_latus_rectum_m / (1.0 + eccentricity * elements.true_anomaly_rad.cos());
        let scale = (mu / semi_latus_rectum_m).sqrt();
        let true_anomaly_rad = elements.true_anomaly_rad;
        let position_perifocal_m = DVec3::new(
            radius_m * true_anomaly_rad.cos(),
            radius_m * true_anomaly_rad.sin(),
            0.0,
        );
        let velocity_perifocal_mps = DVec3::new(
            -scale * true_anomaly_rad.sin(),
            scale * (eccentricity + true_anomaly_rad.cos()),
            0.0,
        );
        let rotation = DQuat::from_rotation_z(elements.longitude_ascending_node_rad)
            * DQuat::from_rotation_x(elements.inclination_rad)
            * DQuat::from_rotation_z(elements.argument_of_periapsis_rad);
        (
            rotation * position_perifocal_m,
            rotation * velocity_perifocal_mps,
        )
    }

    fn perifocal_state(
        mu: f64,
        periapsis_m: f64,
        eccentricity: f64,
        true_anomaly_rad: f64,
    ) -> (DVec3, DVec3) {
        let semi_latus_rectum_m = periapsis_m * (1.0 + eccentricity);
        let radius_m = semi_latus_rectum_m / (1.0 + eccentricity * true_anomaly_rad.cos());
        let scale = (mu / semi_latus_rectum_m).sqrt();
        let position_perifocal_m = DVec3::new(
            radius_m * true_anomaly_rad.cos(),
            radius_m * true_anomaly_rad.sin(),
            0.0,
        );
        let velocity_perifocal_mps = DVec3::new(
            -scale * true_anomaly_rad.sin(),
            scale * (eccentricity + true_anomaly_rad.cos()),
            0.0,
        );
        (position_perifocal_m, velocity_perifocal_mps)
    }

    #[test]
    fn osculating_elements_round_trip_through_state_reconstruction() {
        // Elliptic, near-parabolic and hyperbolic orbits at non-trivial
        // orientation. Rebuilding the state from the extracted elements must
        // recover the original state, so every angle and apsis is consistent.
        let cases = [
            (0.5_f64, 20.0_f64, 35.0_f64, 55.0_f64, 70.0_f64),
            (0.9, 95.0, 210.0, 300.0, 160.0),
            (2.0, 45.0, 120.0, 10.0, 80.0),
            // Equatorial singularity: RAAN is undefined, so the extractor must
            // quote the longitude of periapsis instead of a zero pair.
            (0.3, 0.0, 40.0, 70.0, 20.0),
            (0.3, 180.0, 40.0, 70.0, 20.0),
        ];
        for (eccentricity, inclination_deg, raan_deg, aop_deg, true_anomaly_deg) in cases {
            let (position_in_perifocal, velocity_in_perifocal) = perifocal_state(
                EARTH_MU,
                6_900_000.0,
                eccentricity,
                true_anomaly_deg.to_radians(),
            );
            use crate::domain::math::DQuat;
            let rotation = DQuat::from_rotation_z(raan_deg.to_radians())
                * DQuat::from_rotation_x(inclination_deg.to_radians())
                * DQuat::from_rotation_z(aop_deg.to_radians());
            let position_m = rotation * position_in_perifocal;
            let velocity_mps = rotation * velocity_in_perifocal;

            let elements = orbital_elements_from_state(position_m, velocity_mps, EARTH_MU);
            let (reconstructed_position_m, reconstructed_velocity_mps) =
                state_from_elements(&elements, EARTH_MU);

            assert!(
                reconstructed_position_m.distance(position_m) < 1.0e-3,
                "e={eccentricity} position round-trip error {} m",
                reconstructed_position_m.distance(position_m)
            );
            assert!(
                reconstructed_velocity_mps.distance(velocity_mps) < 1.0e-6,
                "e={eccentricity} velocity round-trip error {} m/s",
                reconstructed_velocity_mps.distance(velocity_mps)
            );
        }
    }

    #[test]
    fn reflected_elements_recover_standard_inertial_angles() {
        use crate::domain::math::DQuat;
        use crate::domain::services::reference_frames::icrf_j2000_to_solar_inertial;

        let a_m = 7_000_000.0;
        let eccentricity = 0.1;
        let inclination_rad = 30.0_f64.to_radians();
        let raan_rad = 40.0_f64.to_radians();
        let arg_periapsis_rad = 70.0_f64.to_radians();
        let true_anomaly_rad = 20.0_f64.to_radians();
        let p_m = a_m * (1.0 - eccentricity * eccentricity);
        let radius_m = p_m / (1.0 + eccentricity * true_anomaly_rad.cos());
        let speed_scale = (EARTH_MU / p_m).sqrt();
        let position_perifocal_m = DVec3::new(
            radius_m * true_anomaly_rad.cos(),
            radius_m * true_anomaly_rad.sin(),
            0.0,
        );
        let velocity_perifocal_mps = DVec3::new(
            -speed_scale * true_anomaly_rad.sin(),
            speed_scale * (eccentricity + true_anomaly_rad.cos()),
            0.0,
        );
        let rotation = DQuat::from_rotation_z(raan_rad)
            * DQuat::from_rotation_x(inclination_rad)
            * DQuat::from_rotation_z(arg_periapsis_rad);
        let position_icrf_m = rotation * position_perifocal_m;
        let velocity_icrf_mps = rotation * velocity_perifocal_mps;

        let reference = orbital_elements_from_state_in_reference_frame(
            position_icrf_m,
            velocity_icrf_mps,
            EARTH_MU,
            DVec3::Z,
            DVec3::X,
        );
        assert!((reference.inclination_rad - inclination_rad).abs() < 1.0e-10);
        assert!((reference.longitude_ascending_node_rad - raan_rad).abs() < 1.0e-10);
        assert!((reference.argument_of_periapsis_rad - arg_periapsis_rad).abs() < 1.0e-10);
        assert!((reference.true_anomaly_rad - true_anomaly_rad).abs() < 1.0e-10);

        let position_reflected_m = icrf_j2000_to_solar_inertial(position_icrf_m);
        let velocity_reflected_mps = icrf_j2000_to_solar_inertial(velocity_icrf_mps);
        let rotation_axis_in_reflected = -icrf_j2000_to_solar_inertial(DVec3::Z);
        let inertial_x_in_reflected = icrf_j2000_to_solar_inertial(DVec3::X);
        let reflected = orbital_elements_from_state_in_reflected_frame(
            position_reflected_m,
            velocity_reflected_mps,
            EARTH_MU,
            rotation_axis_in_reflected,
            inertial_x_in_reflected,
        );
        assert!((reflected.inclination_rad - inclination_rad).abs() < 1.0e-10);
        assert!((reflected.longitude_ascending_node_rad - raan_rad).abs() < 1.0e-10);
        assert!((reflected.argument_of_periapsis_rad - arg_periapsis_rad).abs() < 1.0e-10);
        assert!((reflected.true_anomaly_rad - true_anomaly_rad).abs() < 1.0e-10);
    }

    #[test]
    fn conic_periapsis_radius_is_defined_for_every_conic() {
        let periapsis_m = 6_671_000.0;
        for (eccentricity, true_anomaly_deg) in [(0.5_f64, 30.0_f64), (1.0, 60.0), (2.0, 60.0)] {
            let (position, velocity) = conic_state(
                EARTH_MU,
                periapsis_m,
                eccentricity,
                true_anomaly_deg.to_radians(),
            );
            let radius = conic_periapsis_radius_m(position, velocity, EARTH_MU)
                .expect("a non-radial conic has a periapsis");
            assert!(
                (radius - periapsis_m).abs() < 1.0e-6,
                "e={eccentricity} periapsis {radius} should be {periapsis_m}"
            );
            let elements = orbital_elements_from_state(position, velocity, EARTH_MU);
            assert!((radius - elements.periapsis_m).abs() < 1.0e-6);
        }
    }

    /// The reflected entry is the flight path. At the equatorial singularity it
    /// must quote RAAN zero and the longitude of periapsis in the fixed
    /// reference basis; the reconstructed state then recovers the original for
    /// both a prograde and a retrograde equatorial plane.
    #[test]
    fn reflected_equatorial_elements_reconstruct_the_state() {
        use crate::domain::math::DQuat;
        use crate::domain::services::reference_frames::icrf_j2000_to_solar_inertial;

        let a_m = 7_000_000.0;
        let eccentricity = 0.3;
        let raan_rad = 40.0_f64.to_radians();
        let arg_periapsis_rad = 70.0_f64.to_radians();
        let true_anomaly_rad = 20.0_f64.to_radians();
        let p_m = a_m * (1.0 - eccentricity * eccentricity);
        let radius_m = p_m / (1.0 + eccentricity * true_anomaly_rad.cos());
        let speed_scale = (EARTH_MU / p_m).sqrt();
        let position_perifocal_m = DVec3::new(
            radius_m * true_anomaly_rad.cos(),
            radius_m * true_anomaly_rad.sin(),
            0.0,
        );
        let velocity_perifocal_mps = DVec3::new(
            -speed_scale * true_anomaly_rad.sin(),
            speed_scale * (eccentricity + true_anomaly_rad.cos()),
            0.0,
        );

        for inclination_deg in [0.0_f64, 180.0] {
            let inclination_rad = inclination_deg.to_radians();
            let rotation = DQuat::from_rotation_z(raan_rad)
                * DQuat::from_rotation_x(inclination_rad)
                * DQuat::from_rotation_z(arg_periapsis_rad);
            let position_reflected_m =
                icrf_j2000_to_solar_inertial(rotation * position_perifocal_m);
            let velocity_reflected_mps =
                icrf_j2000_to_solar_inertial(rotation * velocity_perifocal_mps);
            let reference_normal = -icrf_j2000_to_solar_inertial(DVec3::Z);
            let reference_x_axis = icrf_j2000_to_solar_inertial(DVec3::X);

            let elements = orbital_elements_from_state_in_reflected_frame(
                position_reflected_m,
                velocity_reflected_mps,
                EARTH_MU,
                reference_normal,
                reference_x_axis,
            );

            assert!(
                elements.longitude_ascending_node_rad.abs() < 1.0e-12,
                "i={inclination_deg} RAAN must be zero at the equatorial singularity"
            );
            assert!((elements.inclination_rad - inclination_rad).abs() < 1.0e-10);

            // Rebuild through the same element basis the debug sampler uses:
            // (reference_x, normal × reference_x, −normal).
            let y_basis = reference_normal.cross(reference_x_axis);
            let z_basis = -reference_normal;
            let p_rebuilt = elements.periapsis_m * (1.0 + elements.eccentricity);
            let r_rebuilt =
                p_rebuilt / (1.0 + elements.eccentricity * elements.true_anomaly_rad.cos());
            let perifocal = DQuat::from_rotation_z(elements.longitude_ascending_node_rad)
                * DQuat::from_rotation_x(elements.inclination_rad)
                * DQuat::from_rotation_z(elements.argument_of_periapsis_rad)
                * DVec3::new(
                    r_rebuilt * elements.true_anomaly_rad.cos(),
                    r_rebuilt * elements.true_anomaly_rad.sin(),
                    0.0,
                );
            let reconstructed_m =
                reference_x_axis * perifocal.x + y_basis * perifocal.y + z_basis * perifocal.z;
            assert!(
                reconstructed_m.distance(position_reflected_m) < 1.0e-3,
                "i={inclination_deg} reconstruction error {} m",
                reconstructed_m.distance(position_reflected_m)
            );
        }
    }
    #[test]
    fn orbital_rate_helpers_fail_closed_on_invalid_inputs() {
        const MU: f64 = EARTH_MU;
        const R: f64 = 7_000_000.0;
        const A: f64 = 9_000_000.0;
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(vis_viva_speed_mps(bad, R, A), 0.0);
            assert_eq!(vis_viva_speed_mps(MU, bad, A), 0.0);
            assert_eq!(vis_viva_speed_mps(MU, R, bad), 0.0);
            assert_eq!(circular_speed_mps(bad, R), 0.0);
            assert_eq!(circular_speed_mps(MU, bad), 0.0);
            let (dv, radius) =
                circularize_burn_dv(DVec3::new(bad, 0.0, 0.0), DVec3::Y * 7_500.0, MU);
            assert_eq!(dv, 0.0);
            assert_eq!(radius, 0.0);
            let (dv, radius) = circularize_burn_dv(DVec3::X * R, DVec3::new(bad, 0.0, 0.0), MU);
            assert_eq!(dv, 0.0);
            assert!(radius.is_finite());
            assert_eq!(hohmann_transfer_dv(bad, R, MU), (0.0, 0.0));
            assert_eq!(hohmann_transfer_dv(R, bad, MU), (0.0, 0.0));
            assert_eq!(hohmann_transfer_dv(R, A, bad), (0.0, 0.0));
            assert_eq!(plane_change_dv(bad, 0.5), 0.0);
            assert_eq!(plane_change_dv(7_500.0, bad), 0.0);
        }
        assert_eq!(vis_viva_speed_mps(0.0, R, A), 0.0);
        assert_eq!(vis_viva_speed_mps(MU, 0.0, A), 0.0);
        assert_eq!(vis_viva_speed_mps(MU, R, 0.0), 0.0);
        assert_eq!(vis_viva_speed_mps(MU, 1.0, 0.1), 0.0);
        assert_eq!(circular_speed_mps(0.0, R), 0.0);
        assert_eq!(circular_speed_mps(MU, 0.0), 0.0);
        let (dv, radius) = circularize_burn_dv(DVec3::ZERO, DVec3::Y, MU);
        assert_eq!((dv, radius), (0.0, 0.0));
        assert_eq!(circularize_burn_dv(DVec3::X * R, DVec3::Y, 0.0).0, 0.0);
        assert_eq!(hohmann_transfer_dv(0.0, A, MU), (0.0, 0.0));
        assert_eq!(hohmann_transfer_dv(R, 0.0, MU), (0.0, 0.0));
        assert_eq!(hohmann_transfer_dv(R, A, 0.0), (0.0, 0.0));
        assert_eq!(plane_change_dv(-1.0, 0.5), 0.0);
        assert_eq!(plane_change_dv(7_500.0, -0.1), 0.0);

        // Finite valid inputs retain the established values.
        assert!(vis_viva_speed_mps(MU, R, A) > 0.0);
        assert!(circular_speed_mps(MU, R) > 0.0);
        assert!(circularize_burn_dv(DVec3::X * R, DVec3::Y * 7_500.0, MU)
            .0
            .is_finite());
        assert!(hohmann_transfer_dv(R, A, MU).0 > 0.0);
        assert!(plane_change_dv(7_500.0, 0.5) > 0.0);
    }
    #[test]
    fn orbital_elements_fail_closed_on_invalid_inputs() {
        const MU: f64 = EARTH_MU;
        const R: f64 = 7_000_000.0;
        const V: f64 = 7_500.0;
        let empty = StateVectorOrbitalElements {
            semi_major_axis_m: 0.0,
            eccentricity: 0.0,
            inclination_rad: 0.0,
            longitude_ascending_node_rad: 0.0,
            argument_of_periapsis_rad: 0.0,
            true_anomaly_rad: 0.0,
            mean_anomaly_rad: 0.0,
            orbital_period_s: 0.0,
            apoapsis_m: 0.0,
            periapsis_m: 0.0,
        };
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                orbital_elements_from_state(DVec3::new(bad, 0.0, 0.0), DVec3::Y * V, MU),
                empty
            );
            assert_eq!(
                orbital_elements_from_state(DVec3::X * R, DVec3::new(0.0, bad, 0.0), MU),
                empty
            );
            assert_eq!(
                orbital_elements_from_state(DVec3::X * R, DVec3::Y * V, bad),
                empty
            );
            assert_eq!(
                orbital_elements_from_state_in_reference_frame(
                    DVec3::X * R,
                    DVec3::Y * V,
                    MU,
                    DVec3::new(bad, 0.0, 0.0),
                    DVec3::X
                ),
                empty
            );
            assert_eq!(
                orbital_elements_from_state_in_reference_frame(
                    DVec3::X * R,
                    DVec3::Y * V,
                    MU,
                    DVec3::Z,
                    DVec3::new(bad, 0.0, 0.0)
                ),
                empty
            );
        }
        assert_eq!(
            orbital_elements_from_state(DVec3::ZERO, DVec3::Y * V, MU),
            empty
        );
        assert_eq!(
            orbital_elements_from_state(DVec3::X * R, DVec3::Y * V, 0.0),
            empty
        );
        assert_eq!(
            orbital_elements_from_state(DVec3::X * R, DVec3::Y * V, -1.0),
            empty
        );
        assert_ne!(
            orbital_elements_from_state(DVec3::X * R, DVec3::Y * V, MU),
            empty
        );
    }
}
