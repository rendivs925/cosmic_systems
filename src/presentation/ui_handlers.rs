use bevy::input::mouse::{MouseMotion, MouseWheel};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
#[cfg(not(target_os = "android"))]
use bevy::window::{CursorIcon, SystemCursorIcon};

#[cfg(target_os = "android")]
use crate::android::diagnostics;
use crate::domain::value_objects::solar_system_params::SolarSystemParameters;
use crate::infrastructure::bevy_adapters::craft::components::CraftTravelTarget;
use crate::infrastructure::bevy_adapters::entity_components::{PlanetComponent, Selectable};
use crate::infrastructure::bevy_adapters::performance_components::PerformanceStats;
use crate::infrastructure::bevy_adapters::ui_components::{
    NotificationQueue, NotificationType, SelectedPlanet, TapSelectionRequest, UiPointerState,
    VideoRecordingState, ZenMode,
};
use crate::presentation::ui_components::*;
use crate::presentation::ui_helpers::*;

pub(crate) fn update_ui_idle(
    mut cursor_moved: MessageReader<CursorMoved>,
    mut mouse_motion: MessageReader<MouseMotion>,
    touches: Res<Touches>,
    mut idle_state: ResMut<UiIdleState>,
    time: Res<Time>,
) {
    let pointer_activity =
        cursor_moved.read().next().is_some() || mouse_motion.read().next().is_some();
    // Touch devices have no cursor. Without counting taps as activity the UI
    // hides three seconds after launch and never comes back.
    if pointer_activity || touches.iter().next().is_some() {
        idle_state.last_activity = time.elapsed_secs();
    }
}

/// Record a UI press.
///
/// Android cannot read logcat from Termux, so presses go to the startup log;
/// desktop keeps them at debug level. Only called on `Pressed`, never per frame.
fn log_ui(message: &str) {
    #[cfg(target_os = "android")]
    diagnostics::log(message);
    #[cfg(not(target_os = "android"))]
    debug!("{message}");
}

#[expect(
    clippy::too_many_arguments,
    reason = "This Bevy system receives independent ECS queries and resources."
)]
pub(crate) fn handle_nav_interactions(
    interactions: Query<(&Interaction, &NavButton), Changed<Interaction>>,
    menu_interactions: Query<(&Interaction, &MenuButton), Changed<Interaction>>,
    info_card_interactions: Query<&Interaction, (Changed<Interaction>, With<InfoCardToggleButton>)>,
    info_close_interactions: Query<&Interaction, (Changed<Interaction>, With<InfoCardCloseButton>)>,
    selector_close_interactions: Query<
        &Interaction,
        (Changed<Interaction>, With<SelectorCloseButton>),
    >,
    backdrop_interactions: Query<&Interaction, (Changed<Interaction>, With<SelectorBackdrop>)>,
    mut selected_planet: ResMut<SelectedPlanet>,
    mut selectable_query: Query<(Entity, &mut Selectable)>,
    mut solar_params: ResMut<SolarSystemParameters>,
    mut menu_state: ResMut<UiMenuState>,
    mut craft_target: Option<ResMut<CraftTravelTarget>>,
) {
    for (interaction, button) in menu_interactions.iter() {
        if *interaction != Interaction::Pressed {
            continue;
        }
        match button.action {
            MenuAction::Explore => {
                menu_state.selector_open = !menu_state.selector_open;
                // Two overlays at once leave no area to tap through, and on a
                // phone the body list covers most of the card anyway.
                if menu_state.selector_open {
                    menu_state.info_card_open = false;
                }
                log_ui(&format!("ui: explore open={}", menu_state.selector_open));
            }
            MenuAction::Orbits => {
                solar_params.show_orbits = !solar_params.show_orbits;
                log_ui(&format!("ui: orbits on={}", solar_params.show_orbits));
            }
        }
    }

    for interaction in info_card_interactions.iter() {
        if *interaction != Interaction::Pressed {
            continue;
        }
        // Nothing to describe without a selected body: the card would stay
        // hidden while `info_card_open` claimed otherwise, which also kept the
        // whole interface awake.
        if selected_planet.entity.is_none() {
            log_ui("ui: info ignored (no selection)");
            continue;
        }
        menu_state.info_card_open = !menu_state.info_card_open;
        if menu_state.info_card_open {
            menu_state.selector_open = false;
        }
        log_ui(&format!("ui: info open={}", menu_state.info_card_open));
    }

    // The card's own close target, so dismissing it never depends on finding
    // the 44 px toggle in the screen corner.
    for interaction in info_close_interactions.iter() {
        if *interaction == Interaction::Pressed && menu_state.info_card_open {
            menu_state.info_card_open = false;
            log_ui("ui: info closed");
        }
    }

    // A tap on the dimmed area around the body list dismisses it. Without this
    // the full-screen overlay has no exit on a touch device except reselecting.
    for interaction in backdrop_interactions.iter() {
        if *interaction == Interaction::Pressed && menu_state.selector_open {
            menu_state.selector_open = false;
            log_ui("ui: backdrop closed selector");
        }
    }

    // The list's own close target. The backdrop margin around a 90 %-wide panel
    // is only a few pixels on a phone, and the panel body absorbs taps, so
    // without this the list looks stuck open.
    for interaction in selector_close_interactions.iter() {
        if *interaction == Interaction::Pressed && menu_state.selector_open {
            menu_state.selector_open = false;
            log_ui("ui: selector closed");
        }
    }

    for (interaction, button) in interactions.iter() {
        if *interaction != Interaction::Pressed {
            continue;
        }

        let mut target_entity = None;
        for (entity, selectable) in selectable_query.iter_mut() {
            if selectable.name == button.name {
                target_entity = Some(entity);
                break;
            }
        }

        if let Some(target) = craft_target.as_mut() {
            target.entity = target_entity;
            target.name = target_entity.map(|_| button.name.clone());
        }
        log_ui(&format!("ui: nav select={}", button.name));

        // Picking a body always dismisses the list. It used to close only when
        // the selection *changed*, so tapping the body that was already
        // selected left the panel covering the screen with no visible effect —
        // the panel looked stuck open.
        menu_state.selector_open = false;

        // Only update selection if it's different (idempotent)
        if selected_planet.entity != target_entity {
            selected_planet.entity = target_entity;
            selected_planet.name = target_entity.map(|_| button.name.clone());

            for (entity, mut selectable) in selectable_query.iter_mut() {
                selectable.selected = Some(entity) == target_entity;
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "This Bevy system receives independent ECS queries and resources."
)]
#[expect(
    clippy::type_complexity,
    reason = "The ParamSet keeps mutually exclusive UI queries borrow-safe."
)]
pub(crate) fn update_navbar(
    selected_planet: Res<SelectedPlanet>,
    solar_params: Res<SolarSystemParameters>,
    performance_stats: Res<PerformanceStats>,
    video_state: Res<VideoRecordingState>,
    zen_mode: Res<ZenMode>,
    idle_state: Res<UiIdleState>,
    menu_state: Res<UiMenuState>,
    time: Res<Time>,
    mut last_update: Local<f32>,
    mut queries: ParamSet<(
        Query<(
            &NavButton,
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
        )>,
        Query<(
            &MenuButton,
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
        )>,
        Query<&mut Text, With<FpsText>>,
        Query<&mut Node, With<SelectorPanelRoot>>,
    )>,
) {
    // A card with no body selected is not drawn, so it must not keep the whole
    // interface awake either.
    let has_open_panels =
        menu_state.selector_open || (menu_state.info_card_open && selected_planet.entity.is_some());
    let is_idle = time.elapsed_secs() - idle_state.last_activity > idle_state.idle_timeout;
    let hide_ui = zen_mode.enabled || (is_idle && !has_open_panels);

    let current_time = time.elapsed_secs();

    // Reduce update frequency during video recording to prevent UI flickering
    let update_interval = if video_state.is_recording { 0.1 } else { 0.016 }; // 10 FPS during recording, 60 FPS normally

    if current_time - *last_update < update_interval {
        return;
    }
    *last_update = current_time;

    let selected_name = selected_planet.name.as_deref();
    let show_selector = menu_state.selector_open;

    // Every write below is guarded by a comparison. Assigning through `Mut`
    // marks the component changed, which re-runs layout and text shaping for
    // that node, so an unguarded per-frame rewrite of ~40 buttons would redo
    // the whole bar's layout sixty times a second for no visual change.
    if let Ok(mut style) = queries.p3().single_mut() {
        let display = if show_selector && !hide_ui {
            Display::Flex
        } else {
            Display::None
        };
        if style.display != display {
            style.display = display;
        }
    }

    for (button, mut style, mut background, mut border) in queries.p0().iter_mut() {
        let is_selected = selected_name == Some(button.name.as_str());

        // No longer need moon visibility logic - all bodies shown in unified list
        let display = if hide_ui || !show_selector {
            Display::None
        } else {
            Display::Flex
        };
        if style.display != display {
            style.display = display;
        }

        if hide_ui {
            continue;
        }

        let background_color = nav_button_color(is_selected);
        if background.0 != background_color {
            background.0 = background_color;
        }

        let stroke = nav_button_border_color(is_selected);
        if border.top != stroke {
            border.top = stroke;
            border.right = stroke;
            border.bottom = stroke;
            border.left = stroke;
        }
    }

    for (button, mut style, mut background, mut border) in queries.p1().iter_mut() {
        let active = match button.action {
            MenuAction::Orbits => solar_params.show_orbits,
            MenuAction::Explore => menu_state.selector_open,
        };

        let display = if hide_ui {
            Display::None
        } else {
            Display::Flex
        };
        if style.display != display {
            style.display = display;
        }

        let (background_color, stroke) = if hide_ui {
            (Color::NONE, Color::NONE)
        } else {
            menu_button_colors(button.primary, active)
        };
        if background.0 != background_color {
            background.0 = background_color;
        }
        if border.top != stroke {
            border.top = stroke;
            border.right = stroke;
            border.bottom = stroke;
            border.left = stroke;
        }
    }

    if let Ok(mut text) = queries.p2().single_mut() {
        // Formatting allocates, so only rebuild the label when the rounded
        // value changes; the smoothed FPS moves every frame but displays as an
        // integer.
        let label = if hide_ui {
            String::new()
        } else {
            format!("fps {:.0}", performance_stats.fps_display)
        };
        if text.0 != label {
            *text = Text::new(label);
        }
    }
}

/// Dismiss the info card when the user touches the 3D view.
///
/// The card has no full-screen backdrop, because one would either cover the
/// navbar or swallow camera drags. A tap in the scene is published as a
/// [`TapSelectionRequest`] instead, and that is enough to make "tap outside to
/// close" work without adding anything that can block input.
pub(crate) fn dismiss_card_on_scene_tap(
    mut taps: MessageReader<TapSelectionRequest>,
    mut menu_state: ResMut<UiMenuState>,
) {
    if taps.read().count() == 0 {
        return;
    }
    if menu_state.info_card_open {
        menu_state.info_card_open = false;
        log_ui("ui: scene tap closed info");
    }
}

#[expect(
    clippy::type_complexity,
    clippy::too_many_arguments,
    reason = "The ParamSet keeps mutually exclusive UI text queries borrow-safe, and this \
              system receives the independent window, card, scroll and text queries."
)]
pub(crate) fn update_info_card(
    selected_planet: Res<SelectedPlanet>,
    planet_query: Query<&PlanetComponent>,
    menu_state: Res<UiMenuState>,
    zen_mode: Res<ZenMode>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut root_query: Query<&mut Node, With<InfoCardRoot>>,
    mut scroll_query: Query<&mut ScrollPosition, With<InfoCardBodyScroll>>,
    mut text_queries: ParamSet<(
        Query<&mut Text, With<InfoCardTitle>>,
        Query<&mut Text, With<InfoCardSubtitle>>,
        Query<&mut Text, With<InfoCardBody>>,
    )>,
    mut rendered: Local<Option<(Option<Entity>, bool, i32)>>,
) {
    // The card's content is a pure function of the selected body, so rebuilding
    // it every frame (three `Text` allocations plus full glyph shaping) is pure
    // waste on a phone. Rebuild only when the visible selection changes. The
    // window height is part of the key because the card's height cap is derived
    // from it, so a rotation must recompute it.
    let window_height = windows
        .single()
        .map(|window| window.height().round() as i32)
        .unwrap_or(0);
    let visible =
        !zen_mode.enabled && menu_state.info_card_open && selected_planet.entity.is_some();
    let key = (
        selected_planet.entity.filter(|_| visible),
        visible,
        window_height,
    );
    if *rendered == Some(key) {
        return;
    }

    let Ok(mut root_style) = root_query.single_mut() else {
        return;
    };

    let planet = selected_planet
        .entity
        .filter(|_| visible)
        .and_then(|entity| planet_query.get(entity).ok());
    let Some(planet) = planet else {
        *rendered = Some((None, false, window_height));
        if root_style.display != Display::None {
            root_style.display = Display::None;
        }
        return;
    };

    if root_style.display != Display::Flex {
        root_style.display = Display::Flex;
    }
    // Cap the card at the space between the info toggle and the navbar. A
    // percentage alone cannot do this: on a short landscape screen 70 vh
    // reaches past the bar, and because the card is above the navbar in
    // z-order it would swallow taps meant for Explore/Orbits.
    if window_height > 0 {
        let height = window_height as f32;
        let available = (height - INFO_CARD_TOP_PX - NAVBAR_RESERVE_PX).max(120.0);
        let max_height = Val::Px(available.min(height * 0.7));
        if root_style.max_height != max_height {
            root_style.max_height = max_height;
        }
    }
    // A newly shown body (or a reopened card) starts at the top instead of
    // inheriting the previous body's offset.
    if let Ok(mut scroll) = scroll_query.single_mut() {
        if scroll.0 != Vec2::ZERO {
            scroll.0 = Vec2::ZERO;
        }
    }
    *rendered = Some(key);

    if let Ok(mut title) = text_queries.p0().single_mut() {
        *title = Text::new(planet.domain_planet.name.clone());
    }

    if let Ok(mut subtitle) = text_queries.p1().single_mut() {
        *subtitle = Text::new(get_celestial_type(&planet.domain_planet.name).to_string());
    }

    if let Ok(mut body) = text_queries.p2().single_mut() {
        *body = Text::new(build_info_body(&planet.domain_planet));
    }
}

/// Logical pixels scrolled per mouse-wheel notch.
const WHEEL_STEP: f32 = 28.0;

/// Drag or wheel the info card's body.
///
/// `Overflow::Scroll` only tells layout to clip and offset children: Bevy 0.17
/// never moves `ScrollPosition` on its own, so without this the tail of every
/// body text is unreachable. That is worst on a phone, where the card is taller
/// than the landscape viewport, but nothing scrolled it on desktop either.
///
/// Layout clamps the offset to the content, so this only accumulates pointer
/// movement; it never has to know the content height.
pub(crate) fn scroll_info_card(
    mut wheel: MessageReader<MouseWheel>,
    touches: Res<Touches>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut drag: Local<Option<(u64, f32)>>,
    mut cards: Query<
        (&ComputedNode, &UiGlobalTransform, &mut ScrollPosition),
        With<InfoCardBodyScroll>,
    >,
) {
    let Ok((node, transform, mut scroll)) = cards.single_mut() else {
        *drag = None;
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let scale_factor = window.scale_factor();

    // Desktop: one notch per event, but only while the pointer is over the
    // card. Every event is still read so the camera's zoom keeps its own.
    let cursor_over_card = window
        .physical_cursor_position()
        .is_some_and(|cursor| node.contains_point(*transform, cursor));
    let mut delta = 0.0;
    for event in wheel.read() {
        if cursor_over_card {
            // Positive `y` means the wheel moved away from the user: content
            // moves down, so the offset shrinks.
            delta -= event.y * WHEEL_STEP;
        }
    }

    // Touch: follow one finger that is inside the card. `ui_focus_system` keeps
    // the card `Pressed` for the whole gesture, so the camera ignores it.
    let touch = touches
        .iter()
        .find(|touch| node.contains_point(*transform, touch.position() * scale_factor));
    match (touch, *drag) {
        (Some(touch), Some((id, last_y))) if touch.id() == id => {
            // A finger moving up drags the content up, which increases the
            // offset. `ScrollPosition` is in UI pixels, which equal window
            // logical pixels while `UiScale` is 1.
            delta -= touch.position().y - last_y;
            *drag = Some((id, touch.position().y));
        }
        (Some(touch), _) => *drag = Some((touch.id(), touch.position().y)),
        (None, _) => *drag = None,
    }

    if delta != 0.0 {
        // Layout clamps what it *draws*, but the stored value is what the next
        // drag continues from, so an unclamped offset would keep growing and
        // the user would have to drag the excess back before the top of the
        // body reappeared. `ComputedNode` is in physical pixels, while
        // `ScrollPosition` is in logical ones (layout scales it by the window
        // scale factor), so convert before clamping.
        let max_offset = ((node.content_size().y - node.size().y) / scale_factor).max(0.0);
        scroll.0.y = (scroll.0.y + delta).clamp(0.0, max_offset);
    }
}

pub(crate) fn update_notifications_ui(
    mut notifications: ResMut<NotificationQueue>,
    mut commands: Commands,
    roots: Res<UiRoots>,
    children_query: Query<&Children>,
    time: Res<Time>,
    video_state: Res<VideoRecordingState>,
    mut last_update: Local<f32>,
    mut rendered: Local<Option<Vec<(u32, usize, u8)>>>,
) {
    let current_time = time.elapsed_secs();

    // Reduce notification update frequency during video recording to prevent UI flickering
    let update_interval = if video_state.is_recording { 0.2 } else { 0.016 }; // 5 FPS during recording, 60 FPS normally

    if current_time - *last_update < update_interval {
        return;
    }
    *last_update = current_time;

    // `ResMut` marks the resource changed as soon as it is dereferenced mutably,
    // so only expire entries when one has actually expired.
    if notifications
        .notifications
        .iter()
        .any(|n| current_time - n.created_at >= n.duration)
    {
        notifications
            .notifications
            .retain(|n| current_time - n.created_at < n.duration);
    }

    // Keep only the most recent few notifications to avoid stacking long lists
    const MAX_NOTIFICATIONS: usize = 3;
    if notifications.notifications.len() > MAX_NOTIFICATIONS {
        let excess = notifications.notifications.len() - MAX_NOTIFICATIONS;
        notifications.notifications.drain(0..excess);
    }

    // Despawning and respawning every toast each frame re-shapes its glyphs and
    // queues a fresh entity per message. Rebuild only when the visible set
    // changes: the signature is the list of (spawn time, message length, kind).
    let unchanged = rendered.as_ref().is_some_and(|previous| {
        previous.len() == notifications.notifications.len()
            && previous.iter().zip(notifications.notifications.iter()).all(
                |(cached, notification)| {
                    *cached
                        == (
                            notification.created_at.to_bits(),
                            notification.message.len(),
                            notification_kind(&notification.notification_type),
                        )
                },
            )
    });
    if unchanged {
        return;
    }
    *rendered = Some(
        notifications
            .notifications
            .iter()
            .map(|notification| {
                (
                    notification.created_at.to_bits(),
                    notification.message.len(),
                    notification_kind(&notification.notification_type),
                )
            })
            .collect(),
    );

    // Clear any existing notification UI elements before spawning new ones
    if let Ok(children) = children_query.get(roots.notifications) {
        for child in children.iter() {
            commands.entity(child).despawn();
        }
    }

    commands
        .entity(roots.notifications)
        .with_children(|parent| {
            for notification in notifications.notifications.iter() {
                parent
                    .spawn((
                        Node {
                            border: UiRect::all(Val::Px(1.0)),
                            padding: UiRect::all(Val::Px(10.0)),
                            ..default()
                        },
                        BackgroundColor(notification_color(&notification.notification_type)),
                        BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.35)),
                        BorderRadius::all(Val::Px(8.0)),
                        NotificationUi,
                        UiCapture,
                        Interaction::default(),
                    ))
                    .with_children(|row| {
                        let (font, color) = text_style(12.0, Color::srgb(0.95, 0.95, 0.98));
                        row.spawn((Text::new(notification.message.clone()), font, color));
                    });
            }
        });
}

/// Compact tag for the notification signature above.
fn notification_kind(kind: &NotificationType) -> u8 {
    match kind {
        NotificationType::Success => 0,
        NotificationType::Error => 1,
        NotificationType::Info => 2,
        NotificationType::Warning => 3,
    }
}

pub(crate) fn update_ui_hover_state(
    mut ui_state: ResMut<UiPointerState>,
    query: Query<&Interaction, With<UiCapture>>,
) {
    let is_over_ui = query
        .iter()
        .any(|interaction| matches!(interaction, Interaction::Hovered | Interaction::Pressed));
    // Writing through `ResMut` marks the resource changed; keep it quiet when
    // the pointer is simply staying over the same surface.
    if ui_state.is_over_ui != is_over_ui {
        ui_state.is_over_ui = is_over_ui;
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) fn update_cursor_icon(
    mut commands: Commands,
    mut last_cursor: Local<Option<SystemCursorIcon>>,
    windows: Query<Entity, With<Window>>,
    nav_buttons: Query<&Interaction, With<NavButton>>,
    menu_buttons: Query<&Interaction, With<MenuButton>>,
    toggle_buttons: Query<&Interaction, With<InfoCardToggleButton>>,
    ext_buttons: Query<&Interaction, With<InfoCardExternalToggle>>,
    close_buttons: Query<&Interaction, Or<(With<InfoCardCloseButton>, With<SelectorCloseButton>)>>,
) {
    let Ok(window_entity) = windows.single() else {
        return;
    };
    let hovering = nav_buttons
        .iter()
        .chain(menu_buttons.iter())
        .chain(toggle_buttons.iter())
        .chain(ext_buttons.iter())
        .chain(close_buttons.iter())
        .any(|interaction| *interaction == Interaction::Hovered);

    let new_cursor = if hovering {
        SystemCursorIcon::Pointer
    } else {
        SystemCursorIcon::Default
    };
    if *last_cursor == Some(new_cursor) {
        return;
    }
    *last_cursor = Some(new_cursor);
    commands
        .entity(window_entity)
        .insert(CursorIcon::System(new_cursor));
}
