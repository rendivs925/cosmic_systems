//! Deployable payload attachment and release.
//!
//! The domain owns the release handoff ([`released_payload_state`]) and the
//! compiled vehicle owns the payload mass. This adapter only turns the player's
//! deploy action into an independent f64 entity, removes the mass from the
//! active stack, and records the mission objective.

use super::components::{
    AblationState, ForceAccumulator, GravityAcceleration, PreContactVelocity,
    RocketFlightConditions, RocketGeometry, RocketPhysicsState, RocketPlanetBinding,
    RocketPropulsion, SpecificForceAcceleration, TorqueAccumulator,
};
use super::input::FlightBindings;
use super::mission::RocketMissionRuntime;
use crate::domain::game::flight_bindings::FlightAction;
use crate::domain::math::{DMat3, DVec3};
use crate::domain::services::rocket_dynamics::{
    attached_payload_center_body_m, released_payload_state,
};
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
        Option<&AblationState>,
    )>,
) {
    let requests = std::mem::take(&mut queue.0);
    for entity in requests {
        let Ok((_, mut rocket, mut propulsion, binding, attached, geometry, ablation)) =
            rockets.get_mut(entity)
        else {
            continue;
        };
        if attached.mass_kg <= 0.0 {
            continue;
        }
        let stack_height_m = geometry.map_or(0.0, |geometry| f64::from(geometry.height_m));
        // Release from the same attached-payload axial station the inertia and
        // center-of-mass model assigns the nose hardware, not the stack top.
        let release_offset_body_m = attached_payload_center_body_m(stack_height_m);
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
        rocket.refresh_attached_mass_properties(
            &propulsion,
            geometry,
            ablation.map_or(0.0, |state| state.mass_loss_kg),
        );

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
    use crate::domain::entities::rocket::Rocket;
    use crate::domain::math::DQuat;
    use crate::domain::services::rocket_dynamics::RocketDynamicsState;
    use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
    use bevy::input::ButtonInput;

    fn deployment_app() -> (App, Entity, f32) {
        let mut app = App::new();
        app.add_message::<PayloadDeployedEvent>();
        app.init_resource::<PayloadDeploymentQueue>();
        app.add_systems(Update, apply_payload_deployments);

        let rocket = Rocket::falcon9_test_fixture();
        let original_dry_mass_kg = rocket.stages[0].dry_mass_kg;
        let entity = app
            .world_mut()
            .spawn((
                RocketPhysicsState {
                    dynamics: RocketDynamicsState::new(
                        DVec3::X * 7_000_000.0,
                        DVec3::ZERO,
                        DQuat::IDENTITY,
                        1_000.0,
                        DMat3::IDENTITY,
                        DVec3::ZERO,
                    ),
                },
                RocketPropulsion::for_fresh_flight(rocket, 0.0, 0.0),
                RocketPlanetBinding {
                    planet_name: CelestialBodyId::earth(),
                },
                AttachedPayload { mass_kg: 400.0 },
                RocketGeometry {
                    radius_m: 1.85,
                    height_m: 70.0,
                    lower_extent_y_m: -35.0,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<PayloadDeploymentQueue>()
            .0
            .push(entity);
        (app, entity, original_dry_mass_kg)
    }

    #[test]
    fn deployment_spawns_an_independent_payload_and_reduces_stage_mass() {
        let (mut app, parent, original_dry_mass_kg) = deployment_app();
        app.update();

        assert!(app.world().get::<AttachedPayload>(parent).is_none());
        assert!(app.world().get::<PayloadDeployed>(parent).is_some());
        let propulsion = app.world().get::<RocketPropulsion>(parent).unwrap();
        assert!(
            (propulsion.vehicle.stages[0].dry_mass_kg - (original_dry_mass_kg - 400.0)).abs()
                < 1.0e-3,
            "the released payload must leave the stage dry mass"
        );

        let mut query = app
            .world_mut()
            .query_filtered::<Entity, With<DeployedPayload>>();
        let payloads: Vec<Entity> = query.iter(app.world()).collect();
        assert_eq!(payloads.len(), 1, "exactly one independent payload");
        let payload_state = app.world().get::<RocketPhysicsState>(payloads[0]).unwrap();
        assert!((payload_state.dynamics.mass_kg - 400.0).abs() < 1.0e-9);
        assert!(
            payload_state.dynamics.velocity_mps.length() >= PAYLOAD_SEPARATION_DV_MPS,
            "the payload must inherit the parent motion plus the separation impulse"
        );
        assert!(app
            .world()
            .get::<RocketPlanetBinding>(payloads[0])
            .is_some());
    }

    #[test]
    fn payload_release_starts_at_the_shared_attached_payload_station_with_lever_velocity() {
        let (mut app, parent, _) = deployment_app();
        let geometry = *app.world().get::<RocketGeometry>(parent).unwrap();
        let orientation = DQuat::from_rotation_z(0.4);
        let angular_velocity_radps = DVec3::new(0.1, 0.05, -0.2);
        let position_m = DVec3::new(7_000_000.0, 100.0, -50.0);
        let velocity_mps = DVec3::new(10.0, 20.0, 30.0);
        {
            let mut state = app
                .world_mut()
                .get_mut::<RocketPhysicsState>(parent)
                .expect("fixture has parent dynamics");
            state.dynamics.position_m = position_m;
            state.dynamics.velocity_mps = velocity_mps;
            state.dynamics.orientation = orientation;
            state.dynamics.angular_velocity_radps = angular_velocity_radps;
        }
        let parent_dynamics = app
            .world()
            .get::<RocketPhysicsState>(parent)
            .unwrap()
            .dynamics;
        let expected_offset = attached_payload_center_body_m(f64::from(geometry.height_m));
        let payload_mass_kg = 400.0;
        let payload_inertia_body = DMat3::from_diagonal(DVec3::splat(
            payload_mass_kg * f64::from(PAYLOAD_RADIUS_M).powi(2) * 0.4,
        ));
        let expected = released_payload_state(
            &parent_dynamics,
            expected_offset,
            DVec3::Y * PAYLOAD_SEPARATION_DV_MPS,
            payload_mass_kg,
            payload_inertia_body,
            DVec3::ZERO,
        )
        .expect("valid release state");
        app.update();

        let mut query = app
            .world_mut()
            .query_filtered::<Entity, With<DeployedPayload>>();
        let payloads: Vec<Entity> = query.iter(app.world()).collect();
        assert_eq!(payloads.len(), 1, "exactly one independent payload");
        let state = app
            .world()
            .get::<RocketPhysicsState>(payloads[0])
            .unwrap()
            .dynamics;
        assert!(
            (state.position_m - expected.position_m).length() < 1.0e-9,
            "payload must spawn at the shared attached-payload station: {:?} vs {:?}",
            state.position_m,
            expected.position_m
        );
        assert!(
            (state.velocity_mps - expected.velocity_mps).length() < 1.0e-9,
            "payload must inherit the rotational lever velocity at that station: {:?} vs {:?}",
            state.velocity_mps,
            expected.velocity_mps
        );
        assert!(
            (expected_offset.y - 0.4 * f64::from(geometry.height_m)).abs() < 1.0e-9,
            "station must be the shared 0.4 * stack-height model"
        );
        // The old stack-top formula (0.5 * height + half payload height) is
        // several metres above the attached-payload mass-model station.
        let old_offset =
            DVec3::Y * (f64::from(geometry.height_m) * 0.5 + f64::from(PAYLOAD_HEIGHT_M) * 0.5);
        let old_position = parent_dynamics.position_m + parent_dynamics.orientation * old_offset;
        assert!(
            (state.position_m - old_position).length() > 1.0,
            "payload must not jump to the old stack-top release station"
        );
    }

    #[test]
    fn deploy_input_queues_one_request_and_skips_an_already_deployed_vehicle() {
        let mut app = App::new();
        app.init_resource::<PayloadDeploymentQueue>();
        app.insert_resource(FlightBindings::default());
        app.insert_resource(ButtonInput::<KeyCode>::default());
        app.add_systems(Update, handle_payload_deployment_input);

        let attached = app
            .world_mut()
            .spawn(AttachedPayload { mass_kg: 400.0 })
            .id();
        let deployed = app
            .world_mut()
            .spawn((
                AttachedPayload { mass_kg: 400.0 },
                PayloadDeployed {
                    mass_kg: 400.0,
                    stage_index: 0,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyP);
        app.update();

        let queue = &app.world().resource::<PayloadDeploymentQueue>().0;
        assert_eq!(queue, &vec![attached]);
        assert!(!queue.contains(&deployed));
    }

    #[test]
    fn payload_component_carries_an_authoritative_mass() {
        let payload = AttachedPayload { mass_kg: 400.0 };
        assert_eq!(payload.mass_kg, 400.0);
    }

    #[test]
    fn payload_release_preserves_ablated_mass_loss_in_vehicle_properties() {
        let (mut app, entity, _) = deployment_app();
        let geometry = *app
            .world()
            .get::<RocketGeometry>(entity)
            .expect("fixture has geometry");
        app.world_mut().entity_mut(entity).insert(AblationState {
            mass_loss_kg: 50.0,
            ..AblationState::default()
        });
        let mut expected_propulsion = app
            .world()
            .get::<RocketPropulsion>(entity)
            .expect("fixture has propulsion")
            .clone();
        expected_propulsion.vehicle.stages[0].dry_mass_kg -= 400.0;
        let expected_mass_kg = expected_propulsion.mass_properties(geometry, 50.0).mass_kg;

        app.update();

        let rocket = app
            .world()
            .get::<RocketPhysicsState>(entity)
            .expect("parent keeps its state");
        assert!(
            (rocket.dynamics.mass_kg - expected_mass_kg).abs() < 1.0e-3,
            "payload release must retain the 50 kg ablation loss: got {}, expected {expected_mass_kg}",
            rocket.dynamics.mass_kg
        );
    }

    #[test]
    fn deployment_queue_starts_empty() {
        let queue = PayloadDeploymentQueue::default();
        assert!(queue.0.is_empty());
    }
}
