//! Startup mode chooser.
//!
//! The Android entry point runs this when no `mode` intent extra is present.
//! Selecting a mode restarts the activity with the corresponding extra, so the
//! simulation keeps its existing startup composition instead of switching
//! plugins at runtime. Desktop launches keep their command-line behaviour.

use bevy::prelude::*;

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ClearColor(Color::srgb(0.004, 0.006, 0.012)));
        app.add_systems(Startup, spawn_menu);
        app.add_systems(Update, handle_menu_choice);
    }
}

#[derive(Component, Clone, Copy)]
enum MenuChoice {
    Explore,
    Spaceflight,
}

fn spawn_menu(mut commands: Commands) {
    commands.spawn((
        Camera2d,
        Camera {
            order: 0,
            ..default()
        },
    ));

    commands
        .spawn(Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            row_gap: Val::Px(12.0),
            ..default()
        })
        .with_children(|root| {
            root.spawn((
                Text::new("COSMIC SYSTEMS"),
                TextFont {
                    font_size: 28.0,
                    ..default()
                },
                TextColor(Color::srgb(0.86, 0.90, 0.96)),
            ));
            root.spawn((
                Text::new("Choose a simulation"),
                TextFont {
                    font_size: 13.0,
                    ..default()
                },
                TextColor(Color::srgb(0.55, 0.62, 0.72)),
            ));
            root.spawn(Node {
                height: Val::Px(8.0),
                ..default()
            });
            menu_button(root, "Explore the solar system", MenuChoice::Explore);
            menu_button(root, "Fly a rocket", MenuChoice::Spaceflight);
        });
}

fn menu_button(parent: &mut ChildSpawnerCommands, label: &str, choice: MenuChoice) {
    parent
        .spawn((
            Button,
            Node {
                width: Val::Px(300.0),
                max_width: Val::Percent(86.0),
                height: Val::Px(50.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.07, 0.11, 0.92)),
            BorderColor::all(Color::srgba(0.20, 0.28, 0.44, 0.55)),
            BorderRadius::all(Val::Px(10.0)),
            choice,
            Interaction::default(),
        ))
        .with_children(|button| {
            button.spawn((
                Text::new(label),
                TextFont {
                    font_size: 16.0,
                    ..default()
                },
                TextColor(Color::srgb(0.82, 0.87, 0.94)),
            ));
        });
}

fn handle_menu_choice(choices: Query<(&Interaction, &MenuChoice), Changed<Interaction>>) {
    for (interaction, choice) in &choices {
        if *interaction != Interaction::Pressed {
            continue;
        }
        let mode = match choice {
            MenuChoice::Explore => "solar",
            MenuChoice::Spaceflight => "rocket",
        };
        crate::application::relaunch::relaunch_with_mode(mode);
    }
}
