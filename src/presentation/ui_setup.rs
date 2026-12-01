use bevy::prelude::*;

use crate::infrastructure::bevy_adapters::rocket::components::RocketMode;
use crate::infrastructure::bevy_adapters::ui_components::VideoRecordingState;
use crate::presentation::ui_components::*;
use crate::presentation::ui_helpers::*;

pub fn setup_ui(mut commands: Commands, rocket_mode: Option<Res<RocketMode>>) {
    // Rocket mode has its own HUD and no solar-map controls. The navbar root is
    // still spawned because `UiRoots` owns it, but it stays empty.
    let solar_controls = rocket_mode.is_none();
    // No dedicated UI camera.
    //
    // This used to spawn a `Camera2d { order: 10, clear_color: None }`, which
    // makes the UI the *highest order* camera on the window — and therefore the
    // default UI target. The scene camera then cleared the target in pass one and
    // the UI camera drew in pass two with `LoadOp::Load`, i.e. compositing on top
    // of the previous pass's image.
    //
    // On the device that composition left closed panels visible: the log showed
    // `panel: … n=0` — the entity was gone — while its pixels stayed on screen.
    // Without a second camera the UI renders in the scene camera's own pass, which
    // *clears* the target every frame, so geometry that no longer exists cannot
    // leave anything behind. It is also one pass instead of two.
    //
    // Craft and rocket modes already provide a HUD `Camera2d` with an
    // alpha-blended clear; it is the highest-order camera there and stays the UI
    // target, exactly as before.

    commands.insert_resource(UiMenuState::default());
    commands.insert_resource(VideoRecordingState::default());

    let navbar = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                bottom: Val::Px(10.0),
                width: Val::Percent(100.0),
                height: Val::Auto,
                ..default()
            },
            // Above the selector backdrop (10) so Explore/Orbits stay usable
            // while the body list is open, which is how a touch device closes it.
            // `GlobalZIndex` is required: `ZIndex` only orders siblings, and every
            // top-level panel here is its own root.
            GlobalZIndex(11),
        ))
        .id();

    commands.entity(navbar).with_children(|parent| {
        if !solar_controls {
            return;
        }
        parent
            .spawn((
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Px(56.0), // Larger height for mobile touch targets
                    padding: UiRect::new(Val::Px(12.0), Val::Px(12.0), Val::Px(8.0), Val::Px(8.0)),
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    ..default()
                },
                UiCapture,
            ))
            .with_children(|bar| {
                bar.spawn(Node {
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(12.0), // More spacing between buttons
                    ..default()
                })
                .with_children(|menu| {
                    spawn_menu_button(menu, "Explore", MenuAction::Explore, true);
                    spawn_menu_button(menu, "Orbits", MenuAction::Orbits, false);
                });
            });

        parent.spawn((
            Text::new("fps 0"),
            TextFont {
                font_size: 8.5,
                ..default()
            },
            TextColor(Color::srgb(0.6, 0.65, 0.7)),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(20.0),
                bottom: Val::Px(12.0),
                ..default()
            },
            FpsText,
        ));
    });

    // The two overlays are spawned on demand and destroyed when closed; see
    // `reconcile_panel_lifecycle`. An entity that does not exist cannot be
    // drawn, which is the only visibility guarantee that does not rely on
    // `Display`/`Visibility` reaching the renderer.

    // Info toggle: the same 44 px top-right icon the desktop layout uses. It is
    // a permanent root so it survives the card being destroyed on close.
    if solar_controls {
        commands
            .spawn((
                Button,
                Node {
                    position_type: PositionType::Absolute,
                    right: Val::Px(20.0),
                    top: Val::Px(20.0),
                    width: Val::Px(44.0),
                    height: Val::Px(44.0),
                    border: UiRect::all(Val::Px(1.0)),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
                BackgroundColor(Color::srgba(0.031, 0.039, 0.063, 0.78)),
                BorderColor::all(Color::srgba(0.196, 0.275, 0.431, 0.35)),
                BorderRadius::all(Val::Px(8.0)),
                InfoCardToggleButton,
                // Above the card (15) so the toggle that opened it stays tappable.
                GlobalZIndex(20),
                UiCapture,
                Interaction::default(),
            ))
            .with_children(|button| {
                button
                    .spawn(Node {
                        width: Val::Px(3.0),
                        height: Val::Px(14.0),
                        flex_direction: FlexDirection::Column,
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        row_gap: Val::Px(2.0),
                        ..default()
                    })
                    .with_children(|icon| {
                        // A dot over a stem: an "i", not a hamburger.
                        icon.spawn((
                            Node {
                                width: Val::Px(3.0),
                                height: Val::Px(3.0),
                                ..default()
                            },
                            BackgroundColor(Color::srgb(0.78, 0.84, 0.94)),
                            BorderRadius::all(Val::Px(2.0)),
                        ));
                        icon.spawn((
                            Node {
                                width: Val::Px(3.0),
                                height: Val::Px(9.0),
                                ..default()
                            },
                            BackgroundColor(Color::srgb(0.78, 0.84, 0.94)),
                            BorderRadius::all(Val::Px(2.0)),
                        ));
                    });
            });
    }

    let notifications = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(80.0),
                left: Val::Px(0.0),
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                row_gap: Val::Px(8.0),
                ..default()
            },
            // Toasts sit above every panel so a notification is never hidden.
            GlobalZIndex(30),
            NotificationLayer,
        ))
        .id();

    commands.insert_resource(UiRoots {
        _navbar: navbar,
        notifications,
    });
}

/// Build the Select Body panel.
///
/// Spawned when Explore opens and despawned when it closes, so a closed panel
/// is not merely hidden but gone. It is a compact strip anchored above the
/// navbar, not a full-screen modal: a modal needs a backdrop that covers the
/// scene and traps input, which is what made the app look frozen on a phone.
pub(crate) fn spawn_selector_panel(commands: &mut Commands) {
    // Anchored above the navbar, sized to its content.
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                // Sits directly on top of the navbar instead of overlapping it.
                bottom: Val::Px(NAVBAR_RESERVE_PX),
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::Center,
                display: Display::Flex,
                ..default()
            },
            // Above the navbar (11) so it is never drawn under it, and below
            // the info card (15). Roots are separate hierarchies, so the order
            // must be global.
            GlobalZIndex(12),
            SelectorPanelRoot,
            UiCapture,
        ))
        .with_children(|container| {
            container
                .spawn((
                    Node {
                        width: Val::Px(500.0),
                        max_width: Val::Percent(90.0), // Responsive width
                        padding: UiRect::new(
                            Val::Px(16.0),
                            Val::Px(16.0),
                            Val::Px(12.0),
                            Val::Px(12.0),
                        ),
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px(8.0),
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.02, 0.025, 0.035, 0.9)),
                    BorderColor::all(Color::srgba(0.15, 0.2, 0.3, 0.3)),
                    BorderRadius::all(Val::Px(8.0)),
                    // Absorbs taps so they never reach the scene behind the
                    // panel, and doubles as the dismiss target: a tap anywhere
                    // on the panel that is not a body button closes the list.
                    // On a phone this is the difference between "there is an
                    // exit" and "the panel is stuck".
                    Interaction::default(),
                    SelectorPanelBackground,
                ))
                .with_children(|panel| {
                    panel.spawn((
                        Text::new("Select Body"),
                        TextFont {
                            font_size: 14.0,
                            ..default()
                        },
                        TextColor(Color::srgb(0.75, 0.8, 0.85)),
                    ));

                    panel
                        .spawn(Node {
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: Val::Px(4.0),
                            row_gap: Val::Px(4.0),
                            ..default()
                        })
                        .with_children(|bodies| {
                            // Planets first
                            for name in planet_names() {
                                spawn_nav_button(bodies, name, NavGroup::CelestialBody);
                            }
                            // Then moons
                            for parent_name in planet_names() {
                                for moon_name in moon_names_for_parent(parent_name) {
                                    spawn_nav_button(bodies, moon_name, NavGroup::CelestialBody);
                                }
                            }
                        });
                });
        });
}

/// Build the info card.
///
/// Spawned when the info toggle opens and despawned when it closes. The body
/// owns the `ScrollPosition` so only the text scrolls; the header stays put.
pub(crate) fn spawn_info_card(commands: &mut Commands) {
    let info_card = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(20.0),
                // Below the navbar's top edge, far from the status-bar and
                // gesture zones.
                top: Val::Px(INFO_CARD_TOP_PX),
                // Starting cap only. `update_info_card` replaces this with a
                // pixel value derived from the window height, because a
                // viewport-relative cap alone was not enough: on an 832x384
                // landscape phone 70 vh ended at y=341 while the navbar starts
                // at y=302, so the card — which is above the navbar in z-order
                // — covered the upper half of Explore/Orbits and swallowed the
                // taps aimed at them.
                max_height: Val::Vh(70.0),
                width: Val::Px(340.0),
                max_width: Val::Percent(90.0),
                border: UiRect::all(Val::Px(1.0)),
                padding: UiRect::new(Val::Px(14.0), Val::Px(14.0), Val::Px(12.0), Val::Px(12.0)),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(8.0),
                // The header stays put; only the body scrolls (see
                // `scroll_info_card`).
                overflow: Overflow::clip(),
                display: Display::Flex,
                ..default()
            },
            BackgroundColor(Color::srgba(0.031, 0.039, 0.063, 0.88)),
            BorderColor::all(Color::srgba(0.196, 0.275, 0.431, 0.35)),
            BorderRadius::all(Val::Px(10.0)),
            // Above the selector backdrop and navbar, below the info toggle.
            GlobalZIndex(15),
            InfoCardRoot,
            UiCapture,
            Interaction::default(),
        ))
        .id();

    commands.entity(info_card).with_children(|parent| {
        // Fixed header: the info toggle is the way to close the card, and a
        // header that scrolls away would leave the card with no visible exit.
        parent
            .spawn(Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(2.0),
                ..default()
            })
            .with_children(|header| {
                header.spawn((
                    Text::new(""),
                    TextFont {
                        font_size: 16.0,
                        ..default()
                    },
                    TextColor(Color::srgb(0.82, 0.87, 0.92)),
                    InfoCardTitle,
                ));
                header.spawn((
                    Text::new(""),
                    TextFont {
                        font_size: 12.0,
                        ..default()
                    },
                    TextColor(Color::srgb(0.55, 0.62, 0.72)),
                    InfoCardSubtitle,
                ));
            });

        // The only part of the card that scrolls. `min_height` lets it shrink
        // below its content, so a long body is clipped by this node instead of
        // pushing the card past the bottom of the viewport.
        parent
            .spawn((
                Node {
                    width: Val::Percent(100.0),
                    flex_grow: 1.0,
                    min_height: Val::Px(0.0),
                    flex_direction: FlexDirection::Column,
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                // Without this component layout has no offset to apply, so
                // `overflow: Scroll` would only clip and the tail of the body
                // would stay unreachable. `scroll_info_card` writes it.
                ScrollPosition::default(),
                InfoCardBodyScroll,
                UiCapture,
                Interaction::default(),
            ))
            .with_children(|body| {
                let (body_text, body_font, body_color) = info_body_text("");
                body.spawn((
                    body_text,
                    body_font,
                    body_color,
                    Node {
                        width: Val::Percent(100.0),
                        ..default()
                    },
                    InfoCardBody,
                ));
            });
    });
}
