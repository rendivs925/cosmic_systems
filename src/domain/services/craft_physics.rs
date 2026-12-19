use crate::domain::entities::craft::Craft;
use crate::domain::services::vacuum_physics::{lift_force, parametric_gain_active, zpe_power};

#[derive(Debug, Clone)]
pub struct CraftPhysicsState {
    pub lift_force: f32,
    pub zpe_kilowatts: f32,
    pub net_energy_mj: f32,
    pub parametric_gain: bool,
    pub net_accel: f32,
    pub vertical_velocity: f32,
    pub vertical_position: f32,
}

impl Default for CraftPhysicsState {
    fn default() -> Self {
        Self {
            lift_force: 0.0,
            zpe_kilowatts: 0.0,
            net_energy_mj: 0.0,
            parametric_gain: false,
            net_accel: 0.0,
            vertical_velocity: 0.0,
            vertical_position: 5.0,
        }
    }
}

const GRAVITY: f32 = 0.29;

/// Lift at the current duty cycle. Delegates to the single vacuum-physics
/// authority so craft flight and the education panel cannot diverge.
pub fn calculate_lift(dc: f32) -> f32 {
    lift_force(dc)
}

/// ZPE power at the current pulse/duty cycle. Delegates to the single
/// vacuum-physics authority so craft flight and the education panel cannot
/// diverge.
pub fn calculate_zpe(pulse: f32, dc: f32) -> f32 {
    zpe_power(pulse, dc)
}

pub fn compute_physics(craft: &Craft, state: &mut CraftPhysicsState, dc: f32, pulse: f32, dt: f32) {
    state.lift_force = calculate_lift(dc);
    state.zpe_kilowatts = calculate_zpe(pulse, dc);
    state.parametric_gain = parametric_gain_active(pulse);

    let net_vertical = state.lift_force - craft.weight_kilonewtons;
    state.net_accel = net_vertical / craft.mass_tonnes - GRAVITY;

    state.vertical_velocity += state.net_accel * dt;
    state.vertical_position += state.vertical_velocity * dt;
    state.net_energy_mj += state.zpe_kilowatts * dt / 1000.0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::vacuum_physics;

    #[test]
    fn craft_helpers_match_the_single_vacuum_physics_authority() {
        for dc in [-0.5, 0.0, 0.38, 1.0, 2.0, f32::NAN] {
            let lift = calculate_lift(dc);
            assert_eq!(lift, vacuum_physics::lift_force(dc));
            assert!(!lift.is_nan(), "lift must not become NaN for dc={dc}");
        }
        for pulse in [-0.5, 0.0, 0.42, 0.5, 1.0, 2.0, f32::NAN] {
            for dc in [-0.5, 0.0, 0.38, 1.0, 2.0, f32::NAN] {
                assert_eq!(
                    calculate_zpe(pulse, dc),
                    vacuum_physics::zpe_power(pulse, dc)
                );
            }
        }
    }
}
