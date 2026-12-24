//! Engine thrust, specific impulse, mass flow, propellant consumption, and
//! throttle envelopes.

use super::STANDARD_GRAVITY_MPS2;
use crate::domain::entities::rocket::{EngineState, RocketEngine, ThrustReference};
use crate::domain::math::DVec3;
use crate::domain::services::atmosphere::SEA_LEVEL_PRESSURE_PA;

/// Thrust from mass flow and specific impulse: `T = m_dot · Isp · g0`.
/// Non-finite or negative inputs fail closed to zero thrust.
pub fn thrust_from_isp(mass_flow_kg_s: f64, isp_s: f32) -> f64 {
    if !mass_flow_kg_s.is_finite() || mass_flow_kg_s < 0.0 || !isp_s.is_finite() || isp_s < 0.0 {
        return 0.0;
    }
    mass_flow_kg_s * isp_s as f64 * STANDARD_GRAVITY_MPS2
}

/// Mass flow for a given thrust and specific impulse: `m_dot = T / (Isp · g0)`.
/// Non-finite, negative, or zero-`Isp` inputs fail closed to zero mass flow.
pub fn mass_flow_from_thrust(thrust_n: f64, isp_s: f32) -> f64 {
    if !thrust_n.is_finite() || thrust_n < 0.0 || !isp_s.is_finite() || isp_s <= 0.0 {
        return 0.0;
    }
    thrust_n / (isp_s as f64 * STANDARD_GRAVITY_MPS2)
}

/// Select the effective specific impulse from ambient pressure, linearly
/// interpolating the configured sea-level and vacuum endpoints. With a fixed
/// nozzle mass flow, the pressure-thrust term is linear in back pressure.
pub fn selected_isp(isp_sea_level: f32, isp_vacuum: f32, ambient_pressure_pa: f64) -> f32 {
    if !ambient_pressure_pa.is_finite() {
        return 0.0;
    }
    let t = (1.0 - (ambient_pressure_pa / SEA_LEVEL_PRESSURE_PA).clamp(0.0, 1.0)) as f32;
    isp_sea_level + (isp_vacuum - isp_sea_level) * t
}

/// One engine's coherent operating point at a fixed throttle and back pressure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineOperatingPoint {
    pub specific_impulse_s: f32,
    pub mass_flow_kg_s: f64,
    pub thrust_n: f64,
}

impl EngineOperatingPoint {
    pub fn from_engine(engine: &RocketEngine, throttle: f32, ambient_pressure_pa: f64) -> Self {
        if !throttle.is_finite()
            || !ambient_pressure_pa.is_finite()
            || !engine.rated_thrust_kn.is_finite()
            || !engine.isp_sea_level.is_finite()
            || !engine.isp_vacuum.is_finite()
            || engine.rated_thrust_kn < 0.0
            || engine.isp_sea_level <= 0.0
            || engine.isp_vacuum <= 0.0
        {
            return Self {
                specific_impulse_s: 0.0,
                mass_flow_kg_s: 0.0,
                thrust_n: 0.0,
            };
        }
        let rated_thrust_n =
            engine.rated_thrust_kn as f64 * 1000.0 * throttle.clamp(0.0, 1.0) as f64;
        let rated_isp_s = match engine.thrust_reference {
            ThrustReference::SeaLevel => engine.isp_sea_level,
            ThrustReference::Vacuum => engine.isp_vacuum,
        };
        let mass_flow_kg_s = mass_flow_from_thrust(rated_thrust_n, rated_isp_s);
        let specific_impulse_s =
            selected_isp(engine.isp_sea_level, engine.isp_vacuum, ambient_pressure_pa);
        Self {
            specific_impulse_s,
            mass_flow_kg_s,
            thrust_n: thrust_from_isp(mass_flow_kg_s, specific_impulse_s),
        }
    }
}

/// Full-throttle thrust at an ambient pressure. Fixed mass flow is derived from
/// the engine's declared rated-thrust endpoint; pressure-selected Isp then
/// determines force at every other ambient pressure.
pub fn engine_thrust_n(engine: &RocketEngine, throttle: f32, ambient_pressure_pa: f64) -> f64 {
    EngineOperatingPoint::from_engine(engine, throttle, ambient_pressure_pa).thrust_n
}

/// Result of one bounded propellant-consumption step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PropellantConsumption {
    /// Propellant left after the step, kg.
    pub remaining_kg: f64,
    /// Propellant actually consumed during the step, kg.
    pub consumed_kg: f64,
}

/// Consume propellant at the given mass flow for `dt` seconds. Consumption
/// never exceeds the available propellant.
pub fn consume_propellant(
    propellant_kg: f64,
    mass_flow_kg_s: f64,
    dt: f64,
) -> PropellantConsumption {
    if !propellant_kg.is_finite() || propellant_kg <= 0.0 {
        return PropellantConsumption {
            remaining_kg: 0.0,
            consumed_kg: 0.0,
        };
    }
    if !mass_flow_kg_s.is_finite() || mass_flow_kg_s <= 0.0 || !dt.is_finite() || dt <= 0.0 {
        // Invalid or non-positive flow/duration cannot create or consume
        // propellant; hold the existing inventory.
        return PropellantConsumption {
            remaining_kg: propellant_kg,
            consumed_kg: 0.0,
        };
    }
    let remaining_kg = (propellant_kg - mass_flow_kg_s * dt).max(0.0);
    PropellantConsumption {
        remaining_kg,
        consumed_kg: propellant_kg - remaining_kg,
    }
}

/// Duration for which a stage can actually produce thrust during one fixed
/// step. A nearly empty tank cannot deliver a full-step impulse.
pub fn burn_duration_s(propellant_kg: f64, mass_flow_kg_s: f64, dt: f64) -> f64 {
    if !propellant_kg.is_finite()
        || !mass_flow_kg_s.is_finite()
        || !dt.is_finite()
        || propellant_kg <= 0.0
        || mass_flow_kg_s <= 0.0
        || dt <= 0.0
    {
        return 0.0;
    }
    (propellant_kg / mass_flow_kg_s).min(dt)
}

/// Clamp a commanded throttle to a per-engine throttle range and then to the
/// physical 0..1 band. A zero (or negative) command means "engine off" and
/// stays zero — otherwise an engine with a positive minimum throttle could
/// never be shut down.
pub fn clamp_throttle_range(cmd: f32, throttle_min: f32, throttle_max: f32) -> f32 {
    if !cmd.is_finite() || !throttle_min.is_finite() || !throttle_max.is_finite() {
        return 0.0;
    }
    if cmd <= 0.0 {
        return 0.0;
    }
    cmd.clamp(
        throttle_min.clamp(0.0, 1.0),
        throttle_max.clamp(throttle_min.min(1.0), 1.0),
    )
}

/// Commanded-throttle envelope shared by every engine in a stage: the command
/// must be valid for each engine individually, so the stage envelope is the
/// intersection (highest lower bound, lowest upper bound).
pub fn stage_throttle_envelope(engines: &[RocketEngine]) -> (f32, f32) {
    let Some(first) = engines.first() else {
        return (0.0, 1.0);
    };
    (
        engines
            .iter()
            .map(|e| e.throttle_min)
            .fold(first.throttle_min, f32::max),
        engines
            .iter()
            .map(|e| e.throttle_max)
            .fold(first.throttle_max, f32::min),
    )
}

/// Total running-engine thrust (body frame) for the active stage at a throttle,
/// honoring per-engine ISP selection by ambient pressure. Only engines in
/// [`EngineState::Running`] contribute — every thrust consumer routes through
/// here so shutdown state is respected consistently everywhere.
pub fn stage_thrust_body(
    engines: &[RocketEngine],
    throttle: f32,
    ambient_pressure_pa: f64,
) -> (DVec3, f64) {
    if !throttle.is_finite() || !ambient_pressure_pa.is_finite() {
        return (DVec3::ZERO, 0.0);
    }
    let throttle = throttle.clamp(0.0, 1.0);
    let mut force = DVec3::ZERO;
    let mut mass_flow = 0.0;
    for engine in engines {
        if engine.state != EngineState::Running {
            continue;
        }
        let axis = engine.thrust_axis.as_dvec3();
        if !axis.is_finite() || axis.length_squared() <= 1e-12 {
            continue;
        }
        let point = EngineOperatingPoint::from_engine(engine, throttle, ambient_pressure_pa);
        force += axis * point.thrust_n;
        mass_flow += point.mass_flow_kg_s;
    }
    (force, mass_flow)
}

/// Number of engines in the active stage selected for the current burn.
/// `None` means the complete stage, preserving nominal ascent behavior. The
/// catalog lists the center engine first and the ring in opposite pairs, so any
/// odd selected count (3, 5, 7) remains axisymmetric.
pub fn engine_subset(engines: &[RocketEngine], active_count: Option<u32>) -> &[RocketEngine] {
    let count = active_count
        .map(|count| count as usize)
        .unwrap_or(engines.len())
        .min(engines.len());
    &engines[..count]
}

/// Maximum thrust available to guidance before an engine is commanded to run.
/// Off engines with remaining ignition budget are startable; terminally
/// depleted engines are not. This is a planning capability only: physical
/// force, torque, and mass flow must continue to use [`stage_thrust_body`].
pub fn stage_available_thrust_body(
    engines: &[RocketEngine],
    throttle: f32,
    ambient_pressure_pa: f64,
) -> (DVec3, f64) {
    if !throttle.is_finite() || !ambient_pressure_pa.is_finite() {
        return (DVec3::ZERO, 0.0);
    }
    let throttle = throttle.clamp(0.0, 1.0);
    let mut force = DVec3::ZERO;
    let mut mass_flow = 0.0;
    for engine in engines {
        let startable = match engine.state {
            EngineState::Running => true,
            EngineState::Off => engine.ignition_count < engine.max_ignitions,
            EngineState::Depleted => false,
        };
        if !startable {
            continue;
        }
        let axis = engine.thrust_axis.as_dvec3();
        if !axis.is_finite() || axis.length_squared() <= 1e-12 {
            continue;
        }
        let point = EngineOperatingPoint::from_engine(engine, throttle, ambient_pressure_pa);
        force += axis * point.thrust_n;
        mass_flow += point.mass_flow_kg_s;
    }
    (force, mass_flow)
}
