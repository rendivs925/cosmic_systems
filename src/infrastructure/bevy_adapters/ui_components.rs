use bevy::prelude::*;

// Resource to track currently selected planet
#[derive(Resource)]
pub struct SelectedPlanet {
    pub entity: Option<Entity>,
    pub name: Option<String>,
}

// Resource to manage notification queue
#[derive(Resource)]
pub struct NotificationQueue {
    pub notifications: Vec<Notification>,
    pub hide_for_screenshot: bool, // Temporarily hide notifications during screenshot
}

// Resource to track pending screenshot capture
#[derive(Resource)]
pub struct ScreenshotState {
    pub pending: bool, // Screenshot requested, will capture next frame
}

// Resource to track video recording state
#[derive(Resource)]
pub struct VideoRecordingState {
    pub is_recording: bool,
    pub frame_count: u32,
    pub start_time: f64,
    pub output_dir: String,
}

impl Default for VideoRecordingState {
    fn default() -> Self {
        Self {
            is_recording: false,
            frame_count: 0,
            start_time: 0.0,
            output_dir: String::new(),
        }
    }
}

#[derive(Resource, Default, Clone, Copy)]
pub struct ZenMode {
    pub enabled: bool,
}

// Resource to track if UI is currently under the cursor
#[derive(Resource, Default)]
pub struct UiPointerState {
    pub is_over_ui: bool,
}

/// Bottom inset (logical pixels) occupied by the on-screen control bar.
///
/// A touch that starts inside this region belongs to a button, so the camera
/// gesture handler must ignore it. The Android controls measure the laid-out
/// bar and publish it here; every other platform leaves it at zero.
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct CameraTouchGuard {
    pub bottom_px: f32,
}

/// A tap resolved by the touch layer, in logical screen pixels.
///
/// Touch input cannot reuse the desktop mouse path by moving the window cursor:
/// `ui_focus_system` treats any non-`None` `Window` cursor as authoritative and
/// then stops looking at `Touches`, which leaves every on-screen button
/// unresponsive for the rest of the session (bevyengine/bevy#2333). Producers
/// publish a position here instead; the selection raycast consumes it.
#[derive(Message, Clone, Copy, Debug)]
pub struct TapSelectionRequest {
    pub position: Vec2,
}

// Notification types for user feedback
#[derive(Clone, Debug)]
pub enum NotificationType {
    Success,
    Error,
    Info,
    Warning,
}

// Individual notification message
#[derive(Clone, Debug)]
pub struct Notification {
    pub message: String,
    pub notification_type: NotificationType,
    pub created_at: f32, // Time in seconds
    pub duration: f32,   // How long to display (seconds)
}

// Resource to track camera input state
#[derive(Resource)]
pub struct CameraInputState {
    pub last_input_time: f32,
    pub suppress_auto_inspect_for: Option<Entity>,
    pub last_selected_entity: Option<Entity>,
    pub last_overview_key_press_s: Option<f32>,
    pub earth_terrain_active: bool, // Track if Earth terrain view is currently active
}

impl Default for CameraInputState {
    fn default() -> Self {
        Self {
            last_input_time: -1000.0,
            suppress_auto_inspect_for: None,
            last_selected_entity: None,
            last_overview_key_press_s: None,
            earth_terrain_active: false,
        }
    }
}
