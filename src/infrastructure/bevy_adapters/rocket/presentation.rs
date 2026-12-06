//! Presentation adapters for the authoritative rocket dynamics state.

use super::components::{
    GroundRest, RocketMissionState, RocketPhysicsState, RocketRenderState, TipOverState,
};
use super::planet::RocketBoundPlanet;
use crate::domain::math::{DQuat, DVec3};
use crate::domain::services::body_orientation::BodyOrientation;
use crate::domain::services::reference_frames::{
    body_fixed_to_planet_inertial_rotation, body_fixed_to_planet_inertial_rotation_at,
};
use crate::domain::services::rocket_dynamics::RocketDynamicsState;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::physical_scale::PhysicalScale;
use crate::infrastructure::bevy_adapters::rocket::components::PrimaryVehicle;
use crate::infrastructure::bevy_adapters::terrain::render::RenderOrigin;
use bevy::prelude::{Query, Res, ResMut, Resource, Time, Transform};
use bevy::time::Fixed;

/// One presentation timestamp shared by the planet, terrain, clouds and the
/// interpolated vehicle.
///
/// The authoritative ephemeris snapshot is evaluated once per fixed tick. The
/// vehicle is rendered between ticks, so applying the snapshot orientation
/// directly to a rotating surface makes the ground advance in whole-tick steps
/// while the rocket moves continuously. `body_to_inertial` rotates that snapshot
/// back to the same presentation time the vehicle uses; `None` means no bound
/// planet is active and consumers should fall back to the snapshot itself.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct PresentationBodyRotation(pub Option<DQuat>);

impl PresentationBodyRotation {
    /// Resolve the shared presentation rotation, falling back to the snapshot
    /// orientation when the rocket presentation has not initialized yet.
    pub fn resolve(&self, orientation: &BodyOrientation) -> DQuat {
        self.0
            .unwrap_or_else(|| body_fixed_to_planet_inertial_rotation(orientation))
    }
}

/// Resolve an optional presentation resource for systems that are also built in
/// isolation (tests, headless capture, or before the rocket presentation first
/// runs). The snapshot orientation is the correct fallback: it is what the
/// simulation itself evaluated.
pub fn resolve_presentation_rotation(
    presentation: Option<&PresentationBodyRotation>,
    orientation: &BodyOrientation,
) -> DQuat {
    presentation
        .map(|presentation| presentation.resolve(orientation))
        .unwrap_or_else(|| body_fixed_to_planet_inertial_rotation(orientation))
}

/// Evaluate the shared presentation rotation at the vehicle's render timestamp.
///
/// Surface-constrained states (`Landing`, `Landed`, `Crashed`, or a grounded
/// rest) intentionally freeze render interpolation in `capture_render_state`, so
/// their effective alpha is one: terrain and vehicle must stay on the newest
/// fixed pose rather than drifting one tick apart.
#[expect(
    clippy::type_complexity,
    reason = "The query reads the cohesive state that decides whether render interpolation is frozen for a surface-constrained vehicle."
)]
pub fn update_presentation_body_rotation(
    fixed_time: Res<Time<Fixed>>,
    snapshot: Res<EphemerisSnapshot>,
    bound_planet: Res<RocketBoundPlanet>,
    rocket_query: Query<
        (
            &RocketPhysicsState,
            Option<&RocketMissionState>,
            Option<&GroundRest>,
            Option<&TipOverState>,
        ),
        PrimaryVehicle,
    >,
    mut presentation: ResMut<PresentationBodyRotation>,
) {
    let Some(bound_id) = bound_planet.0.as_ref() else {
        presentation.0 = None;
        return;
    };
    let Some(orientation) = snapshot.orientation_for_catalog_body(bound_id.as_str()) else {
        presentation.0 = None;
        return;
    };
    let surface_constrained =
        rocket_query
            .iter()
            .next()
            .is_some_and(|(_rocket, mission, ground_rest, tip_over)| {
                !tip_over.is_some_and(TipOverState::is_toppling)
                    && (mission.is_some_and(|mission| {
                        matches!(
                            *mission,
                            RocketMissionState::Landing
                                | RocketMissionState::Landed
                                | RocketMissionState::Crashed
                        )
                    }) || ground_rest.is_some_and(|rest| rest.active))
            });
    let alpha = if surface_constrained {
        1.0
    } else {
        fixed_time.overstep_fraction() as f64
    };
    let offset_s = -(1.0 - alpha) * fixed_time.timestep().as_secs_f64();
    presentation.0 = Some(body_fixed_to_planet_inertial_rotation_at(
        orientation,
        offset_s,
    ));
}

/// Snapshot fixed-step simulation state for subsequent render interpolation.
#[expect(
    clippy::type_complexity,
    reason = "The snapshot query reads the cohesive state that controls one presentation transition."
)]
pub fn capture_render_state(
    mut rocket_query: Query<(
        &RocketPhysicsState,
        Option<&RocketMissionState>,
        Option<&GroundRest>,
        Option<&TipOverState>,
        &mut RocketRenderState,
    )>,
) {
    for (rocket, mission, ground_rest, tip_over, mut render) in rocket_query.iter_mut() {
        // Terrain and planet presentation use the latest fixed ephemeris pose.
        // During surface-constrained terminal states, interpolating the rocket
        // from the previous tick makes the chase camera sawtooth relative to
        // that surface once per fixed update.
        let is_toppling = tip_over.is_some_and(TipOverState::is_toppling);
        // Jettisoned hardware (spent stages, fairing halves) has no mission
        // state: it is debris, not a mission vehicle. It must still advance its
        // snapshot, otherwise its rendered transform stays frozen at the
        // separation pose while its authoritative state flies away.
        let surface_constrained = mission.is_some_and(|mission| {
            matches!(
                *mission,
                RocketMissionState::Landing
                    | RocketMissionState::Landed
                    | RocketMissionState::Crashed
            )
        });
        if !is_toppling && (surface_constrained || ground_rest.is_some_and(|rest| rest.active)) {
            render.prev = rocket.dynamics;
            render.current = rocket.dynamics;
            continue;
        }
        render.prev = render.current;
        render.current = rocket.dynamics;
    }
}

/// Interpolate fixed snapshots and update presentation-only components.
pub fn interpolate_render_transform(
    render_origin: Res<RenderOrigin>,
    physical_scale: Res<PhysicalScale>,
    time: Res<Time<Fixed>>,
    mut rocket_query: Query<(&RocketPhysicsState, &RocketRenderState, &mut Transform)>,
) {
    let alpha = time.overstep_fraction() as f64;
    for (_rocket, render, mut transform) in rocket_query.iter_mut() {
        let interpolated = render_dynamics_state(*render, alpha);
        *transform = render_transform(interpolated, render_origin.origin, &physical_scale);
    }
}

/// Convert an authoritative f64 rocket state to a camera-relative Bevy transform.
/// Rebase before downcasting so local meter-scale motion survives solar distances.
pub fn render_transform(
    dynamics: RocketDynamicsState,
    local_origin: DVec3,
    scale: &PhysicalScale,
) -> Transform {
    let local_m = dynamics.position_m - local_origin;
    let display = DVec3::new(
        scale.flight_meters_to_units(local_m.x),
        scale.flight_meters_to_units(local_m.y),
        scale.flight_meters_to_units(local_m.z),
    )
    .as_vec3();
    Transform::from_translation(display).with_rotation(dynamics.orientation.as_quat())
}

/// Interpolate every rocket state at the same presentation timestamp as terrain.
///
/// A pre-launch rocket is fixed to a rotating planetary surface, so rendering
/// its newest fixed state against interpolated terrain makes it visibly snap
/// across the pad once per physics step.
pub(crate) fn render_dynamics_state(render: RocketRenderState, alpha: f64) -> RocketDynamicsState {
    let previous = render.prev;
    let current = render.current;
    RocketDynamicsState {
        position_m: previous.position_m.lerp(current.position_m, alpha),
        velocity_mps: previous.velocity_mps.lerp(current.velocity_mps, alpha),
        orientation: previous.orientation.slerp(current.orientation, alpha),
        angular_velocity_radps: previous
            .angular_velocity_radps
            .lerp(current.angular_velocity_radps, alpha),
        angular_acceleration_radps2: current.angular_acceleration_radps2,
        mass_kg: current.mass_kg,
        inertia_body: current.inertia_body,
        center_of_mass_m: current.center_of_mass_m,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::math::{DMat3, DQuat};
    use bevy::math::Vec3;
    use bevy::prelude::{App, Update};

    #[test]
    fn absent_presentation_rotation_falls_back_to_the_snapshot() {
        use crate::domain::services::body_orientation::BodyOrientation;
        use crate::domain::services::ephemeris::{NaifBodyId, TdbEpoch};
        let orientation = BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "test".to_string(),
            DQuat::IDENTITY,
            DVec3::Z * 1.0e-4,
        );
        let fallback = resolve_presentation_rotation(None, &orientation);
        let direct = body_fixed_to_planet_inertial_rotation(&orientation);
        assert!((fallback - direct).length() < 1e-12);
        assert!(
            (PresentationBodyRotation::default().resolve(&orientation) - direct).length() < 1e-12
        );
    }

    #[test]
    fn render_transform_rebases_before_f32_conversion() {
        let scale = PhysicalScale::default();
        let local_origin = DVec3::new(1.0e12, -2.0e12, 3.0e12);
        let dynamics = RocketDynamicsState::new(
            local_origin + DVec3::new(1.0, -2.0, 3.0),
            DVec3::ZERO,
            DQuat::IDENTITY,
            1.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let transform = render_transform(dynamics, local_origin, &scale);
        assert_eq!(transform.translation, Vec3::new(1.0, -2.0, 3.0));
    }

    /// A render-origin change must rebase translation without altering the
    /// rendered attitude. This pins the presentation boundary that previously
    /// passed orientation through unchanged.
    #[test]
    fn render_transform_preserves_rotation_across_origin_rebase() {
        let scale = PhysicalScale::default();
        let orientation = DQuat::from_axis_angle(DVec3::new(0.2, 0.9, -0.3).normalize(), 1.2);
        let base_position_m = DVec3::new(6_600_000.0, -1_200_000.0, 300_000.0);
        let dynamics = RocketDynamicsState::new(
            base_position_m,
            DVec3::ZERO,
            orientation,
            1.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let before = render_transform(dynamics, base_position_m, &scale);
        let after = render_transform(
            dynamics,
            base_position_m + DVec3::new(50.0, -10.0, 5.0),
            &scale,
        );
        assert_eq!(before.rotation, after.rotation);
        assert_eq!(before.rotation, orientation.as_quat());
    }

    /// The interpolated render quaternion must land between the two fixed
    /// snapshots and exactly on each endpoint, even when one snapshot is stored
    /// in the opposite quaternion hemisphere (`q` and `-q` are the same
    /// rotation). This is the intermediate-frame interpolation the flight
    /// matrix compares against.
    #[test]
    fn render_dynamics_state_slerps_intermediate_orientation() {
        let a = DQuat::from_axis_angle(DVec3::Y, 0.10);
        let b = DQuat::from_axis_angle(DVec3::Y, 0.70);
        let dynamics_at = |orientation: DQuat| {
            RocketDynamicsState::new(
                DVec3::new(1.0, 2.0, 3.0),
                DVec3::new(4.0, 5.0, 6.0),
                orientation,
                10.0,
                DMat3::IDENTITY,
                DVec3::ZERO,
            )
        };
        let render = RocketRenderState {
            prev: dynamics_at(a),
            current: dynamics_at(b),
        };

        let start = render_dynamics_state(render, 0.0);
        let end = render_dynamics_state(render, 1.0);
        let mid = render_dynamics_state(render, 0.5);
        assert!(start.orientation.angle_between(a) < 1e-12);
        assert!(end.orientation.angle_between(b) < 1e-12);
        assert!(
            (mid.orientation.angle_between(a) - (b.angle_between(a) * 0.5)).abs() < 1e-9,
            "midpoint interpolation must be the half-angle slerp"
        );
        assert!(mid.position_m.abs_diff_eq(DVec3::new(1.0, 2.0, 3.0), 1e-12));
    }

    /// The presentation adapter is a pure projection of the authoritative
    /// state: producing a render transform must not mutate physical dynamics.
    #[test]
    fn render_transform_leaves_physical_state_unchanged() {
        let scale = PhysicalScale::default();
        let original = RocketDynamicsState::new(
            DVec3::new(6_600_000.0, 0.0, 0.0),
            DVec3::new(0.0, 7_000.0, 0.0),
            DQuat::from_axis_angle(DVec3::Z, 0.4),
            1_000.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        );
        let before = original;
        let _ = render_transform(original, DVec3::ZERO, &scale);
        assert_eq!(original, before);
    }

    fn dynamics_at(position_m: DVec3, orientation: DQuat) -> RocketDynamicsState {
        RocketDynamicsState::new(
            position_m,
            DVec3::ZERO,
            orientation,
            1_000.0,
            DMat3::IDENTITY,
            DVec3::ZERO,
        )
    }

    /// Jettisoned hardware carries no mission state. Before this regression was
    /// pinned, `capture_render_state` required one, so debris snapshots stopped
    /// advancing at the separation tick and the rendered stage stayed frozen in
    /// the sky while its authoritative state flew on.
    #[test]
    fn debris_without_a_mission_state_tracks_its_own_dynamics() {
        let mut app = App::new();
        app.add_systems(Update, capture_render_state);

        let spawned = dynamics_at(DVec3::new(6_600_000.0, 0.0, 0.0), DQuat::IDENTITY);
        let flown = dynamics_at(
            DVec3::new(6_601_000.0, 400.0, -50.0),
            DQuat::from_axis_angle(DVec3::Y, 0.3),
        );
        let entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState { dynamics: flown },
                RocketRenderState {
                    prev: spawned,
                    current: spawned,
                },
            ))
            .id();

        app.update();

        let render = app.world().get::<RocketRenderState>(entity).unwrap();
        assert_eq!(render.prev, spawned);
        assert_eq!(render.current, flown);
    }

    /// The surface-constrained branch is deliberate: interpolating a landed
    /// vehicle against the latest fixed surface snapshot sawtooths once per
    /// fixed step. It must keep pinning, and the optional mission read must not
    /// turn it into a normal interpolation.
    #[test]
    fn landed_vehicle_still_pins_the_latest_snapshot() {
        use crate::domain::entities::rocket::RocketMissionState as DomainMissionState;
        use crate::infrastructure::bevy_adapters::rocket::components::GroundRest;

        let mut app = App::new();
        app.add_systems(Update, capture_render_state);

        let spawned = dynamics_at(DVec3::new(6_600_000.0, 0.0, 0.0), DQuat::IDENTITY);
        let settled = dynamics_at(DVec3::new(6_600_000.5, 0.0, 0.0), DQuat::IDENTITY);
        let entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState { dynamics: settled },
                RocketMissionState(DomainMissionState::Landed),
                GroundRest { active: true },
                RocketRenderState {
                    prev: spawned,
                    current: spawned,
                },
            ))
            .id();

        app.update();

        let render = app.world().get::<RocketRenderState>(entity).unwrap();
        assert_eq!(render.prev, settled);
        assert_eq!(render.current, settled);
    }

    /// The projection itself must not introduce an attitude. Debris has no
    /// mission state but the same body→world quaternion as any other body.
    #[test]
    fn debris_render_transform_follows_its_own_attitude() {
        let mut app = App::new();
        app.insert_resource(RenderOrigin::default());
        app.insert_resource(PhysicalScale::default());
        app.insert_resource(Time::<Fixed>::default());
        app.add_systems(Update, interpolate_render_transform);

        let orientation = DQuat::from_axis_angle(DVec3::new(0.3, 0.9, 0.2).normalize(), 0.9);
        let dynamics = dynamics_at(DVec3::new(1.0, 2.0, 3.0), orientation);
        let entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState { dynamics },
                RocketRenderState::new(dynamics),
                Transform::default(),
            ))
            .id();

        app.update();

        let transform = app.world().get::<Transform>(entity).unwrap();
        assert_eq!(transform.rotation, orientation.as_quat());
        assert_eq!(transform.translation, Vec3::new(1.0, 2.0, 3.0));
    }
}
