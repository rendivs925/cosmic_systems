//! Desktop flight bindings and player command proposals.
//!
//! The keyboard never writes physics. This system turns held keys into the
//! player's [`FlightCommandInput`] proposals, and one key cycles the
//! [`RocketCommandAuthority`] mode. Arbitration in `FixedUpdate` decides whether
//! those proposals reach `RocketCommands`; actuator limits stay in
//! `services::actuation`.
//!
//! Bindings are a resource so a settings screen can reassign them without
//! touching the input system. Persistence and the rebinding UI belong to the
//! settings task; the validation and defaults live here.

use crate::domain::game::command_authority::{CommandAxis, CommandSource, FlightControlMode};
use crate::domain::game::flight_bindings::FlightAction;
use crate::domain::services::simulation_time::{
    stepped_time_acceleration, PauseReason, SimulationTime,
};
use crate::infrastructure::bevy_adapters::rocket::components::{
    FlightCommandInput, PlayerFlightState, ResolvedFlightCommands, RocketCommandAuthority,
};
use bevy::input::ButtonInput;
use bevy::math::DQuat;
use bevy::prelude::*;
use bevy::time::Virtual;
use std::fmt;

/// Throttle change while a throttle key is held, per second.
const THROTTLE_RATE_PER_S: f32 = 0.45;
/// Target-attitude rotation while an attitude key is held, rad/s.
const ATTITUDE_RATE_RADPS: f64 = 1.2;

/// Key currently bound to each [`FlightAction`].
#[derive(Resource, Debug, Clone, PartialEq, Eq)]
pub struct FlightBindings {
    keys: [KeyCode; FlightAction::ALL.len()],
}

impl Default for FlightBindings {
    fn default() -> Self {
        let mut keys = [KeyCode::KeyW; FlightAction::ALL.len()];
        for (action, key) in default_keys() {
            keys[action_index(action)] = key;
        }
        Self { keys }
    }
}

fn action_index(action: FlightAction) -> usize {
    FlightAction::ALL
        .iter()
        .position(|candidate| *candidate == action)
        .expect("FlightAction::ALL contains every action")
}

fn default_keys() -> [(FlightAction, KeyCode); FlightAction::ALL.len()] {
    [
        (FlightAction::ThrottleUp, KeyCode::KeyW),
        (FlightAction::ThrottleDown, KeyCode::KeyS),
        (FlightAction::PitchUp, KeyCode::ArrowUp),
        (FlightAction::PitchDown, KeyCode::ArrowDown),
        (FlightAction::YawLeft, KeyCode::ArrowLeft),
        (FlightAction::YawRight, KeyCode::ArrowRight),
        (FlightAction::RollLeft, KeyCode::KeyQ),
        (FlightAction::RollRight, KeyCode::KeyE),
        (FlightAction::CycleFlightMode, KeyCode::KeyM),
        (FlightAction::TogglePause, KeyCode::Escape),
        (FlightAction::CycleCamera, KeyCode::KeyC),
        (FlightAction::CameraChase, KeyCode::Digit1),
        (FlightAction::CameraCockpit, KeyCode::Digit2),
        (FlightAction::CameraOrbital, KeyCode::Digit3),
        (FlightAction::CameraSurface, KeyCode::Digit4),
        (FlightAction::CameraFree, KeyCode::Digit5),
        (FlightAction::TimeWarpUp, KeyCode::Period),
        (FlightAction::TimeWarpDown, KeyCode::Comma),
        (FlightAction::TimeWarpReset, KeyCode::Digit0),
        (FlightAction::DeployPayload, KeyCode::KeyP),
    ]
}

/// A binding change that would make one key address more than one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlightBindingConflict {
    pub key: KeyCode,
    pub bound_to: FlightAction,
}

impl fmt::Display for FlightBindingConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "key {:?} is already bound to {}",
            self.key, self.bound_to
        )
    }
}

impl FlightBindings {
    pub fn key(&self, action: FlightAction) -> KeyCode {
        self.keys[action_index(action)]
    }

    /// Rebind one action. A duplicate key is rejected so two actions can never
    /// fire from the same press.
    pub fn rebind(
        &mut self,
        action: FlightAction,
        key: KeyCode,
    ) -> Result<(), FlightBindingConflict> {
        if let Some(bound_to) = FlightAction::ALL
            .into_iter()
            .find(|candidate| *candidate != action && self.key(*candidate) == key)
        {
            return Err(FlightBindingConflict { key, bound_to });
        }
        self.keys[action_index(action)] = key;
        Ok(())
    }

    pub fn reset_defaults(&mut self) {
        *self = Self::default();
    }
}

/// Why a bound control action could not act on the vehicle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlightControlRejection {
    /// Another source owns the axis in the current flight mode.
    NotPlayerOwned { owner: CommandSource },
}

/// Emitted when the player presses a bound flight control that the current
/// authority cannot execute. The HUD turns this into a visible reason instead of
/// leaving the press silently ignored.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlightControlRejected {
    pub action: FlightAction,
    pub reason: FlightControlRejection,
}

/// Presentation-latched copy of the last rejected control, so the HUD can show
/// it briefly without racing the message update cadence.
#[derive(Resource, Debug, Default)]
pub struct FlightControlFeedback {
    pub last: Option<FlightControlRejected>,
    pub last_at_s: f32,
}

/// How long a rejection stays visible in the HUD, seconds.
pub const FLIGHT_CONTROL_FEEDBACK_WINDOW_S: f32 = 2.5;

impl FlightControlFeedback {
    pub fn fresh(&self, now_s: f32) -> Option<FlightControlRejected> {
        self.last
            .filter(|_| now_s - self.last_at_s <= FLIGHT_CONTROL_FEEDBACK_WINDOW_S)
    }
}

/// Latch the newest rejection each frame. Runs before the HUD writer.
pub fn collect_flight_control_feedback_system(
    time: Res<Time>,
    mut rejected: MessageReader<FlightControlRejected>,
    mut feedback: ResMut<FlightControlFeedback>,
) {
    if let Some(rejected) = rejected.read().last().copied() {
        feedback.last = Some(rejected);
        feedback.last_at_s = time.elapsed_secs();
    }
}

impl PlayerFlightState {
    /// Seed from the currently resolved command so switching from autopilot to
    /// direct control does not snap the vehicle to a stale identity target.
    fn initialize(&mut self, resolved: &ResolvedFlightCommands) {
        if self.initialized {
            return;
        }
        self.throttle = resolved.throttle.clamp(0.0, 1.0);
        self.target_attitude = resolved.target_attitude;
        self.initialized = true;
    }
}

/// Translate held desktop keys into player proposals and cycle the authority
/// mode. Proposals are read by the fixed-step arbitration system; this system
/// does not touch `RocketCommands` or `RocketPhysicsState`.
pub fn desktop_flight_input_system(
    time: Res<Time<Virtual>>,
    keyboard: Res<ButtonInput<KeyCode>>,
    bindings: Res<FlightBindings>,
    mut rejected: MessageWriter<FlightControlRejected>,
    mut rockets: Query<(
        &mut RocketCommandAuthority,
        &mut PlayerFlightState,
        &mut FlightCommandInput,
        &ResolvedFlightCommands,
    )>,
) {
    let dt_s = time.delta_secs_f64().clamp(0.0, 0.1);
    for (mut authority, mut player, mut input, resolved) in &mut rockets {
        if keyboard.just_pressed(bindings.key(FlightAction::CycleFlightMode)) {
            let mode = authority.0.mode();
            authority.0.set_mode(next_mode(mode));
            player.initialized = false;
            *input = FlightCommandInput::default();
        }
        player.initialize(resolved);

        let throttle_owner = authority.0.axis_owner(CommandAxis::Throttle);
        let attitude_owner = authority.0.axis_owner(CommandAxis::Pitch);
        let throttle_owned = throttle_owner == CommandSource::Player;
        let attitude_owned = attitude_owner == CommandSource::Player;

        if !throttle_owned {
            reject_presses(
                &keyboard,
                &bindings,
                &mut rejected,
                &[FlightAction::ThrottleUp, FlightAction::ThrottleDown],
                throttle_owner,
            );
        }
        if !attitude_owned {
            reject_presses(
                &keyboard,
                &bindings,
                &mut rejected,
                &[
                    FlightAction::PitchUp,
                    FlightAction::PitchDown,
                    FlightAction::YawLeft,
                    FlightAction::YawRight,
                    FlightAction::RollLeft,
                    FlightAction::RollRight,
                ],
                attitude_owner,
            );
        }

        input.player_throttle = throttle_owned.then(|| {
            let direction = axis_pressed(
                &keyboard,
                bindings.key(FlightAction::ThrottleUp),
                bindings.key(FlightAction::ThrottleDown),
            );
            if direction != 0.0 {
                player.throttle = (player.throttle
                    + direction as f32 * THROTTLE_RATE_PER_S * dt_s as f32)
                    .clamp(0.0, 1.0);
            }
            player.throttle
        });

        input.player_target_attitude = attitude_owned.then(|| {
            let pitch = axis_pressed(
                &keyboard,
                bindings.key(FlightAction::PitchUp),
                bindings.key(FlightAction::PitchDown),
            );
            let yaw = axis_pressed(
                &keyboard,
                bindings.key(FlightAction::YawLeft),
                bindings.key(FlightAction::YawRight),
            );
            let roll = axis_pressed(
                &keyboard,
                bindings.key(FlightAction::RollLeft),
                bindings.key(FlightAction::RollRight),
            );
            // Body +Y is the longitudinal thrust/roll axis, so manual roll is
            // about Y, yaw about lateral Z, and pitch about lateral X. The
            // left/right signs follow the displayed physical axes after the
            // Core3d display reflection.
            if pitch != 0.0 || yaw != 0.0 || roll != 0.0 {
                player.target_attitude = (player.target_attitude
                    * DQuat::from_rotation_x(pitch * ATTITUDE_RATE_RADPS * dt_s)
                    * DQuat::from_rotation_z(yaw * ATTITUDE_RATE_RADPS * dt_s)
                    * DQuat::from_rotation_y(roll * ATTITUDE_RATE_RADPS * dt_s))
                .normalize();
            }
            player.target_attitude
        });
    }
}

/// Report a pressed control that the active authority cannot execute. Only
/// `just_pressed` is reported so a held key does not spam the HUD.
fn reject_presses(
    keyboard: &ButtonInput<KeyCode>,
    bindings: &FlightBindings,
    rejected: &mut MessageWriter<FlightControlRejected>,
    actions: &[FlightAction],
    owner: CommandSource,
) {
    for action in actions {
        if keyboard.just_pressed(bindings.key(*action)) {
            rejected.write(FlightControlRejected {
                action: *action,
                reason: FlightControlRejection::NotPlayerOwned { owner },
            });
        }
    }
}

/// Pause and time-warp actions through the same rebindable map. This replaces
/// the rocket mode's use of the shared comma/period handler, so rebinding these
/// keys actually changes what the player presses.
pub fn desktop_flight_actions_system(
    keyboard: Res<ButtonInput<KeyCode>>,
    bindings: Res<FlightBindings>,
    mut sim_time: ResMut<SimulationTime>,
) {
    if keyboard.just_pressed(bindings.key(FlightAction::TogglePause)) {
        if sim_time.pause_reason() == Some(PauseReason::EphemerisUnavailable) {
            // Resuming here would integrate against a body state the authority
            // could not produce, so the clock would stop again on the next tick.
            // The exit is selecting an epoch inside coverage, which clears the
            // stop through `set_scientific_epoch_from_utc`.
            bevy::log::warn!(
                "cannot resume: the simulation stopped because the ephemeris cannot cover this \
                 epoch; select an epoch inside declared coverage"
            );
        } else if sim_time.paused {
            sim_time.resume();
            info!("Simulation running");
        } else {
            sim_time.pause(PauseReason::Operator);
            info!("Simulation paused");
        }
    }

    let target = if keyboard.just_pressed(bindings.key(FlightAction::TimeWarpUp)) {
        Some(stepped_time_acceleration(sim_time.time_acceleration, 1))
    } else if keyboard.just_pressed(bindings.key(FlightAction::TimeWarpDown)) {
        Some(stepped_time_acceleration(sim_time.time_acceleration, -1))
    } else if keyboard.just_pressed(bindings.key(FlightAction::TimeWarpReset)) {
        Some(SimulationTime::REALTIME)
    } else {
        None
    };
    let Some(target) = target else {
        return;
    };
    if (target - sim_time.time_acceleration).abs() > f64::EPSILON {
        info!("Time acceleration set to ×{}", target);
    }
    sim_time.set_time_acceleration(target);
}

fn next_mode(mode: FlightControlMode) -> FlightControlMode {
    match mode {
        FlightControlMode::Direct => FlightControlMode::Assisted,
        FlightControlMode::Assisted => FlightControlMode::Autopilot,
        FlightControlMode::Autopilot => FlightControlMode::Direct,
    }
}

fn axis_pressed(keyboard: &ButtonInput<KeyCode>, positive: KeyCode, negative: KeyCode) -> f64 {
    f64::from(keyboard.pressed(positive) as i8 - keyboard.pressed(negative) as i8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::game::command_authority::CommandAuthority;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::time::Time;

    fn world_with_rocket(mode: FlightControlMode) -> (World, Entity) {
        let mut world = World::new();
        world.insert_resource(FlightBindings::default());
        world.insert_resource(ButtonInput::<KeyCode>::default());
        world.init_resource::<Messages<FlightControlRejected>>();
        let mut time = Time::<Virtual>::default();
        time.advance_by(std::time::Duration::from_millis(100));
        world.insert_resource(time);
        let entity = world
            .spawn((
                RocketCommandAuthority(CommandAuthority::new(mode)),
                PlayerFlightState::default(),
                FlightCommandInput::default(),
                ResolvedFlightCommands {
                    throttle: 0.4,
                    target_attitude: DQuat::from_rotation_z(0.3),
                },
            ))
            .id();
        (world, entity)
    }

    #[test]
    fn bindings_default_to_distinct_keys() {
        let bindings = FlightBindings::default();
        let mut keys = std::collections::BTreeSet::new();
        for action in FlightAction::ALL {
            assert!(
                keys.insert(bindings.key(action)),
                "{action} shares a default key"
            );
        }
    }

    #[test]
    fn rebinding_rejects_a_duplicate_and_reset_restores_defaults() {
        let mut bindings = FlightBindings::default();
        let conflict = bindings
            .rebind(FlightAction::ThrottleUp, KeyCode::KeyS)
            .expect_err("KeyS already throttles down");
        assert_eq!(conflict.bound_to, FlightAction::ThrottleDown);
        assert_eq!(bindings.key(FlightAction::ThrottleUp), KeyCode::KeyW);

        bindings
            .rebind(FlightAction::ThrottleUp, KeyCode::ArrowUp)
            .expect_err("ArrowUp already pitches up");
        bindings
            .rebind(FlightAction::ThrottleUp, KeyCode::KeyI)
            .expect("KeyI is free");
        assert_eq!(bindings.key(FlightAction::ThrottleUp), KeyCode::KeyI);
        bindings.reset_defaults();
        assert_eq!(bindings.key(FlightAction::ThrottleUp), KeyCode::KeyW);
    }

    #[test]
    fn pause_toggle_refuses_to_resume_an_automatic_ephemeris_stop() {
        let mut world = World::new();
        world.insert_resource(FlightBindings::default());
        world.insert_resource(ButtonInput::<KeyCode>::default());
        let mut sim = SimulationTime::default();
        sim.pause(PauseReason::EphemerisUnavailable);
        world.insert_resource(sim);

        let key = world
            .resource::<FlightBindings>()
            .key(FlightAction::TogglePause);
        {
            let mut keyboard = world.resource_mut::<ButtonInput<KeyCode>>();
            keyboard.press(key);
        }
        world
            .run_system_once(desktop_flight_actions_system)
            .expect("action system runs");

        let sim = world.resource::<SimulationTime>();
        assert!(
            sim.paused,
            "the pause key must not clear a stop whose cause is still present"
        );
        assert_eq!(sim.pause_reason(), Some(PauseReason::EphemerisUnavailable));
    }

    #[test]
    fn direct_mode_publishes_held_throttle_and_attitude() {
        let (mut world, entity) = world_with_rocket(FlightControlMode::Direct);
        {
            let mut keyboard = world.resource_mut::<ButtonInput<KeyCode>>();
            keyboard.press(KeyCode::KeyW);
            keyboard.press(KeyCode::ArrowUp);
        }
        world
            .run_system_once(desktop_flight_input_system)
            .expect("input system runs");

        let input = world.get::<FlightCommandInput>(entity).unwrap();
        assert!(
            (input.player_throttle.expect("player owns throttle") - 0.445).abs() < 1e-6,
            "held throttle must advance at the fixed rate"
        );
        let attitude = input.player_target_attitude.expect("player owns attitude");
        assert_ne!(attitude, DQuat::from_rotation_z(0.3));
    }

    #[test]
    fn manual_attitude_controls_rotate_about_the_named_body_axes() {
        let angle = ATTITUDE_RATE_RADPS * 0.1;
        for (key, expected_local) in [
            (KeyCode::ArrowUp, DQuat::from_rotation_x(angle)),
            (KeyCode::ArrowLeft, DQuat::from_rotation_z(angle)),
            (KeyCode::KeyQ, DQuat::from_rotation_y(angle)),
        ] {
            let (mut world, entity) = world_with_rocket(FlightControlMode::Direct);
            world.resource_mut::<ButtonInput<KeyCode>>().press(key);
            world
                .run_system_once(desktop_flight_input_system)
                .expect("input system runs");
            let result = world
                .get::<FlightCommandInput>(entity)
                .unwrap()
                .player_target_attitude
                .expect("player owns attitude");
            let local = DQuat::from_rotation_z(0.3).inverse() * result;
            assert!(
                local.dot(expected_local).abs() > 1.0 - 1.0e-12,
                "key {key:?} produced {local:?}, expected {expected_local:?}"
            );
        }
    }

    #[test]
    fn autopilot_mode_publishes_no_player_proposals() {
        let (mut world, entity) = world_with_rocket(FlightControlMode::Autopilot);
        {
            let mut keyboard = world.resource_mut::<ButtonInput<KeyCode>>();
            keyboard.press(KeyCode::KeyW);
        }
        world
            .run_system_once(desktop_flight_input_system)
            .expect("input system runs");

        let input = world.get::<FlightCommandInput>(entity).unwrap();
        assert_eq!(input.player_throttle, None);
        assert_eq!(input.player_target_attitude, None);
    }

    #[test]
    fn assisted_mode_keeps_throttle_but_not_attitude_for_the_player() {
        let (mut world, entity) = world_with_rocket(FlightControlMode::Assisted);
        world
            .run_system_once(desktop_flight_input_system)
            .expect("input system runs");

        let input = world.get::<FlightCommandInput>(entity).unwrap();
        assert_eq!(input.player_throttle, Some(0.4));
        assert_eq!(input.player_target_attitude, None);
    }

    #[test]
    fn the_mode_key_cycles_and_reseeds_from_the_resolved_command() {
        let (mut world, entity) = world_with_rocket(FlightControlMode::Direct);
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyM);
        world
            .run_system_once(desktop_flight_input_system)
            .expect("input system runs");

        assert_eq!(
            world
                .get::<RocketCommandAuthority>(entity)
                .unwrap()
                .0
                .mode(),
            FlightControlMode::Assisted
        );
        let state = world.get::<PlayerFlightState>(entity).unwrap();
        assert_eq!(state.throttle, 0.4);
        assert_eq!(state.target_attitude, DQuat::from_rotation_z(0.3));
    }

    #[test]
    fn autopilot_reports_an_unavailable_player_input() {
        let (mut world, _entity) = world_with_rocket(FlightControlMode::Autopilot);
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyW);
        world
            .run_system_once(desktop_flight_input_system)
            .expect("input system runs");

        let rejected: Vec<_> = world
            .resource::<Messages<FlightControlRejected>>()
            .iter_current_update_messages()
            .copied()
            .collect();
        assert_eq!(
            rejected,
            vec![FlightControlRejected {
                action: FlightAction::ThrottleUp,
                reason: FlightControlRejection::NotPlayerOwned {
                    owner: CommandSource::Autopilot,
                },
            }]
        );
    }

    #[test]
    fn pause_and_time_warp_bindings_drive_the_clock() {
        let mut world = World::new();
        world.insert_resource(FlightBindings::default());
        world.insert_resource(ButtonInput::<KeyCode>::default());
        world.init_resource::<Messages<FlightControlRejected>>();
        world.insert_resource(SimulationTime::new(0.02));

        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        world
            .run_system_once(desktop_flight_actions_system)
            .expect("actions system runs");
        assert!(world.resource::<SimulationTime>().paused);

        world.resource_mut::<ButtonInput<KeyCode>>().reset_all();
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        world
            .run_system_once(desktop_flight_actions_system)
            .expect("actions system runs");
        assert!(!world.resource::<SimulationTime>().paused);

        world.resource_mut::<ButtonInput<KeyCode>>().reset_all();
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Period);
        world
            .run_system_once(desktop_flight_actions_system)
            .expect("actions system runs");
        assert_eq!(
            world.resource::<SimulationTime>().time_acceleration,
            stepped_time_acceleration(SimulationTime::REALTIME, 1)
        );

        world.resource_mut::<ButtonInput<KeyCode>>().reset_all();
        world
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Digit0);
        world
            .run_system_once(desktop_flight_actions_system)
            .expect("actions system runs");
        assert_eq!(
            world.resource::<SimulationTime>().time_acceleration,
            SimulationTime::REALTIME
        );
    }
}
