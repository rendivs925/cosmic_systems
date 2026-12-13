//! Player flight actions with a single, rebindable identity.
//!
//! The domain owns the action vocabulary and the help strings; the input adapter
//! owns which key currently maps to each action. Keeping the vocabulary here
//! lets the HUD, settings and persistence agree on one identifier without
//! depending on Bevy key codes.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A flight action the player can bind to an input.
///
/// Only actions with an authoritative consumer are listed. Deployables and
/// manual staging join this list when their gameplay action exists; binding an
/// action that cannot do anything would produce a dead control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FlightAction {
    ThrottleUp,
    ThrottleDown,
    PitchUp,
    PitchDown,
    YawLeft,
    YawRight,
    RollLeft,
    RollRight,
    CycleFlightMode,
    TogglePause,
    CycleCamera,
    CameraChase,
    CameraCockpit,
    CameraOrbital,
    CameraSurface,
    CameraFree,
    TimeWarpUp,
    TimeWarpDown,
    TimeWarpReset,
    DeployPayload,
}

impl FlightAction {
    pub const ALL: [Self; 20] = [
        Self::ThrottleUp,
        Self::ThrottleDown,
        Self::PitchUp,
        Self::PitchDown,
        Self::YawLeft,
        Self::YawRight,
        Self::RollLeft,
        Self::RollRight,
        Self::CycleFlightMode,
        Self::TogglePause,
        Self::CycleCamera,
        Self::CameraChase,
        Self::CameraCockpit,
        Self::CameraOrbital,
        Self::CameraSurface,
        Self::CameraFree,
        Self::TimeWarpUp,
        Self::TimeWarpDown,
        Self::TimeWarpReset,
        Self::DeployPayload,
    ];

    /// Stable identifier used by settings, help text and tests.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ThrottleUp => "throttle_up",
            Self::ThrottleDown => "throttle_down",
            Self::PitchUp => "pitch_up",
            Self::PitchDown => "pitch_down",
            Self::YawLeft => "yaw_left",
            Self::YawRight => "yaw_right",
            Self::RollLeft => "roll_left",
            Self::RollRight => "roll_right",
            Self::CycleFlightMode => "cycle_flight_mode",
            Self::TogglePause => "toggle_pause",
            Self::CycleCamera => "cycle_camera",
            Self::CameraChase => "camera_chase",
            Self::CameraCockpit => "camera_cockpit",
            Self::CameraOrbital => "camera_orbital",
            Self::CameraSurface => "camera_surface",
            Self::CameraFree => "camera_free",
            Self::TimeWarpUp => "time_warp_up",
            Self::TimeWarpDown => "time_warp_down",
            Self::TimeWarpReset => "time_warp_reset",
            Self::DeployPayload => "deploy_payload",
        }
    }

    /// Short player-facing label for the controls help panel.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ThrottleUp => "Throttle up",
            Self::ThrottleDown => "Throttle down",
            Self::PitchUp => "Pitch up",
            Self::PitchDown => "Pitch down",
            Self::YawLeft => "Yaw left",
            Self::YawRight => "Yaw right",
            Self::RollLeft => "Roll left",
            Self::RollRight => "Roll right",
            Self::CycleFlightMode => "Flight mode",
            Self::TogglePause => "Pause",
            Self::CycleCamera => "Camera",
            Self::CameraChase => "Chase camera",
            Self::CameraCockpit => "Cockpit camera",
            Self::CameraOrbital => "Orbital camera",
            Self::CameraSurface => "Surface camera",
            Self::CameraFree => "Free camera",
            Self::TimeWarpUp => "Warp up",
            Self::TimeWarpDown => "Warp down",
            Self::TimeWarpReset => "Warp reset",
            Self::DeployPayload => "Deploy payload",
        }
    }
}

impl fmt::Display for FlightAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_ids_are_unique() {
        let mut ids = std::collections::BTreeSet::new();
        for action in FlightAction::ALL {
            assert!(ids.insert(action.as_str()), "duplicate id for {action}");
        }
        assert_eq!(ids.len(), FlightAction::ALL.len());
    }
}
