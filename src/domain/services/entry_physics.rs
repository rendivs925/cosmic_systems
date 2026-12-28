//! Pure entry, descent, and landing physics models.
//!
//! These functions are the single authority for plasma blackout, retro-
//! propulsion effectiveness, and parachute deployment sequencing. Bevy
//! systems in `bevy_adapters::rocket::entry` adapt them into ECS execution;
//! they never re-implement the math here (AGENTS.md sections 19 and 50).
//!
//! ## Models
//!
//! - Plasma electron density: empirical fit `n_e = C·ρ·v³`. Comms blackout
//!   when `n_e` exceeds the critical density of the comms carrier frequency
//!   (`n_e > n_crit` ⇔ plasma frequency above the carrier). The historical
//!   coefficient is preserved; recalibration is a config task, not a code
//!   change.
//! - Supersonic retro-propulsion: DLR-style base-pressure correlation. The
//!   effective-thrust multiplier decreases monotonically with Mach above the
//!   threshold and clamps at [`MIN_RETRO_EFFECTIVENESS`]. It applies only when
//!   the plume faces the freestream
//!   ([`retro_propulsion_plume_faces_freestream`]); an ascent thrusting along
//!   its velocity keeps full thrust.
//! - Parachutes: drogue mortar-deploy gated on Mach/altitude AND a descent
//!   direction (deployment into an ascending airstream would destroy the
//!   canopy), reefed inflation over `reef_time_s`, main gated on altitude
//!   after the drogue is fully inflated.

/// Empirical coefficient of the electron-density fit `n_e = C·ρ·v³`
/// (historical value preserved from the original inline model).
pub const PLASMA_DENSITY_COEFFICIENT_M3: f64 = 1e-4;

/// Floor of the retro-propulsion thrust effectiveness correlation.
///
/// With the current Earth defaults (`base_pressure_coefficient = 0.1` and the
/// Mach-excess cap of 5) the linear term saturates at effectiveness `0.5`
/// before this floor is reached; the floor is a guard for alternative
/// coefficients, not the active default. Replacing this correlation requires a
/// cited plume-freestream dataset and is tracked as an open source gap in
/// `docs/scientific_correctness_audit.md` (SC-79).
pub const MIN_RETRO_EFFECTIVENESS: f64 = 0.1;

/// Maximum Mach excess over the threshold used by the base-pressure fit.
pub const MAX_RETRO_MACH_EXCESS: f64 = 5.0;

/// Entry velocity (m/s) above which the Tauber-Sutton radiative term is
/// significant — the ~10 km/s lunar-return regime of the spec scenario
/// "lunar return radiative dominance".
pub const RADIATIVE_ENTRY_THRESHOLD_MPS: f64 = 10_000.0;

/// Stagnation-point convective heat flux: Sutton-Graves
/// `q_dot = k · sqrt(ρ / R_nose) · v³` [W/m²].
///
/// `k` is the body-calibrated convective coefficient. The flux scales as
/// `1/√R_nose`, so a blunter (larger) nose sees less heat — the spec scenario
/// "nose radius effect".
pub fn convective_heat_flux_w_m2(
    convective_coefficient: f64,
    density_kg_m3: f64,
    nose_radius_m: f64,
    velocity_mps: f64,
) -> f64 {
    if !convective_coefficient.is_finite()
        || !density_kg_m3.is_finite()
        || !nose_radius_m.is_finite()
        || !velocity_mps.is_finite()
        || nose_radius_m <= 0.0
        || density_kg_m3 <= 0.0
        || velocity_mps <= 0.0
    {
        return 0.0;
    }
    let flux =
        convective_coefficient * (density_kg_m3 / nose_radius_m).sqrt() * velocity_mps.powi(3);
    if flux.is_finite() {
        flux
    } else {
        0.0
    }
}

/// Radiative heat flux (W/m²) via the Tauber-Sutton approximation. Zero below
/// the entry-interface velocity (the ~10 km/s lunar-return regime), then
/// `k_r · ρ · v⁸ / 1e24`. Above that velocity it becomes comparable to, then
/// exceeds, the convective term for large bodies.
pub fn radiative_heat_flux_w_m2(
    radiative_coefficient: f64,
    density_kg_m3: f64,
    velocity_mps: f64,
) -> f64 {
    if !radiative_coefficient.is_finite()
        || !density_kg_m3.is_finite()
        || !velocity_mps.is_finite()
        || velocity_mps <= RADIATIVE_ENTRY_THRESHOLD_MPS
        || density_kg_m3 <= 0.0
    {
        return 0.0;
    }
    let flux = radiative_coefficient * density_kg_m3 * velocity_mps.powi(8) / 1e24;
    if flux.is_finite() {
        flux
    } else {
        0.0
    }
}

/// Ablative TPS recession rate `dr/dt = q_dot / (ρ_tps · H_abl)` [m/s].
/// `q_dot` is the heat flux the surface absorbs, `ρ_tps` the TPS density, and
/// `H_abl` the heat of ablation.
pub fn tps_recession_rate_mps(
    total_heat_flux_w_m2: f64,
    tps_density_kg_m3: f64,
    heat_of_ablation_j_kg: f64,
) -> f64 {
    if !total_heat_flux_w_m2.is_finite()
        || !tps_density_kg_m3.is_finite()
        || !heat_of_ablation_j_kg.is_finite()
        || total_heat_flux_w_m2 <= 0.0
        || tps_density_kg_m3 <= 0.0
        || heat_of_ablation_j_kg <= 0.0
    {
        return 0.0;
    }
    let rate = total_heat_flux_w_m2 / (tps_density_kg_m3 * heat_of_ablation_j_kg);
    if rate.is_finite() {
        rate
    } else {
        0.0
    }
}

/// Advances an ablative layer by one fixed step without consuming material
/// beyond the configured physical thickness. Returns the actual recession
/// during the step in meters.
pub fn capped_tps_recession_m(
    recession_rate_mps: f64,
    timestep_s: f64,
    thickness_remaining_m: f64,
) -> f64 {
    if !recession_rate_mps.is_finite()
        || !timestep_s.is_finite()
        || !thickness_remaining_m.is_finite()
        || recession_rate_mps <= 0.0
        || timestep_s <= 0.0
        || thickness_remaining_m <= 0.0
    {
        return 0.0;
    }
    let allowed = recession_rate_mps * timestep_s;
    if allowed.is_finite() {
        allowed.min(thickness_remaining_m)
    } else {
        thickness_remaining_m
    }
}

/// Mass removed from a circular TPS cap during a recession step. The cap area
/// is evaluated at the midpoint nose radius so a changing bluntness does not
/// make the fixed-step result depend on which endpoint is sampled.
pub fn tps_mass_loss_kg(
    tps_density_kg_m3: f64,
    nose_radius_before_m: f64,
    recession_m: f64,
) -> f64 {
    if !tps_density_kg_m3.is_finite()
        || !nose_radius_before_m.is_finite()
        || !recession_m.is_finite()
        || tps_density_kg_m3 <= 0.0
        || nose_radius_before_m <= 0.0
        || recession_m <= 0.0
    {
        return 0.0;
    }
    let mean_radius_m = nose_radius_before_m + recession_m * 0.5;
    let mass_kg = std::f64::consts::PI * mean_radius_m.powi(2) * recession_m * tps_density_kg_m3;
    if mass_kg.is_finite() {
        mass_kg
    } else {
        0.0
    }
}

/// Electron density from the empirical fit `n_e = C·ρ·v³` [1/m³].
pub fn electron_density_m3(density_kg_m3: f64, velocity_mps: f64) -> f64 {
    if !density_kg_m3.is_finite() || !velocity_mps.is_finite() {
        return 0.0;
    }
    let density = PLASMA_DENSITY_COEFFICIENT_M3 * density_kg_m3 * velocity_mps.powi(3);
    if density.is_finite() {
        density
    } else {
        0.0
    }
}

/// Comms blackout is active when the electron density exceeds the critical
/// density for the comms carrier frequency. Non-finite states never assert a
/// blackout.
pub fn comms_blackout_active(electron_density_m3: f64, critical_density_m3: f64) -> bool {
    electron_density_m3.is_finite()
        && critical_density_m3.is_finite()
        && electron_density_m3 > critical_density_m3
}

/// Elementary charge, coulombs (CODATA 2018).
pub const ELEMENTARY_CHARGE_C: f64 = 1.602_176_634e-19;
/// Electron rest mass, kilograms (CODATA 2018).
pub const ELECTRON_MASS_KG: f64 = 9.109_383_701_5e-31;
/// Vacuum permittivity, farads per metre (CODATA 2018).
pub const VACUUM_PERMITTIVITY_F_M: f64 = 8.854_187_812_8e-12;

/// Critical electron density at which the plasma frequency equals the comms
/// carrier frequency, m⁻³.
///
/// The plasma frequency is `ω_p = sqrt(n e² / (ε₀ m_e))`. Setting
/// `ω_p = 2πf` and solving for `n` gives
/// `n_c = ε₀ m_e (2πf)² / e²`. The carrier frequency is therefore the
/// authority; a separately stored density can silently disagree with it.
pub fn critical_electron_density_m3(frequency_hz: f64) -> f64 {
    if !frequency_hz.is_finite() || frequency_hz <= 0.0 {
        return f64::INFINITY;
    }
    let angular_frequency = std::f64::consts::TAU * frequency_hz;
    VACUUM_PERMITTIVITY_F_M * ELECTRON_MASS_KG * angular_frequency * angular_frequency
        / (ELEMENTARY_CHARGE_C * ELEMENTARY_CHARGE_C)
}

/// Retro-propulsion thrust effectiveness multiplier from the DLR base-
/// pressure correlation shape: 1.0 at or below the Mach threshold, then
/// decreasing linearly in the Mach excess, clamped at
/// [`MIN_RETRO_EFFECTIVENESS`]. Monotonically non-increasing in Mach.
pub fn retro_propulsion_effectiveness(
    mach: f64,
    mach_threshold: f64,
    base_pressure_coefficient: f64,
) -> f64 {
    if !mach.is_finite()
        || mach < 0.0
        || !mach_threshold.is_finite()
        || mach_threshold < 0.0
        || !base_pressure_coefficient.is_finite()
        || base_pressure_coefficient < 0.0
    {
        return 0.0;
    }
    if mach <= mach_threshold {
        return 1.0;
    }
    let mach_excess = (mach - mach_threshold).min(MAX_RETRO_MACH_EXCESS);
    let effectiveness =
        (1.0 - base_pressure_coefficient * mach_excess).max(MIN_RETRO_EFFECTIVENESS);
    if effectiveness.is_finite() {
        effectiveness
    } else {
        0.0
    }
}

/// Whether an engine plume faces the oncoming freestream.
///
/// [`retro_propulsion_effectiveness`] models base-pressure and plume-freestream
/// interaction, which exists when the exhaust is opposed to the air-relative
/// flow. A vehicle thrusting *along* its own velocity — every powered ascent —
/// has no such interaction, so the correlation must not reduce its thrust.
/// Both vectors must be expressed in the same frame; body or planet-inertial
/// are both valid, because the test is frame-independent.
pub fn retro_propulsion_plume_faces_freestream(
    thrust: crate::domain::math::DVec3,
    atmosphere_relative_velocity_mps: crate::domain::math::DVec3,
) -> bool {
    if !thrust.is_finite()
        || !atmosphere_relative_velocity_mps.is_finite()
        || thrust.length_squared() <= 0.0
        || atmosphere_relative_velocity_mps.length_squared() <= 0.0
    {
        return false;
    }
    thrust.dot(atmosphere_relative_velocity_mps) < 0.0
}

/// Deployment parameters for one canopy (mortar gate + reefing + drag area).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanopyConfig {
    /// Mach gate. The drogue always requires `mach <= deploy_mach`; the main
    /// canopy treats zero as no Mach gate and applies a positive value.
    pub deploy_mach: f64,
    pub deploy_altitude_m: f64,
    pub reef_time_s: f64,
    pub reef_cd: f64,
    pub full_cd: f64,
    pub reference_area_m2: f64,
}

impl CanopyConfig {
    /// Airless-body configuration whose deploy gates can never open.
    pub fn disabled() -> Self {
        Self {
            deploy_mach: 0.0,
            deploy_altitude_m: 0.0,
            reef_time_s: 0.0,
            reef_cd: 0.0,
            full_cd: 0.0,
            reference_area_m2: 0.0,
        }
    }
}

/// Full parachute deployment parameters mapped once from the per-body
/// `EntryPhysicsConfig` (single source; no duplicated constants here).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParachuteConfig {
    pub drogue: CanopyConfig,
    pub main: CanopyConfig,
}

impl ParachuteConfig {
    pub fn disabled() -> Self {
        Self {
            drogue: CanopyConfig::disabled(),
            main: CanopyConfig::disabled(),
        }
    }
}

/// Which canopy events occurred during one [`ParachuteDeploymentState::advance`]
/// step. Lets systems emit telemetry/log lines without re-deriving transitions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParachuteTransitions {
    pub drogue_deployed: bool,
    pub drogue_inflated: bool,
    pub main_deployed: bool,
    pub main_inflated: bool,
}

impl ParachuteTransitions {
    pub fn any(self) -> bool {
        self.drogue_deployed || self.drogue_inflated || self.main_deployed || self.main_inflated
    }
}

/// Deployment state machine for the drogue/main chute sequence. Pure data +
/// transition logic; the Bevy component wraps this struct.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ParachuteDeploymentState {
    pub drogue_deployed: bool,
    pub drogue_reefed: bool,
    pub drogue_fully_inflated: bool,
    pub drogue_timer_s: f64,
    pub main_deployed: bool,
    pub main_reefed: bool,
    pub main_fully_inflated: bool,
    pub main_timer_s: f64,
    /// Current summed drag area `Σ(Cd_i·A_i)` of all deployed canopies [m²].
    /// Drag is `0.5·ρ·v²` times this area, so a drogue still deployed while the
    /// main opens contributes alongside the main rather than being replaced.
    pub current_drag_area_m2: f64,
}

fn canopy_config_is_valid(config: &CanopyConfig) -> bool {
    config.deploy_mach.is_finite()
        && config.deploy_mach >= 0.0
        && config.deploy_altitude_m.is_finite()
        && config.deploy_altitude_m >= 0.0
        && config.reef_time_s.is_finite()
        && config.reef_time_s >= 0.0
        && config.reef_cd.is_finite()
        && config.reef_cd >= 0.0
        && config.full_cd.is_finite()
        && config.full_cd >= 0.0
        && config.reference_area_m2.is_finite()
        && config.reference_area_m2 >= 0.0
}

fn canopy_is_deployable(config: &CanopyConfig) -> bool {
    canopy_config_is_valid(config) && config.reference_area_m2 > 0.0 && config.full_cd > 0.0
}

fn parachute_config_is_valid(config: &ParachuteConfig) -> bool {
    canopy_config_is_valid(&config.drogue) && canopy_config_is_valid(&config.main)
}

impl ParachuteDeploymentState {
    fn refresh_drag_area_m2(&mut self, config: &ParachuteConfig) {
        let mut drag_area_m2 = 0.0;
        if self.drogue_deployed {
            let cd = if self.drogue_fully_inflated {
                config.drogue.full_cd
            } else {
                config.drogue.reef_cd
            };
            drag_area_m2 += cd * config.drogue.reference_area_m2;
        }
        if self.main_deployed {
            let cd = if self.main_fully_inflated {
                config.main.full_cd
            } else {
                config.main.reef_cd
            };
            drag_area_m2 += cd * config.main.reference_area_m2;
        }
        self.current_drag_area_m2 = if drag_area_m2.is_finite() && drag_area_m2 > 0.0 {
            drag_area_m2
        } else {
            0.0
        };
    }

    /// Advance the deployment sequence by `dt`. Deployment requires descent:
    /// `vertical_speed_mps < 0` along the local up direction (a mortar charge
    /// fired into an ascending airstream would collapse the canopy).
    /// Returns the transitions that occurred this step.
    pub fn advance(
        &mut self,
        config: &ParachuteConfig,
        altitude_m: f64,
        mach: f64,
        vertical_speed_mps: f64,
        dt: f64,
    ) -> ParachuteTransitions {
        let mut transitions = ParachuteTransitions::default();
        if !altitude_m.is_finite()
            || !mach.is_finite()
            || !vertical_speed_mps.is_finite()
            || !dt.is_finite()
            || dt <= 0.0
            || !parachute_config_is_valid(config)
        {
            return transitions;
        }
        if !self.drogue_deployed {
            let gate_open = canopy_is_deployable(&config.drogue)
                && vertical_speed_mps < 0.0
                && mach <= config.drogue.deploy_mach
                && altitude_m <= config.drogue.deploy_altitude_m;
            if gate_open {
                self.drogue_deployed = true;
                self.drogue_reefed = true;
                self.drogue_timer_s = 0.0;
                self.refresh_drag_area_m2(config);
                transitions.drogue_deployed = true;
            }
            return transitions;
        }

        // Reefed drogue inflation timer.
        if !self.drogue_fully_inflated {
            self.drogue_timer_s += dt;
            if self.drogue_timer_s >= config.drogue.reef_time_s {
                self.drogue_fully_inflated = true;
                self.drogue_reefed = false;
                self.refresh_drag_area_m2(config);
                transitions.drogue_inflated = true;
            }
            return transitions;
        }

        // Main deploys only after the drogue has fully inflated, and only into
        // a descending airstream; an optional positive main Mach gate is also
        // enforced.
        if !self.main_deployed
            && canopy_is_deployable(&config.main)
            && vertical_speed_mps < 0.0
            && (config.main.deploy_mach <= 0.0 || mach <= config.main.deploy_mach)
            && altitude_m <= config.main.deploy_altitude_m
        {
            self.main_deployed = true;
            self.main_reefed = true;
            self.main_timer_s = 0.0;
            self.refresh_drag_area_m2(config);
            transitions.main_deployed = true;
            return transitions;
        }

        // Reefed main inflation timer.
        if self.main_deployed && !self.main_fully_inflated {
            self.main_timer_s += dt;
            if self.main_timer_s >= config.main.reef_time_s {
                self.main_fully_inflated = true;
                self.main_reefed = false;
                self.refresh_drag_area_m2(config);
                transitions.main_inflated = true;
            }
        }
        transitions
    }

    /// Combined parachute drag magnitude [N] at the current flight condition.
    pub fn drag_force_n(&self, density_kg_m3: f64, speed_mps: f64) -> f64 {
        if !(self.drogue_deployed || self.main_deployed)
            || !density_kg_m3.is_finite()
            || !speed_mps.is_finite()
            || density_kg_m3 <= 0.0
            || speed_mps <= 0.0
            || !self.current_drag_area_m2.is_finite()
            || self.current_drag_area_m2 <= 0.0
        {
            return 0.0;
        }
        let force = 0.5 * density_kg_m3 * speed_mps * speed_mps * self.current_drag_area_m2;
        if force.is_finite() {
            force
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::math::DVec3;

    const CRITICAL_DENSITY_M3: f64 = 6.6e16;

    #[test]
    fn blackout_crossing_produces_exactly_start_and_stop() {
        // Sequence crossing up through the threshold then back down must
        // produce exactly two edge detections: start then stop.
        let mut active = false;
        let mut edges = Vec::new();
        let samples = [
            1e10,
            6.5e16,
            CRITICAL_DENSITY_M3 * 2.0,
            CRITICAL_DENSITY_M3 * 3.0,
            5e16,
            1e10,
        ];
        for n in samples {
            let now = comms_blackout_active(n, CRITICAL_DENSITY_M3);
            if now != active {
                edges.push(now);
                active = now;
            }
        }
        assert_eq!(edges, vec![true, false], "exactly one start and one stop");
    }

    #[test]
    fn critical_density_is_derived_from_the_carrier_frequency() {
        // 2.3 GHz is the catalogued comms carrier; the historical constant is
        // 6.6e16 m^-3. Deriving it from the frequency must reproduce that.
        let derived = critical_electron_density_m3(2.3e9);
        assert!(
            (derived - 6.6e16).abs() < 6.6e16 * 0.02,
            "2.3 GHz critical density {derived} disagrees with 6.6e16"
        );
        // A lower carrier needs a lower plasma density to black out.
        assert!(critical_electron_density_m3(1.0e9) < derived);
        assert!(critical_electron_density_m3(10.0e9) > derived);
        assert!(critical_electron_density_m3(0.0).is_infinite());
    }

    #[test]
    fn electron_density_follows_empirical_fit() {
        assert_eq!(
            electron_density_m3(0.02, 7000.0),
            1e-4 * 0.02 * 7000f64.powi(3)
        );
        assert_eq!(electron_density_m3(0.0, 7000.0), 0.0);
        assert_eq!(electron_density_m3(1.0, 0.0), 0.0);
    }

    #[test]
    fn retro_effectiveness_monotonic_decreasing_with_mach() {
        let threshold = 1.2;
        let coeff = 0.1;
        let mut previous = retro_propulsion_effectiveness(0.5, threshold, coeff);
        for mach in [0.8, 1.2, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0] {
            let current = retro_propulsion_effectiveness(mach, threshold, coeff);
            assert!(
                current <= previous,
                "effectiveness must not increase: {mach} → {current} > {previous}"
            );
            previous = current;
        }
    }

    #[test]
    fn retro_effectiveness_clamped_at_floor() {
        // A strong enough interaction reaches the floor within the excess cap.
        let eff = retro_propulsion_effectiveness(100.0, 1.2, 0.25);
        assert!((eff - MIN_RETRO_EFFECTIVENESS).abs() < 1e-12);
        assert!(retro_propulsion_effectiveness(50.0, 1.0, 0.5) >= MIN_RETRO_EFFECTIVENESS);
    }

    #[test]
    fn retro_plume_gate_requires_thrust_opposed_to_the_freestream() {
        // Powered ascent: the plume points along the velocity, so no
        // base-pressure interaction exists and the multiplier must stay 1.0.
        assert!(!retro_propulsion_plume_faces_freestream(
            DVec3::new(0.0, 900_000.0, 0.0),
            DVec3::new(0.0, 600.0, 0.0),
        ));
        // Retro burn while descending: thrust points against the velocity.
        assert!(retro_propulsion_plume_faces_freestream(
            DVec3::new(0.0, 900_000.0, 0.0),
            DVec3::new(0.0, -300.0, 0.0),
        ));
        // A plume exactly perpendicular to the flow is not opposed to it.
        assert!(!retro_propulsion_plume_faces_freestream(
            DVec3::new(0.0, -900_000.0, 0.0),
            DVec3::new(300.0, 0.0, 0.0),
        ));
        // Degenerate inputs cannot carry a plume-flow interaction.
        assert!(!retro_propulsion_plume_faces_freestream(
            DVec3::ZERO,
            DVec3::new(0.0, -300.0, 0.0),
        ));
        assert!(!retro_propulsion_plume_faces_freestream(
            DVec3::new(0.0, -900_000.0, 0.0),
            DVec3::ZERO,
        ));
    }

    #[test]
    fn retro_effectiveness_is_one_below_threshold() {
        assert_eq!(retro_propulsion_effectiveness(1.2, 1.2, 0.1), 1.0);
        assert_eq!(retro_propulsion_effectiveness(0.9, 1.2, 0.1), 1.0);
    }

    /// The Earth configuration is `threshold 1.2`, `coefficient 0.1`. The
    /// documented "about half thrust at Mach 9" comes from the Mach-excess
    /// clamp, not the 0.1 effectiveness floor: the excess saturates at 5, so
    /// everything above Mach 6.2 sits at 0.5. Recording it keeps the audit
    /// honest about which clamp is actually binding.
    #[test]
    fn earth_retro_effectiveness_floors_at_one_half_above_mach_six() {
        assert!((retro_propulsion_effectiveness(9.0, 1.2, 0.1) - 0.5).abs() < 1e-12);
        assert!((retro_propulsion_effectiveness(6.2, 1.2, 0.1) - 0.5).abs() < 1e-12);
        assert!((retro_propulsion_effectiveness(20.0, 1.2, 0.1) - 0.5).abs() < 1e-12);
        // Below the saturation Mach the correlation still varies.
        assert!((retro_propulsion_effectiveness(3.0, 1.2, 0.1) - 0.82).abs() < 1e-12);
        // A terminal burn at Mach 1.5 keeps nearly all of its thrust.
        assert!(retro_propulsion_effectiveness(1.5, 1.2, 0.1) > 0.95);
    }

    fn earth_config() -> ParachuteConfig {
        ParachuteConfig {
            drogue: CanopyConfig {
                deploy_mach: 2.5,
                deploy_altitude_m: 15_000.0,
                reef_time_s: 5.0,
                reef_cd: 0.5,
                full_cd: 1.2,
                reference_area_m2: 20.0,
            },
            main: CanopyConfig {
                deploy_mach: 0.0,
                deploy_altitude_m: 3_000.0,
                reef_time_s: 3.0,
                reef_cd: 0.8,
                full_cd: 2.2,
                reference_area_m2: 150.0,
            },
        }
    }

    #[test]
    fn drogue_requires_descent_direction() {
        let config = earth_config();
        let mut state = ParachuteDeploymentState::default();

        // Ascending through the gate: no deployment even inside Mach/altitude.
        let t = state.advance(&config, 14_000.0, 2.0, 200.0, 0.016);
        assert!(!state.drogue_deployed);
        assert!(!t.any());

        // Descending through the gate: deploys immediately.
        let t = state.advance(&config, 14_000.0, 2.0, -200.0, 0.016);
        assert!(state.drogue_deployed);
        assert!(t.drogue_deployed);
        assert!(state.drogue_reefed);
    }

    #[test]
    fn drogue_gate_respects_mach_and_altitude() {
        let config = earth_config();
        let mut state = ParachuteDeploymentState::default();
        // Too fast.
        state.advance(&config, 10_000.0, 3.0, -200.0, 0.016);
        assert!(!state.drogue_deployed);
        // Too high.
        state.advance(&config, 20_000.0, 2.0, -200.0, 0.016);
        assert!(!state.drogue_deployed);
        // Inside both gates.
        state.advance(&config, 10_000.0, 2.0, -200.0, 0.016);
        assert!(state.drogue_deployed);
    }

    #[test]
    fn reefing_timers_sequence_drogue_then_main() {
        let config = earth_config();
        let dt = 0.1;
        let mut state = ParachuteDeploymentState::default();

        state.advance(&config, 14_000.0, 2.0, -200.0, dt);
        assert!(
            (state.current_drag_area_m2 - config.drogue.reef_cd * config.drogue.reference_area_m2)
                .abs()
                < 1e-12
        );

        // Reef phase: no transitions while the timer runs (well short of the
        // 5 s reef time, immune to float drift).
        for _ in 0..40 {
            let t = state.advance(&config, 12_000.0, 1.5, -80.0, dt);
            assert!(!t.any(), "no transitions mid-reef");
        }
        // Inflation happens once reef_time elapses (drift-tolerant window).
        let mut inflated = false;
        for _ in 0..15 {
            if state
                .advance(&config, 12_000.0, 1.5, -80.0, dt)
                .drogue_inflated
            {
                inflated = true;
                break;
            }
        }
        assert!(inflated, "drogue must inflate after reef_time");
        assert!(
            (state.current_drag_area_m2 - config.drogue.full_cd * config.drogue.reference_area_m2)
                .abs()
                < 1e-12
        );

        // Above the main gate: nothing deploys.
        let t = state.advance(&config, 4_000.0, 0.8, -70.0, dt);
        assert!(!t.any());

        // Below the main gate: deploys reefed alongside the still-deployed drogue.
        let t = state.advance(&config, 2_500.0, 0.5, -60.0, dt);
        assert!(t.main_deployed);
        let expected_reefed_main = config.drogue.full_cd * config.drogue.reference_area_m2
            + config.main.reef_cd * config.main.reference_area_m2;
        assert!((state.current_drag_area_m2 - expected_reefed_main).abs() < 1e-12);

        // Main reef phase: quiet until its timer completes (3 s).
        for _ in 0..20 {
            let t = state.advance(&config, 2_000.0, 0.4, -55.0, dt);
            assert!(!t.any(), "no transitions during main reef");
        }
        let mut main_inflated = false;
        for _ in 0..15 {
            if state
                .advance(&config, 2_000.0, 0.4, -55.0, dt)
                .main_inflated
            {
                main_inflated = true;
                break;
            }
        }
        assert!(main_inflated, "main must inflate after reef_time");
        assert!(state.main_fully_inflated);
        let expected_full_main = config.drogue.full_cd * config.drogue.reference_area_m2
            + config.main.full_cd * config.main.reference_area_m2;
        assert!((state.current_drag_area_m2 - expected_full_main).abs() < 1e-12);
    }

    #[test]
    fn parachute_and_retro_helpers_fail_closed_on_invalid_inputs() {
        let config = earth_config();

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut state = ParachuteDeploymentState::default();
            assert!(!state.advance(&config, bad, 2.0, -200.0, 0.016).any());
            assert!(!state.drogue_deployed);
            assert!(!state.advance(&config, 14_000.0, bad, -200.0, 0.016).any());
            assert!(!state.drogue_deployed);
            assert!(!state.advance(&config, 14_000.0, 2.0, bad, 0.016).any());
            assert!(!state.drogue_deployed);
            assert!(!state.advance(&config, 14_000.0, 2.0, -200.0, bad).any());
            assert!(!state.drogue_deployed);

            assert_eq!(retro_propulsion_effectiveness(bad, 1.2, 0.1), 0.0);
            assert_eq!(retro_propulsion_effectiveness(9.0, bad, 0.1), 0.0);
            assert_eq!(retro_propulsion_effectiveness(9.0, 1.2, bad), 0.0);
            assert!(!retro_propulsion_plume_faces_freestream(
                DVec3::new(bad, -1.0, 0.0),
                DVec3::NEG_Y,
            ));
            assert!(!retro_propulsion_plume_faces_freestream(
                DVec3::NEG_Y,
                DVec3::new(bad, -1.0, 0.0),
            ));
        }
        assert_eq!(retro_propulsion_effectiveness(-1.0, 1.2, 0.1), 0.0);
        assert_eq!(retro_propulsion_effectiveness(9.0, -1.0, 0.1), 0.0);
        assert_eq!(retro_propulsion_effectiveness(9.0, 1.2, -0.1), 0.0);

        // A deployed drogue's timers are not advanced or poisoned by bad dt.
        let mut state = ParachuteDeploymentState::default();
        state.advance(&config, 14_000.0, 2.0, -200.0, 0.016);
        assert!(state.drogue_deployed);
        let timer_before = state.drogue_timer_s;
        assert!(!state.advance(&config, 12_000.0, 1.5, -80.0, f64::NAN).any());
        assert!(!state.advance(&config, 12_000.0, 1.5, -80.0, 0.0).any());
        assert!(!state.advance(&config, 12_000.0, 1.5, -80.0, -0.1).any());
        assert_eq!(state.drogue_timer_s, timer_before);

        // Corrupt canopies never deploy and a disabled config cannot trigger at
        // the surface even with zero Mach.
        for corrupt in [
            ParachuteConfig {
                drogue: CanopyConfig {
                    full_cd: f64::NAN,
                    ..config.drogue
                },
                ..config
            },
            ParachuteConfig {
                drogue: CanopyConfig {
                    deploy_altitude_m: f64::NAN,
                    ..config.drogue
                },
                ..config
            },
            ParachuteConfig {
                main: CanopyConfig {
                    reef_time_s: f64::INFINITY,
                    ..config.main
                },
                ..config
            },
        ] {
            let mut state = ParachuteDeploymentState::default();
            assert!(!state.advance(&corrupt, 14_000.0, 2.0, -200.0, 0.016).any());
            assert!(!state.drogue_deployed);
        }
        let disabled = ParachuteConfig::disabled();
        let mut state = ParachuteDeploymentState::default();
        assert!(!state.advance(&disabled, 0.0, 0.0, -10.0, 0.016).any());
        assert!(!state.drogue_deployed);
        assert_eq!(state.current_drag_area_m2, 0.0);
    }

    #[test]
    fn main_requires_descent_and_respects_a_positive_mach_gate() {
        let mut config = earth_config();
        let mut state = ParachuteDeploymentState::default();
        state.advance(&config, 14_000.0, 2.0, -200.0, 0.016);
        state.advance(&config, 12_000.0, 1.5, -80.0, 6.0);
        assert!(state.drogue_deployed && state.drogue_fully_inflated);
        assert!(!state.main_deployed);

        // Below the main altitude but ascending: no deployment.
        let t = state.advance(&config, 2_000.0, 0.5, 50.0, 0.016);
        assert!(!t.main_deployed);
        assert!(!state.main_deployed);

        // Descending inside the altitude gate: deploys.
        let t = state.advance(&config, 2_000.0, 0.5, -50.0, 0.016);
        assert!(t.main_deployed);
        assert!(state.main_deployed);

        // A positive main Mach gate must also be met.
        config.main.deploy_mach = 0.8;
        let mut gated = ParachuteDeploymentState::default();
        gated.advance(&config, 14_000.0, 2.0, -200.0, 0.016);
        gated.advance(&config, 12_000.0, 1.5, -80.0, 6.0);
        let t = gated.advance(&config, 2_000.0, 0.9, -50.0, 0.016);
        assert!(!t.main_deployed && !gated.main_deployed);
        let t = gated.advance(&config, 2_000.0, 0.7, -50.0, 0.016);
        assert!(t.main_deployed && gated.main_deployed);
    }

    #[test]
    fn disabled_config_never_deploys() {
        let config = ParachuteConfig::disabled();
        let mut state = ParachuteDeploymentState::default();
        let t = state.advance(&config, 100.0, 0.1, -10.0, 0.016);
        assert!(!state.drogue_deployed);
        assert!(!t.any());
        assert_eq!(state.drag_force_n(1.225, 50.0), 0.0);
    }

    #[test]
    fn drag_force_matches_q_cd_a() {
        let config = earth_config();
        let mut state = ParachuteDeploymentState::default();
        state.advance(&config, 14_000.0, 2.0, -200.0, 0.016);
        let expected =
            0.5 * 0.3 * 300.0_f64.powi(2) * config.drogue.reef_cd * config.drogue.reference_area_m2;
        assert!((state.drag_force_n(0.3, 300.0) - expected).abs() < 1e-6);
    }

    #[test]
    fn deployed_drogue_and_main_canopies_sum_their_drag() {
        let config = earth_config();
        let dt = 0.1;
        let mut state = ParachuteDeploymentState::default();

        // Fully inflate the drogue (5 s reef timer), then deploy and fully
        // inflate the main (3 s reef timer).
        for _ in 0..60 {
            state.advance(&config, 12_000.0, 1.5, -80.0, dt);
        }
        assert!(state.drogue_fully_inflated);
        let drogue_drag = config.drogue.full_cd * config.drogue.reference_area_m2;

        state.advance(&config, 2_500.0, 0.5, -60.0, dt);
        assert!(state.main_deployed);
        let reefed_main_drag = config.main.reef_cd * config.main.reference_area_m2;
        assert!(
            (state.drag_force_n(0.3, 50.0)
                - 0.5 * 0.3 * 50.0_f64.powi(2) * (drogue_drag + reefed_main_drag))
                .abs()
                < 1e-9,
            "reefed main must add to, not replace, deployed drogue drag"
        );

        for _ in 0..40 {
            state.advance(&config, 2_000.0, 0.4, -55.0, dt);
        }
        assert!(state.main_fully_inflated);
        let full_main_drag = config.main.full_cd * config.main.reference_area_m2;
        assert!(
            (state.drag_force_n(0.3, 50.0)
                - 0.5 * 0.3 * 50.0_f64.powi(2) * (drogue_drag + full_main_drag))
                .abs()
                < 1e-9,
            "inflated main must retain the drogue contribution"
        );
    }

    // -----------------------------------------------------------------------
    // Flight validation (spec: entry-physics "needs flight validation").
    // A synthetic descent profile is pushed through the heating/ablation
    // models to validate the physical ordering the spec calls out: heating
    // peaks at the high-drag region then decays as velocity drops; ablation
    // recedes a blunt nose which then reduces subsequent heating.
    // -----------------------------------------------------------------------

    const K_CONV: f64 = 2.0e-5;
    const NOSE_M: f64 = 0.5;

    /// Exponential tropospheric-style density from altitude (scale height ~
    /// 7.5 km), just realistic enough to shape the entry profile.
    fn density_at_alt(altitude_m: f64) -> f64 {
        1.2 * (-altitude_m / 7_500.0).exp()
    }

    #[test]
    fn reentry_convective_flux_peaks_at_high_drag_then_decays() {
        // Descent: altitude 90 km → 0, velocity 7 700 → 300 m/s (a capsule
        // bleeding energy), density rising exponentially. The Sutton-Graves
        // term ∝ sqrt(rho)·v³ must rise from near-zero at the top, peak in the
        // high-drag region, then decay as the vehicle slows.
        let mut flux = Vec::new();
        let mut alt = 90_000.0;
        let mut v = 7_700.0;

        for _ in 0..150 {
            flux.push(convective_heat_flux_w_m2(
                K_CONV,
                density_at_alt(alt),
                NOSE_M,
                v,
            ));
            // Descend and bleed energy (drag + gravity turn).
            alt = (alt - 800.0).max(0.0);
            v = (v - 55.0).max(300.0);
        }

        // The flux must be unimodal: a single interior peak (the high-drag
        // region) with a monotonic decay after it.
        let peak = flux
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .map(|(i, _)| i)
            .expect("flux vector non-empty");
        assert!(
            peak > 5,
            "peak {peak} too close to the thin-atmosphere start"
        );
        assert!(
            peak < flux.len() - 5,
            "peak {peak} too close to the slowed low-altitude end"
        );
        assert!(
            flux[peak] > flux[0] * 3.0,
            "peak {} not >> thin-atmosphere start {}",
            flux[peak],
            flux[0]
        );
        assert!(
            flux[peak] > flux[flux.len() - 1] * 3.0,
            "peak {} not >> slowed end {}",
            flux[peak],
            flux[flux.len() - 1]
        );
        // Once past the peak, velocity loss dominates: flux decays (small
        // tolerance for the discrete sample).
        for w in flux[peak..].windows(2) {
            assert!(w[1] <= w[0] * 1.01, "flux must decay after the peak");
        }
    }

    #[test]
    fn doubling_nose_radius_reduces_flux_by_sqrt_two() {
        // Spec "nose radius effect": peak flux scales as 1/√R_nose, so a nose
        // twice the radius sees the flux divided by √2.
        let rho = 5.0e-4;
        let v = 7_000.0;
        let q_r = convective_heat_flux_w_m2(K_CONV, rho, NOSE_M, v);
        let q_2r = convective_heat_flux_w_m2(K_CONV, rho, 2.0 * NOSE_M, v);
        let expected_ratio = std::f64::consts::SQRT_2;
        let ratio = q_r / q_2r;
        assert!(
            (ratio - expected_ratio).abs() < 1e-9,
            "1/√R nose scaling broken: ratio {ratio} vs √2 {expected_ratio}"
        );
        assert!(q_2r < q_r, "blunter nose must see less convective heat");
    }

    #[test]
    fn radiative_dominance_appears_at_lunar_return_velocity() {
        // Spec "lunar return radiative dominance": below the ~10 km/s interface
        // the radiative term is zero; above it, with a lunar-return-calibrated
        // coefficient, it becomes comparable to (here, exceeds) convective.
        let rho = 2.0e-4;
        let v = 12_000.0; // > threshold
        assert_eq!(radiative_heat_flux_w_m2(K_CONV, rho, 9_000.0), 0.0);
        let q_rad = radiative_heat_flux_w_m2(10.0, rho, v);
        let q_conv = convective_heat_flux_w_m2(K_CONV, rho, NOSE_M, v);
        assert!(q_rad > 0.0);
        assert!(
            q_rad > q_conv,
            "lunar-return radiative flux {q_rad} must exceed convective {q_conv}"
        );
        // Strong v^8 growth: a 10% speed increase multiplies radiative flux by
        // roughly 1.1^8 ≈ 2.14.
        let q_rad_up = radiative_heat_flux_w_m2(10.0, rho, v * 1.1);
        let expected_growth = 1.1_f64.powi(8);
        let growth = q_rad_up / q_rad;
        assert!((growth - expected_growth).abs() < 1e-9);
    }

    #[test]
    fn ablation_recedes_nose_and_lowers_subsequent_heating() {
        // Spec "shape change effect": a blunted (recessed) nose reduces the
        // heat flux on the next pass (1/√R). Drive a fixed heat load through
        // the TPS recession model for the spec scenario "TPS recession".
        let tps_density = 1_600.0;
        let heat_of_ablation = 3.0e6; // J/kg
        let q_total = 2.0e6; // W/m² sustained for 1 s
        let rate = tps_recession_rate_mps(q_total, tps_density, heat_of_ablation);
        assert!(rate > 0.0);
        let recession = rate * 1.0;
        // Nose radius grows by the recession (blunting).
        let nose_after = NOSE_M + recession;
        assert!(nose_after > NOSE_M);
        // Subsequent heating at the same flight condition is reduced by 1/√R.
        let rho = 1.0e-4;
        let v = 6_500.0;
        let q_before = convective_heat_flux_w_m2(K_CONV, rho, NOSE_M, v);
        let q_after = convective_heat_flux_w_m2(K_CONV, rho, nose_after, v);
        assert!(
            q_after < q_before,
            "blunted nose must reduce subsequent heating"
        );
        // Cumulative heat load would also have grown (the ECS integrates it);
        // here we validate the shape-change coupling.
    }

    #[test]
    fn tps_recession_stops_exactly_at_the_remaining_thickness() {
        let recession = capped_tps_recession_m(0.03, 1.0, 0.01);
        assert_eq!(recession, 0.01);
        assert_eq!(capped_tps_recession_m(0.03, 1.0, 0.0), 0.0);

        let mass_loss = tps_mass_loss_kg(1_500.0, 2.5, recession);
        assert!(mass_loss > 0.0);
        assert!(mass_loss.is_finite());
    }

    #[test]
    fn non_finite_heating_and_plasma_inputs_fail_closed() {
        let bad = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        for value in bad {
            assert_eq!(convective_heat_flux_w_m2(value, 1.0, 1.0, 7_000.0), 0.0);
            assert_eq!(convective_heat_flux_w_m2(K_CONV, value, 1.0, 7_000.0), 0.0);
            assert_eq!(convective_heat_flux_w_m2(K_CONV, 1.0, value, 7_000.0), 0.0);
            assert_eq!(convective_heat_flux_w_m2(K_CONV, 1.0, 1.0, value), 0.0);
            assert_eq!(radiative_heat_flux_w_m2(value, 1.0, 12_000.0), 0.0);
            assert_eq!(radiative_heat_flux_w_m2(10.0, value, 12_000.0), 0.0);
            assert_eq!(radiative_heat_flux_w_m2(10.0, 1.0, value), 0.0);
            assert_eq!(tps_recession_rate_mps(value, 1_500.0, 3.0e6), 0.0);
            assert_eq!(tps_recession_rate_mps(1.0e6, value, 3.0e6), 0.0);
            assert_eq!(tps_recession_rate_mps(1.0e6, 1_500.0, value), 0.0);
            assert_eq!(capped_tps_recession_m(value, 1.0, 0.1), 0.0);
            assert_eq!(capped_tps_recession_m(0.03, value, 0.1), 0.0);
            assert_eq!(capped_tps_recession_m(0.03, 1.0, value), 0.0);
            assert_eq!(tps_mass_loss_kg(value, 1.0, 0.01), 0.0);
            assert_eq!(tps_mass_loss_kg(1_500.0, value, 0.01), 0.0);
            assert_eq!(tps_mass_loss_kg(1_500.0, 1.0, value), 0.0);
            assert_eq!(electron_density_m3(value, 7_000.0), 0.0);
            assert_eq!(electron_density_m3(0.02, value), 0.0);
            assert!(!comms_blackout_active(value, 6.6e16));
            assert!(!comms_blackout_active(1.0e17, value));
        }
        // An infinite velocity used to overflow v^8 into infinity; the flux
        // helper must not return a non-finite heating rate either.
        assert_eq!(radiative_heat_flux_w_m2(10.0, 1.0, f64::MAX), 0.0);
        assert_eq!(convective_heat_flux_w_m2(K_CONV, 1.0, 1.0, f64::MAX), 0.0);

        // A deployed canopy must not turn a non-finite airspeed or density into
        // a NaN force.
        let config = earth_config();
        let mut state = ParachuteDeploymentState::default();
        state.advance(&config, 14_000.0, 2.0, -200.0, 0.016);
        for value in bad {
            assert_eq!(state.drag_force_n(value, 300.0), 0.0);
            assert_eq!(state.drag_force_n(0.3, value), 0.0);
        }
        // Finite inputs still produce the valid physical values.
        assert!(convective_heat_flux_w_m2(K_CONV, 1.0, 1.0, 7_000.0).is_finite());
        assert!(radiative_heat_flux_w_m2(10.0, 1.0, 12_000.0).is_finite());
        assert!(state.drag_force_n(0.3, 300.0) > 0.0);
    }
}
