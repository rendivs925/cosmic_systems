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

/// Close target inside the body selector panel.
///
/// The panel can cover most of a phone screen, and its own body absorbs taps,
/// so the backdrop margin around it is a poor way out.
#[derive(Component)]
pub(crate) struct SelectorCloseButton;

#[derive(Resource, Default)]
pub(crate) struct UiMenuState {
    pub selector_open: bool,
    pub info_card_open: bool,
}

#[derive(Component)]
pub(crate) struct InfoCardRoot;

/// Distance from the top of the screen to the info card, in logical pixels.
/// It clears the 44 px info toggle, which sits at `top: 20`.
pub(crate) const INFO_CARD_TOP_PX: f32 = 72.0;

/// Space the navbar occupies at the bottom of the screen, in logical pixels:
/// its 10 px margin plus the 56 px bar and 8 px padding on either side.
///
/// Both the info card and the body selector must stay above it, because the
/// navbar is *higher* in z-order than their shared backdrop.
pub(crate) const NAVBAR_RESERVE_PX: f32 = 88.0;

#[derive(Component)]
pub(crate) struct InfoCardTitle;

#[derive(Component)]
pub(crate) struct InfoCardSubtitle;

#[derive(Component)]
pub(crate) struct InfoCardBody;

#[derive(Component)]
pub(crate) struct InfoCardToggleButton;

/// The only scrolling part of the info card.
///
/// The card itself must not scroll: its header holds the close button, and a
/// scrolling header would carry that button off-screen on a phone.
#[derive(Component)]
pub(crate) struct InfoCardBodyScroll;

#[derive(Component)]
pub(crate) struct InfoCardCloseButton;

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
