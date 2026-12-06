//! Player command ownership and per-axis command proposals.
//!
//! Input, assists and guidance never write the flight command buffer directly.
//! Each producer submits a [`CommandProposal`]; [`CommandAuthority::arbitrate`]
//! selects exactly one owner per axis from the active [`FlightControlMode`] and
//! returns the resolved set. Keeping the decision in one pure pass removes the
//! schedule-order dependence that direct control, partial assists and autopilot
//! would otherwise create.
//!
//! These types carry normalized requests only. Actuator deflection, slew,
//! gimbal and RCS torque limits remain authoritative in
//! [`crate::domain::services::actuation`] and the control adapters.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Number of independently arbitrated command axes.
pub const COMMAND_AXIS_COUNT: usize = 7;

/// One independently arbitrated command axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommandAxis {
    /// Main-engine throttle, normalized `0..=1`.
    Throttle,
    /// Body pitch request, normalized `-1..=1`.
    Pitch,
    /// Body yaw request, normalized `-1..=1`.
    Yaw,
    /// Body roll request, normalized `-1..=1`.
    Roll,
    /// Body-frame RCS translation along X, normalized `-1..=1`.
    RcsX,
    /// Body-frame RCS translation along Y, normalized `-1..=1`.
    RcsY,
    /// Body-frame RCS translation along Z, normalized `-1..=1`.
    RcsZ,
}

impl CommandAxis {
    /// Every axis in stable arbitration order.
    pub const ALL: [Self; COMMAND_AXIS_COUNT] = [
        Self::Throttle,
        Self::Pitch,
        Self::Yaw,
        Self::Roll,
        Self::RcsX,
        Self::RcsY,
        Self::RcsZ,
    ];

    /// Stable index into proposal and resolved-command arrays.
    pub const fn index(self) -> usize {
        match self {
            Self::Throttle => 0,
            Self::Pitch => 1,
            Self::Yaw => 2,
            Self::Roll => 3,
            Self::RcsX => 4,
            Self::RcsY => 5,
            Self::RcsZ => 6,
        }
    }

    /// Inclusive normalized range accepted from a proposal.
    pub const fn range(self) -> (f64, f64) {
        match self {
            Self::Throttle => (0.0, 1.0),
            Self::Pitch | Self::Yaw | Self::Roll | Self::RcsX | Self::RcsY | Self::RcsZ => {
                (-1.0, 1.0)
            }
        }
    }
}

/// Who wrote a proposal or owns an axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommandSource {
    Player,
    /// Stability, ascent, maneuver or landing assistance.
    Assist,
    /// Mission guidance flying the vehicle.
    Autopilot,
}

impl fmt::Display for CommandSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Player => "player",
            Self::Assist => "assist",
            Self::Autopilot => "autopilot",
        })
    }
}

/// Who owns each command axis during a flight.
///
/// - [`Self::Direct`]: the player owns every axis; guidance and assists cannot
///   replace a valid player command.
/// - [`Self::Assisted`]: the player keeps throttle and RCS translation, while
///   the assist owns pitch, yaw and roll. A mode-specific override can return
///   single axes to the player (or to another source) without a new mode.
/// - [`Self::Autopilot`]: guidance owns every axis; player and assist proposals
///   are ignored until direct or assisted flight is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FlightControlMode {
    #[default]
    Direct,
    Assisted,
    Autopilot,
}

impl FlightControlMode {
    /// Default per-axis owner for this mode.
    pub const fn default_owner(self, axis: CommandAxis) -> CommandSource {
        match self {
            Self::Direct => CommandSource::Player,
            Self::Autopilot => CommandSource::Autopilot,
            Self::Assisted => match axis {
                CommandAxis::Throttle
                | CommandAxis::RcsX
                | CommandAxis::RcsY
                | CommandAxis::RcsZ => CommandSource::Player,
                CommandAxis::Pitch | CommandAxis::Yaw | CommandAxis::Roll => CommandSource::Assist,
            },
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Assisted => "assisted",
            Self::Autopilot => "autopilot",
        }
    }
}

impl fmt::Display for FlightControlMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalized requests for one source. Unset axes hold their previous value in
/// the consumer; they are not implicit zeros.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandProposal {
    source: CommandSource,
    values: [Option<f64>; COMMAND_AXIS_COUNT],
}

impl CommandProposal {
    pub const fn new(source: CommandSource) -> Self {
        Self {
            source,
            values: [None; COMMAND_AXIS_COUNT],
        }
    }

    /// Builder form used by tests and adapters that build one immutable
    /// proposal per fixed step.
    pub fn with(mut self, axis: CommandAxis, value: f64) -> Self {
        self.set(axis, Some(value));
        self
    }

    pub fn set(&mut self, axis: CommandAxis, value: Option<f64>) {
        self.values[axis.index()] = value;
    }

    pub fn clear(&mut self, axis: CommandAxis) {
        self.set(axis, None);
    }

    pub const fn source(&self) -> CommandSource {
        self.source
    }

    pub fn value(&self, axis: CommandAxis) -> Option<f64> {
        self.values[axis.index()]
    }
}

/// One source's winning value per axis, or `None` when that owner produced no
/// request this step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedCommands {
    values: [Option<f64>; COMMAND_AXIS_COUNT],
    owners: [CommandSource; COMMAND_AXIS_COUNT],
}

impl ResolvedCommands {
    pub fn value(&self, axis: CommandAxis) -> Option<f64> {
        self.values[axis.index()]
    }

    /// The owner that supplied this axis, including when it left it unset.
    pub fn owner(&self, axis: CommandAxis) -> CommandSource {
        self.owners[axis.index()]
    }

    pub fn is_commanded(&self, axis: CommandAxis) -> bool {
        self.value(axis).is_some()
    }
}

/// Why a proposal set could not be arbitrated.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandProposalError {
    /// Two proposals claim the same source in one arbitration pass.
    DuplicateSource(CommandSource),
    /// An owning proposal supplied a non-finite value.
    NonFinite {
        source: CommandSource,
        axis: CommandAxis,
    },
    /// An owning proposal fell outside the axis's normalized range.
    OutOfRange {
        source: CommandSource,
        axis: CommandAxis,
        value: f64,
    },
}

impl fmt::Display for CommandProposalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateSource(source) => {
                write!(f, "duplicate {source} command proposal")
            }
            Self::NonFinite { source, axis } => {
                write!(f, "{source} {axis:?} command is not finite")
            }
            Self::OutOfRange {
                source,
                axis,
                value,
            } => {
                write!(f, "{source} {axis:?} command {value} is out of range")
            }
        }
    }
}

impl std::error::Error for CommandProposalError {}

/// Per-rocket command ownership. Cheap to copy into a Bevy component in the
/// FixedUpdate arbitration step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandAuthority {
    mode: FlightControlMode,
    owners: [CommandSource; COMMAND_AXIS_COUNT],
}

impl Default for CommandAuthority {
    fn default() -> Self {
        Self::new(FlightControlMode::Direct)
    }
}

impl CommandAuthority {
    pub fn new(mode: FlightControlMode) -> Self {
        Self {
            mode,
            owners: CommandAxis::ALL.map(|axis| mode.default_owner(axis)),
        }
    }

    pub const fn mode(&self) -> FlightControlMode {
        self.mode
    }

    /// Switch modes and restore that mode's documented owners. Custom
    /// per-axis overrides are intentionally cleared.
    pub fn set_mode(&mut self, mode: FlightControlMode) {
        *self = Self::new(mode);
    }

    pub fn axis_owner(&self, axis: CommandAxis) -> CommandSource {
        self.owners[axis.index()]
    }

    /// Grant one axis to another source, for a partial assist such as roll-only
    /// stability. The axis still has exactly one owner.
    pub fn set_axis_owner(&mut self, axis: CommandAxis, source: CommandSource) {
        self.owners[axis.index()] = source;
    }

    /// Resolve one proposal per source into one value per axis.
    ///
    /// Proposals from sources that do not own an axis are ignored, so guidance
    /// and assists can keep running in direct mode without affecting the
    /// command. Values from an owning source are validated before they reach
    /// the actuator pipeline.
    pub fn arbitrate(
        &self,
        proposals: &[CommandProposal],
    ) -> Result<ResolvedCommands, CommandProposalError> {
        for (index, proposal) in proposals.iter().enumerate() {
            if proposals[..index]
                .iter()
                .any(|earlier| earlier.source() == proposal.source())
            {
                return Err(CommandProposalError::DuplicateSource(proposal.source()));
            }
        }

        let mut values = [None; COMMAND_AXIS_COUNT];
        for axis in CommandAxis::ALL {
            let owner = self.owners[axis.index()];
            let Some(proposal) = proposals.iter().find(|proposal| proposal.source() == owner)
            else {
                continue;
            };
            let Some(value) = proposal.value(axis) else {
                continue;
            };
            if !value.is_finite() {
                return Err(CommandProposalError::NonFinite {
                    source: owner,
                    axis,
                });
            }
            let (min, max) = axis.range();
            if !(min..=max).contains(&value) {
                return Err(CommandProposalError::OutOfRange {
                    source: owner,
                    axis,
                    value,
                });
            }
            values[axis.index()] = Some(value);
        }

        Ok(ResolvedCommands {
            values,
            owners: self.owners,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player() -> CommandProposal {
        CommandProposal::new(CommandSource::Player)
            .with(CommandAxis::Throttle, 0.75)
            .with(CommandAxis::Pitch, 0.4)
            .with(CommandAxis::RcsX, -0.2)
    }

    fn assist() -> CommandProposal {
        CommandProposal::new(CommandSource::Assist)
            .with(CommandAxis::Pitch, 0.1)
            .with(CommandAxis::Yaw, -0.3)
            .with(CommandAxis::Roll, 0.5)
    }

    fn autopilot() -> CommandProposal {
        CommandAxis::ALL.into_iter().fold(
            CommandProposal::new(CommandSource::Autopilot),
            |proposal, axis| proposal.with(axis, 0.25),
        )
    }

    #[test]
    fn direct_mode_ignores_assist_and_autopilot() {
        let authority = CommandAuthority::new(FlightControlMode::Direct);
        let resolved = authority
            .arbitrate(&[player(), assist(), autopilot()])
            .expect("valid proposals");

        assert_eq!(resolved.value(CommandAxis::Pitch), Some(0.4));
        assert_eq!(resolved.owner(CommandAxis::Pitch), CommandSource::Player);
        assert_eq!(resolved.value(CommandAxis::Yaw), None);
    }

    #[test]
    fn assisted_mode_keeps_player_translation_and_throttle() {
        let authority = CommandAuthority::new(FlightControlMode::Assisted);
        let resolved = authority
            .arbitrate(&[player(), assist(), autopilot()])
            .expect("valid proposals");

        assert_eq!(resolved.value(CommandAxis::Throttle), Some(0.75));
        assert_eq!(resolved.value(CommandAxis::RcsX), Some(-0.2));
        assert_eq!(resolved.value(CommandAxis::Pitch), Some(0.1));
        assert_eq!(resolved.value(CommandAxis::Roll), Some(0.5));
        assert_eq!(resolved.owner(CommandAxis::Throttle), CommandSource::Player);
        assert_eq!(resolved.owner(CommandAxis::Pitch), CommandSource::Assist);
    }

    #[test]
    fn autopilot_mode_owns_every_axis() {
        let authority = CommandAuthority::new(FlightControlMode::Autopilot);
        let resolved = authority
            .arbitrate(&[player(), assist(), autopilot()])
            .expect("valid proposals");

        for axis in CommandAxis::ALL {
            assert_eq!(resolved.value(axis), Some(0.25));
            assert_eq!(resolved.owner(axis), CommandSource::Autopilot);
        }
    }

    #[test]
    fn an_owner_without_a_request_holds_instead_of_falling_back() {
        let authority = CommandAuthority::new(FlightControlMode::Assisted);
        let throttle_only =
            CommandProposal::new(CommandSource::Player).with(CommandAxis::Throttle, 1.0);
        let resolved = authority
            .arbitrate(&[throttle_only, assist()])
            .expect("valid proposals");

        assert_eq!(resolved.value(CommandAxis::Throttle), Some(1.0));
        assert_eq!(resolved.value(CommandAxis::Pitch), Some(0.1));
        assert_eq!(resolved.value(CommandAxis::RcsX), None);
    }

    #[test]
    fn partial_assist_can_return_one_axis_to_the_player() {
        let mut authority = CommandAuthority::new(FlightControlMode::Assisted);
        authority.set_axis_owner(CommandAxis::Roll, CommandSource::Player);
        let resolved = authority
            .arbitrate(&[
                player().with(CommandAxis::Roll, -0.6),
                assist().with(CommandAxis::Roll, 0.9),
            ])
            .expect("valid proposals");

        assert_eq!(resolved.value(CommandAxis::Roll), Some(-0.6));
        assert_eq!(resolved.owner(CommandAxis::Roll), CommandSource::Player);
    }

    #[test]
    fn switching_modes_restores_default_owners() {
        let mut authority = CommandAuthority::new(FlightControlMode::Assisted);
        authority.set_axis_owner(CommandAxis::Pitch, CommandSource::Player);
        authority.set_mode(FlightControlMode::Autopilot);

        assert_eq!(
            authority.axis_owner(CommandAxis::Pitch),
            CommandSource::Autopilot
        );
        authority.set_mode(FlightControlMode::Direct);
        assert_eq!(
            authority.axis_owner(CommandAxis::Pitch),
            CommandSource::Player
        );
    }

    #[test]
    fn duplicate_sources_are_rejected() {
        let authority = CommandAuthority::new(FlightControlMode::Direct);
        let error = authority
            .arbitrate(&[player(), player()])
            .expect_err("two player proposals are ambiguous");

        assert_eq!(
            error,
            CommandProposalError::DuplicateSource(CommandSource::Player)
        );
    }

    #[test]
    fn non_owner_out_of_range_values_are_ignored() {
        let authority = CommandAuthority::new(FlightControlMode::Direct);
        let ignored =
            CommandProposal::new(CommandSource::Autopilot).with(CommandAxis::Throttle, f64::NAN);
        let resolved = authority
            .arbitrate(&[player(), ignored])
            .expect("ignored proposals cannot affect direct flight");

        assert_eq!(resolved.value(CommandAxis::Throttle), Some(0.75));
    }

    #[test]
    fn owner_ranges_are_validated() {
        let authority = CommandAuthority::new(FlightControlMode::Direct);
        let error = authority
            .arbitrate(&[
                CommandProposal::new(CommandSource::Player).with(CommandAxis::Throttle, 1.2)
            ])
            .expect_err("throttle above one is invalid");

        assert_eq!(
            error,
            CommandProposalError::OutOfRange {
                source: CommandSource::Player,
                axis: CommandAxis::Throttle,
                value: 1.2,
            }
        );

        let error = authority
            .arbitrate(&[
                CommandProposal::new(CommandSource::Player).with(CommandAxis::Pitch, f64::INFINITY)
            ])
            .expect_err("non-finite attitude is invalid");
        assert_eq!(
            error,
            CommandProposalError::NonFinite {
                source: CommandSource::Player,
                axis: CommandAxis::Pitch,
            }
        );
    }
}
