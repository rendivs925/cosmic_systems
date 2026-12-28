//! Booster entry-burn sequencing.
//!
//! A downrange recovery starts with no boostback: the stage separates on a
//! ballistic arc, coasts through the upper atmosphere, and lights a small
//! engine subset to shed entry energy before the dense lower atmosphere. The
//! burn is a latched altitude gate, not a velocity threshold: an altitude gate
//! fires once on the descending leg and cannot chatter around an apogee where
//! the vertical speed crosses zero repeatedly.

/// Altitude band and engine allocation for the entry burn. Distances are
/// altitude above the body's reference radius, meters; speed is the
/// atmosphere-relative speed at the start gate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntryBurnPlan {
    /// Ignition altitude on the descending leg, m.
    pub start_altitude_m: f64,
    /// Cutoff altitude, m. Must be below `start_altitude_m`.
    pub end_altitude_m: f64,
    /// Engines lit for the entry burn.
    pub engines: u32,
    /// Engine subset kept for the terminal landing burn.
    pub landing_engines: u32,
    /// Engine subset for the high-speed part of the landing burn. A stage
    /// arriving at several hundred metres per second cannot remove that energy
    /// with one engine before the deck; the flown profile lights three and
    /// drops to the center engine for the final settle.
    pub landing_burn_engines: u32,
    /// Speed above which the landing burn keeps `landing_burn_engines`, m/s.
    pub landing_burn_switch_speed_mps: f64,
    /// Altitude above which the landing burn keeps `landing_burn_engines`, m.
    pub landing_burn_switch_altitude_m: f64,
    /// Minimum atmosphere-relative speed for ignition, m/s. Below this the
    /// stage is already slow enough that a retro burn would only waste the
    /// terminal reserve.
    pub min_speed_mps: f64,
    /// Maximum angle between the engine thrust axis and the retrograde
    /// air-relative velocity at ignition, radians. Lighting the entry burn
    /// while the stage is still broadside wastes propellant on a prograde
    /// impulse before the gimbal can recover alignment; the measured 70 km
    /// ignition was 135° off retrograde and added 49 m/s before removing
    /// 334 m/s. The latch waits for the attitude loop instead of moving the
    /// altitude band.
    pub max_ignition_attitude_error_rad: f64,
}

impl EntryBurnPlan {
    /// Falcon 9-class downrange entry: three engines from 45 km to 30 km, then
    /// the center engine for terminal descent. The lower band lets drag during
    /// the burn and the denser air immediately below it contribute deceleration
    /// while keeping the measured entry peak within the same band as the old
    /// 70→55 km profile; it also preserves about 0.5 t of landing propellant.
    /// The band remains representative, not a vendor-published flight profile.
    pub const FALCON9_DOWNRANGE: Self = Self {
        start_altitude_m: 45_000.0,
        end_altitude_m: 30_000.0,
        engines: 3,
        landing_engines: 1,
        landing_burn_engines: 3,
        // Keep three engines until the single center engine can finish the
        // remaining stop. One Merlin at full thrust nets about 20 m/s² on a
        // ~28 t stage, so a 120 m/s handover needs ~360 m; 50 m/s needs ~62 m,
        // which the final 100 m can supply.
        landing_burn_switch_speed_mps: 50.0,
        landing_burn_switch_altitude_m: 100.0,
        min_speed_mps: 1_000.0,
        max_ignition_attitude_error_rad: 5.0_f64.to_radians(),
    };
}

/// Latched entry-burn state. `started` and `complete` are one-way flags, so
/// the gate cannot re-light after cutoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntryBurnSequence {
    pub started: bool,
    pub complete: bool,
}

/// What the entry-burn law commands this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryBurnCommand {
    /// Still above the ignition band, or not yet descending fast enough.
    Coast,
    /// Burn the entry engine subset.
    Burn,
    /// Cutoff has passed; the terminal engine subset owns the landing.
    Complete,
}

impl EntryBurnSequence {
    /// Advance the latch and return the command for this tick.
    ///
    /// `radial_speed_mps` is positive outward, so a descending stage has a
    /// negative value. The burn starts only on the descending leg inside the
    /// band and finishes at the cutoff altitude; passing below the cutoff
    /// without ever starting (for example, a low, slow trajectory) completes
    /// the sequence so the terminal burn is not pre-empted.
    pub fn advance(
        &mut self,
        altitude_m: f64,
        radial_speed_mps: f64,
        airspeed_mps: f64,
        attitude_error_rad: f64,
        plan: &EntryBurnPlan,
    ) -> EntryBurnCommand {
        if self.complete {
            return EntryBurnCommand::Complete;
        }
        let plan_valid = plan.start_altitude_m.is_finite()
            && plan.end_altitude_m.is_finite()
            && plan.start_altitude_m > plan.end_altitude_m
            && plan.min_speed_mps.is_finite()
            && plan.min_speed_mps >= 0.0
            && plan.max_ignition_attitude_error_rad.is_finite()
            && plan.max_ignition_attitude_error_rad > 0.0;
        if !altitude_m.is_finite()
            || !radial_speed_mps.is_finite()
            || !airspeed_mps.is_finite()
            || !attitude_error_rad.is_finite()
            || !plan_valid
        {
            if self.started {
                self.complete = true;
                return EntryBurnCommand::Complete;
            }
            return EntryBurnCommand::Coast;
        }
        if self.started {
            if altitude_m <= plan.end_altitude_m {
                self.complete = true;
                return EntryBurnCommand::Complete;
            }
            return EntryBurnCommand::Burn;
        }
        if altitude_m <= plan.end_altitude_m {
            // The band was crossed without a usable ignition. Do not light
            // inside the dense atmosphere, where the burn would add structural
            // and control load without enough altitude to recover.
            self.complete = true;
            return EntryBurnCommand::Complete;
        }
        if altitude_m <= plan.start_altitude_m
            && radial_speed_mps < 0.0
            && airspeed_mps >= plan.min_speed_mps
            && attitude_error_rad.abs() <= plan.max_ignition_attitude_error_rad
        {
            self.started = true;
            return EntryBurnCommand::Burn;
        }
        EntryBurnCommand::Coast
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_burn_latches_and_cuts_off_at_the_band() {
        let plan = EntryBurnPlan::FALCON9_DOWNRANGE;
        let mut sequence = EntryBurnSequence::default();
        assert_eq!(
            sequence.advance(80_000.0, -500.0, 2_400.0, 0.0, &plan),
            EntryBurnCommand::Coast
        );
        assert_eq!(
            sequence.advance(44_000.0, -600.0, 2_300.0, 0.0, &plan),
            EntryBurnCommand::Burn
        );
        assert!(sequence.started);
        // Climbing back above the start gate must not cancel a latched burn.
        assert_eq!(
            sequence.advance(47_000.0, 100.0, 2_000.0, 0.0, &plan),
            EntryBurnCommand::Burn
        );
        assert_eq!(
            sequence.advance(29_000.0, -800.0, 1_800.0, 0.0, &plan),
            EntryBurnCommand::Complete
        );
        assert!(sequence.complete);
        assert_eq!(
            sequence.advance(44_000.0, -600.0, 2_300.0, 0.0, &plan),
            EntryBurnCommand::Complete,
            "cutoff must be one-way"
        );
    }

    #[test]
    fn entry_burn_does_not_light_while_climbing_or_slow() {
        let plan = EntryBurnPlan::FALCON9_DOWNRANGE;
        for (radial_speed, airspeed) in [(200.0, 2_400.0), (-500.0, 400.0)] {
            let mut sequence = EntryBurnSequence::default();
            assert_eq!(
                sequence.advance(44_000.0, radial_speed, airspeed, 0.0, &plan),
                EntryBurnCommand::Coast
            );
            assert!(!sequence.started);
        }
    }

    #[test]
    fn invalid_entry_state_or_plan_never_ignites_and_cuts_off_a_started_burn() {
        let plan = EntryBurnPlan::FALCON9_DOWNRANGE;
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut sequence = EntryBurnSequence::default();
            assert_eq!(
                sequence.advance(bad, -600.0, 2_300.0, 0.0, &plan),
                EntryBurnCommand::Coast
            );
            assert!(!sequence.started);
            assert!(!sequence.complete);

            let mut sequence = EntryBurnSequence::default();
            assert_eq!(
                sequence.advance(44_000.0, bad, 2_300.0, 0.0, &plan),
                EntryBurnCommand::Coast
            );
            assert!(!sequence.started);

            let mut sequence = EntryBurnSequence::default();
            assert_eq!(
                sequence.advance(44_000.0, -600.0, bad, 0.0, &plan),
                EntryBurnCommand::Coast
            );
            assert!(!sequence.started);

            let mut started = EntryBurnSequence {
                started: true,
                complete: false,
            };
            assert_eq!(
                started.advance(bad, -600.0, 2_300.0, 0.0, &plan),
                EntryBurnCommand::Complete
            );
            assert!(started.complete);
        }

        // Corrupt bands/plan cannot keep an already-lit entry burn burning.
        for corrupt_plan in [
            EntryBurnPlan {
                end_altitude_m: f64::NAN,
                ..plan
            },
            EntryBurnPlan {
                start_altitude_m: f64::NAN,
                ..plan
            },
            EntryBurnPlan {
                end_altitude_m: plan.start_altitude_m,
                ..plan
            },
            EntryBurnPlan {
                min_speed_mps: f64::NAN,
                ..plan
            },
            EntryBurnPlan {
                max_ignition_attitude_error_rad: 0.0,
                ..plan
            },
            EntryBurnPlan {
                max_ignition_attitude_error_rad: f64::NAN,
                ..plan
            },
        ] {
            let mut sequence = EntryBurnSequence::default();
            assert_eq!(
                sequence.advance(69_000.0, -600.0, 2_300.0, 0.0, &corrupt_plan),
                EntryBurnCommand::Coast
            );
            assert!(!sequence.started);
            let mut started = EntryBurnSequence {
                started: true,
                complete: false,
            };
            assert_eq!(
                started.advance(32_000.0, -600.0, 2_300.0, 0.0, &corrupt_plan),
                EntryBurnCommand::Complete
            );
            assert!(started.complete);
        }
    }

    #[test]
    fn entry_burn_waits_for_retrograde_alignment_before_lighting() {
        let plan = EntryBurnPlan::FALCON9_DOWNRANGE;
        let mut sequence = EntryBurnSequence::default();
        // Inside the altitude/speed gate but 135° off retrograde: the misaligned
        // ignition condition must coast, not burn prograde.
        assert_eq!(
            sequence.advance(44_000.0, -600.0, 2_300.0, 135.0_f64.to_radians(), &plan),
            EntryBurnCommand::Coast
        );
        assert!(!sequence.started);
        // Once the attitude loop points the engine retrograde the same gate
        // latches and burns.
        assert_eq!(
            sequence.advance(44_000.0, -600.0, 2_300.0, 2.0_f64.to_radians(), &plan),
            EntryBurnCommand::Burn
        );
        assert!(sequence.started);
        // Non-finite attitude error fails closed before ignition.
        let mut bad = EntryBurnSequence::default();
        assert_eq!(
            bad.advance(44_000.0, -600.0, 2_300.0, f64::NAN, &plan),
            EntryBurnCommand::Coast
        );
        assert!(!bad.started);
    }

    #[test]
    fn crossing_the_band_without_ignition_completes_instead_of_lighting_late() {
        let plan = EntryBurnPlan::FALCON9_DOWNRANGE;
        let mut sequence = EntryBurnSequence::default();
        assert_eq!(
            sequence.advance(20_000.0, -200.0, 900.0, 0.0, &plan),
            EntryBurnCommand::Complete
        );
        assert!(sequence.complete);
    }
}
