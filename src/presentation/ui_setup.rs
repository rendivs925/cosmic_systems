use bevy::prelude::*;

use crate::infrastructure::bevy_adapters::ui_components::VideoRecordingState;
use crate::presentation::ui_components::*;
use crate::presentation::ui_helpers::*;

pub fn setup_ui(mut commands: Commands, ui_cameras: Query<(), With<Camera2d>>) {
    // Rocket mode provides an alpha-blended HUD camera. Reusing it avoids a
    // second UI camera replacing the already-rendered 3D scene.
    if ui_cameras.is_empty() {
        commands.spawn((
            Camera2d,
            Camera {
                order: 10,
                clear_color: ClearColorConfig::None,
                ..default()
            },
        ));
    }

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

    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                top: Val::Px(0.0),
                bottom: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                min_height: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.35)),
            // Full-screen roots are separate hierarchies, so ordering must be
            // global: 10 backdrop < 11 navbar < 15 info card < 20 info toggle.
            GlobalZIndex(10),
            SelectorPanelRoot,
            SelectorBackdrop,
            UiCapture,
            Interaction::default(),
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
                    BackgroundColor(Color::srgba(0.02, 0.025, 0.035, 0.75)), // More minimal background
                    BorderColor::all(Color::srgba(0.15, 0.2, 0.3, 0.3)),     // Subtler border
                    BorderRadius::all(Val::Px(8.0)), // Smaller border radius
                    // Absorbs taps on the panel itself (gaps between body
                    // buttons) so only the backdrop around it dismisses.
                    Interaction::default(),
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

                    panel.spawn((
                        Text::new("All Bodies"),
                        TextFont {
                            font_size: 13.0,
                            ..default()
                        },
                        TextColor(Color::srgb(0.51, 0.59, 0.71)),
                    ));

                    panel
                        .spawn(Node {
                            flex_direction: FlexDirection::Row,
                            flex_wrap: FlexWrap::Wrap,
                            column_gap: Val::Px(4.0), // Tighter horizontal spacing
                            row_gap: Val::Px(4.0),    // Tighter vertical spacing
                            max_height: Val::Px(250.0), // More compact height
                            overflow: Overflow::clip_y(),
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

    let info_card = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(20.0),
                // Clears the 44 px info toggle above it, so the button that
                // opened the card can always be tapped again to close it.
                top: Val::Px(72.0),
                width: Val::Px(340.0),
                border: UiRect::all(Val::Px(1.0)),
                padding: UiRect::new(Val::Px(14.0), Val::Px(14.0), Val::Px(12.0), Val::Px(12.0)),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                // Viewport-relative so the card cannot extend past the bottom
                // edge on a landscape phone; the body scrolls (see
                // `scroll_info_card`) instead of running off-screen.
                max_height: Val::Vh(70.0),
                overflow: Overflow {
                    x: OverflowAxis::Clip,
                    y: OverflowAxis::Scroll,
                },
                display: Display::None,
                ..default()
            },
            BackgroundColor(Color::srgba(0.031, 0.039, 0.063, 0.88)),
            BorderColor::all(Color::srgba(0.196, 0.275, 0.431, 0.35)),
            BorderRadius::all(Val::Px(10.0)),
            // Above the selector backdrop and navbar, below the info toggle.
            GlobalZIndex(15),
            // Without this component layout has no offset to apply, so
            // `overflow: Scroll` would only clip and the body would stay
            // unreachable below the fold. `scroll_info_card` writes it.
            ScrollPosition::default(),
            InfoCardRoot,
            UiCapture,
            Interaction::default(),
        ))
        .id();

    commands.entity(info_card).with_children(|parent| {
        parent.spawn((
            Text::new(""),
            TextFont {
                font_size: 16.0,
                ..default()
            },
            TextColor(Color::srgb(0.82, 0.87, 0.92)),
            InfoCardTitle,
        ));
        parent.spawn((
            Text::new(""),
            TextFont {
                font_size: 12.0,
                ..default()
            },
            TextColor(Color::srgb(0.55, 0.62, 0.72)),
            InfoCardSubtitle,
        ));
        let (body_text, body_font, body_color) = info_body_text("");
        parent.spawn((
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

    commands
        .spawn((
            Button,
            Node {
                position_type: PositionType::Absolute,
                right: Val::Px(20.0),
                top: Val::Px(20.0),
                width: Val::Px(44.0), // Larger touch target (44x44 is iOS recommended)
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
            InfoCardExternalToggle,
            // Always on top: this is the only way to close the card.
            GlobalZIndex(20),
            UiCapture,
            Interaction::default(),
        ))
        .with_children(|button| {
            button
                .spawn((Node {
                    width: Val::Px(8.0),
                    height: Val::Px(13.0),
                    flex_direction: FlexDirection::Column,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    row_gap: Val::Px(2.0),
                    ..default()
                },))
                .with_children(|icon| {
                    icon.spawn((
                        Node {
                            width: Val::Px(2.5),
                            height: Val::Px(2.5),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(0.78, 0.84, 0.94)),
                        BorderRadius::all(Val::Px(8.0)),
                    ));
                    icon.spawn((
                        Node {
                            width: Val::Px(2.5),
                            height: Val::Px(8.0),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(0.78, 0.84, 0.94)),
                        BorderRadius::all(Val::Px(2.0)),
                    ));
                });
        });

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
        _info_card: info_card,
        notifications,
    });
}
