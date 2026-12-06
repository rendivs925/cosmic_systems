//! Mobile interaction layer.
//!
//! Android has no keyboard or mouse, so every desktop binding needs a touch
//! equivalent. Rather than duplicating each mode's control logic, the on-screen
//! panel synthesises the same `ButtonInput<KeyCode>` presses that the desktop
//! bindings already consume. One finger drag/pinch remains camera control.
//!
//! The launch mode is selected with an intent extra:
//!   am start -n com.rendivs925.cosmicsystems/android.app.NativeActivity \
//!       --es mode rocket

use bevy::input::ButtonInput;
use bevy::prelude::*;
use bevy::ui::BorderColor;

use crate::android::diagnostics;
use crate::android::theme::*;
use crate::application::modes::Mode;
use crate::infrastructure::bevy_adapters::input_systems::handle_mouse_planet_selection;
use crate::infrastructure::bevy_adapters::ui_components::{CameraTouchGuard, TapSelectionRequest};

/// Height of the on-screen panel in logical pixels, measured after layout so
/// camera drags can be excluded precisely instead of using a fixed fraction.
#[derive(Resource, Default)]
pub struct ControlPanelExtent(pub f32);

#[derive(Resource, Clone, Copy)]
pub struct MobileMode(pub Mode);

#[derive(Component, Clone, Copy)]
struct MobileKey(KeyCode);

#[derive(Component)]
struct PrimaryAction;

#[derive(Resource, Default)]
struct HeldKeys(Vec<KeyCode>);

#[derive(Component)]
struct ControlsPanel;

#[derive(Component)]
struct ControlsButton;

pub fn install(app: &mut App, mode: Mode) {
    app.insert_resource(MobileMode(mode))
        .insert_resource(HeldKeys::default())
        .insert_resource(ControlPanelExtent::default())
        .add_systems(Startup, spawn_panel)
        // UI interaction is refreshed in `PreUpdate` by `UiSystems::Focus`,
        // which itself runs after Bevy's keyboard system. Pressing the
        // synthesized key here leaves `just_pressed` true for the whole Update
        // frame, so Restart, launch and camera-mode handlers cannot miss a tap.
        .add_systems(PreUpdate, sync_keys.after(bevy::ui::UiSystems::Focus))
        .add_systems(Update, (tint_buttons, measure_panel).chain())
        // Taps must be seen by the planet-selection raycast in the same frame.
        .add_systems(Update, tap_select.before(handle_mouse_planet_selection));
}

/// Run mode requested by the launch intent (`--es mode rocket`).
///
/// `None` means no mode was requested, which is the startup menu. An unknown
/// value is reported and falls back to solar so a typo cannot leave the app
/// without a simulation.
pub fn launch_mode_opt() -> Option<Mode> {
    intent_mode()
}

/// Mode named by the launch intent, if any.
fn intent_mode() -> Option<Mode> {
    match diagnostics::intent_extra("mode").as_deref() {
        Some("rocket") => Some(Mode::Rocket),
        Some("craft") => Some(Mode::Craft),
        Some("solar") => Some(Mode::Solar),
        Some(other) => {
            diagnostics::log(&format!(
                "controls: unknown launch mode '{other}'; using solar"
            ));
            Some(Mode::Solar)
        }
        None => None,
    }
}

/// Player-facing labels with Unicode symbols and clear verbs.
/// No developer jargon like "Yaw+" or "Time-".
fn bindings(mode: Mode) -> Vec<(KeyCode, &'static str, bool)> {
    // (key, label, is_primary_action)
    match mode {
        Mode::Solar => vec![
            (KeyCode::KeyW, "↑", false),
            (KeyCode::KeyS, "↓", false),
            (KeyCode::KeyA, "←", false),
            (KeyCode::KeyD, "→", false),
            (KeyCode::Tab, "Next", false),
            (KeyCode::Escape, "Clear", false),
        ],
        Mode::Craft => vec![
            (KeyCode::KeyW, "↑", false),
            (KeyCode::KeyS, "↓", false),
            (KeyCode::KeyA, "←", false),
            (KeyCode::KeyD, "→", false),
            (KeyCode::Space, "↑↑", false),
            (KeyCode::ControlLeft, "↓↓", false),
            (KeyCode::KeyQ, "↺", false),
            (KeyCode::KeyE, "↻", false),
            (KeyCode::KeyH, "Pitch +", false),
            (KeyCode::KeyL, "Pitch −", false),
            (KeyCode::KeyJ, "Roll +", false),
            (KeyCode::KeyK, "Roll −", false),
            (KeyCode::ShiftLeft, "Boost", true),
            (KeyCode::KeyV, "Cam", false),
            (KeyCode::KeyB, "Reset", false),
            (KeyCode::Escape, "Menu", false),
        ],
        Mode::Rocket => vec![
            (KeyCode::Space, "Stage", true), // Primary action: larger, prominent
            (KeyCode::KeyR, "Restart", false),
            (KeyCode::KeyC, "Cam", false),
            (KeyCode::Digit1, "1", false),
            (KeyCode::Digit2, "2", false),
            (KeyCode::Digit3, "3", false),
            (KeyCode::Digit4, "4", false),
            (KeyCode::Digit5, "5", false),
            (KeyCode::KeyH, "HUD", false),
        ],
    }
}

fn spawn_panel(mut commands: Commands, mode: Res<MobileMode>, asset_server: Res<AssetServer>) {
    let ui_font: Handle<Font> = asset_server.load(FONT_PATH);

    // Panel container with subtle translucency.
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: px(8),
                left: px(8),
                // A compact bar sized to its buttons instead of a full-width
                // sheet, so the scene and the HUD stay visible.
                width: Val::Auto,
                max_width: percent(98),
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::FlexStart,
                row_gap: px(4),
                column_gap: px(4),
                padding: UiRect::all(px(6)),
                ..default()
            },
            BackgroundColor(SURFACE_PANEL),
            BorderRadius::all(px(10)),
            GlobalZIndex(19),
            ControlsPanel,
        ))
        .with_children(|panel| {
            for (key, label, is_primary) in bindings(mode.0) {
                let (width, height, bg, radius) = if is_primary {
                    (
                        TOUCH_PRIMARY_WIDTH,
                        TOUCH_PRIMARY_HEIGHT,
                        SURFACE_PRIMARY,
                        RADIUS_MD,
                    )
                } else {
                    (TOUCH_WIDTH, TOUCH_HEIGHT, SURFACE_RAISED, RADIUS_SM)
                };

                let mut button = panel.spawn((
                    Button,
                    MobileKey(key),
                    ControlsButton,
                    Node {
                        width: px(width),
                        height: px(height),
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        ..default()
                    },
                    BackgroundColor(bg),
                    BorderRadius::all(px(radius)),
                ));

                // Primary actions get no border; secondary buttons get a subtle one.
                if is_primary {
                    button.insert(PrimaryAction);
                } else {
                    button.insert(BorderColor::all(TRACK));
                }

                button.with_child((
                    Text::new(label),
                    TextFont {
                        font: ui_font.clone(),
                        font_size: if is_primary { FONT_BODY } else { FONT_CAPTION },
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                    TextLayout::new_with_justify(Justify::Center),
                ));
            }
        });
}

fn sync_keys(
    buttons: Query<(&MobileKey, &Interaction), Changed<Interaction>>,
    mut keyboard: ResMut<ButtonInput<KeyCode>>,
    mut held: ResMut<HeldKeys>,
) {
    for (key, interaction) in &buttons {
        let down = matches!(interaction, Interaction::Pressed);
        if down {
            if !held.0.contains(&key.0) {
                keyboard.press(key.0);
                held.0.push(key.0);
            }
        } else if let Some(index) = held.0.iter().position(|held| *held == key.0) {
            keyboard.release(key.0);
            held.0.remove(index);
        }
    }
}

#[allow(clippy::type_complexity)]
fn tint_buttons(
    mut buttons: Query<
        (&Interaction, &mut BackgroundColor, Option<&PrimaryAction>),
        (Changed<Interaction>, With<ControlsButton>),
    >,
) {
    for (interaction, mut color, is_primary) in &mut buttons {
        let base = if is_primary.is_some() {
            SURFACE_PRIMARY
        } else {
            SURFACE_RAISED
        };
        *color = match *interaction {
            Interaction::Pressed => BackgroundColor(SURFACE_PRESSED),
            Interaction::Hovered => BackgroundColor(SURFACE_PRESSED),
            Interaction::None => BackgroundColor(base),
        };
    }
}

/// Publish the laid-out panel height so camera drags can ignore that region.
fn measure_panel(
    panel: Query<&ComputedNode, With<ControlsPanel>>,
    mut extent: ResMut<ControlPanelExtent>,
    mut touch_guard: ResMut<CameraTouchGuard>,
) {
    if let Ok(node) = panel.single() {
        let height = node.size().y * node.inverse_scale_factor();
        extent.0 = height;
        touch_guard.bottom_px = height;
    }
}

/// A short touch that starts above the control panel selects the body under it.
///
/// The position is published as a [`TapSelectionRequest`] instead of being
/// pushed into `Window`'s cursor: `ui_focus_system` gives the cursor priority
/// over `Touches`, so writing it would disable every UI button from then on.
fn tap_select(
    touches: Res<Touches>,
    extent: Res<ControlPanelExtent>,
    windows: Query<&Window>,
    mut requests: MessageWriter<TapSelectionRequest>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let panel_top = if extent.0 > 0.0 {
        window.height() - extent.0
    } else {
        window.height() * 0.55
    };
    for touch in touches.iter_just_released() {
        let travel = touch.position().distance(touch.start_position());
        if travel > 24.0 || touch.start_position().y > panel_top {
            continue;
        }
        requests.write(TapSelectionRequest {
            position: touch.position(),
        });
    }
}
