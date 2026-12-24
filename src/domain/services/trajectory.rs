//! Patched-conics trajectory prediction (spec: `telemetry-ui`, "trajectory
//! prediction (patched conics)").
//!
//! Predicts a future trajectory by propagating two-body motion around a single
//! dominant body and switching that body when the arc crosses a body boundary.
//! When the body list declares parents (`GravityBody::with_parent`), the switch
//! is the Laplace sphere-of-influence boundary; otherwise it falls back to
//! acceleration dominance, which needs no hierarchy but differs materially
//! (3.57× for Earth–Sun: 9.246e8 m versus 2.588e8 m).
//!
//! The integrator is a fixed-step RK4 on `a = -μ r̂ / r²`. It is deliberately
//! simple and deterministic (AGENTS.md sections 44, 58): prediction is a
//! *display* aid, so stability and reproducibility matter more than long-horizon
//! accuracy.
//!
//! This module is Bevy-free and uses the shared domain vector representation.
//! the other domain services) and unit-tested without an app.

use crate::domain::math::DVec3;
use crate::domain::services::gravity::{
    gravitational_acceleration_from_mu, gravitational_parameter,
};
use serde::{Deserialize, Serialize};

/// A gravity source (planet / moon / star) in the shared prediction frame.
#[derive(Debug, Clone)]
pub struct GravityBody {
    pub name: String,
    /// Body centre in the common inertial frame, meters.
    pub position_m: DVec3,
    /// Body velocity in the common inertial frame, m/s. Zero for a frame in
    /// which the body is at rest; supply it when the frame is heliocentric so
    /// prograde/radial maneuver directions are body-relative.
    pub velocity_mps: DVec3,
    /// Standard gravitational parameter μ, in m³/s².
    pub mu_m3_s2: f64,
    /// Index of this body's parent in the same slice, when the caller declares
    /// a hierarchy. Declaring it switches patched-conic body selection from
    /// acceleration dominance to the Laplace sphere-of-influence boundary.
    pub parent: Option<usize>,
    /// Semi-major axis about the parent, meters. Required when `parent` is set.
    pub parent_orbit_radius_m: Option<f64>,
}

impl GravityBody {
    /// Construct an explicitly approximate prediction source from catalog mass.
    pub fn from_catalog_mass(name: impl Into<String>, position_m: DVec3, mass_kg: f64) -> Self {
        Self {
            name: name.into(),
            position_m,
            velocity_mps: DVec3::ZERO,
            mu_m3_s2: gravitational_parameter(mass_kg),
            parent: None,
            parent_orbit_radius_m: None,
        }
    }

    /// Construct a prediction source from a validated standard gravitational
    /// parameter.
    pub fn from_gravitational_parameter(
        name: impl Into<String>,
        position_m: DVec3,
        mu_m3_s2: f64,
    ) -> Self {
        Self {
            name: name.into(),
            position_m,
            velocity_mps: DVec3::ZERO,
            mu_m3_s2,
            parent: None,
            parent_orbit_radius_m: None,
        }
    }

    /// Supply the body's velocity in the prediction frame.
    pub fn with_velocity(mut self, velocity_mps: DVec3) -> Self {
        self.velocity_mps = velocity_mps;
        self
    }

    /// Declare this body as a satellite of `parent_index` with the given
    /// semi-major axis. Bodies that declare a parent are switched at their
    /// Laplace sphere-of-influence boundary rather than by raw acceleration.
    pub fn with_parent(mut self, parent_index: usize, orbital_semi_major_m: f64) -> Self {
        self.parent = Some(parent_index);
        self.parent_orbit_radius_m = Some(orbital_semi_major_m);
        self
    }

    /// Standard gravitational parameter μ = G·M (m³·s⁻²).
    pub fn mu(&self) -> f64 {
        self.mu_m3_s2
    }
}

/// Patched-conics sphere-of-influence radius: `a·(m_body/m_parent)^(2/5)`.
/// `orbital_semi_major_m` is the body's semi-major axis around its parent; the
/// result is the standard Laplace SOI radius from the body centre.
pub fn sphere_of_influence_radius(
    orbital_semi_major_m: f64,
    body_mass_kg: f64,
    parent_mass_kg: f64,
) -> f64 {
    if !orbital_semi_major_m.is_finite()
        || orbital_semi_major_m <= 0.0
        || !body_mass_kg.is_finite()
        || body_mass_kg <= 0.0
        || !parent_mass_kg.is_finite()
        || parent_mass_kg <= 0.0
    {
        return 0.0;
    }
    let ratio = (body_mass_kg / parent_mass_kg).powf(2.0 / 5.0);
    let radius = orbital_semi_major_m * ratio;
    if radius.is_finite() && radius > 0.0 {
        radius
    } else {
        0.0
    }
}

/// Laplace sphere-of-influence radius from validated standard gravitational
/// parameters. The μ ratio equals the mass ratio, so this is the same boundary
/// without requiring catalog masses.
pub fn sphere_of_influence_radius_from_mu(
    orbital_semi_major_m: f64,
    body_mu_m3_s2: f64,
    parent_mu_m3_s2: f64,
) -> f64 {
    sphere_of_influence_radius(orbital_semi_major_m, body_mu_m3_s2, parent_mu_m3_s2)
}

/// One predicted state along the trajectory.
#[derive(Debug, Clone, PartialEq)]
pub struct PredictionPoint {
    /// Time since the start of the prediction, seconds.
    pub time_s: f64,
    /// Position in the common inertial frame, meters.
    pub position_m: DVec3,
    /// Velocity in the common inertial frame, m/s.
    pub velocity_mps: DVec3,
    /// Index into the body list of the dominant central body at this point.
    pub body_index: usize,
}

/// A hypothetical instantaneous velocity change applied during a prediction.
/// This is planning data only: it never changes the authoritative vehicle state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ManeuverImpulse {
    /// Seconds after the start of the prediction when the impulse occurs.
    pub execute_after_s: f64,
    /// Planet-inertial velocity change in m/s.
    pub delta_v_mps: DVec3,
}

/// Local orbital direction of a planned maneuver, in the central body's frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManeuverDirection {
    Prograde,
    Retrograde,
    Normal,
    AntiNormal,
    RadialIn,
    RadialOut,
}

/// One planned maneuver at a future point of a predicted trajectory.
///
/// `magnitude_mps` is the delta-v along `direction`. The direction is resolved
/// against the body-relative state at the burn point, so the same node means
/// the same physical burn for a different initial state.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ManeuverNode {
    pub execute_after_s: f64,
    pub direction: ManeuverDirection,
    pub magnitude_mps: f64,
}

/// The MVP's single maneuver plan.
///
/// Validating here keeps persistence and the map UI from storing a node the
/// predictor would reject. Multiple nodes are deliberately not modelled yet.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ManeuverPlan {
    node: ManeuverNode,
}

/// A plan that could never be predicted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManeuverPlanError {
    InvalidNode,
}

impl std::fmt::Display for ManeuverPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("maneuver plan has an invalid node")
    }
}

impl ManeuverPlan {
    /// Validate and store one node.
    pub fn new(node: ManeuverNode) -> Result<Self, ManeuverPlanError> {
        if !node.execute_after_s.is_finite()
            || node.execute_after_s <= 0.0
            || !node.magnitude_mps.is_finite()
            || node.magnitude_mps < 0.0
        {
            return Err(ManeuverPlanError::InvalidNode);
        }
        Ok(Self { node })
    }

    pub const fn node(&self) -> ManeuverNode {
        self.node
    }

    /// Predict the trajectory with this plan's burn.
    pub fn predict(
        &self,
        bodies: &[GravityBody],
        position_m: DVec3,
        velocity_mps: DVec3,
        horizon_s: f64,
        step_s: f64,
    ) -> Result<TrajectoryPrediction, ManeuverPredictionError> {
        predict_patched_conics_with_node(
            bodies,
            position_m,
            velocity_mps,
            horizon_s,
            step_s,
            self.node,
        )
    }
}

impl ManeuverNode {
    /// Resolve the node into an inertial delta-v at the burn state.
    ///
    /// The local frame is built from the vehicle's state relative to the
    /// central body. A normal/anti-normal direction needs a defined orbit plane;
    /// a radial state with no angular momentum returns `None` instead of
    /// fabricating an axis.
    pub fn resolve_delta_v_mps(
        &self,
        central_body_position_m: DVec3,
        central_body_velocity_mps: DVec3,
        position_m: DVec3,
        velocity_mps: DVec3,
    ) -> Option<DVec3> {
        if !self.magnitude_mps.is_finite() || self.magnitude_mps < 0.0 {
            return None;
        }
        let relative_position = position_m - central_body_position_m;
        let relative_velocity = velocity_mps - central_body_velocity_mps;
        let radius_m = relative_position.length();
        let speed_mps = relative_velocity.length();
        if !radius_m.is_finite() || radius_m <= 0.0 || !speed_mps.is_finite() || speed_mps <= 0.0 {
            return None;
        }

        let prograde = relative_velocity / speed_mps;
        let radial = relative_position / radius_m;
        let unit = match self.direction {
            ManeuverDirection::Prograde => prograde,
            ManeuverDirection::Retrograde => -prograde,
            ManeuverDirection::RadialOut => radial,
            ManeuverDirection::RadialIn => -radial,
            ManeuverDirection::Normal | ManeuverDirection::AntiNormal => {
                let normal = relative_position.cross(relative_velocity);
                if normal.length() <= radius_m * speed_mps * 1.0e-9 {
                    return None;
                }
                let normal = normal.normalize();
                if self.direction == ManeuverDirection::Normal {
                    normal
                } else {
                    -normal
                }
            }
        };
        Some(unit * self.magnitude_mps)
    }
}

/// Where the current time sits relative to a planned maneuver's ignition
/// window. Times are seconds after the prediction start, the same clock as
/// [`ManeuverNode::execute_after_s`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BurnWindow {
    /// The ignition window has not opened yet.
    Waiting { seconds_until_open_s: f64 },
    /// Inside the ignition window and not past the node time.
    Open { seconds_until_node_s: f64 },
    /// The node time has passed.
    Overdue { seconds_since_node_s: f64 },
}

impl ManeuverNode {
    /// Classify `now_s` against this node with an ignition lead of `lead_s`.
    ///
    /// A lead longer than the node time opens the window at the prediction
    /// start. Returns `None` for non-finite times, a non-positive node time, or
    /// a negative lead, so a caller never displays a fabricated window.
    pub fn window(&self, now_s: f64, lead_s: f64) -> Option<BurnWindow> {
        if !self.execute_after_s.is_finite()
            || self.execute_after_s <= 0.0
            || !now_s.is_finite()
            || !lead_s.is_finite()
            || lead_s < 0.0
        {
            return None;
        }
        let open_s = (self.execute_after_s - lead_s).max(0.0);
        if now_s < open_s {
            Some(BurnWindow::Waiting {
                seconds_until_open_s: open_s - now_s,
            })
        } else if now_s <= self.execute_after_s {
            Some(BurnWindow::Open {
                seconds_until_node_s: self.execute_after_s - now_s,
            })
        } else {
            Some(BurnWindow::Overdue {
                seconds_since_node_s: now_s - self.execute_after_s,
            })
        }
    }
}

/// Exact state at a planned impulse, retained for UI markers and burn previews.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ManeuverPrediction {
    pub execute_after_s: f64,
    pub position_m: DVec3,
    pub pre_burn_velocity_mps: DVec3,
    pub post_burn_velocity_mps: DVec3,
    /// Index of the pre-burn point in [`TrajectoryPrediction::points`].
    pub pre_burn_point_index: usize,
}

/// Invalid planning inputs must not panic a presentation-only prediction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManeuverPredictionError {
    EmptyBodies,
    InvalidState,
    InvalidHorizon,
    InvalidStep,
    InvalidManeuver,
    ManeuverOutsideHorizon,
    /// The selected direction has no defined local frame at the burn state
    /// (for example a normal burn on a purely radial trajectory).
    UnavailableDirection,
}

/// The result of a patched-conics prediction.
#[derive(Debug, Clone, PartialEq)]
pub struct TrajectoryPrediction {
    /// One [`PredictionPoint`] per step, starting at t = 0.
    pub points: Vec<PredictionPoint>,
    /// Indices into `points` at which the central body changed. The first point
    /// is never listed.
    pub body_transitions: Vec<usize>,
    /// Metadata for the hypothetical impulse, when the prediction includes one.
    pub maneuver: Option<ManeuverPrediction>,
}

/// Index of the body that owns the patched-conic arc at `position_m`.
///
/// The rule follows the declared hierarchy:
/// - When at least one body is declared with [`GravityBody::with_parent`], the
///   arc belongs to the **smallest Laplace sphere of influence containing the
///   point**, or to the most massive root body when no satellite SOI contains
///   it. This is the standard patched-conic boundary.
/// - When no body declares a parent, selection uses acceleration dominance
///   (`μ/r²`), which needs no hierarchy but differs materially from the Laplace
///   boundary (3.57× for Earth–Sun).
pub fn dominant_body(position_m: DVec3, bodies: &[GravityBody]) -> usize {
    if bodies.is_empty() || !position_m.is_finite() {
        return 0;
    }
    if has_declared_hierarchy(bodies) {
        if let Some(index) = innermost_sphere_of_influence(position_m, bodies) {
            return index;
        }
        if let Some(index) = most_massive_root(bodies) {
            return index;
        }
    }
    acceleration_dominant_body(position_m, bodies)
}

fn has_declared_hierarchy(bodies: &[GravityBody]) -> bool {
    bodies.iter().any(|body| {
        body.parent.is_some_and(|parent| {
            bodies.get(parent).is_some()
                && body
                    .parent_orbit_radius_m
                    .is_some_and(|radius| radius.is_finite() && radius > 0.0)
        })
    })
}

/// Smallest declared SOI that contains the point, if any.
fn innermost_sphere_of_influence(position_m: DVec3, bodies: &[GravityBody]) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (index, body) in bodies.iter().enumerate() {
        let (Some(parent_index), Some(orbital_semi_major_m)) =
            (body.parent, body.parent_orbit_radius_m)
        else {
            continue;
        };
        let Some(parent) = bodies.get(parent_index) else {
            continue;
        };
        let soi_m = sphere_of_influence_radius_from_mu(
            orbital_semi_major_m,
            body.mu_m3_s2,
            parent.mu_m3_s2,
        );
        if soi_m <= 0.0 || (position_m - body.position_m).length() > soi_m {
            continue;
        }
        if best.is_none_or(|(_, best_soi_m)| soi_m < best_soi_m) {
            best = Some((index, soi_m));
        }
    }
    best.map(|(index, _)| index)
}

fn most_massive_root(bodies: &[GravityBody]) -> Option<usize> {
    bodies
        .iter()
        .enumerate()
        .filter(|(_, body)| body.parent.is_none())
        .max_by(|(_, a), (_, b)| a.mu_m3_s2.total_cmp(&b.mu_m3_s2))
        .map(|(index, _)| index)
}

fn acceleration_dominant_body(position_m: DVec3, bodies: &[GravityBody]) -> usize {
    let mut best = 0usize;
    let mut best_accel = f64::NEG_INFINITY;
    for (i, body) in bodies.iter().enumerate() {
        let r = position_m - body.position_m;
        let r_sq = r.length_squared();
        if r_sq < 1e-6 {
            return i; // effectively at this body's centre
        }
        let accel = body.mu() / r_sq;
        if accel > best_accel {
            best_accel = accel;
            best = i;
        }
    }
    best
}

/// Two-body acceleration at a point under a single central body.
fn central_accel(position_m: DVec3, bodies: &[GravityBody], body_index: usize) -> DVec3 {
    let body = &bodies[body_index];
    gravitational_acceleration_from_mu(body.mu(), position_m, body.position_m)
}

/// Propagate under `bodies` with fixed-step RK4 patched conics, switching the
/// central body each step according to [`dominant_body`]. Deterministic: the
/// same inputs always yield the same points (AGENTS.md section 44).
pub fn predict_patched_conics(
    bodies: &[GravityBody],
    position_m: DVec3,
    velocity_mps: DVec3,
    horizon_s: f64,
    step_s: f64,
) -> TrajectoryPrediction {
    predict_patched_conics_until_radius(bodies, position_m, velocity_mps, horizon_s, step_s, None)
}

/// Propagate patched conics until the horizon or the first sample at or below
/// an optional central-body radius. The caller retains responsibility for
/// interpolating the exact surface crossing between the final two samples.
pub fn predict_patched_conics_until_radius(
    bodies: &[GravityBody],
    position_m: DVec3,
    velocity_mps: DVec3,
    horizon_s: f64,
    step_s: f64,
    stop_radius_m: Option<f64>,
) -> TrajectoryPrediction {
    let invalid_stop_radius =
        stop_radius_m.is_some_and(|radius_m| !radius_m.is_finite() || radius_m <= 0.0);
    if invalid_stop_radius
        || validate_patched_conics_inputs(bodies, position_m, velocity_mps, horizon_s, step_s)
            .is_err()
    {
        return TrajectoryPrediction {
            points: Vec::new(),
            body_transitions: Vec::new(),
            maneuver: None,
        };
    }
    let steps = (horizon_s / step_s).round().max(0.0) as usize;

    let mut r = position_m;
    let mut v = velocity_mps;
    let mut current_body = dominant_body(r, bodies);
    let mut points = Vec::with_capacity(steps + 1);
    let mut transitions = Vec::new();

    points.push(make_point(0.0, r, v, current_body, bodies));

    for s in 1..=steps {
        let body = dominant_body(r, bodies);
        if body != current_body {
            transitions.push(s);
            current_body = body;
        }
        let (r_next, v_next) = rk4_step(r, v, bodies, current_body, step_s);
        r = r_next;
        v = v_next;
        points.push(make_point(s as f64 * step_s, r, v, current_body, bodies));
        if stop_radius_m
            .is_some_and(|radius_m| (r - bodies[current_body].position_m).length() <= radius_m)
        {
            break;
        }
    }

    TrajectoryPrediction {
        points,
        body_transitions: transitions,
        maneuver: None,
    }
}

/// Propagate a patched-conics trajectory with one hypothetical instantaneous
/// impulse. The burn is evaluated at its exact requested time, including when it
/// falls between regular prediction samples.
pub fn predict_patched_conics_with_impulse(
    bodies: &[GravityBody],
    position_m: DVec3,
    velocity_mps: DVec3,
    horizon_s: f64,
    step_s: f64,
    maneuver: ManeuverImpulse,
) -> Result<TrajectoryPrediction, ManeuverPredictionError> {
    validate_patched_conics_inputs(bodies, position_m, velocity_mps, horizon_s, step_s)?;
    if !maneuver.execute_after_s.is_finite()
        || maneuver.execute_after_s <= 0.0
        || !maneuver.delta_v_mps.is_finite()
    {
        return Err(ManeuverPredictionError::InvalidManeuver);
    }
    if maneuver.execute_after_s > horizon_s {
        return Err(ManeuverPredictionError::ManeuverOutsideHorizon);
    }
    predict_patched_conics_with_burn(
        bodies,
        position_m,
        velocity_mps,
        horizon_s,
        step_s,
        PlannedBurn::Fixed(maneuver),
    )
}

/// Propagate a patched-conics trajectory with one planned maneuver node.
///
/// The node's local direction is resolved from the body-relative state at the
/// burn point, so prograde means along the current velocity even when the
/// caller supplies a moving central body. Returns
/// [`ManeuverPredictionError::UnavailableDirection`] when the selected direction
/// has no defined frame at that state.
pub fn predict_patched_conics_with_node(
    bodies: &[GravityBody],
    position_m: DVec3,
    velocity_mps: DVec3,
    horizon_s: f64,
    step_s: f64,
    node: ManeuverNode,
) -> Result<TrajectoryPrediction, ManeuverPredictionError> {
    validate_patched_conics_inputs(bodies, position_m, velocity_mps, horizon_s, step_s)?;
    if !node.execute_after_s.is_finite()
        || node.execute_after_s <= 0.0
        || !node.magnitude_mps.is_finite()
        || node.magnitude_mps < 0.0
    {
        return Err(ManeuverPredictionError::InvalidManeuver);
    }
    if node.execute_after_s > horizon_s {
        return Err(ManeuverPredictionError::ManeuverOutsideHorizon);
    }
    predict_patched_conics_with_burn(
        bodies,
        position_m,
        velocity_mps,
        horizon_s,
        step_s,
        PlannedBurn::Node(node),
    )
}

#[derive(Debug, Clone, Copy)]
enum PlannedBurn {
    Fixed(ManeuverImpulse),
    Node(ManeuverNode),
}

impl PlannedBurn {
    fn execute_after_s(self) -> f64 {
        match self {
            Self::Fixed(impulse) => impulse.execute_after_s,
            Self::Node(node) => node.execute_after_s,
        }
    }

    fn delta_v_mps(
        self,
        central_body: &GravityBody,
        position_m: DVec3,
        velocity_mps: DVec3,
    ) -> Result<DVec3, ManeuverPredictionError> {
        match self {
            Self::Fixed(impulse) => Ok(impulse.delta_v_mps),
            Self::Node(node) => node
                .resolve_delta_v_mps(
                    central_body.position_m,
                    central_body.velocity_mps,
                    position_m,
                    velocity_mps,
                )
                .ok_or(ManeuverPredictionError::UnavailableDirection),
        }
    }
}

fn validate_patched_conics_inputs(
    bodies: &[GravityBody],
    position_m: DVec3,
    velocity_mps: DVec3,
    horizon_s: f64,
    step_s: f64,
) -> Result<(), ManeuverPredictionError> {
    if bodies.is_empty() {
        return Err(ManeuverPredictionError::EmptyBodies);
    }
    if !position_m.is_finite()
        || !velocity_mps.is_finite()
        || bodies.iter().enumerate().any(|(index, body)| {
            !body.position_m.is_finite()
                || !body.velocity_mps.is_finite()
                || !body.mu_m3_s2.is_finite()
                || body.mu_m3_s2 <= 0.0
                || body.parent.is_some_and(|parent| {
                    parent >= bodies.len()
                        || parent == index
                        || body
                            .parent_orbit_radius_m
                            .is_none_or(|radius_m| !radius_m.is_finite() || radius_m <= 0.0)
                })
        })
    {
        return Err(ManeuverPredictionError::InvalidState);
    }
    if !horizon_s.is_finite() || horizon_s <= 0.0 {
        return Err(ManeuverPredictionError::InvalidHorizon);
    }
    if !step_s.is_finite() || step_s <= 0.0 {
        return Err(ManeuverPredictionError::InvalidStep);
    }
    Ok(())
}

fn predict_patched_conics_with_burn(
    bodies: &[GravityBody],
    position_m: DVec3,
    velocity_mps: DVec3,
    horizon_s: f64,
    step_s: f64,
    burn: PlannedBurn,
) -> Result<TrajectoryPrediction, ManeuverPredictionError> {
    let execute_after_s = burn.execute_after_s();
    let mut time_s = 0.0;
    let mut position = position_m;
    let mut velocity = velocity_mps;
    let mut body_index = dominant_body(position, bodies);
    let mut points = vec![make_point(time_s, position, velocity, body_index, bodies)];
    let mut transitions = Vec::new();

    while time_s < horizon_s {
        let next_boundary_s = if time_s < execute_after_s {
            execute_after_s
        } else {
            horizon_s
        };
        let dt = (next_boundary_s - time_s).min(step_s);
        if dt > f64::EPSILON {
            let (next_position, next_velocity) =
                rk4_step(position, velocity, bodies, body_index, dt);
            position = next_position;
            velocity = next_velocity;
            time_s += dt;

            let next_body_index = dominant_body(position, bodies);
            if next_body_index != body_index {
                transitions.push(points.len());
                body_index = next_body_index;
            }
            points.push(make_point(time_s, position, velocity, body_index, bodies));
        }

        if (time_s - execute_after_s).abs() <= f64::EPSILON {
            let pre_burn_point_index = points.len() - 1;
            let pre_burn_velocity_mps = velocity;
            velocity += burn.delta_v_mps(&bodies[body_index], position, velocity)?;
            let prediction = ManeuverPrediction {
                execute_after_s,
                position_m: position,
                pre_burn_velocity_mps,
                post_burn_velocity_mps: velocity,
                pre_burn_point_index,
            };
            points.push(make_point(time_s, position, velocity, body_index, bodies));

            while time_s < horizon_s {
                let dt = (horizon_s - time_s).min(step_s);
                let (next_position, next_velocity) =
                    rk4_step(position, velocity, bodies, body_index, dt);
                position = next_position;
                velocity = next_velocity;
                time_s += dt;

                let next_body_index = dominant_body(position, bodies);
                if next_body_index != body_index {
                    transitions.push(points.len());
                    body_index = next_body_index;
                }
                points.push(make_point(time_s, position, velocity, body_index, bodies));
            }

            return Ok(TrajectoryPrediction {
                points,
                body_transitions: transitions,
                maneuver: Some(prediction),
            });
        }
    }

    Err(ManeuverPredictionError::ManeuverOutsideHorizon)
}

fn rk4_step(
    r: DVec3,
    v: DVec3,
    bodies: &[GravityBody],
    body_index: usize,
    dt: f64,
) -> (DVec3, DVec3) {
    let half = dt * 0.5;
    let a1 = central_accel(r, bodies, body_index);
    let r2 = r + v * half;
    let v2 = v + a1 * half;
    let a2 = central_accel(r2, bodies, body_index);
    let r3 = r + v2 * half;
    let v3 = v + a2 * half;
    let a3 = central_accel(r3, bodies, body_index);
    let r4 = r + v3 * dt;
    let v4 = v + a3 * dt;
    let a4 = central_accel(r4, bodies, body_index);

    let v_next = v + (a1 + a2 + a2 + a3 + a3 + a4) * (dt / 6.0);
    let r_next = r + (v + v2 + v2 + v3 + v3 + v4) * (dt / 6.0);
    (r_next, v_next)
}

fn make_point(
    time_s: f64,
    r: DVec3,
    v: DVec3,
    body_index: usize,
    _bodies: &[GravityBody],
) -> PredictionPoint {
    PredictionPoint {
        time_s,
        position_m: r,
        velocity_mps: v,
        body_index,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::gravity::circular_orbit_speed_mps;

    const EARTH_MASS_KG: f64 = 5.97237e24;
    const SUN_MASS_KG: f64 = 1.989e30;
    const EARTH_RADIUS_M: f64 = 6_371_000.0;

    fn earth_at_origin() -> GravityBody {
        GravityBody::from_catalog_mass("Earth", DVec3::ZERO, EARTH_MASS_KG)
    }

    #[test]
    fn validated_gravity_body_preserves_its_gravitational_parameter() {
        let mu_m3_s2 = gravitational_parameter(EARTH_MASS_KG);
        let body = GravityBody::from_gravitational_parameter("Earth", DVec3::ZERO, mu_m3_s2);

        assert_eq!(body.mu(), mu_m3_s2);
    }

    #[test]
    fn circular_orbit_stays_on_sphere_after_one_period() {
        // Spec "trajectory prediction": an RK4 two-body conic on a circular
        // Earth orbit should keep a near-constant radius across one revolution.
        let body = earth_at_origin();
        let r = EARTH_RADIUS_M + 200_000.0;
        let v_circ = circular_orbit_speed_mps(EARTH_MASS_KG, r);
        let period = 2.0 * std::f64::consts::PI * (r.powi(3) / body.mu()).sqrt();

        let pred = predict_patched_conics(
            &[body],
            DVec3::new(r, 0.0, 0.0),
            DVec3::new(0.0, 0.0, v_circ),
            period,
            30.0,
        );
        assert!(pred.points.len() > 2);

        let (r0, v0) = (pred.points[0].position_m, pred.points[0].velocity_mps);
        let (r_end, v_end) = (
            pred.points.last().unwrap().position_m,
            pred.points.last().unwrap().velocity_mps,
        );
        // RK4 is 4th order: over one revolution the radius drifts ~O(h⁴) —
        // tens of centimetres at a 30 s step. A few metres is the honest
        // display-level bound (patched conics is a prediction aid, AGENTS.md 58).
        assert!(
            (r0.length() - r_end.length()).abs() < 5.0,
            "radial drift {} m over one orbit",
            (r0.length() - r_end.length()).abs()
        );
        assert!(
            (v0.length() - v_end.length()).abs() < 0.1,
            "speed drift {} m/s over one orbit",
            (v0.length() - v_end.length()).abs()
        );
        // No SOI transition with a single body.
        assert!(pred.body_transitions.is_empty());
        // Every sample remains a finite inertial state.
        assert!(pred
            .points
            .iter()
            .all(|p| p.position_m.is_finite() && p.velocity_mps.is_finite()));
    }

    #[test]
    fn dominant_body_picks_strongest_local_gravity() {
        // A massive but distant body vs a light but close body: raw
        // acceleration (μ/r²) decides, so the close light body wins up close.
        let sun = GravityBody::from_catalog_mass("Sun", DVec3::new(-1e11, 0.0, 0.0), SUN_MASS_KG);
        let earth = earth_at_origin();
        let bodies = [sun, earth];
        // Object 2 500 km from Earth's centre (well inside Earth's SOI).
        let near_earth = DVec3::new(2.5e6, 0.0, 0.0);
        assert_eq!(dominant_body(near_earth, &bodies), 1, "expected Earth");
        // Object close to the Sun, far from Earth.
        let near_sun = DVec3::new(-9.9e10, 0.0, 0.0);
        assert_eq!(dominant_body(near_sun, &bodies), 0, "expected Sun");
    }

    #[test]
    fn declared_hierarchy_switches_at_the_laplace_sphere_of_influence() {
        // Earth orbits the Sun at 1 AU. Declaring that parent makes the arc
        // follow Earth's Laplace SOI (9.246e8 m), not the raw
        // acceleration-dominance boundary (2.588e8 m).
        let sun =
            GravityBody::from_catalog_mass("Sun", DVec3::new(-1.496e11, 0.0, 0.0), SUN_MASS_KG);
        let earth = GravityBody::from_catalog_mass("Earth", DVec3::ZERO, EARTH_MASS_KG)
            .with_parent(0, 1.496e11);
        let bodies = [sun, earth];
        let soi_m = sphere_of_influence_radius(1.496e11, EARTH_MASS_KG, SUN_MASS_KG);
        let dominance_m = 1.496e11 * (EARTH_MASS_KG / SUN_MASS_KG).sqrt();
        assert!(soi_m > dominance_m);

        let between = DVec3::new(0.5 * (dominance_m + soi_m), 0.0, 0.0);
        assert_eq!(
            dominant_body(between, &bodies),
            1,
            "inside Earth's SOI the Earth remains central"
        );
        assert_eq!(
            acceleration_dominant_body(between, &bodies),
            0,
            "the dominance rule would already have switched to the Sun"
        );
        assert_eq!(
            dominant_body(DVec3::new(soi_m * 1.01, 0.0, 0.0), &bodies),
            0,
            "outside Earth's SOI the Sun owns the arc"
        );
    }

    #[test]
    fn nested_hierarchy_picks_the_innermost_sphere_of_influence() {
        const MOON_MASS_KG: f64 = 7.342e22;
        let sun =
            GravityBody::from_catalog_mass("Sun", DVec3::new(-1.496e11, 0.0, 0.0), SUN_MASS_KG);
        let earth = GravityBody::from_catalog_mass("Earth", DVec3::ZERO, EARTH_MASS_KG)
            .with_parent(0, 1.496e11);
        let moon = GravityBody::from_catalog_mass("Moon", DVec3::X * 3.844e8, MOON_MASS_KG)
            .with_parent(1, 3.844e8);
        let bodies = [sun, earth, moon];

        assert_eq!(
            dominant_body(DVec3::X * (EARTH_RADIUS_M + 400_000.0), &bodies),
            1,
            "a LEO state is inside Earth's SOI and far outside the Moon's"
        );
        assert_eq!(
            dominant_body(DVec3::X * (3.844e8 + 1.0e6), &bodies),
            2,
            "a near-Moon state is inside both SOIs, so the smaller one wins"
        );
        assert_eq!(
            dominant_body(DVec3::X * 7.5e7, &bodies),
            1,
            "between the Moon and Earth SOIs the Earth remains central"
        );
    }

    #[test]
    fn acceleration_dominance_switches_central_body() {
        // Spec "multi-body propagation": as the object moves from Earth toward
        // the Sun, the acceleration-dominant central body must switch exactly
        // once. This is not a Laplace SOI boundary crossing.
        let sun = GravityBody::from_catalog_mass("Sun", DVec3::new(-1.5e11, 0.0, 0.0), SUN_MASS_KG);
        let earth = GravityBody::from_catalog_mass("Earth", DVec3::ZERO, EARTH_MASS_KG);
        let bodies = [sun, earth];
        // Start 2 000 km above Earth, moving directly away from the Sun.
        let r0 = DVec3::new(EARTH_RADIUS_M + 2_000_000.0, 0.0, 0.0);
        let v0 = DVec3::new(0.0, 0.0, 11_000.0); // ~escape-ish, radial-ish in z
        let pred = predict_patched_conics(&bodies, r0, v0, 200_000.0, 500.0);

        let first_body = pred.points[0].body_index;
        let last_body = pred.points.last().unwrap().body_index;
        assert_eq!(first_body, 1, "must start dominated by Earth");
        assert_eq!(last_body, 0, "must end dominated by the Sun");
        assert!(
            !pred.body_transitions.is_empty(),
            "a dominant-body transition must be recorded"
        );
        // Only one crossing in this simplified two-body system.
        assert_eq!(pred.body_transitions.len(), 1);
    }

    #[test]
    fn surface_stop_radius_is_measured_from_the_central_body() {
        let body_position_m = DVec3::new(1.0e7, 2.0e6, -3.0e6);
        let body_radius_m = 6_371_000.0;
        let body = GravityBody::from_gravitational_parameter(
            "offset",
            body_position_m,
            gravitational_parameter(EARTH_MASS_KG),
        );
        let start = body_position_m + DVec3::X * (body_radius_m + 10_000.0);
        let prediction = predict_patched_conics_until_radius(
            &[body],
            start,
            -DVec3::X * 100.0,
            2_000.0,
            1.0,
            Some(body_radius_m),
        );

        let last = prediction.points.last().expect("surface impact sample");
        assert!(
            (last.position_m - body_position_m).length() <= body_radius_m + 1.0,
            "prediction did not stop at the body-relative surface"
        );
        assert!(
            prediction.points.len() < 2_000,
            "origin-relative radius would not have stopped at the body surface"
        );
    }

    #[test]
    fn soi_radius_scales_with_mass_ratio() {
        // A heavier body has a larger sphere of influence.
        let small = sphere_of_influence_radius(1.5e11, EARTH_MASS_KG, SUN_MASS_KG);
        let big = sphere_of_influence_radius(1.5e11, 5.0 * EARTH_MASS_KG, SUN_MASS_KG);
        assert!(big > small, "heavier body must have a larger SOI");
        assert!(small > 0.0 && small.is_finite());
    }

    #[test]
    fn prediction_is_deterministic() {
        let sun = GravityBody::from_catalog_mass("Sun", DVec3::new(-1.5e11, 0.0, 0.0), SUN_MASS_KG);
        let earth = earth_at_origin();
        let bodies = [sun, earth];
        let r0 = DVec3::new(EARTH_RADIUS_M + 300_000.0, 0.0, 0.0);
        let v0 = DVec3::new(0.0, 0.0, 7_900.0);
        let a = predict_patched_conics(&bodies, r0, v0, 10_000.0, 200.0);
        let b = predict_patched_conics(&bodies, r0, v0, 10_000.0, 200.0);
        assert_eq!(
            a.points, b.points,
            "identical inputs must yield identical predictions"
        );
        assert_eq!(a.body_transitions, b.body_transitions);
    }

    #[test]
    fn impulse_is_applied_at_the_exact_requested_time() {
        let r = EARTH_RADIUS_M + 300_000.0;
        let v = circular_orbit_speed_mps(EARTH_MASS_KG, r);
        let delta_v_mps = DVec3::new(0.0, 0.0, 120.0);
        let prediction = predict_patched_conics_with_impulse(
            &[earth_at_origin()],
            DVec3::new(r, 0.0, 0.0),
            DVec3::new(0.0, 0.0, v),
            600.0,
            60.0,
            ManeuverImpulse {
                execute_after_s: 123.45,
                delta_v_mps,
            },
        )
        .expect("valid maneuver prediction");

        let maneuver = prediction.maneuver.expect("maneuver metadata");
        let pre_burn = &prediction.points[maneuver.pre_burn_point_index];
        let post_burn = &prediction.points[maneuver.pre_burn_point_index + 1];
        assert!((pre_burn.time_s - 123.45).abs() < 1e-9);
        assert_eq!(pre_burn.time_s, post_burn.time_s);
        assert_eq!(pre_burn.position_m, post_burn.position_m);
        assert_eq!(post_burn.velocity_mps, pre_burn.velocity_mps + delta_v_mps);
        assert_eq!(maneuver.pre_burn_velocity_mps, pre_burn.velocity_mps);
        assert_eq!(maneuver.post_burn_velocity_mps, post_burn.velocity_mps);
    }

    #[test]
    fn invalid_or_out_of_horizon_impulses_are_rejected() {
        let state = (
            DVec3::new(EARTH_RADIUS_M + 200_000.0, 0.0, 0.0),
            DVec3::Z * 7_800.0,
        );
        let invalid = predict_patched_conics_with_impulse(
            &[earth_at_origin()],
            state.0,
            state.1,
            600.0,
            30.0,
            ManeuverImpulse {
                execute_after_s: 0.0,
                delta_v_mps: DVec3::Y,
            },
        );
        assert_eq!(invalid, Err(ManeuverPredictionError::InvalidManeuver));

        let outside_horizon = predict_patched_conics_with_impulse(
            &[earth_at_origin()],
            state.0,
            state.1,
            600.0,
            30.0,
            ManeuverImpulse {
                execute_after_s: 601.0,
                delta_v_mps: DVec3::Y,
            },
        );
        assert_eq!(
            outside_horizon,
            Err(ManeuverPredictionError::ManeuverOutsideHorizon)
        );
    }

    #[test]
    fn maneuver_directions_resolve_in_the_body_relative_frame() {
        let position_m = DVec3::X * 7_000_000.0;
        let velocity_mps = DVec3::Y * 7_500.0;
        let node = |direction| ManeuverNode {
            execute_after_s: 100.0,
            direction,
            magnitude_mps: 10.0,
        };
        let resolve = |direction| {
            node(direction)
                .resolve_delta_v_mps(DVec3::ZERO, DVec3::ZERO, position_m, velocity_mps)
                .expect("the circular frame is defined")
        };

        let assert_close = |actual: DVec3, expected: DVec3| {
            assert!(
                (actual - expected).length() < 1.0e-12,
                "{actual:?} != {expected:?}"
            );
        };
        assert_close(resolve(ManeuverDirection::Prograde), DVec3::Y * 10.0);
        assert_close(resolve(ManeuverDirection::Retrograde), -DVec3::Y * 10.0);
        assert_close(resolve(ManeuverDirection::RadialOut), DVec3::X * 10.0);
        assert_close(resolve(ManeuverDirection::RadialIn), -DVec3::X * 10.0);
        // r × v = +Z for this prograde equatorial state.
        assert_close(resolve(ManeuverDirection::Normal), DVec3::Z * 10.0);
        assert_close(resolve(ManeuverDirection::AntiNormal), -DVec3::Z * 10.0);
    }

    #[test]
    fn maneuver_directions_use_the_supplied_body_velocity() {
        // The body moves at 30 km/s along +X; the vehicle's inertial velocity
        // adds 1 km/s along +Y. Prograde must still be the body-relative +Y.
        let body_velocity_mps = DVec3::X * 30_000.0;
        let position_m = DVec3::X * 7_000_000.0;
        let velocity_mps = body_velocity_mps + DVec3::Y * 1_000.0;
        let node = ManeuverNode {
            execute_after_s: 100.0,
            direction: ManeuverDirection::Prograde,
            magnitude_mps: 5.0,
        };
        assert_eq!(
            node.resolve_delta_v_mps(DVec3::ZERO, body_velocity_mps, position_m, velocity_mps),
            Some(DVec3::Y * 5.0)
        );
    }

    #[test]
    fn normal_direction_on_a_radial_state_is_unavailable() {
        let node = ManeuverNode {
            execute_after_s: 100.0,
            direction: ManeuverDirection::Normal,
            magnitude_mps: 10.0,
        };
        assert_eq!(
            node.resolve_delta_v_mps(
                DVec3::ZERO,
                DVec3::ZERO,
                DVec3::X * 7_000_000.0,
                DVec3::X * 1_000.0,
            ),
            None,
            "a radial state has no orbit plane to define a normal"
        );
    }

    #[test]
    fn node_prediction_applies_the_direction_at_the_burn_state() {
        let radius_m = EARTH_RADIUS_M + 300_000.0;
        let speed_mps = circular_orbit_speed_mps(EARTH_MASS_KG, radius_m);
        let prediction = predict_patched_conics_with_node(
            &[earth_at_origin()],
            DVec3::new(radius_m, 0.0, 0.0),
            DVec3::new(0.0, 0.0, speed_mps),
            600.0,
            30.0,
            ManeuverNode {
                execute_after_s: 100.0,
                direction: ManeuverDirection::Prograde,
                magnitude_mps: 10.0,
            },
        )
        .expect("valid node prediction");

        let maneuver = prediction.maneuver.expect("node metadata");
        let pre = &prediction.points[maneuver.pre_burn_point_index];
        let post = &prediction.points[maneuver.pre_burn_point_index + 1];
        let expected_delta_v_mps = pre.velocity_mps.normalize() * 10.0;
        assert!(
            (post.velocity_mps - pre.velocity_mps - expected_delta_v_mps).length() < 1.0e-9,
            "post-burn velocity must add the prograde node delta-v"
        );
        assert_eq!(maneuver.post_burn_velocity_mps, post.velocity_mps);
    }

    #[test]
    fn node_prediction_rejects_invalid_or_unavailable_nodes() {
        let radius_m = EARTH_RADIUS_M + 300_000.0;
        let speed_mps = circular_orbit_speed_mps(EARTH_MASS_KG, radius_m);
        let position_m = DVec3::new(radius_m, 0.0, 0.0);
        let velocity_mps = DVec3::new(0.0, 0.0, speed_mps);

        let invalid = predict_patched_conics_with_node(
            &[earth_at_origin()],
            position_m,
            velocity_mps,
            600.0,
            30.0,
            ManeuverNode {
                execute_after_s: 0.0,
                direction: ManeuverDirection::Prograde,
                magnitude_mps: 10.0,
            },
        );
        assert_eq!(invalid, Err(ManeuverPredictionError::InvalidManeuver));

        let unavailable = predict_patched_conics_with_node(
            &[earth_at_origin()],
            DVec3::X * 7_000_000.0,
            DVec3::X * 1_000.0,
            600.0,
            30.0,
            ManeuverNode {
                execute_after_s: 100.0,
                direction: ManeuverDirection::Normal,
                magnitude_mps: 10.0,
            },
        );
        assert_eq!(
            unavailable,
            Err(ManeuverPredictionError::UnavailableDirection)
        );

        let outside_horizon = predict_patched_conics_with_node(
            &[earth_at_origin()],
            position_m,
            velocity_mps,
            600.0,
            30.0,
            ManeuverNode {
                execute_after_s: 601.0,
                direction: ManeuverDirection::Prograde,
                magnitude_mps: 10.0,
            },
        );
        assert_eq!(
            outside_horizon,
            Err(ManeuverPredictionError::ManeuverOutsideHorizon)
        );
    }

    #[test]
    fn burn_window_transitions_from_waiting_to_open_to_overdue() {
        let node = ManeuverNode {
            execute_after_s: 100.0,
            direction: ManeuverDirection::Prograde,
            magnitude_mps: 10.0,
        };
        assert_eq!(
            node.window(70.0, 10.0),
            Some(BurnWindow::Waiting {
                seconds_until_open_s: 20.0
            })
        );
        assert_eq!(
            node.window(90.0, 10.0),
            Some(BurnWindow::Open {
                seconds_until_node_s: 10.0
            })
        );
        assert_eq!(
            node.window(100.0, 10.0),
            Some(BurnWindow::Open {
                seconds_until_node_s: 0.0
            })
        );
        assert_eq!(
            node.window(103.0, 10.0),
            Some(BurnWindow::Overdue {
                seconds_since_node_s: 3.0
            })
        );
    }

    #[test]
    fn burn_window_opens_at_the_start_when_the_lead_exceeds_the_node_time() {
        let node = ManeuverNode {
            execute_after_s: 5.0,
            direction: ManeuverDirection::Retrograde,
            magnitude_mps: 1.0,
        };
        assert_eq!(
            node.window(0.0, 30.0),
            Some(BurnWindow::Open {
                seconds_until_node_s: 5.0
            })
        );
    }

    #[test]
    fn burn_window_rejects_invalid_times() {
        let node = ManeuverNode {
            execute_after_s: 100.0,
            direction: ManeuverDirection::Prograde,
            magnitude_mps: 10.0,
        };
        assert_eq!(node.window(f64::NAN, 10.0), None);
        assert_eq!(node.window(10.0, -1.0), None);
        let invalid_node = ManeuverNode {
            execute_after_s: 0.0,
            ..node
        };
        assert_eq!(invalid_node.window(0.0, 10.0), None);
    }

    #[test]
    fn maneuver_plan_rejects_invalid_nodes() {
        for node in [
            ManeuverNode {
                execute_after_s: 0.0,
                direction: ManeuverDirection::Prograde,
                magnitude_mps: 10.0,
            },
            ManeuverNode {
                execute_after_s: f64::NAN,
                direction: ManeuverDirection::Prograde,
                magnitude_mps: 10.0,
            },
            ManeuverNode {
                execute_after_s: 100.0,
                direction: ManeuverDirection::Prograde,
                magnitude_mps: -1.0,
            },
        ] {
            assert_eq!(ManeuverPlan::new(node), Err(ManeuverPlanError::InvalidNode));
        }
    }

    #[test]
    fn maneuver_plan_round_trips_through_ron() {
        let plan = ManeuverPlan::new(ManeuverNode {
            execute_after_s: 540.0,
            direction: ManeuverDirection::Normal,
            magnitude_mps: 12.5,
        })
        .expect("valid node");
        let text = ron::to_string(&plan).expect("plan serializes");
        let restored: ManeuverPlan = ron::from_str(&text).expect("plan deserializes");
        assert_eq!(restored, plan);
        assert_eq!(restored.node().direction, ManeuverDirection::Normal);
    }

    #[test]
    fn maneuver_plan_predicts_with_its_own_node() {
        let radius_m = EARTH_RADIUS_M + 300_000.0;
        let speed_mps = circular_orbit_speed_mps(EARTH_MASS_KG, radius_m);
        let plan = ManeuverPlan::new(ManeuverNode {
            execute_after_s: 120.0,
            direction: ManeuverDirection::Prograde,
            magnitude_mps: 5.0,
        })
        .expect("valid node");
        let prediction = plan
            .predict(
                &[earth_at_origin()],
                DVec3::new(radius_m, 0.0, 0.0),
                DVec3::new(0.0, 0.0, speed_mps),
                600.0,
                30.0,
            )
            .expect("plan predicts");
        assert_eq!(
            prediction.maneuver.expect("plan metadata").execute_after_s,
            120.0
        );
    }
    #[test]
    fn sphere_of_influence_fails_closed_on_invalid_inputs() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                sphere_of_influence_radius(bad, EARTH_MASS_KG, SUN_MASS_KG),
                0.0
            );
            assert_eq!(sphere_of_influence_radius(1.496e11, bad, SUN_MASS_KG), 0.0);
            assert_eq!(
                sphere_of_influence_radius(1.496e11, EARTH_MASS_KG, bad),
                0.0
            );
        }
        assert_eq!(
            sphere_of_influence_radius(0.0, EARTH_MASS_KG, SUN_MASS_KG),
            0.0
        );
        assert_eq!(
            sphere_of_influence_radius(-1.0, EARTH_MASS_KG, SUN_MASS_KG),
            0.0
        );
        assert_eq!(sphere_of_influence_radius(1.496e11, 0.0, SUN_MASS_KG), 0.0);
        assert_eq!(sphere_of_influence_radius(1.496e11, -1.0, SUN_MASS_KG), 0.0);
        assert_eq!(
            sphere_of_influence_radius(1.496e11, EARTH_MASS_KG, 0.0),
            0.0
        );
        assert_eq!(
            sphere_of_influence_radius(1.496e11, EARTH_MASS_KG, -1.0),
            0.0
        );
        assert!(sphere_of_influence_radius(1.496e11, EARTH_MASS_KG, SUN_MASS_KG) > 0.0);
    }
    #[test]
    fn invalid_patched_conic_inputs_fail_closed_without_panicking() {
        let body = earth_at_origin();
        let r = EARTH_RADIUS_M + 200_000.0;
        let v = circular_orbit_speed_mps(EARTH_MASS_KG, r);
        let position = DVec3::new(r, 0.0, 0.0);
        let velocity = DVec3::new(0.0, 0.0, v);
        let valid_maneuver = ManeuverImpulse {
            execute_after_s: 10.0,
            delta_v_mps: DVec3::X,
        };
        assert_eq!(dominant_body(DVec3::ZERO, &[]), 0);
        assert!(
            predict_patched_conics(std::slice::from_ref(&body), position, velocity, 100.0, 10.0)
                .points
                .len()
                > 1
        );

        for prediction in [
            predict_patched_conics(&[], position, velocity, 100.0, 10.0),
            predict_patched_conics(
                std::slice::from_ref(&body),
                position,
                velocity,
                f64::NAN,
                10.0,
            ),
            predict_patched_conics(std::slice::from_ref(&body), position, velocity, 0.0, 10.0),
            predict_patched_conics(
                std::slice::from_ref(&body),
                position,
                velocity,
                100.0,
                f64::NAN,
            ),
            predict_patched_conics(std::slice::from_ref(&body), position, velocity, 100.0, 0.0),
            predict_patched_conics(
                std::slice::from_ref(&body),
                DVec3::NAN,
                velocity,
                100.0,
                10.0,
            ),
            predict_patched_conics(
                std::slice::from_ref(&body),
                position,
                DVec3::INFINITY,
                100.0,
                10.0,
            ),
            predict_patched_conics_until_radius(
                std::slice::from_ref(&body),
                position,
                velocity,
                100.0,
                10.0,
                Some(f64::NAN),
            ),
            predict_patched_conics_until_radius(
                std::slice::from_ref(&body),
                position,
                velocity,
                100.0,
                10.0,
                Some(-1.0),
            ),
        ] {
            assert!(prediction.points.is_empty());
            assert!(prediction.body_transitions.is_empty());
            assert!(prediction.maneuver.is_none());
        }

        let mut bad_mu = body.clone();
        bad_mu.mu_m3_s2 = f64::NAN;
        let mut negative_mu = body.clone();
        negative_mu.mu_m3_s2 = -1.0;
        let mut bad_position = body.clone();
        bad_position.position_m = DVec3::NAN;
        let mut bad_velocity = body.clone();
        bad_velocity.velocity_mps = DVec3::INFINITY;
        let mut bad_parent = body.clone();
        bad_parent.parent = Some(9);
        let mut self_parent = body.clone();
        self_parent.parent = Some(0);
        self_parent.parent_orbit_radius_m = Some(1.0e11);
        let mut bad_parent_radius = body.clone();
        bad_parent_radius.parent = Some(0);
        bad_parent_radius.parent_orbit_radius_m = None;
        for bad_body in [
            bad_mu,
            negative_mu,
            bad_position,
            bad_velocity,
            bad_parent,
            self_parent,
            bad_parent_radius,
        ] {
            let prediction = predict_patched_conics(
                std::slice::from_ref(&bad_body),
                position,
                velocity,
                100.0,
                10.0,
            );
            assert!(prediction.points.is_empty());
            assert_eq!(
                predict_patched_conics_with_impulse(
                    &[bad_body],
                    position,
                    velocity,
                    100.0,
                    10.0,
                    valid_maneuver,
                ),
                Err(ManeuverPredictionError::InvalidState)
            );
        }
    }
}
