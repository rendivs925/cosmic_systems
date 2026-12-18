// Rocket camera mode systems for different viewing perspectives.

use super::components::*;
use super::presentation::{render_dynamics_state, resolve_presentation_rotation};
use crate::domain::game::flight_bindings::FlightAction;
use crate::domain::services::cube_sphere::{PatchGeometry, TerrainPatch};
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::rocket::input::FlightBindings;
use crate::infrastructure::bevy_adapters::terrain::render::RenderOrigin;
use crate::infrastructure::bevy_adapters::terrain::streaming::TerrainStreamingResource;
use crate::infrastructure::bevy_adapters::terrain::surface::surface_radius;
use crate::infrastructure::bevy_adapters::ui_components::CameraTouchGuard;
use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::input::touch::{Touch, Touches};
use bevy::math::{DQuat, DVec3};
use bevy::math::{Quat, Vec3};
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;

/// Adds RocketCameraController to the existing camera entity so the rocket
/// camera systems can drive it. The camera is spawned by setup_space with a
/// solar CameraController. We keep the solar CameraController marker so shared
/// systems (e.g. update_planet_positions) can still locate the camera via
/// `.single()`, but since SolarSystemModePlugin is not composed into Rocket
/// Mode, its free-flight camera system never runs — Rocket Mode owns the camera.
pub fn setup_rocket_camera_controller(
    mut commands: Commands,
    camera_query: Query<Entity, With<Camera3d>>,
) {
    for entity in camera_query.iter() {
        commands
            .entity(entity)
            .insert(RocketCameraController::default());
    }
}

/// Initializes the camera position and render origin for rocket mode.
/// The camera starts at the solar system position; this system repositions it
/// to the rocket's location on the launch pad and sets the render origin to
/// the rocket's physics position so the rocket renders near the origin.
pub fn setup_rocket_camera_and_origin(
    mut commands: Commands,
    mut camera_query: Query<(Entity, &mut Transform, &mut Projection), With<Camera3d>>,
    mut render_origin: ResMut<RenderOrigin>,
    config: Res<RocketCameraConfig>,
    rocket_query: Query<(&RocketPhysicsState, &RocketGeometry), PrimaryVehicle>,
) {
    let Some((rocket, geometry)) = rocket_query.iter().next() else {
        bevy::log::warn!("setup_rocket_camera_and_origin: no rocket entity found");
        return;
    };

    // Rocket physics position in planet-centered inertial frame (meters)
    let rocket_pos_m = rocket.dynamics.position_m;

    // Set render origin to the rocket's physics position so the rocket
    // renders near the origin (flight units = meters, 1:1 scale).
    render_origin.origin = rocket_pos_m;
    render_origin.last_camera_pos = rocket_pos_m;

    // The render origin is the rocket, so its initial presentation position is
    // zero. Use the same rotated-body chase pose as the per-frame system;
    // looking at world +Y here points away from launch sites whose local up is
    // not render +Y and leaves the streamed launch terrain out of frame on the
    // first presentation frames.
    let rocket_pos_flight = Vec3::ZERO;
    let up_dir = rocket_pos_m.normalize().as_vec3();
    let (camera_pos_flight, camera_rotation) = compute_chase_camera(
        rocket_pos_flight,
        rocket.dynamics.orientation.as_quat(),
        up_dir,
        geometry,
        &config,
    );
    let camera_transform =
        Transform::from_translation(camera_pos_flight).with_rotation(camera_rotation);

    // The launch pad horizon is tens of kilometers away. Start at the chase
    // camera range so the curved Earth proxy is visible on the first frame;
    // the regular projection system maintains this range afterwards.
    for (entity, mut cam_transform, projection) in camera_query.iter_mut() {
        *cam_transform = camera_transform;
        if let Projection::Perspective(proj) = projection.into_inner() {
            proj.near = 0.5;
            proj.far = 100_000.0;
        }
        // Bloom is a multi-pass full-screen effect inherited from the shared
        // solar camera. Flight lighting does not need it, and on the phone it
        // competes with terrain/cloud fill. Keep HDR/tonemapping, drop Bloom.
        #[cfg(target_os = "android")]
        commands
            .entity(entity)
            .remove::<bevy::post_process::bloom::Bloom>();
        commands.entity(entity).insert((
            // Flight presentation is calibrated to physical sunlight: HDR keeps
            // highlight range for the solar disc, and the sunlight exposure
            // keeps lit surfaces and the physically based sky in the stable
            // display range. Both are inserted only in rocket mode so the
            // solar-map and craft cameras keep their existing exposure.
            bevy::render::view::Hdr,
            bevy::camera::Exposure::SUNLIGHT,
            // Presentation-only low-altitude haze makes the distant terrain
            // recede naturally without changing surface lighting.
            DistanceFog {
                color: Color::srgba(0.52, 0.68, 0.9, 1.0),
                directional_light_color: Color::srgb(1.0, 0.94, 0.8),
                directional_light_exponent: 8.0,
                falloff: FogFalloff::from_visibility(25_000.0),
            },
        ));
    }
}

/// Presentation distance in the metre-scaled flight render frame. Inactive
/// solar-map cameras must not keep flight effects or audio at full intensity.
pub(crate) fn nearest_active_camera_distance_m<F: bevy::ecs::query::QueryFilter>(
    render_position_m: Vec3,
    cameras: &Query<(&Camera, &Transform), F>,
) -> f32 {
    cameras
        .iter()
        .filter(|(camera, _)| camera.is_active)
        .map(|(_, transform)| transform.translation.distance(render_position_m))
        .reduce(f32::min)
        .unwrap_or(f32::INFINITY)
}

/// System to handle rocket camera mode input and transitions.
pub fn handle_rocket_camera_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    bindings: Res<FlightBindings>,
    mut camera_mode: ResMut<RocketCameraMode>,
    mut controller_query: Query<&mut RocketCameraController>,
) {
    let direct_mode = [
        (FlightAction::CameraChase, RocketCameraMode::Chase),
        (FlightAction::CameraCockpit, RocketCameraMode::Cockpit),
        (FlightAction::CameraOrbital, RocketCameraMode::Orbital),
        (FlightAction::CameraSurface, RocketCameraMode::Surface),
        (FlightAction::CameraFree, RocketCameraMode::Free),
    ]
    .into_iter()
    .find(|(action, _)| keyboard.just_pressed(bindings.key(*action)))
    .map(|(_, mode)| mode);

    let requested_mode = direct_mode.or_else(|| {
        if keyboard.just_pressed(bindings.key(FlightAction::CycleCamera)) {
            // Cycle through modes (Free included).
            Some(match *camera_mode {
                RocketCameraMode::Chase => RocketCameraMode::Cockpit,
                RocketCameraMode::Cockpit => RocketCameraMode::Orbital,
                RocketCameraMode::Orbital => RocketCameraMode::Surface,
                RocketCameraMode::Surface => RocketCameraMode::Free,
                RocketCameraMode::Free => RocketCameraMode::Chase,
            })
        } else {
            None
        }
    });

    let Some(requested_mode) = requested_mode else {
        return;
    };
    *camera_mode = requested_mode;

    // Reset from the currently rendered pose when a transition is retargeted.
    for mut controller in controller_query.iter_mut() {
        controller.request_mode(requested_mode);
    }
}

/// Free-fly (space) camera input: left-drag orbits the rocket, scroll zooms.
/// Stores orbit angles/distance on each controller so `update_rocket_camera`
/// can position the camera deterministically from the current rocket state.
pub fn handle_free_camera_input(
    mouse: Res<ButtonInput<MouseButton>>,
    mut scroll: MessageReader<MouseWheel>,
    mut motion: MessageReader<MouseMotion>,
    mut controller_query: Query<&mut RocketCameraController>,
) {
    let mut dragging = false;
    let mut dx = 0.0f32;
    let mut dy = 0.0f32;
    let mut scroll_y = 0.0f32;

    if mouse.pressed(MouseButton::Left) {
        dragging = true;
    }
    for e in motion.read() {
        dx += e.delta.x;
        dy += e.delta.y;
    }
    for e in scroll.read() {
        scroll_y += e.y;
    }

    if !dragging && scroll_y.abs() < 1e-6 {
        return;
    }

    for mut controller in controller_query.iter_mut() {
        if controller.current_mode != RocketCameraMode::Free {
            continue;
        }
        if dragging {
            // The Core3d display reflection reverses screen X.
            controller.free_orbit_yaw += dx * 0.005;
            controller.free_orbit_pitch =
                (controller.free_orbit_pitch + dy * 0.005).clamp(0.05, 1.45);
        }
        if scroll_y.abs() > 1e-6 {
            controller.free_orbit_distance =
                (controller.free_orbit_distance * (1.0 - scroll_y * 0.15)).clamp(20.0, 40_000.0);
        }
    }
}

/// Touch camera: one-finger drag orbits, two-finger pinch zooms.
///
/// Android has no mouse, so `handle_free_camera_input` cannot see a gesture.
/// A drag that starts above the on-screen control bar switches to the free
/// orbit and applies the touch delta; a pinch scales the orbit distance. The
/// gesture comes from `Touches` deltas, so it is independent of frame rate and
/// of the render origin. Touches that start on the control bar belong to a
/// button and are ignored here.
pub fn handle_touch_camera_input(
    touches: Res<Touches>,
    windows: Query<&Window>,
    config: Res<RocketCameraConfig>,
    guard: Option<Res<CameraTouchGuard>>,
    mut controller_query: Query<&mut RocketCameraController>,
) {
    let active: Vec<&Touch> = touches.iter().collect();
    if active.is_empty() {
        return;
    }
    let Ok(window) = windows.single() else {
        return;
    };
    let blocked_bottom =
        window.height() - guard.as_deref().map_or(0.0, |guard| guard.bottom_px) - 2.0;
    if active
        .iter()
        .any(|touch| touch.start_position().y > blocked_bottom)
    {
        return;
    }

    if active.len() >= 2 {
        let first = active[0];
        let second = active[1];
        let previous = first
            .previous_position()
            .distance(second.previous_position());
        let current = first.position().distance(second.position());
        if previous > 1.0 && current > 1.0 {
            let scale = current / previous;
            for mut controller in &mut controller_query {
                if controller.current_mode != RocketCameraMode::Free
                    && controller.target_mode != RocketCameraMode::Free
                {
                    controller.free_orbit_distance =
                        (config.chase_distance * 1.5).clamp(20.0, 40_000.0);
                    controller.request_mode(RocketCameraMode::Free);
                }
                controller.free_orbit_distance =
                    (controller.free_orbit_distance / scale).clamp(20.0, 40_000.0);
            }
        }
        return;
    }

    let delta = active[0].delta();
    if delta.length_squared() < 0.25 {
        return;
    }
    for mut controller in &mut controller_query {
        if controller.current_mode != RocketCameraMode::Free
            && controller.target_mode != RocketCameraMode::Free
        {
            // Start from a framing comparable to the chase view instead of the
            // controller's 600 m default, which would shrink the pad to a dot
            // on the first touch.
            controller.free_orbit_distance = (config.chase_distance * 1.5).clamp(20.0, 40_000.0);
            controller.request_mode(RocketCameraMode::Free);
        }
        // The Core3d display reflection reverses screen X.
        controller.free_orbit_yaw += delta.x * 0.005;
        controller.free_orbit_pitch =
            (controller.free_orbit_pitch + delta.y * 0.005).clamp(0.05, 1.45);
    }
}

/// System to update rocket camera based on current mode.
/// Operates in flight units (1 unit = 1 meter) using the rocket's Transform,
/// which `interpolate_render_transform` refreshes every frame from the
/// interpolated physics state. The radial frame and velocity use that same
/// interpolated f64 state, so camera inputs do not mix render-frame position
/// with a newer fixed-tick physics sample at liftoff.
#[expect(
    clippy::type_complexity,
    clippy::too_many_arguments,
    reason = "The camera reads the cohesive presentation state for the primary vehicle."
)]
pub fn update_rocket_camera(
    time: Res<Time>,
    fixed_time: Res<Time<Fixed>>,
    config: Res<RocketCameraConfig>,
    render_origin: Res<RenderOrigin>,
    presentation: Option<Res<super::presentation::PresentationBodyRotation>>,
    streaming: Option<Res<TerrainStreamingResource>>,
    ephemeris: Res<EphemerisSnapshot>,
    planet_query: Query<(&PlanetComponent, &Transform), Without<Camera3d>>,
    rocket_query: Query<
        (
            &RocketPlanetBinding,
            &RocketRenderState,
            &RocketGeometry,
            &Transform,
        ),
        (
            Without<Camera3d>,
            Without<SpentStage>,
            Without<RecoveringStage>,
        ),
    >,
    mut camera_query: Query<(&mut Transform, &mut RocketCameraController), With<Camera3d>>,
) {
    let dt = time.delta_secs();

    // Get the rocket entity (assume single rocket for now)
    let Some((binding, render, geometry, rocket_transform)) = rocket_query.iter().next() else {
        return;
    };

    let Some((planet, _planet_transform)) = planet_query
        .iter()
        .find(|(p, _)| p.matches_body(&binding.planet_name))
    else {
        return;
    };

    // Rocket position in flight units (meters) from its Transform.
    let rocket_pos_flight = rocket_transform.translation;
    let rendered_dynamics = render_dynamics_state(*render, fixed_time.overstep_fraction() as f64);

    // Planet center in flight units: -render_origin.origin converted to flight units
    let planet_center_flight = -render_origin.origin.as_vec3();

    // Compute radial up in the authoritative planet-centered f64 frame before
    // crossing the render boundary. Subtracting two f32 flight coordinates at
    // an Earth-radius scale loses precision near liftoff.
    let up_dir = rendered_dynamics.position_m.normalize_or_zero().as_vec3();
    if up_dir.length_squared() < 0.5 {
        return; // degenerate frame (rocket at planet center): keep last camera
    }
    // Planet rotation is shared by the terrain and every world-fixed camera
    // offset. Non-body camera modes must store their offset in this rotating
    // frame: on Earth's surface the target moves at ~465 m/s in the inertial
    // frame, and smoothing a world-frame offset against that target makes the
    // whole scene drift.
    let body_to_inertial = ephemeris
        .orientation_for_catalog_body(&planet.domain_planet.name)
        .map(|orientation| resolve_presentation_rotation(presentation.as_deref(), orientation))
        .unwrap_or(DQuat::IDENTITY)
        .as_quat();

    // Rocket orientation in flight frame (interpolated render state).
    let rocket_rot = rocket_transform.rotation;

    for (mut camera_transform, mut controller) in camera_query.iter_mut() {
        // Compute target camera transform in flight units (meters)
        let (target_pos, target_rot) = match controller.target_mode {
            RocketCameraMode::Chase => {
                compute_chase_camera(rocket_pos_flight, rocket_rot, up_dir, geometry, &config)
            }
            RocketCameraMode::Cockpit => {
                compute_cockpit_camera(rocket_pos_flight, rocket_rot, &config)
            }
            RocketCameraMode::Orbital => compute_orbital_camera(
                rocket_pos_flight,
                planet_center_flight,
                up_dir,
                rendered_dynamics.velocity_mps.as_vec3(),
                &config,
            ),
            RocketCameraMode::Surface => compute_surface_camera(rocket_pos_flight, up_dir, &config),
            RocketCameraMode::Free => compute_free_camera(rocket_pos_flight, up_dir, &controller),
        };

        let target_pose = camera_reference_pose(
            rocket_pos_flight,
            rocket_rot,
            body_to_inertial,
            Transform::from_translation(target_pos).with_rotation(target_rot),
            controller.target_mode,
        );
        let transitioning = controller.current_mode != controller.target_mode;
        let current_pose = if transitioning {
            // Changing reference frames means the previous stored pose may be
            // body-relative while the new target is render-relative. Convert
            // the rendered camera pose instead of interpolating mismatched data.
            camera_reference_pose(
                rocket_pos_flight,
                rocket_rot,
                body_to_inertial,
                *camera_transform,
                controller.target_mode,
            )
        } else {
            controller.smoothed_pose.unwrap_or_else(|| {
                camera_reference_pose(
                    rocket_pos_flight,
                    rocket_rot,
                    body_to_inertial,
                    *camera_transform,
                    controller.target_mode,
                )
            })
        };

        // The pose frame is selected by the target camera mode. Both supported
        // frames are relative to the rocket position, so a RenderOrigin rebase
        // shifts neither stored offset nor produces a camera cut.
        let mode_pose = if !transitioning {
            controller.cancel_transition();
            target_pose
        } else {
            let start = controller.begin_transition(current_pose);
            controller.transition_progress =
                (controller.transition_progress + dt * config.transition_speed).min(1.0);
            let linear_t = controller.transition_progress;
            let t = linear_t * linear_t * (3.0 - 2.0 * linear_t);
            let pose = interpolate_camera_pose(start, target_pose, t);

            if controller.transition_progress >= 1.0 {
                controller.complete_transition();
            }
            pose
        };
        let smoothing = camera_smoothing_alpha(config.smooth_factor, dt);
        let smoothed_pose = if transitioning {
            interpolate_camera_pose(current_pose, mode_pose, smoothing)
        } else {
            controller
                .smoothed_pose
                .map(|previous| interpolate_camera_pose(previous, mode_pose, smoothing))
                .unwrap_or(current_pose)
        };
        let mut render_pose = camera_pose_from_reference(
            rocket_pos_flight,
            rocket_rot,
            body_to_inertial,
            smoothed_pose,
            controller.target_mode,
        );
        if controller.target_mode != RocketCameraMode::Cockpit {
            if let Some(streaming) = streaming.as_deref() {
                // Enforce clearance on the final exterior pose. The corrected
                // position is persisted below, so repeated frames cannot slowly
                // sink the camera through terrain as it moves.
                render_pose.translation = camera_above_streamed_surface(
                    render_pose.translation,
                    render_origin.origin,
                    body_to_inertial.as_dquat(),
                    streaming
                        .generated
                        .iter()
                        .map(|(patch, cached)| (patch, &cached.geometry)),
                );
            }
        }
        // Store the cleared pose back in the controller's reference frame. The
        // previous code stored the pre-clearance pose and lerped partway toward
        // clearance every frame, so the invariant never held and terrain patch
        // churn read as the ground vibrating under the camera.
        controller.smoothed_pose = Some(camera_reference_pose(
            rocket_pos_flight,
            rocket_rot,
            body_to_inertial,
            render_pose,
            controller.target_mode,
        ));
        *camera_transform = render_pose;
    }
}

/// Keep exterior flight views outside the actual display mesh. Sampling the
/// finest available cached triangle is cheap and presentation-only; it never
/// invokes the terrain source or changes authoritative vehicle/contact state.
fn camera_above_streamed_surface<'a>(
    camera_render_position: Vec3,
    render_origin_m: DVec3,
    body_to_inertial: DQuat,
    geometry: impl Iterator<Item = (&'a TerrainPatch, &'a PatchGeometry)>,
) -> Vec3 {
    const CAMERA_SURFACE_CLEARANCE_M: f64 = 2.0;
    let body_position =
        body_to_inertial.conjugate() * (render_origin_m + camera_render_position.as_dvec3());
    let direction = body_position.normalize_or_zero();
    if direction.length_squared() < 0.5 {
        return camera_render_position;
    }
    let ground = geometry
        .filter(|(patch, _)| TerrainPatch::for_direction(direction, patch.level) == **patch)
        .filter_map(|(patch, geometry)| {
            surface_radius(patch, geometry, direction).map(|radius| (patch.level, radius))
        })
        .max_by_key(|(level, _)| *level);
    let Some((_, radius_m)) = ground else {
        return camera_render_position;
    };
    let minimum_radius_m = radius_m + CAMERA_SURFACE_CLEARANCE_M;
    if body_position.length() >= minimum_radius_m {
        return camera_render_position;
    }
    (body_to_inertial * (direction * minimum_radius_m) - render_origin_m).as_vec3()
}

/// Vehicle-attached views follow the body frame. Planet-relative and free views
/// retain a render-frame orientation so landing attitude changes cannot shake
/// their horizon or orbit direction.
fn camera_uses_rocket_body_frame(mode: RocketCameraMode) -> bool {
    matches!(mode, RocketCameraMode::Chase | RocketCameraMode::Cockpit)
}

/// Rotation used for the camera's stored **position** offset.
///
/// Every exterior camera follows the planet's rotation so its body-fixed view
/// does not lag a 465 m/s surface target. Only vehicle-attached modes also use
/// the vehicle attitude, because their offset is meant to turn with the stack.
fn camera_translation_reference(
    mode: RocketCameraMode,
    rocket_rotation: Quat,
    planet_rotation: Quat,
) -> Quat {
    if camera_uses_rocket_body_frame(mode) {
        rocket_rotation
    } else {
        planet_rotation
    }
}

/// Convert a render-frame camera pose into the frame owned by `mode`.
fn camera_reference_pose(
    rocket_position: Vec3,
    rocket_rotation: Quat,
    planet_rotation: Quat,
    camera_pose: Transform,
    mode: RocketCameraMode,
) -> Transform {
    let translation_reference =
        camera_translation_reference(mode, rocket_rotation, planet_rotation);
    // Orientation follows the vehicle for body-attached views but remains in
    // the render frame for exterior views, so a landing attitude change cannot
    // tilt the horizon.
    let rotation_reference = if camera_uses_rocket_body_frame(mode) {
        rocket_rotation
    } else {
        Quat::IDENTITY
    };
    Transform::from_translation(
        translation_reference.inverse() * (camera_pose.translation - rocket_position),
    )
    .with_rotation(rotation_reference.inverse() * camera_pose.rotation)
}

/// Reapply a stored mode-reference pose to the current flight frame.
fn camera_pose_from_reference(
    rocket_position: Vec3,
    rocket_rotation: Quat,
    planet_rotation: Quat,
    pose: Transform,
    mode: RocketCameraMode,
) -> Transform {
    let translation_reference =
        camera_translation_reference(mode, rocket_rotation, planet_rotation);
    let rotation_reference = if camera_uses_rocket_body_frame(mode) {
        rocket_rotation
    } else {
        Quat::IDENTITY
    };
    Transform::from_translation(rocket_position + translation_reference * pose.translation)
        .with_rotation(rotation_reference * pose.rotation)
}

fn interpolate_camera_pose(from: Transform, to: Transform, amount: f32) -> Transform {
    Transform::from_translation(from.translation.lerp(to.translation, amount))
        .with_rotation(from.rotation.slerp(to.rotation, amount))
}

/// Convert the existing 60 Hz smoothing fraction into a frame-rate-independent
/// response. For the default 0.1 factor, one 1/60 s frame retains its existing
/// behavior while the same wall-clock duration converges identically at any FPS.
fn camera_smoothing_alpha(smooth_factor: f32, delta_seconds: f32) -> f32 {
    let smooth_factor = smooth_factor.clamp(0.0, 1.0);
    if smooth_factor >= 1.0 {
        return 1.0;
    }
    1.0 - (1.0 - smooth_factor).powf((delta_seconds.max(0.0)) * 60.0)
}

/// First-order response rate for the flight camera's near/far planes, in
/// inverse seconds. The projection is smoothed across mode and altitude changes
/// so the depth range cannot pop; a 0.5 s time constant hides a mode switch and
/// still keeps the far plane beyond the geometric horizon during a fast ascent.
const PROJECTION_SMOOTHING_RATE_PER_S: f32 = 2.0;

/// Fraction of the remaining error to remove over `delta_seconds` for a
/// first-order exponential response with time constant `1/rate`.
///
/// This is deliberately expressed as `1 - exp(-rate * dt)`: composing the
/// result across `n` steps of `dt` equals one step of `n * dt`, so the visible
/// transition takes the same wall-clock time at 7 fps and at 120 fps.
fn exponential_smoothing_fraction(rate_per_second: f32, delta_seconds: f32) -> f32 {
    if rate_per_second <= 0.0 {
        return 0.0;
    }
    1.0 - (-rate_per_second * delta_seconds.max(0.0)).exp()
}

/// Advance a perspective near/far pair toward its target without ever letting
/// the far plane cross the near plane.
///
/// The far target is floored at `1.1 * near` because the near and far planes
/// converge from different previous modes: interpolating them independently can
/// momentarily invert the frustum, which is an invalid projection rather than a
/// visual artifact.
fn smooth_projection_planes(
    current_near: f32,
    current_far: f32,
    target_near: f32,
    target_far: f32,
    alpha: f32,
) -> (f32, f32) {
    let alpha = alpha.clamp(0.0, 1.0);
    let near = current_near.lerp(target_near.max(f32::MIN_POSITIVE), alpha);
    let far = current_far
        .lerp(target_far.max(near * 1.1), alpha)
        .max(near * 1.1);
    (near, far)
}

/// Camera rotation looking from `eye` at `target`, with an up reference that is
/// guaranteed non-parallel to the view direction. `Transform::looking_at`
/// produces a degenerate (NaN/garbage) rotation when `up ∥ view`, which showed
/// up as the camera flipping to a "random view" during vertical ascent.
fn safe_look_rotation(eye: Vec3, target: Vec3, candidates: &[Vec3; 3]) -> Quat {
    let view = (target - eye).normalize_or_zero();
    if view.length_squared() < 0.5 {
        return Quat::IDENTITY;
    }
    let mut up_ref = candidates[0];
    for &candidate in candidates {
        if candidate.length_squared() > 0.5 && view.dot(candidate).abs() < 0.95 {
            up_ref = candidate;
            break;
        }
    }
    Transform::from_translation(eye)
        .looking_at(target, up_ref)
        .rotation
}

/// Horizontal body-axis magnitude, as `sin^2`, below which the chase view uses
/// the commanded launch heading instead of the body axis's own horizontal
/// component. About 25 degrees of pitch.
///
/// Under that angle the horizontal part of the body axis is dominated by the
/// difference between the radial up and the pad normal: its aspect follows
/// whichever pad elevation sample was resident at launch, which made the
/// prelaunch side view flip by 180 degrees between runs. During ascent the
/// commanded heading and the actual pitch direction coincide, so substituting
/// it changes nothing except that the upright view stops depending on the pad
/// slope sample.
const CHASE_VERTICAL_SIN2: f32 = 1.8e-1;

/// Chase camera: positioned behind and above the rocket, framing the whole
/// vehicle.
///
/// The offset basis is built from the RADIAL up and the horizontal component
/// of the vehicle's body axis — never from `cross(body_axis, up)`, which is
/// degenerate while the rocket is vertical (launch). The look target is the
/// vehicle's MID-BODY point along its actual (pitched) axis, so the rocket
/// stays framed through the gravity turn instead of sliding out of frame.
fn compute_chase_camera(
    rocket_pos: Vec3,
    rocket_rot: Quat,
    up: Vec3,
    geometry: &RocketGeometry,
    config: &RocketCameraConfig,
) -> (Vec3, Quat) {
    let body_fwd = (rocket_rot * Vec3::Y).normalize_or_zero();
    if body_fwd.length_squared() < 0.5 {
        // Degenerate orientation: hold position.
        return (rocket_pos + up * config.chase_height, Quat::IDENTITY);
    }

    // Horizontal component of the body axis (the direction the vehicle is
    // pitched toward). While upright the residual is not a heading: it is the
    // difference between the radial up and the pad normal (the local slope),
    // whose aspect changes with whichever pad sample was resident at launch.
    // Using it made the prelaunch side view flip by 180 degrees between runs.
    // The body's +Z is the commanded launch heading and stays horizontal while
    // the vehicle is upright, so it gives a stable view that is also continuous
    // with the eventual pitch-over direction.
    let mut horiz = body_fwd - body_fwd.dot(up) * up;
    if horiz.length_squared() < CHASE_VERTICAL_SIN2 {
        let heading = rocket_rot * Vec3::Z;
        let horizontal_heading = heading - heading.dot(up) * up;
        horiz = if horizontal_heading.length_squared() > 1.0e-6 {
            horizontal_heading
        } else if up.z.abs() < 0.9 {
            up.cross(Vec3::Z)
        } else {
            up.cross(Vec3::X)
        };
    }
    let horiz = horiz.normalize_or_zero();
    // A stable side direction perpendicular to both up and the flight heading.
    let side = up.cross(horiz).normalize_or_zero();

    // Verticality blend: near-vertical flight uses a side view (a rear view
    // would look into the ground); pitched flight uses a rear chase view. The
    // smoothstep band prevents any per-frame flip (AGENTS.md section 48).
    let verticality = body_fwd.dot(up).abs();
    let t = ((verticality - 0.90) / (0.99 - 0.90)).clamp(0.0, 1.0);
    let vert_t = t * t * (3.0 - 2.0 * t);

    let behind_dir = -horiz;
    let offset_dir = behind_dir.lerp(side, vert_t).normalize_or_zero();
    let target_pos = rocket_pos + offset_dir * config.chase_distance + up * config.chase_height;

    // Frame the mid-body point along the vehicle's ACTUAL axis, so a pitched
    // rocket stays centered instead of drifting out of the viewport. The
    // configured pitch lowers the view toward the planet; without it, a close
    // chase camera at ascent altitude looks above the geometric horizon and
    // terrain streaming correctly has no visible surface to request.
    let half_len = geometry.height_m * 0.5;
    let ground_pitch_offset =
        up * config.chase_distance * config.chase_pitch.clamp(-1.2, 1.2).tan();
    let look_point = rocket_pos + body_fwd * half_len + ground_pitch_offset;

    let rotation = safe_look_rotation(target_pos, look_point, &[up, body_fwd, horiz]);
    (target_pos, rotation)
}

/// Cockpit camera: first-person from rocket body.
fn compute_cockpit_camera(
    rocket_pos: Vec3,
    rocket_rot: Quat,
    config: &RocketCameraConfig,
) -> (Vec3, Quat) {
    let target_pos = rocket_pos + rocket_rot * config.cockpit_offset;
    let target_rot = rocket_rot;
    (target_pos, target_rot)
}

/// Orbital camera: inertial frame showing orbital trajectory.
fn compute_orbital_camera(
    rocket_pos: Vec3,
    planet_pos: Vec3,
    up_dir: Vec3,
    velocity_mps: Vec3,
    config: &RocketCameraConfig,
) -> (Vec3, Quat) {
    // Position camera at an angle to show the orbital plane
    let orbit_radius = config.orbital_distance;
    let elevation = config.orbital_elevation;

    // Compute a position that shows the orbit from an inclined perspective
    let mut tangent = velocity_mps - up_dir * velocity_mps.dot(up_dir);
    if tangent.length_squared() < 1.0e-4 {
        tangent = if up_dir.z.abs() < 0.9 {
            up_dir.cross(Vec3::Z)
        } else {
            up_dir.cross(Vec3::X)
        };
    }
    let tangent = tangent.normalize_or_zero();
    let right = up_dir.cross(tangent).normalize_or_zero();

    // Orbital camera position: offset from rocket in orbital plane
    let offset = right * orbit_radius * 0.5 + up_dir * orbit_radius * elevation;
    let target_pos = rocket_pos + offset;

    // Look toward the planet/rocket
    let target_rot = safe_look_rotation(target_pos, planet_pos, &[up_dir, tangent, right]);

    (target_pos, target_rot)
}

/// Surface camera: planet-relative for landing.
fn compute_surface_camera(
    rocket_pos: Vec3,
    up_dir: Vec3,
    config: &RocketCameraConfig,
) -> (Vec3, Quat) {
    // Position camera above and ahead of landing trajectory
    let distance = config.surface_distance;
    let height = config.surface_height;

    // Compute forward along velocity projected to horizontal plane
    // For now, use a fixed forward direction relative to the planet
    let mut forward = up_dir.cross(Vec3::Z).normalize_or_zero();
    if forward.length_squared() < 1e-6 {
        forward = up_dir.cross(Vec3::X).normalize_or_zero();
    }

    let offset = -forward * distance + up_dir * height;
    let target_pos = rocket_pos + offset;

    // Look down at the landing area
    let look_dir = (rocket_pos - target_pos).normalize_or_zero();
    let target_rot = Quat::from_rotation_arc(-Vec3::Z, look_dir);

    (target_pos, target_rot)
}

/// Free-fly space camera: orbits the rocket at a user-controlled yaw/pitch and
/// distance (see [`handle_free_camera_input`]). The horizon is kept upright by
/// `looking_at` with the radial up, so the space view stays readable.
fn compute_free_camera(
    rocket_pos: Vec3,
    up: Vec3,
    controller: &RocketCameraController,
) -> (Vec3, Quat) {
    let yaw = controller.free_orbit_yaw;
    let pitch = controller.free_orbit_pitch.clamp(0.05, 1.45); // above horizon
    let distance = controller.free_orbit_distance.max(5.0);

    // Horizon-stable basis around the rocket.
    let mut forward = up.cross(Vec3::Z).normalize_or_zero();
    if forward.length_squared() < 1e-6 {
        forward = up.cross(Vec3::X).normalize_or_zero();
    }
    let right = forward.cross(up).normalize_or_zero();

    let horizontal = (forward * yaw.cos() + right * yaw.sin()) * pitch.cos();
    let dir = horizontal + up * pitch.sin();
    let target_pos = rocket_pos + dir * distance;
    let target_rot = Transform::from_translation(target_pos)
        .looking_at(rocket_pos, up)
        .rotation;
    (target_pos, target_rot)
}

/// System to update the camera near/far planes for rocket mode.
pub fn update_rocket_camera_projection(
    time: Res<Time>,
    camera_mode: Res<RocketCameraMode>,
    rocket_query: Query<&RocketPhysicsState, PrimaryVehicle>,
    rocket_binding_query: Query<&RocketPlanetBinding, PrimaryVehicle>,
    planet_query: Query<&PlanetComponent>,
    mut camera_query: Query<&mut Projection, With<Camera3d>>,
) {
    let Some(rocket) = rocket_query.iter().next() else {
        return;
    };
    let Some(binding) = rocket_binding_query.iter().next() else {
        return;
    };

    let Some(planet_radius) = planet_query
        .iter()
        .find(|p| p.matches_body(&binding.planet_name))
        .map(|p| p.domain_planet.radius_km as f64 * 1000.0)
    else {
        return;
    };
    let altitude = rocket.dynamics.position_m.length();
    let height_above_surface = (altitude - planet_radius).max(0.0);
    // A planet fills the view out to its geometric horizon. Clipping before
    // that intersection turns the curved globe into a flat far-plane slice.
    let horizon_distance_m =
        (height_above_surface * (2.0 * planet_radius + height_above_surface)).sqrt();

    // One frame-rate-independent response. The previous fixed `0.016 s` step was
    // a 60 Hz assumption: on the target phone at 7-13 fps the far plane moved
    // 5-8x slower than intended, so during ascent it trailed the geometric
    // horizon by kilometres and sliced the curved globe with the far plane.
    let alpha = exponential_smoothing_fraction(PROJECTION_SMOOTHING_RATE_PER_S, time.delta_secs());

    for projection in camera_query.iter_mut() {
        if let Projection::Perspective(proj) = projection.into_inner() {
            // Adjust near/far planes based on altitude and mode.
            // Far stays small enough to exclude the solar-system's giant
            // spheres (Sun shell at ~22,835 units) from the flight frame.
            let (near, far) = match *camera_mode {
                RocketCameraMode::Cockpit => {
                    // Retain the curved Earth horizon at altitude. Limiting the
                    // cockpit view to altitude + 1 km slices the globe at the
                    // far plane and makes it appear flat.
                    (0.01, (horizon_distance_m + 50_000.0).max(5_000.0) as f32)
                }
                RocketCameraMode::Surface => {
                    (0.1, (horizon_distance_m + 50_000.0).max(5_000.0) as f32)
                }
                RocketCameraMode::Chase => {
                    (0.5, (horizon_distance_m + 100_000.0).max(100_000.0) as f32)
                }
                RocketCameraMode::Orbital => {
                    // Earth and the predicted trajectory are centered roughly a
                    // planet radius away in the flight frame. Keep the range
                    // tied to physical altitude, not an arbitrary camera zoom.
                    (10.0, ((planet_radius + height_above_surface) * 3.0) as f32)
                }
                RocketCameraMode::Free => {
                    // Frame the whole visible Earth disk at altitude while
                    // retaining enough range for the local orbit prediction.
                    (0.5, (horizon_distance_m + 200_000.0).max(300_000.0) as f32)
                }
            };

            let (smoothed_near, smoothed_far) =
                smooth_projection_planes(proj.near, proj.far, near, far, alpha);
            proj.near = smoothed_near;
            proj.far = smoothed_far;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::body_orientation::BodyOrientation;
    use crate::domain::services::cube_sphere::build_patch_geometry;
    use crate::domain::services::ephemeris::{NaifBodyId, TdbEpoch};
    use crate::domain::services::gravity::gravitational_parameter;
    use crate::domain::services::planet_factory::PlanetFactory;
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use crate::domain::services::terrain_source::ProceduralTerrainSource;
    use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
    use crate::infrastructure::bevy_adapters::terrain::streaming::CachedTerrainGeometry;
    use bevy::ecs::system::{RunSystemOnce, SystemState};
    use bevy::math::{DMat3, DVec3};
    use std::time::Duration;

    #[test]
    fn inactive_cameras_do_not_control_effect_or_audio_distance() {
        let mut world = World::new();
        world.spawn((
            Camera3d::default(),
            Camera {
                is_active: false,
                ..default()
            },
            Transform::IDENTITY,
        ));
        let active = world
            .spawn((
                Camera3d::default(),
                Camera::default(),
                Transform::from_xyz(100.0, 0.0, 0.0),
            ))
            .id();
        let mut state =
            SystemState::<Query<(&Camera, &Transform), With<Camera3d>>>::new(&mut world);
        assert_eq!(
            nearest_active_camera_distance_m(Vec3::ZERO, &state.get(&world)),
            100.0
        );
        world.get_mut::<Camera>(active).unwrap().is_active = false;
        assert_eq!(
            nearest_active_camera_distance_m(Vec3::ZERO, &state.get(&world)),
            f32::INFINITY
        );
    }

    #[test]
    fn detached_camera_clearance_uses_rotated_rebased_streamed_triangles() {
        let radius_m = 6_371_000.0;
        let direction = DVec3::new(0.3, 0.4, 1.0).normalize();
        let patch = TerrainPatch::for_direction(direction, 14);
        let source = ProceduralTerrainSource::new(0, 0.0, 0.0, 0);
        let geometry = build_patch_geometry(&patch, &source, radius_m, 33, 5.0);
        let ground_radius_m = surface_radius(&patch, &geometry, direction).unwrap();
        let rotation = DQuat::from_rotation_z(0.4) * DQuat::from_rotation_y(0.7);
        let origin = rotation * (direction * (ground_radius_m - 10.0));
        let corrected = camera_above_streamed_surface(
            Vec3::ZERO,
            origin,
            rotation,
            std::iter::once((&patch, &geometry)),
        );
        let body_position = rotation.conjugate() * (origin + corrected.as_dvec3());
        assert!((body_position.length() - ground_radius_m - 2.0).abs() < 1e-5);
        let above = (rotation * direction * 100.0).as_vec3();
        assert_eq!(
            camera_above_streamed_surface(
                above,
                origin,
                rotation,
                std::iter::once((&patch, &geometry))
            ),
            above
        );
        assert_eq!(
            camera_above_streamed_surface(Vec3::ZERO, origin, rotation, std::iter::empty()),
            Vec3::ZERO,
            "missing patches must never trigger terrain generation"
        );
    }

    #[test]
    fn cleared_camera_pose_round_trips_and_stays_clear() {
        let radius_m = 6_371_000.0;
        let direction = DVec3::new(0.3, 0.4, 1.0).normalize();
        let patch = TerrainPatch::for_direction(direction, 14);
        let source = ProceduralTerrainSource::new(0, 0.0, 0.0, 0);
        let geometry = build_patch_geometry(&patch, &source, radius_m, 33, 5.0);
        let ground_radius_m = surface_radius(&patch, &geometry, direction).unwrap();
        let rotation = DQuat::from_rotation_z(0.4) * DQuat::from_rotation_y(0.7);
        let origin = rotation * (direction * (ground_radius_m - 10.0));
        let rocket_position = Vec3::new(5.0, -3.0, 2.0);
        let rocket_rotation = Quat::from_rotation_y(0.3);

        // A camera placed inside the terrain is pushed to the clearance surface.
        let cleared = camera_above_streamed_surface(
            Vec3::ZERO,
            origin,
            rotation,
            std::iter::once((&patch, &geometry)),
        );
        let body_position = rotation.conjugate() * (origin + cleared.as_dvec3());
        assert!(body_position.length() >= ground_radius_m + 2.0 - 1e-4);

        // Persisting the cleared pose in the reference frame and reapplying it
        // must not lose clearance (the previous code stored the pre-clear pose).
        let reference = camera_reference_pose(
            rocket_position,
            rocket_rotation,
            Quat::IDENTITY,
            Transform::from_translation(cleared),
            RocketCameraMode::Orbital,
        );
        let reapplied = camera_pose_from_reference(
            rocket_position,
            rocket_rotation,
            Quat::IDENTITY,
            reference,
            RocketCameraMode::Orbital,
        );
        assert!((reapplied.translation - cleared).length() < 1e-3);
        let re_cleared = camera_above_streamed_surface(
            reapplied.translation,
            origin,
            rotation,
            std::iter::once((&patch, &geometry)),
        );
        assert!((re_cleared - cleared).length() < 1e-3);
    }

    #[test]
    fn render_relative_camera_pose_rebases_without_a_camera_cut() {
        let rocket_rotation = Quat::from_rotation_y(0.4);
        let relative = Transform::from_translation(Vec3::new(-220.0, 50.0, 0.0))
            .with_rotation(Quat::from_rotation_x(-0.2));
        let before_rocket = Vec3::new(1_000.0, -200.0, 50.0);
        let rebase_delta = Vec3::new(10_000.0, -4_000.0, 1_000.0);

        let before = camera_pose_from_reference(
            before_rocket,
            rocket_rotation,
            Quat::IDENTITY,
            relative,
            RocketCameraMode::Free,
        );
        let after = camera_pose_from_reference(
            before_rocket - rebase_delta,
            rocket_rotation,
            Quat::IDENTITY,
            relative,
            RocketCameraMode::Free,
        );

        assert!((after.translation + rebase_delta - before.translation).length() < 1e-3);
        assert_eq!(after.rotation, before.rotation);
    }

    #[test]
    fn free_camera_pose_does_not_follow_a_touchdown_rotation() {
        let pose = Transform::from_translation(Vec3::new(-220.0, 50.0, 0.0))
            .with_rotation(Quat::from_rotation_x(-0.2));
        let rocket_position = Vec3::new(12.0, 4.0, -8.0);
        let before = camera_pose_from_reference(
            rocket_position,
            Quat::IDENTITY,
            Quat::IDENTITY,
            pose,
            RocketCameraMode::Free,
        );
        let after = camera_pose_from_reference(
            rocket_position,
            Quat::from_rotation_z(1.2),
            Quat::IDENTITY,
            pose,
            RocketCameraMode::Free,
        );

        assert_eq!(after, before);
    }

    #[test]
    fn free_camera_pose_follows_planet_rotation_but_not_vehicle_attitude() {
        let pose = Transform::from_translation(Vec3::new(-220.0, 50.0, 0.0))
            .with_rotation(Quat::from_rotation_x(-0.2));
        let rocket_position = Vec3::ZERO;
        let planet = Quat::from_rotation_z(0.8);
        let other_planet = Quat::from_rotation_y(0.5);
        let reference = camera_reference_pose(
            rocket_position,
            planet * Quat::from_rotation_x(0.4),
            planet,
            pose,
            RocketCameraMode::Free,
        );
        let with_other_attitude = camera_pose_from_reference(
            rocket_position,
            planet * Quat::from_rotation_x(-0.7),
            planet,
            reference,
            RocketCameraMode::Free,
        );
        let with_other_planet = camera_pose_from_reference(
            rocket_position,
            other_planet * Quat::from_rotation_x(0.4),
            other_planet,
            reference,
            RocketCameraMode::Free,
        );

        assert!(
            (with_other_attitude.translation - pose.translation).length() < 1e-3,
            "the free camera offset must be body-fixed to the planet, not the stack"
        );
        assert!(
            (with_other_planet.translation - other_planet * reference.translation).length() < 1e-3,
            "the free camera must rotate with the planet instead of lagging it"
        );
        assert_eq!(with_other_attitude.rotation, pose.rotation);
    }

    #[test]
    fn chase_camera_pose_follows_the_rocket_body_rotation() {
        let pose = Transform::from_translation(Vec3::new(-220.0, 50.0, 0.0));
        let rocket_position = Vec3::ZERO;
        let before = camera_pose_from_reference(
            rocket_position,
            Quat::IDENTITY,
            Quat::IDENTITY,
            pose,
            RocketCameraMode::Chase,
        );
        let after = camera_pose_from_reference(
            rocket_position,
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Quat::IDENTITY,
            pose,
            RocketCameraMode::Chase,
        );

        assert!((after.translation - before.translation).length() > 1.0);
    }

    #[test]
    fn smoothing_response_is_independent_of_render_frame_rate() {
        let advance = |delta_seconds: f32, frames: usize| {
            (0..frames).fold(0.0, |value, _| {
                value + (1.0 - value) * camera_smoothing_alpha(0.1, delta_seconds)
            })
        };

        let at_60_fps = advance(1.0 / 60.0, 60);
        let at_120_fps = advance(1.0 / 120.0, 120);
        assert!((at_60_fps - at_120_fps).abs() < 1e-5);
    }

    #[test]
    fn projection_smoothing_is_independent_of_render_frame_rate() {
        let start = (10.0_f32, 19_000_000.0_f32);
        let target = (0.5_f32, 100_000.0_f32);
        let simulate = |delta_seconds: f32, frames: usize| {
            let mut planes = start;
            for _ in 0..frames {
                let alpha =
                    exponential_smoothing_fraction(PROJECTION_SMOOTHING_RATE_PER_S, delta_seconds);
                planes = smooth_projection_planes(planes.0, planes.1, target.0, target.1, alpha);
            }
            planes
        };

        // Two seconds of wall-clock time at the desktop rate and at the worst
        // frame rate observed on the target phone.
        let at_60_fps = simulate(1.0 / 60.0, 120);
        let at_8_fps = simulate(1.0 / 8.0, 16);

        let near_progress = |planes: (f32, f32)| (start.0 - planes.0) / (start.0 - target.0);
        let far_progress = |planes: (f32, f32)| (start.1 - planes.1) / (start.1 - target.1);
        let expected = 1.0 - (-PROJECTION_SMOOTHING_RATE_PER_S * 2.0).exp();

        assert!((near_progress(at_60_fps) - near_progress(at_8_fps)).abs() < 1e-4);
        assert!((far_progress(at_60_fps) - far_progress(at_8_fps)).abs() < 1e-4);
        assert!((near_progress(at_60_fps) - expected).abs() < 1e-4);
        assert!((far_progress(at_60_fps) - expected).abs() < 1e-4);
    }

    #[test]
    fn projection_planes_keep_far_beyond_near_during_a_mode_change() {
        // Orbital (near 10 m) to cockpit (near 1 cm) while the far target also
        // shrinks by three orders of magnitude.
        let mut planes = (10.0_f32, 19_000_000.0_f32);
        for _ in 0..120 {
            planes = smooth_projection_planes(planes.0, planes.1, 0.01, 5_000.0, 0.25);
            assert!(planes.1 > planes.0, "frustum inverted: {planes:?}");
            assert!(planes.0.is_finite() && planes.1.is_finite());
        }
        // A pathological target whose far plane is below the near plane must
        // still produce a valid frustum instead of panicking in `clamp`.
        let (near, far) = smooth_projection_planes(500.0, 600.0, 0.01, 0.02, 1.0);
        assert!(far > near);
    }

    #[test]
    fn surface_camera_remains_finite_at_radial_basis_singularities() {
        for up_dir in [Vec3::Z, -Vec3::Z] {
            let (position, rotation) = compute_surface_camera(
                Vec3::new(10.0, 20.0, 30.0),
                up_dir,
                &RocketCameraConfig::default(),
            );
            assert!(position.is_finite());
            assert!(rotation.is_finite());
        }
    }

    /// Regression: the upright chase view used the horizontal residual of the
    /// body axis, which is the difference between the radial up and the pad
    /// normal. That residual's direction depends on the pad slope sample, so
    /// two otherwise identical upright attitudes tilted in opposite directions
    /// produced side views 180 degrees apart, and the prelaunch framing changed
    /// between runs. The commanded heading must decide the view instead.
    #[test]
    fn near_vertical_chase_view_uses_the_commanded_heading() {
        let geometry = RocketGeometry {
            radius_m: 2.0,
            height_m: 70.0,
            lower_extent_y_m: -35.0,
        };
        let up = Vec3::Y;
        // Upright with the body +Z (the commanded heading) pointing along +X.
        let upright = Quat::from_rotation_arc(Vec3::Y, up)
            * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let config = RocketCameraConfig::default();

        let (tilt_a, _) = compute_chase_camera(
            Vec3::ZERO,
            upright * Quat::from_rotation_x(0.01),
            up,
            &geometry,
            &config,
        );
        let (tilt_b, _) = compute_chase_camera(
            Vec3::ZERO,
            upright * Quat::from_rotation_x(-0.01),
            up,
            &geometry,
            &config,
        );

        assert!(
            tilt_a.distance(tilt_b) < 1.0e-3,
            "opposite pad-slope residuals must not move the upright chase view: {tilt_a:?} vs {tilt_b:?}"
        );
    }

    #[test]
    fn chase_camera_pitch_keeps_earth_in_view_at_ascent_altitude() {
        let radius_m = 6_371_000.0;
        let altitude_m = 307_000.0;
        let geometry = RocketGeometry {
            radius_m: 2.0,
            height_m: 70.0,
            lower_extent_y_m: -35.0,
        };
        let up = Vec3::Z;
        let vertical_rocket = Quat::from_rotation_arc(Vec3::Y, up);
        let (camera_offset, camera_rotation) = compute_chase_camera(
            Vec3::ZERO,
            vertical_rocket,
            up,
            &geometry,
            &RocketCameraConfig::default(),
        );
        let camera_position_m = DVec3::Z * (radius_m + altitude_m) + camera_offset.as_dvec3();
        let forward = (camera_rotation * -Vec3::Z).as_dvec3();
        let b = camera_position_m.dot(forward);
        let c = camera_position_m.length_squared() - radius_m * radius_m;

        assert!(
            b * b >= c && -b - (b * b - c).sqrt() >= 0.0,
            "the pitched chase view must intersect the visible Earth horizon"
        );
    }

    #[test]
    fn primary_selection_skips_spent_and_recovering_stages() {
        let mut world = World::new();
        let binding = RocketPlanetBinding {
            planet_name: CelestialBodyId::earth(),
        };
        let core_radius_m = 6_371_000.0 + 80_000.0;

        let core_id = world
            .spawn((binding.clone(), dynamics_state_at(core_radius_m)))
            .id();
        // A recovering booster sits far below the core. If either filtered-out
        // stage were selected, the camera/projection/HUD would snap to it.
        world.spawn((
            binding.clone(),
            SpentStage {
                parent_rocket: core_id,
                kind: SpentStageKind::Booster,
            },
            dynamics_state_at(core_radius_m),
        ));
        world.spawn((
            binding.clone(),
            RecoveringStage,
            dynamics_state_at(6_371_000.0 + 2_000.0),
        ));

        let mut state = SystemState::<(
            Query<(Entity, &RocketPhysicsState), (Without<SpentStage>, Without<RecoveringStage>)>,
            Query<&RocketPlanetBinding, (Without<SpentStage>, Without<RecoveringStage>)>,
        )>::new(&mut world);
        let (rocket_query, binding_query) = state.get(&world);
        let selected: Vec<Entity> = rocket_query.iter().map(|(entity, _)| entity).collect();
        assert_eq!(
            selected,
            vec![core_id],
            "only the non-recovering core stage may drive primary presentation"
        );
        assert_eq!(binding_query.iter().count(), 1);
        assert_eq!(
            rocket_query.iter().next().unwrap().1.dynamics.position_m.x,
            core_radius_m
        );
    }

    #[test]
    fn camera_clearance_survives_patch_replacement_and_refinement() {
        let radius_m = 6_371_000.0;
        let direction = DVec3::new(0.3, 0.4, 1.0).normalize();
        let source = ProceduralTerrainSource::new(0, 0.0, 0.0, 0);
        let levels = [12u32, 13, 14];
        let patches: Vec<(TerrainPatch, PatchGeometry)> = levels
            .iter()
            .map(|&level| {
                let patch = TerrainPatch::for_direction(direction, level);
                let geometry = build_patch_geometry(&patch, &source, radius_m, 33, 5.0);
                (patch, geometry)
            })
            .collect();
        let rotation = DQuat::from_rotation_z(0.4) * DQuat::from_rotation_y(0.7);
        let finest_ground = surface_radius(&patches[2].0, &patches[2].1, direction).unwrap();
        let origin = rotation * (direction * (finest_ground - 10.0));

        // Replacement sequence: refine one level at a time, then evict the coarse
        // end, then replace the whole set with the coarsest patch.
        let refinement: [&[usize]; 3] = [&[0], &[0, 1], &[0, 1, 2]];
        let replacement: [&[usize]; 3] = [&[1, 2], &[2], &[0]];
        let mut previous_radius = 0.0f64;
        for (set, monotonic) in refinement
            .iter()
            .map(|set| (*set, true))
            .chain(replacement.iter().map(|set| (*set, false)))
        {
            let ground = set
                .iter()
                .map(|&i| surface_radius(&patches[i].0, &patches[i].1, direction).unwrap())
                .fold(f64::MIN, f64::max);
            let corrected = camera_above_streamed_surface(
                Vec3::ZERO,
                origin,
                rotation,
                set.iter().map(|&i| (&patches[i].0, &patches[i].1)),
            );
            let body_position = rotation.conjugate() * (origin + corrected.as_dvec3());
            assert!(
                body_position.length() >= ground + 2.0 - 1e-4,
                "set {set:?} must clear its finest resident patch"
            );
            if monotonic {
                // Adding finer relief must never lower the cleared camera.
                assert!(
                    body_position.length() + 1e-6 >= previous_radius,
                    "refinement to {set:?} lowered the camera"
                );
                previous_radius = body_position.length();
            }
        }

        // A hole (no resident patch) must never move the camera or generate
        // terrain for the missing cover.
        assert_eq!(
            camera_above_streamed_surface(Vec3::ZERO, origin, rotation, std::iter::empty()),
            Vec3::ZERO
        );
    }

    #[test]
    fn camera_clearance_is_invariant_under_origin_rebase() {
        let radius_m = 6_371_000.0;
        let direction = DVec3::new(0.3, 0.4, 1.0).normalize();
        let patch = TerrainPatch::for_direction(direction, 14);
        let source = ProceduralTerrainSource::new(0, 0.0, 0.0, 0);
        let geometry = build_patch_geometry(&patch, &source, radius_m, 33, 5.0);
        let rotation = DQuat::from_rotation_z(0.4) * DQuat::from_rotation_y(0.7);
        let ground = surface_radius(&patch, &geometry, direction).unwrap();

        let origin_a = rotation * (direction * (ground - 10.0));
        let corrected_a = camera_above_streamed_surface(
            Vec3::ZERO,
            origin_a,
            rotation,
            std::iter::once((&patch, &geometry)),
        );

        // Rebase the render origin by a large delta. The same physical camera
        // point is then expressed relative to the new origin.
        let delta = DVec3::new(50_000.0, -18_000.0, 12_000.0);
        let origin_b = origin_a + delta;
        let camera_b = (-delta).as_vec3();
        let corrected_b = camera_above_streamed_surface(
            camera_b,
            origin_b,
            rotation,
            std::iter::once((&patch, &geometry)),
        );

        let body_a = rotation.conjugate() * (origin_a + corrected_a.as_dvec3());
        let body_b = rotation.conjugate() * (origin_b + corrected_b.as_dvec3());
        assert!(
            (body_a - body_b).length() < 0.02,
            "clearance must not depend on the render origin"
        );
        assert!(body_a.length() >= ground + 2.0 - 1e-4);
    }

    #[test]
    fn update_rocket_camera_keeps_clearance_through_mode_transitions() {
        let radius_m = 6_371_000.0;
        let direction = DVec3::X;
        let patch = TerrainPatch::for_direction(direction, 0);
        let source = ProceduralTerrainSource::new(0, 0.0, 0.0, 0);
        let geometry = build_patch_geometry(&patch, &source, radius_m, 33, 5.0);
        let ground = surface_radius(&patch, &geometry, direction).unwrap();

        let mut world = World::new();
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_millis(16));
        world.insert_resource(time);
        world.insert_resource(Time::<Fixed>::default());
        world.insert_resource(RocketCameraConfig::default());

        // Rocket, camera, and render origin all start 50 m below the surface so
        // the exterior camera must be raised to the clearance surface.
        let below = direction * (ground - 50.0);
        world.insert_resource(RenderOrigin {
            origin: below,
            last_camera_pos: below,
        });

        let mut streaming = TerrainStreamingResource::default();
        streaming
            .generated
            .insert(patch, CachedTerrainGeometry::from_geometry(geometry));
        world.insert_resource(streaming);

        let earth_mass = PlanetFactory::create_by_name("Earth").unwrap().mass_kg;
        world.insert_resource(
            EphemerisSnapshot::from_states_orientations_and_gravitational_parameters(
                Vec::new(),
                vec![BodyOrientation::from_kernel(
                    NaifBodyId::EARTH,
                    TdbEpoch::j2000(),
                    "test-orientation".to_string(),
                    DQuat::IDENTITY,
                    DVec3::ZERO,
                )],
                vec![(NaifBodyId::EARTH, gravitational_parameter(earth_mass))],
            ),
        );

        world.spawn((
            PlanetComponent {
                domain_planet: PlanetFactory::create_by_name("Earth").unwrap(),
                material: Handle::default(),
                has_texture: false,
                base_reflectance: 0.0,
                base_roughness: 1.0,
            },
            Transform::IDENTITY,
        ));
        world.spawn((
            RocketPlanetBinding {
                planet_name: CelestialBodyId::earth(),
            },
            RocketRenderState::new(RocketDynamicsState::new(
                direction * (ground - 50.0),
                DVec3::ZERO,
                DQuat::IDENTITY,
                1.0,
                DMat3::IDENTITY,
                DVec3::ZERO,
            )),
            RocketGeometry {
                radius_m: 2.0,
                height_m: 70.0,
                lower_extent_y_m: -35.0,
            },
            Transform::IDENTITY,
        ));
        let camera = world
            .spawn((
                Camera3d::default(),
                Transform::IDENTITY,
                RocketCameraController::default(),
            ))
            .id();

        let clearance_margin = |world: &World| {
            let body = world
                .get::<Transform>(camera)
                .unwrap()
                .translation
                .as_dvec3()
                + world.resource::<RenderOrigin>().origin;
            let camera_ground = surface_radius(
                &patch,
                &world
                    .resource::<TerrainStreamingResource>()
                    .generated
                    .get(&patch)
                    .unwrap()
                    .geometry,
                body.normalize(),
            )
            .unwrap();
            body.length() - camera_ground
        };

        // Chase mode: a few settled frames.
        for _ in 0..5 {
            world.run_system_once(update_rocket_camera).unwrap();
        }
        assert!(
            clearance_margin(&world) >= 2.0 - 1e-3,
            "chase camera must be cleared against the streamed surface"
        );

        // Step through a transition into orbital and free views; the cleared
        // exterior pose must hold on every frame of the transition.
        for mode in [RocketCameraMode::Orbital, RocketCameraMode::Free] {
            world
                .get_mut::<RocketCameraController>(camera)
                .unwrap()
                .request_mode(mode);
            for _ in 0..30 {
                world
                    .resource_mut::<Time>()
                    .advance_by(Duration::from_millis(16));
                world.run_system_once(update_rocket_camera).unwrap();
                assert!(
                    clearance_margin(&world) >= 2.0 - 1e-3,
                    "{mode:?} transition must keep the camera clear"
                );
            }
        }
    }

    fn dynamics_state_at(radius_m: f64) -> RocketPhysicsState {
        RocketPhysicsState {
            dynamics: crate::domain::services::rocket_dynamics::RocketDynamicsState::new(
                DVec3::new(radius_m, 0.0, 0.0),
                DVec3::ZERO,
                DQuat::IDENTITY,
                1.0,
                bevy::math::DMat3::IDENTITY,
                DVec3::ZERO,
            ),
        }
    }

    #[test]
    fn camera_slot_bindings_select_each_mode() {
        for (key, expected) in [
            (KeyCode::Digit1, RocketCameraMode::Chase),
            (KeyCode::Digit2, RocketCameraMode::Cockpit),
            (KeyCode::Digit3, RocketCameraMode::Orbital),
            (KeyCode::Digit4, RocketCameraMode::Surface),
            (KeyCode::Digit5, RocketCameraMode::Free),
        ] {
            let mut world = World::new();
            world.insert_resource(FlightBindings::default());
            world.insert_resource(ButtonInput::<KeyCode>::default());
            world.insert_resource(RocketCameraMode::default());
            world.resource_mut::<ButtonInput<KeyCode>>().press(key);
            world
                .run_system_once(handle_rocket_camera_input)
                .expect("camera input runs");
            assert_eq!(*world.resource::<RocketCameraMode>(), expected, "{key:?}");
        }
    }
}
