//! Flight assists that feed the command-arbitration boundary.
//!
//! An assist never writes `RocketCommands` or `RocketPhysicsState`. It publishes
//! an assist proposal; the authority decides whether that proposal owns the
//! axis. Assists are only active in [`FlightControlMode::Assisted`], where the
//! player keeps throttle and RCS translation and the assist owns attitude.
//!
//! This slice covers the assists the existing guidance laws can supply:
//! stability (hold the current attitude), ascent (follow the active ascent
//! target) and landing (follow the active terminal target). A maneuver assist
//! needs maneuver nodes, which do not exist yet.

use crate::domain::game::command_authority::FlightControlMode;
use crate::infrastructure::bevy_adapters::rocket::components::{
    FlightCommandInput, RocketCommandAuthority, RocketCommands, RocketMissionState,
    RocketPhysicsState,
};
use bevy::prelude::*;

/// Which assists the player has enabled. All default on; only assisted flight
/// consults them.
#[derive(Component, Debug, Clone, Copy)]
pub struct FlightAssistConfig {
    pub stability: bool,
    pub ascent: bool,
    pub landing: bool,
}

impl Default for FlightAssistConfig {
    fn default() -> Self {
        Self {
            stability: true,
            ascent: true,
            landing: true,
        }
    }
}

/// Publish the assist's target-attitude proposal for assisted flight.
///
/// Runs after guidance (so the ascent/landing target is current) and before
/// command arbitration. Direct and autopilot modes clear the proposal instead of
/// leaving a stale target behind.
pub fn flight_assist_system(
    mut rockets: Query<(
        &RocketCommandAuthority,
        &FlightAssistConfig,
        &RocketMissionState,
        &RocketPhysicsState,
        &RocketCommands,
        &mut FlightCommandInput,
    )>,
) {
    for (authority, config, mission, physics, commands, mut input) in &mut rockets {
        if authority.0.mode() != FlightControlMode::Assisted {
            input.assist_target_attitude = None;
            continue;
        }

        let attitude = match *mission {
            RocketMissionState::Launch | RocketMissionState::Ascent if config.ascent => {
                Some(commands.target_attitude)
            }
            RocketMissionState::PoweredDescent
            | RocketMissionState::UnpoweredDescent
            | RocketMissionState::Landing
                if config.landing =>
            {
                Some(commands.target_attitude)
            }
            _ if config.stability => Some(physics.dynamics.orientation),
            _ => None,
        };
        input.assist_target_attitude = attitude;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::game::command_authority::CommandAuthority;
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::math::{DMat3, DQuat, DVec3};

    fn world(mode: FlightControlMode, mission: RocketMissionState) -> (World, Entity) {
        let mut world = World::new();
        let guidance_target = DQuat::from_rotation_z(0.8);
        let orientation = DQuat::from_rotation_x(0.2);
        let entity = world
            .spawn((
                RocketCommandAuthority(CommandAuthority::new(mode)),
                FlightAssistConfig::default(),
                mission,
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::X * 6_371_000.0,
                        DVec3::ZERO,
                        orientation,
                        30_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                RocketCommands {
                    target_attitude: guidance_target,
                    ..Default::default()
                },
                FlightCommandInput::default(),
            ))
            .id();
        (world, entity)
    }

    #[test]
    fn ascent_assist_follows_the_guidance_target() {
        let (mut world, entity) = world(FlightControlMode::Assisted, RocketMissionState::Ascent);
        world.run_system_once(flight_assist_system).unwrap();

        let input = world.get::<FlightCommandInput>(entity).unwrap();
        assert_eq!(
            input.assist_target_attitude,
            Some(DQuat::from_rotation_z(0.8))
        );
    }

    #[test]
    fn landing_assist_follows_the_terminal_target() {
        let (mut world, entity) = world(FlightControlMode::Assisted, RocketMissionState::Landing);
        world.run_system_once(flight_assist_system).unwrap();

        let input = world.get::<FlightCommandInput>(entity).unwrap();
        assert_eq!(
            input.assist_target_attitude,
            Some(DQuat::from_rotation_z(0.8))
        );
    }

    #[test]
    fn stability_assist_holds_the_current_attitude_in_orbit() {
        let (mut world, entity) = world(FlightControlMode::Assisted, RocketMissionState::Orbit);
        world.run_system_once(flight_assist_system).unwrap();

        let input = world.get::<FlightCommandInput>(entity).unwrap();
        assert_eq!(
            input.assist_target_attitude,
            Some(DQuat::from_rotation_x(0.2))
        );
    }

    #[test]
    fn direct_and_autopilot_flight_publish_no_assist_target() {
        for mode in [FlightControlMode::Direct, FlightControlMode::Autopilot] {
            let (mut world, entity) = world(mode, RocketMissionState::Ascent);
            world.run_system_once(flight_assist_system).unwrap();

            let input = world.get::<FlightCommandInput>(entity).unwrap();
            assert_eq!(input.assist_target_attitude, None, "mode {mode:?}");
        }
    }

    #[test]
    fn a_disabled_assist_does_not_take_attitude() {
        let (mut world, entity) = world(FlightControlMode::Assisted, RocketMissionState::Ascent);
        world.get_mut::<FlightAssistConfig>(entity).unwrap().ascent = false;

        world.run_system_once(flight_assist_system).unwrap();

        let input = world.get::<FlightCommandInput>(entity).unwrap();
        assert!(input.assist_target_attitude.is_some());
        assert_eq!(
            input.assist_target_attitude,
            Some(DQuat::from_rotation_x(0.2)),
            "with ascent assist off, stability holds the current attitude"
        );
    }
}
