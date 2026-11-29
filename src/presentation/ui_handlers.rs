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
use crate::presentation::ui_setup::{spawn_info_card, spawn_selector_panel};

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
    panel_backgrounds: Query<&Interaction, (Changed<Interaction>, With<SelectorPanelBackground>)>,
    card_backgrounds: Query<&Interaction, (Changed<Interaction>, With<InfoCardRoot>)>,
    info_toggle: Query<&Interaction, (Changed<Interaction>, With<InfoCardToggleButton>)>,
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
        // Any navbar button dismisses an open panel, so Explore, Orbits and Info
        // are all ways out. Two overlays at once would leave no area to tap
        // through, and on a phone the body list covers most of the card anyway.
        match button.action {
            MenuAction::Explore => {
                menu_state.selector_open = !menu_state.selector_open;
                menu_state.info_card_open = false;
                log_ui(&format!("ui: explore open={}", menu_state.selector_open));
            }
            MenuAction::Orbits => {
                solar_params.show_orbits = !solar_params.show_orbits;
                menu_state.selector_open = false;
                menu_state.info_card_open = false;
                log_ui(&format!("ui: orbits on={}", solar_params.show_orbits));
            }
        }
    }

    // The top-right info icon, the same toggle as on desktop.
    for interaction in info_toggle.iter() {
        if *interaction != Interaction::Pressed {
            continue;
        }
        menu_state.info_card_open = !menu_state.info_card_open;
        menu_state.selector_open = false;
        log_ui(&format!("ui: info open={}", menu_state.info_card_open));
    }

    // A tap on the body list itself — anywhere that is not a body button —
    // dismisses it. The panel is a large target, so this is the forgiving exit
    // that a 44 px corner button never was.
    for interaction in panel_backgrounds.iter() {
        if *interaction == Interaction::Pressed && menu_state.selector_open {
            menu_state.selector_open = false;
            log_ui("ui: panel tap closed selector");
        }
    }

    // A tap on the card's header (or its border) dismisses the card. The body
    // is its own interactive node so drag-to-scroll still works; everything
    // else on the card is a close target, which is where users naturally tap.
    for interaction in card_backgrounds.iter() {
        if *interaction == Interaction::Pressed && menu_state.info_card_open {
            menu_state.info_card_open = false;
            log_ui("ui: card tap closed info");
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
    )>,
) {
    // A panel that is open keeps the interface awake, so an open panel and an
    // idle-hidden bar cannot happen at the same time.
    let has_open_panels = menu_state.selector_open || menu_state.info_card_open;
    // A touch device has no cursor to keep resetting the timer, so the first
    // tap after the bar auto-hides lands on zero-sized buttons (`Display::None`)
    // and is consumed restoring them. On a phone that reads as a dead Explore
    // or Info button. Desktop keeps the auto-hide, where the mouse provides
    // continuous activity.
    let idle_hide_enabled = !cfg!(target_os = "android");
    let is_idle = idle_hide_enabled
        && time.elapsed_secs() - idle_state.last_activity > idle_state.idle_timeout;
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

    // Panel visibility is not handled here: `sync_panel_visibility` owns it.
    // Every write below is guarded by a comparison. Assigning through `Mut`
    // marks the component changed, which re-runs layout and text shaping for
    // that node, so an unguarded per-frame rewrite of ~40 buttons would redo
    // the whole bar's layout sixty times a second for no visual change.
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

/// Apply panel visibility from the toggle state.
///
/// This is the *only* system that shows or hides the two overlays. It used to
/// be split between `update_navbar` (the body list) and `update_info_card` (the
/// card), each with its own condition, and each using `single_mut()` — which
/// fails silently. Between a derived condition that disagreed with the toggle
/// and a write that could no-op, a panel could stay on screen while its toggle
/// was already closed, with nothing logged and no way to tell why.
///
/// Running in `PostUpdate` before layout means the value is applied on the same
/// frame as the toggle, and iterating (rather than `single_mut`) means even a
/// duplicated root is hidden instead of breaking the write.
#[expect(
    clippy::type_complexity,
    reason = "The two mutable root queries need `Without` to prove they are disjoint."
)]
pub(crate) fn sync_panel_visibility(
    menu_state: Res<UiMenuState>,
    zen_mode: Res<ZenMode>,
    mut selector_roots: Query<(&mut Node, &mut Visibility), With<SelectorPanelRoot>>,
    mut card_roots: Query<
        (&mut Node, &mut Visibility),
        (With<InfoCardRoot>, Without<SelectorPanelRoot>),
    >,
) {
    let interactive = !zen_mode.enabled;
    let selector_visible = menu_state.selector_open && interactive;
    let card_visible = menu_state.info_card_open && interactive;

    for (mut node, mut visibility) in selector_roots.iter_mut() {
        set_panel_visible(&mut node, &mut visibility, selector_visible);
    }
    for (mut node, mut visibility) in card_roots.iter_mut() {
        set_panel_visible(&mut node, &mut visibility, card_visible);
    }
}

/// `Display::None` takes the node out of layout *and* hit-testing; `Visibility`
/// is what the renderer consults. Setting both from one predicate means a panel
/// cannot be laid out but invisible, or visible but unclickable.
fn set_panel_visible(node: &mut Node, visibility: &mut Visibility, visible: bool) {
    let display = if visible {
        Display::Flex
    } else {
        Display::None
    };
    if node.display != display {
        node.display = display;
    }
    let wanted = if visible {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    if *visibility != wanted {
        *visibility = wanted;
    }
}

/// Create the panels when their toggle opens, destroy them when it closes.
///
/// `Display::None` is only a layout switch: the node still exists, keeps its
/// components, and relies on the value reaching layout and extraction every
/// frame. On the device a closed panel was measured at `0x0` and still visible
/// on screen, so `Display` was not a strong enough guarantee. Despawning is:
/// an entity that does not exist has no geometry to draw.
///
/// The cost is bounded — a panel is ~20 buttons plus text, rebuilt on a tap,
/// never per frame.
pub(crate) fn reconcile_panel_lifecycle(
    mut commands: Commands,
    menu_state: Res<UiMenuState>,
    selector: Query<Entity, With<SelectorPanelRoot>>,
    card: Query<Entity, With<InfoCardRoot>>,
) {
    if menu_state.selector_open {
        if selector.is_empty() {
            spawn_selector_panel(&mut commands);
        }
    } else {
        for entity in &selector {
            commands.entity(entity).despawn();
        }
    }

    if menu_state.info_card_open {
        if card.is_empty() {
            spawn_info_card(&mut commands);
        }
    } else {
        for entity in &card {
            commands.entity(entity).despawn();
        }
    }
}

/// Dismiss any open panel when the user touches the 3D view.
///
/// The panels have no full-screen backdrop, because one would either cover the
/// navbar or swallow camera drags. A tap in the scene is published as a
/// [`TapSelectionRequest`] instead, and that is enough to make "tap outside to
/// close" work without adding anything that can block input.
pub(crate) fn dismiss_panels_on_scene_tap(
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
    if menu_state.selector_open {
        menu_state.selector_open = false;
        log_ui("ui: scene tap closed explore");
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
    windows: Query<&Window, With<PrimaryWindow>>,
    mut root_query: Query<(Entity, &mut Node), With<InfoCardRoot>>,
    mut scroll_query: Query<&mut ScrollPosition, With<InfoCardBodyScroll>>,
    mut text_queries: ParamSet<(
        Query<&mut Text, With<InfoCardTitle>>,
        Query<&mut Text, With<InfoCardSubtitle>>,
        Query<&mut Text, With<InfoCardBody>>,
    )>,
    mut rendered: Local<Option<(Entity, Option<Entity>, i32)>>,
    mut was_open: Local<bool>,
) {
    // This system only fills the card in. Whether the card is on screen is
    // decided in one place — `sync_panel_visibility` — from `info_card_open`
    // alone. Deriving visibility here as well meant the card could be hidden
    // while the toggle said "open" (a card with no selected body), so the
    // button appeared dead.
    if !menu_state.info_card_open {
        *was_open = false;
        return;
    }
    let just_opened = !*was_open;
    *was_open = true;
    let Ok((card_entity, mut root_style)) = root_query.single_mut() else {
        return;
    };

    let window_height = windows
        .single()
        .map(|window| window.height().round() as i32)
        .unwrap_or(0);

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

    // The content is a pure function of the selection, so only rebuild when it
    // changes: three `Text` allocations plus full glyph shaping per frame is
    // pure waste on a phone.
    let entity = selected_planet.entity;
    // The card entity is part of the key: the card is destroyed when closed and
    // rebuilt when opened, so a freshly spawned card must be filled in even when
    // the selection did not change.
    let key = (card_entity, entity, window_height);
    if !just_opened && *rendered == Some(key) {
        return;
    }
    *rendered = Some(key);

    // A newly shown body (or a reopened card) starts at the top instead of
    // inheriting the previous body's offset.
    if let Ok(mut scroll) = scroll_query.single_mut() {
        if scroll.0 != Vec2::ZERO {
            scroll.0 = Vec2::ZERO;
        }
    }

    let planet = entity.and_then(|entity| planet_query.get(entity).ok());
    let Some(planet) = planet else {
        // The card is open, so it must show *something*. A body-less card is
        // what makes the info toggle look broken on a phone: the panel never
        // appears and the only feedback is a log line.
        if let Ok(mut title) = text_queries.p0().single_mut() {
            *title = Text::new("Body Info");
        }
        if let Ok(mut subtitle) = text_queries.p1().single_mut() {
            *subtitle = Text::new("Tap a body in the scene, or pick one from Explore.");
        }
        if let Ok(mut body) = text_queries.p2().single_mut() {
            *body = Text::new("");
        }
        return;
    };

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
    info_toggles: Query<&Interaction, With<InfoCardToggleButton>>,
) {
    let Ok(window_entity) = windows.single() else {
        return;
    };
    let hovering = nav_buttons
        .iter()
        .chain(menu_buttons.iter())
        .chain(info_toggles.iter())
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
