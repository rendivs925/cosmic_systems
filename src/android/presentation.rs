//! Android presentation: touch camera control.
//!
//! The desktop camera is driven by keyboard and mouse; Android has neither, so
//! the solar view spawns in `FreeFlight` mode and touch supports that mode as
//! well as the orbital mode used when a body is framed.
//!
//! UI interaction is entirely Bevy's built-in `ui_focus_system`: this module
//! only *reads* `Interaction` to decide whether a touch belongs to the camera
//! or to a widget. It never writes `Interaction`, which would race the focus
//! system.

use bevy::math::Dir3;
use bevy::prelude::*;
use bevy::ui::{UiGlobalTransform, UiStack};
use bevy::window::PrimaryWindow;

use crate::android::diagnostics;
use crate::infrastructure::bevy_adapters::camera_systems::apply_camera_transform;
use crate::infrastructure::bevy_adapters::entity_components::{CameraController, CameraMode};
use crate::infrastructure::bevy_adapters::input_systems::handle_mouse_planet_selection;
use crate::infrastructure::bevy_adapters::ui_components::{
    CameraInputState, SelectedPlanet, TapSelectionRequest,
};
use crate::presentation::ui_components::{InfoCardRoot, SelectorPanelRoot};

/// Maximum finger travel, in logical pixels, for a touch to still count as a tap
/// rather than a camera drag.
const TAP_SLOP: f32 = 20.0;

#[derive(Default)]
struct TouchState {
    last_position: Option<Vec2>,
    pinch_distance: Option<f32>,
}

/// Register the Android-only presentation systems.
pub fn install(app: &mut App) {
    // Touch writes `CameraController.orbit_angle`/`orbit_distance`, which
    // `apply_camera_transform` turns into a `Transform` later in the same
    // schedule. Ordering it explicitly keeps a drag responsive instead of
    // depending on system registration order.
    app.add_systems(
        Update,
        (
            touch_camera_controls,
            log_touch_state,
            // Selection must be published before the raycast consumes it.
            publish_tap_selection.before(handle_mouse_planet_selection),
        )
            .before(apply_camera_transform),
    );
    // Runs after layout so the reported size is the one actually drawn.
    app.add_systems(
        PostUpdate,
        log_panel_geometry.after(bevy::ui::UiSystems::Layout),
    );
}

/// Log the drawn geometry of the two dismissable panels whenever it changes.
///
/// "The panel will not close" has two very different causes — the state did not
/// flip, or layout never followed it — and only the device can tell them apart.
/// One line per change keeps that answer in the startup log without touching
/// the log on steady frames.
#[expect(
    clippy::type_complexity,
    reason = "The cached tuple is the whole point: one comparison decides whether to log."
)]
fn log_panel_geometry(
    mut last: Local<
        Option<(
            Option<Display>,
            Vec2,
            Vec2,
            usize,
            Option<Display>,
            Vec2,
            Vec2,
            usize,
        )>,
    >,
    selector: Query<(&ComputedNode, &UiGlobalTransform, &Node), With<SelectorPanelRoot>>,
    card: Query<(&ComputedNode, &UiGlobalTransform, &Node), With<InfoCardRoot>>,
) {
    // The counts are part of the line on purpose: a duplicated root used to make
    // `single_mut()` fail silently, so "one panel never hides" looked identical
    // to "the state never flipped". The translation is logged because size alone
    // cannot show that the drawn rect is somewhere other than the hit-test rect.
    let selector_count = selector.iter().count();
    let card_count = card.iter().count();
    let read = |node: Option<(&ComputedNode, &UiGlobalTransform, &Node)>| match node {
        Some((computed, transform, style)) => {
            (Some(style.display), computed.size(), transform.translation)
        }
        None => (None, Vec2::ZERO, Vec2::ZERO),
    };
    let (selector_display, selector_size, selector_at) = read(selector.iter().next());
    let (card_display, card_size, card_at) = read(card.iter().next());
    let current = (
        selector_display,
        selector_size,
        selector_at,
        selector_count,
        card_display,
        card_size,
        card_at,
        card_count,
    );
    if *last == Some(current) {
        return;
    }
    *last = Some(current);
    diagnostics::log(&format!(
        "panel: selector={selector_display:?} {:?} n={selector_count} at={selector_at:?} \
         card={card_display:?} {:?} n={card_count} at={card_at:?}",
        selector_size, card_size
    ));
}

/// Turn a short touch on the 3D view into a body-selection request.
///
/// `handle_mouse_planet_selection` reads `Window`'s cursor on desktop, but
/// winit's Android backend never sets one, so without this a tap on a planet
/// does nothing and the scene looks frozen. The position is published as a
/// message rather than written into the cursor: `ui_focus_system` prefers the
/// cursor over `Touches` (bevyengine/bevy#2333), so writing it would disable
/// every UI button.
fn publish_tap_selection(
    touches: Res<Touches>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_nodes: Query<(&UiGlobalTransform, &ComputedNode)>,
    mut requests: MessageWriter<TapSelectionRequest>,
) {
    let scale_factor = windows.single().map(|w| w.scale_factor()).unwrap_or(1.0);
    let over_ui = |position: Vec2| {
        // Hidden nodes have a zero size, so a closed panel cannot swallow a
        // scene tap.
        let physical = position * scale_factor;
        ui_nodes
            .iter()
            .any(|(transform, node)| node.contains_point(*transform, physical))
    };
    for touch in touches.iter_just_released() {
        if touch.start_position().distance(touch.position()) > TAP_SLOP {
            continue;
        }
        // A tap that *starts* on a widget belongs to that widget. Checking only
        // the release point was not enough: a body button closes the Explore
        // panel on touch-down, so at release the widget is gone and the same
        // finger would be re-read as a scene tap — re-selecting whatever body
        // happened to be behind the panel and undoing the user's choice.
        if over_ui(touch.start_position()) || over_ui(touch.position()) {
            continue;
        }
        requests.write(TapSelectionRequest {
            position: touch.position(),
        });
        diagnostics::log(&format!("tap: scene tap at {:?}", touch.position()));
    }
}

/// Record touch and focus state on every press and release.
///
/// UI focus is the only path from a tap to a button, and it silently prefers
/// `Window`'s cursor over `Touches` whenever a cursor is set. One line per tap
/// keeps a dead UI diagnosable from the startup log alone.
fn log_touch_state(
    touches: Res<Touches>,
    windows: Query<&Window, With<PrimaryWindow>>,
    interactions: Query<&Interaction>,
    nodes: Query<(
        &ComputedNode,
        &UiGlobalTransform,
        Option<&ComputedUiTargetCamera>,
    )>,
    ui_scale: Res<UiScale>,
    ui_stack: Res<UiStack>,
) {
    let down = touches.iter_just_pressed().count();
    let up = touches.iter_just_released().count();
    if down == 0 && up == 0 {
        return;
    }

    let Ok(window) = windows.single() else {
        return;
    };
    let scale_factor = window.scale_factor();
    let cursor = window.physical_cursor_position();
    let first = touches.iter().next().map(|touch| touch.position());
    let physical = first.map(|position| position * scale_factor);

    // What `ui_focus_system` should consider hovered at the touch point, and
    // how many nodes even carry the camera link it requires.
    let mut hits = 0;
    let mut targeted = 0;
    for (node, transform, target) in &nodes {
        if target.is_some() {
            targeted += 1;
        }
        if let Some(point) = physical {
            if node.contains_point(*transform, point) {
                hits += 1;
            }
        }
    }
    let interactive = interactions.iter().count();
    let pressed = interactions
        .iter()
        .filter(|interaction| **interaction == Interaction::Pressed)
        .count();

    diagnostics::log(&format!(
        "touch: down={down} up={up} first={first:?} scale={scale_factor} win={:?} \
         cursor={cursor:?} ui_scale={} stack={} hits={hits} interactive={interactive} \
         targeted={targeted} pressed={pressed}",
        window.physical_size(),
        ui_scale.0,
        ui_stack.uinodes.len()
    ));
}

/// One-finger drag looks/orbits; two-finger pinch zooms (or dollies in free
/// flight). Both write through the same `CameraController` / `Transform` state
/// the desktop input path uses.
///
/// A touch that Bevy's focus system reports as `Pressed` on a widget is left to
/// that widget, so pressing a button never rotates the view.
#[expect(
    clippy::too_many_arguments,
    reason = "One system receives the independent touch, camera and selection inputs."
)]
fn touch_camera_controls(
    touches: Res<Touches>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_interactions: Query<(&Interaction, &UiGlobalTransform, &ComputedNode)>,
    selected_planet: Res<SelectedPlanet>,
    mut input_state: ResMut<CameraInputState>,
    mut state: Local<TouchState>,
    mut camera_touches: Local<Vec<Vec2>>,
    mut cameras: Query<(&mut CameraController, &mut Transform)>,
) {
    // `Touch::position()` is in logical pixels while UI layout (`ComputedNode`)
    // is in physical pixels. Bevy's focus system applies the same conversion
    // before hit-testing, so the camera must too.
    let scale_factor = windows.single().map(|w| w.scale_factor()).unwrap_or(1.0);

    // Collect touches that are not owned by a UI widget. The buffer is reused
    // across frames: this system runs every frame, and a fresh `Vec` per frame
    // is an allocation on the render thread for no benefit.
    camera_touches.clear();
    for touch in touches.iter() {
        let position = touch.position();
        let physical = position * scale_factor;
        if !is_touch_over_ui_element(physical, &ui_interactions) {
            camera_touches.push(position);
        }
    }

    // Process camera controls with non-UI touches.
    let mut user_input = false;
    match camera_touches.len() {
        0 => {
            state.last_position = None;
            state.pinch_distance = None;
        }
        1 => {
            let position = camera_touches[0];
            if let Some(previous) = state.last_position {
                let delta = position - previous;
                user_input = delta != Vec2::ZERO;
                for (mut controller, mut transform) in &mut cameras {
                    match controller.mode {
                        CameraMode::FreeFlight => {
                            // Same rotation model as the desktop mouse-look path.
                            // The Core3d display reflection reverses screen X.
                            let sensitivity = controller.sensitivity * 2.0;
                            transform.rotate_y(delta.x * sensitivity);
                            let right = *transform.right();
                            transform.rotate_axis(
                                Dir3::new(right).unwrap_or(Dir3::X),
                                -delta.y * sensitivity,
                            );
                            // Clamp pitch so the horizon cannot flip.
                            let euler = transform.rotation.to_euler(EulerRot::YXZ);
                            let clamped = euler
                                .1
                                .clamp(-std::f32::consts::PI / 2.1, std::f32::consts::PI / 2.1);
                            transform.rotation =
                                Quat::from_euler(EulerRot::YXZ, euler.0, clamped, euler.2);
                        }
                        CameraMode::Orbit => {
                            // Horizontal drag input follows the displayed
                            // (post-Core3d-reflection) screen direction.
                            controller.orbit_angle += delta.x * 0.005;
                            let zoom = (1.0 + delta.y * 0.002).clamp(0.9, 1.1);
                            controller.orbit_distance =
                                (controller.orbit_distance * zoom).clamp(20.0, 200_000.0);
                        }
                        CameraMode::TerrainView => {}
                    }
                }
            }
            state.last_position = Some(position);
            state.pinch_distance = None;
        }
        _ => {
            // Two or more touches - handle pinch zoom.
            let first = camera_touches[0];
            let second = camera_touches[1];
            let distance = first.distance(second);

            if let Some(previous) = state.pinch_distance {
                let ratio = (distance / previous.max(1.0) - 1.0).clamp(-0.25, 0.25);
                user_input = ratio != 0.0;
                for (mut controller, mut transform) in &mut cameras {
                    match controller.mode {
                        CameraMode::FreeFlight => {
                            // Scale the dolly step by the current distance from
                            // the scene centre so it works from 1e3 to 1e7 units.
                            let scale = transform.translation.length().max(1.0);
                            let step = scale * ratio * 0.8;
                            let forward = *transform.forward();
                            transform.translation += forward * step;
                        }
                        CameraMode::Orbit => {
                            let factor = 1.0 / (1.0 + ratio);
                            controller.orbit_distance =
                                (controller.orbit_distance * factor).clamp(20.0, 200_000.0);
                        }
                        CameraMode::TerrainView => {}
                    }
                }
            }
            state.pinch_distance = Some(distance);
            state.last_position = None;
        }
    }

    // `auto_inspect_selected_planet` re-frames the selected body every frame, so
    // a gesture has to claim the camera exactly as mouse-look does; otherwise
    // the next inspection pass overwrites the rotation and dollies the camera
    // back, which on a touch device looks like a drag that will not hold.
    if user_input {
        if let Some(entity) = selected_planet.entity {
            input_state.suppress_auto_inspect_for = Some(entity);
        }
    }
}

/// Whether Bevy's focus system currently has a widget pressed at `physical`.
///
/// `ComputedNode::contains_point` is the same hit test `ui_focus_system` uses,
/// so border radius, scale and transform are handled consistently.
fn is_touch_over_ui_element(
    physical: Vec2,
    ui_interactions: &Query<(&Interaction, &UiGlobalTransform, &ComputedNode)>,
) -> bool {
    ui_interactions
        .iter()
        .any(|(interaction, transform, node)| {
            *interaction == Interaction::Pressed && node.contains_point(*transform, physical)
        })
}
