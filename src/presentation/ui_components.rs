use bevy::prelude::*;

#[derive(Component)]
pub(crate) struct UiCapture;

#[derive(Resource)]
pub(crate) struct UiRoots {
    pub _navbar: Entity,
    pub _info_card: Entity,
    pub notifications: Entity,
}

#[derive(Component)]
pub(crate) struct NavButton {
    pub name: String,
}

#[derive(Clone, Copy, PartialEq)]
pub enum NavGroup {
    CelestialBody, // Unified for all planets and moons
}

#[derive(Component)]
pub(crate) struct NavButtonLabel;

#[derive(Component)]
pub(crate) struct FpsText;

#[derive(Component)]
pub(crate) struct MenuButton {
    pub action: MenuAction,
    pub primary: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Explore,
    Orbits,
}

#[derive(Component)]
pub(crate) struct SelectorPanelRoot;

/// The dimmed full-screen area behind the body selector.
///
/// It carries `Interaction` so a tap outside the list dismisses the selector:
/// without it the overlay is an unresponsive shield that also covers the
/// navigation bar, leaving no way out on a touch device.
#[derive(Component)]
pub(crate) struct SelectorBackdrop;

#[derive(Resource, Default)]
pub(crate) struct UiMenuState {
    pub selector_open: bool,
    pub info_card_open: bool,
}

#[derive(Component)]
pub(crate) struct InfoCardRoot;

#[derive(Component)]
pub(crate) struct InfoCardTitle;

#[derive(Component)]
pub(crate) struct InfoCardSubtitle;

#[derive(Component)]
pub(crate) struct InfoCardBody;

#[derive(Component)]
pub(crate) struct InfoCardToggleButton;

#[derive(Component)]
pub(crate) struct InfoCardExternalToggle;

#[derive(Component)]
pub(crate) struct NotificationLayer;

#[derive(Component)]
pub(crate) struct NotificationUi;

#[derive(Resource)]
pub(crate) struct UiIdleState {
    pub last_activity: f32,
    pub idle_timeout: f32,
}

impl Default for UiIdleState {
    fn default() -> Self {
        Self {
            last_activity: 0.0,
            idle_timeout: 3.0,
        }
    }
}
