//! Deployable payload attachment and release.
//!
//! The domain owns the release handoff ([`released_payload_state`]) and the
//! compiled vehicle owns the payload mass. This adapter only turns the player's
//! deploy action into an independent f64 entity, removes the mass from the
//! active stack, and records the mission objective.

use super::components::{
    ForceAccumulator, GravityAcceleration, PreContactVelocity, RocketFlightConditions,
    RocketGeometry, RocketPhysicsState, RocketPlanetBinding, RocketPropulsion,
    SpecificForceAcceleration, TorqueAccumulator,
};
use super::input::FlightBindings;
use super::mission::RocketMissionRuntime;
use crate::domain::game::flight_bindings::FlightAction;
use crate::domain::math::{DMat3, DVec3};
use crate::domain::services::rocket_dynamics::released_payload_state;
use bevy::prelude::*;

/// Radial separation speed given to a released payload, m/s.
pub const PAYLOAD_SEPARATION_DV_MPS: f64 = 0.5;
/// Cosmetic payload radius, meters.
const PAYLOAD_RADIUS_M: f32 = 0.75;
/// Cosmetic payload height, meters.
const PAYLOAD_HEIGHT_M: f32 = 1.5;

/// Deployable payload still attached to the active vehicle.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct AttachedPayload {
    pub mass_kg: f64,
}

/// Marker on an independent payload entity after release.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeployedPayload;

/// Marker on the parent vehicle after its payload has left. It carries the
/// released mass so a relaunch can restore the attachment.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct PayloadDeployed {
    pub mass_kg: f64,
    /// Stage whose dry mass held the payload before release.
    pub stage_index: usize,
}

/// Pending deploy requests between the input and fixed-step schedules.
#[derive(Resource, Debug, Default)]
pub struct PayloadDeploymentQueue(pub Vec<Entity>);

/// Emitted once per release for presentation and telemetry.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadDeployedEvent {
    pub rocket: Entity,
    pub payload: Entity,
}

/// Queue one request for each vehicle with an attached payload when the bound
/// deploy action is pressed. Input never mutates physics.
pub fn handle_payload_deployment_input(
    keyboard: Res<ButtonInput<KeyCode>>,
    bindings: Res<FlightBindings>,
    mut queue: ResMut<PayloadDeploymentQueue>,
    rockets: Query<Entity, (With<AttachedPayload>, Without<PayloadDeployed>)>,
) {
    if !keyboard.just_pressed(bindings.key(FlightAction::DeployPayload)) {
        return;
    }
    for entity in rockets.iter() {
        queue.0.push(entity);
    }
}

/// Spawn one independent payload and remove its mass from the active stack.
#[expect(
    clippy::type_complexity,
    reason = "The release transaction needs the cohesive parent state in one query."
)]
pub fn apply_payload_deployments(
    mut queue: ResMut<PayloadDeploymentQueue>,
    mut commands: Commands,
    mut mission: Option<ResMut<RocketMissionRuntime>>,
    mut events: MessageWriter<PayloadDeployedEvent>,
    mut rockets: Query<(
        Entity,
        &mut RocketPhysicsState,
        &mut RocketPropulsion,
        &RocketPlanetBinding,
        &AttachedPayload,
        Option<&RocketGeometry>,
    )>,
) {
    let requests = std::mem::take(&mut queue.0);
    for entity in requests {
        let Ok((_, mut rocket, mut propulsion, binding, attached, geometry)) =
            rockets.get_mut(entity)
        else {
            continue;
        };
        if attached.mass_kg <= 0.0 {
            continue;
        }
        let stack_height_m = geometry.map_or(0.0, |geometry| f64::from(geometry.height_m));
        let release_offset_body_m =
            DVec3::Y * (stack_height_m * 0.5 + f64::from(PAYLOAD_HEIGHT_M) * 0.5);
        let payload_inertia_body = DMat3::from_diagonal(DVec3::splat(
            attached.mass_kg * f64::from(PAYLOAD_RADIUS_M).powi(2) * 0.4,
        ));
        let Some(payload_state) = released_payload_state(
            &rocket.dynamics,
            release_offset_body_m,
            DVec3::Y * PAYLOAD_SEPARATION_DV_MPS,
            attached.mass_kg,
            payload_inertia_body,
            DVec3::ZERO,
        ) else {
            continue;
        };

        // The payload is part of the stage dry mass, which is the single mass
        // authority for every recompute. A relaunch adds it back.
        let stage_index = propulsion.active_stage;
        if let Some(stage) = propulsion.vehicle.stages.get_mut(stage_index) {
            stage.dry_mass_kg = (stage.dry_mass_kg - attached.mass_kg as f32).max(1.0);
        }
        let geometry = geometry.copied().unwrap_or(RocketGeometry {
            radius_m: PAYLOAD_RADIUS_M,
            height_m: PAYLOAD_HEIGHT_M,
            lower_extent_y_m: -PAYLOAD_HEIGHT_M * 0.5,
        });
        rocket.refresh_attached_mass_properties(&propulsion, geometry, 0.0);

        let payload = commands
            .spawn((
                DeployedPayload,
                RocketPhysicsState {
                    dynamics: payload_state,
                },
                RocketGeometry {
                    radius_m: PAYLOAD_RADIUS_M,
                    height_m: PAYLOAD_HEIGHT_M,
                    lower_extent_y_m: -PAYLOAD_HEIGHT_M * 0.5,
                },
                ForceAccumulator::default(),
                TorqueAccumulator::default(),
                GravityAcceleration::default(),
                SpecificForceAcceleration::default(),
                PreContactVelocity::default(),
                RocketFlightConditions::default(),
                RocketPlanetBinding {
                    planet_name: binding.planet_name.clone(),
                },
            ))
            .id();

        commands
            .entity(entity)
            .remove::<AttachedPayload>()
            .insert(PayloadDeployed {
                mass_kg: attached.mass_kg,
                stage_index,
            });
        if let Some(mission) = mission.as_mut() {
            mission.record_payload_deployed();
        }
        events.write(PayloadDeployedEvent {
            rocket: entity,
            payload,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_component_carries_an_authoritative_mass() {
        let payload = AttachedPayload { mass_kg: 400.0 };
        assert_eq!(payload.mass_kg, 400.0);
    }

    #[test]
    fn deployment_queue_starts_empty() {
        let queue = PayloadDeploymentQueue::default();
        assert!(queue.0.is_empty());
    }
}
