//! Authoritative simulation time and fixed-timestep management.
//!
//! Centralizes simulation time control (AGENTS.md section 12).
//! Physics systems should consume the simulation timestep from this resource.

use crate::domain::services::ephemeris::TdbEpoch;
use crate::domain::services::simulation_epoch::{
    LeapSecondTable, ScientificEpoch, SimulationEpochError, UtcDateTime,
};

/// Upper bound on authoritative physics ticks run during one render-loop pass.
/// Unprocessed time remains queued, rather than being discarded.
pub const MAX_FIXED_STEPS_PER_RENDER_FRAME: u32 = 32;

/// The single authoritative fixed physics timestep for every application mode.
///
/// 64 Hz is the validated determinism-regression cadence: the committed ascent
/// and LEO baselines, the headless scenario runner, and the flight-recorder
/// fixtures are all defined at this exact step. Interactive modes share it so
/// there is one simulation cadence and one reproducibility contract.
pub const DEFAULT_FIXED_TIMESTEP_S: f64 = 1.0 / 64.0;

/// Shared physical start instant for every application mode. 03:00 UTC is
/// roughly local solar noon at the Papua coastal launch site (139.5 degrees
/// east), placing the launch scene in high daylight while remaining inside the
/// pinned DE440/LSK epoch authority.
pub const DEFAULT_SIMULATION_START_UTC: UtcDateTime = UtcDateTime {
    year: 2000,
    month: 1,
    day: 1,
    hour: 3,
    minute: 0,
    second: 0.0,
};

/// Why the authoritative clock stopped.
///
/// A paused clock is not self-describing: an operator pause and an automatic stop
/// because the simulation left its scientific basis look identical to every
/// consumer that only reads a boolean. Recording the reason keeps the two
/// distinguishable in telemetry and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    /// Paused deliberately: the flight-control toggle, or a replay session.
    Operator,
    /// Stopped automatically because the shared ephemeris could not evaluate the
    /// authoritative epoch, for example after leaving the declared kernel
    /// coverage. Resuming would integrate against a body state that does not
    /// exist, so the clock must not continue on its own.
    EphemerisUnavailable,
}

/// Simulation time resource managing real time, simulation time, and time acceleration.
///
/// This is the single authoritative source for time control. Physics systems should
/// read `fixed_timestep()` rather than using `Time::delta_secs()` directly.
#[derive(Debug, Clone)]
pub struct SimulationTime {
    /// Real time elapsed since simulation start (seconds).
    pub real_time_s: f64,
    /// Simulation time elapsed in SI seconds of TT (an ideal clock at rest on
    /// the geoid), affected by time acceleration. TDB is derived from the
    /// configured LSK rather than by relabeling these seconds as TDB.
    pub sim_time_s: f64,
    /// Current time acceleration factor (1.0 = real-time, 10.0 = 10x, etc.).
    pub time_acceleration: f64,
    /// Whether simulation time is paused.
    pub paused: bool,
    /// Why the clock is paused, when it is. `None` whenever `paused` is `false`;
    /// mutate both through [`Self::pause`], [`Self::resume`] and
    /// [`Self::set_pause_reason`].
    pub pause_reason: Option<PauseReason>,
    /// Fixed physics timestep in seconds (e.g., 1/64 = 64 Hz physics).
    pub fixed_timestep_s: f64,
    /// Simulated seconds accrued from wall time but not yet integrated. This
    /// permits a bounded fixed-step runner to catch up without losing time.
    pending_simulation_s: f64,
    /// Versioned civil/dynamical-time conversion authority and the instant at
    /// simulation time zero. Both are configured from the validated LSK.
    leap_seconds: Option<LeapSecondTable>,
    epoch_at_simulation_start: Option<ScientificEpoch>,
}

impl SimulationTime {
    /// Create a new SimulationTime with the given fixed timestep and 1x
    /// acceleration. Prefer [`SimulationTime::default`] /
    /// [`DEFAULT_FIXED_TIMESTEP_S`] unless a scenario deliberately pins a
    /// different validated cadence.
    pub fn new(fixed_timestep_s: f64) -> Self {
        Self {
            real_time_s: 0.0,
            sim_time_s: 0.0,
            time_acceleration: 1.0,
            paused: false,
            pause_reason: None,
            fixed_timestep_s,
            pending_simulation_s: 0.0,
            leap_seconds: None,
            epoch_at_simulation_start: None,
        }
    }

    /// Get the bounded physics timestep (simulation seconds per physics step).
    ///
    /// Time acceleration changes how often Bevy runs `FixedUpdate`, not the
    /// duration integrated by one physics tick. This keeps powered-flight,
    /// contact, and propellant calculations numerically stable at warp.
    pub fn fixed_timestep(&self) -> f64 {
        self.fixed_timestep_s
    }

    /// Get the fixed physics timestep as f32.
    pub fn fixed_timestep_f32(&self) -> f32 {
        self.fixed_timestep() as f32
    }

    /// Authoritative physics frequency. Warp is represented by queued
    /// simulation time, never by shrinking the fixed physics timestep.
    pub fn fixed_update_hz(&self) -> f64 {
        1.0 / self.fixed_timestep_s
    }

    /// Configure this clock from a validated local leap-second source at the
    /// shared daylight startup instant, exposing matching civil and dynamical
    /// time scales through one authoritative conversion.
    pub fn configure_scientific_epoch(
        &mut self,
        leap_seconds: LeapSecondTable,
    ) -> Result<(), SimulationEpochError> {
        let epoch_at_simulation_start =
            leap_seconds.epoch_from_utc(DEFAULT_SIMULATION_START_UTC)?;
        self.leap_seconds = Some(leap_seconds);
        self.epoch_at_simulation_start = Some(epoch_at_simulation_start);
        Ok(())
    }

    /// Select a UTC simulation start through the same versioned LSK authority.
    /// The elapsed simulation clock is reset because it is measured relative to
    /// this selected physical instant. Choosing an epoch inside coverage is the
    /// way out of an automatic [`PauseReason::EphemerisUnavailable`] stop; an
    /// operator pause is left untouched.
    pub fn set_scientific_epoch_from_utc(
        &mut self,
        utc: UtcDateTime,
    ) -> Result<(), SimulationEpochError> {
        let leap_seconds = self
            .leap_seconds
            .as_ref()
            .ok_or(SimulationEpochError::UnconfiguredAuthority)?;
        self.epoch_at_simulation_start = Some(leap_seconds.epoch_from_utc(utc)?);
        self.sim_time_s = 0.0;
        // Queued warp was accrued against the previous physical start epoch.
        // Carrying it forward would execute stale fixed steps immediately on
        // the new epoch before a single new render tick accrued any time.
        self.pending_simulation_s = 0.0;
        if self.pause_reason == Some(PauseReason::EphemerisUnavailable) {
            self.resume();
        }
        Ok(())
    }

    /// The authoritative physical instant after completed fixed ticks. It has
    /// no dependency on wall-clock or render-frame time.
    ///
    /// `sim_time_s` is an SI/TT duration. The TDB coordinate is derived with
    /// the configured LSK's periodic TDB−TT model (`DELTET/K`, `EB`, `M`).
    /// TDB−TT is bounded by roughly 3 ms and oscillates annually; it is not a
    /// cumulative drift. Earth's leap-second table is still required to expose
    /// UTC/TAI consistently.
    pub fn scientific_epoch(&self) -> Result<ScientificEpoch, SimulationEpochError> {
        let leap_seconds = self
            .leap_seconds
            .as_ref()
            .ok_or(SimulationEpochError::UnconfiguredAuthority)?;
        let epoch_at_simulation_start = self
            .epoch_at_simulation_start
            .ok_or(SimulationEpochError::UnconfiguredAuthority)?;
        let tt_julian_date =
            epoch_at_simulation_start.tt_julian_date() + self.sim_time_s / 86_400.0;
        leap_seconds.epoch_from_tt_julian_date(tt_julian_date)
    }

    /// Shared ephemeris input derived from [`Self::scientific_epoch`].
    pub fn tdb_epoch(&self) -> Result<TdbEpoch, SimulationEpochError> {
        Ok(self.scientific_epoch()?.tdb_epoch())
    }

    /// Set time acceleration factor. Pausing is controlled separately.
    /// A non-finite request falls back to real time instead of storing `NaN`
    /// and poisoning the queued-warp backlog.
    pub fn set_time_acceleration(&mut self, factor: f64) {
        self.time_acceleration = if factor.is_finite() {
            factor.clamp(TIME_ACCELERATION_MIN, Self::ACCEL_10000X)
        } else {
            Self::REALTIME
        };
    }

    /// Stop the clock and record why it stopped.
    pub fn pause(&mut self, reason: PauseReason) {
        self.paused = true;
        self.pause_reason = Some(reason);
    }

    /// Restart the clock and clear the recorded reason.
    pub fn resume(&mut self) {
        self.paused = false;
        self.pause_reason = None;
    }

    /// Restore a recorded pause state verbatim, for replay of a live session.
    pub fn set_pause_reason(&mut self, reason: Option<PauseReason>) {
        self.paused = reason.is_some();
        self.pause_reason = reason;
    }

    /// Why the clock is stopped, or `None` when it is running.
    pub fn pause_reason(&self) -> Option<PauseReason> {
        self.pause_reason
    }

    /// Record real time and accrue the corresponding simulation-time demand.
    /// Physics systems must advance `sim_time_s` only through completed fixed
    /// ticks, using [`Self::advance_fixed_step`].
    pub fn advance(&mut self, real_dt_s: f64) {
        self.accrue_warp(real_dt_s);
    }

    /// Record real time without advancing the authoritative simulation clock.
    pub fn advance_real_time(&mut self, real_dt_s: f64) {
        self.real_time_s += real_dt_s;
    }

    /// Accrue wall-clock time for the bounded fixed-step runner. Backlog is
    /// intentionally retained: slowing down under load is visible, but no
    /// simulation interval is silently dropped based on render FPS.
    pub fn accrue_warp(&mut self, real_dt_s: f64) {
        if !real_dt_s.is_finite() || real_dt_s <= 0.0 {
            return;
        }
        self.real_time_s += real_dt_s;
        if !self.paused {
            self.pending_simulation_s += real_dt_s * self.time_acceleration;
        }
    }

    /// Reserve at most the configured number of fixed ticks for this render
    /// pass. Remaining whole and fractional ticks stay queued for later
    /// passes, making the policy deterministic and lossless.
    pub fn take_pending_fixed_steps(&mut self) -> u32 {
        if self.paused || !self.fixed_timestep_s.is_finite() || self.fixed_timestep_s <= 0.0 {
            return 0;
        }
        // Decimal fixed steps cannot always be represented exactly. The small
        // epsilon avoids retaining an otherwise complete tick as backlog.
        let available = (self.pending_simulation_s / self.fixed_timestep_s + 1.0e-12).floor();
        let steps = available.clamp(0.0, MAX_FIXED_STEPS_PER_RENDER_FRAME as f64) as u32;
        self.pending_simulation_s -= steps as f64 * self.fixed_timestep_s;
        steps
    }

    /// Outstanding simulation work in seconds. This is telemetry for the
    /// bounded catch-up policy, not authoritative elapsed simulation time.
    pub fn pending_simulation_s(&self) -> f64 {
        self.pending_simulation_s
    }

    /// Explicitly cancel unexecuted warp demand when the flight mode changes to
    /// a real-time-only regime such as terminal descent. These queued seconds
    /// have not advanced authoritative state yet.
    pub fn cancel_pending_simulation(&mut self) {
        self.pending_simulation_s = 0.0;
    }

    /// Advance the authoritative clock after one completed bounded physics tick.
    pub fn advance_fixed_step(&mut self) {
        if !self.paused {
            self.sim_time_s += self.fixed_timestep();
        }
    }

    /// Predefined time acceleration presets.
    pub const REALTIME: f64 = 1.0;
    pub const ACCEL_10X: f64 = 10.0;
    pub const ACCEL_10000X: f64 = 10000.0;
}

/// Lower bound of the usable acceleration range (slower than real time by at
/// most 10×; below this the fixed step degenerates).
pub const TIME_ACCELERATION_MIN: f64 = 0.1;

/// Step the acceleration one decade up (+1) or down (−1), clamped to
/// [`TIME_ACCELERATION_MIN`..=`SimulationTime::ACCEL_10000X`]. Pure function;
/// the key-binding system consumes it.
pub fn stepped_time_acceleration(current: f64, direction: i32) -> f64 {
    if !current.is_finite() {
        return SimulationTime::REALTIME;
    }
    match direction.signum() {
        1 => (current * 10.0).clamp(TIME_ACCELERATION_MIN, SimulationTime::ACCEL_10000X),
        -1 => (current / 10.0).clamp(TIME_ACCELERATION_MIN, SimulationTime::ACCEL_10000X),
        _ => current.clamp(TIME_ACCELERATION_MIN, SimulationTime::ACCEL_10000X),
    }
}

/// Unsafe conditions that forbid accelerated simulation.
///
/// The flags are observations owned by their authoritative systems; this type
/// only combines them so the warp decision has one rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimeWarpHazards {
    /// The player currently owns a flight axis or attitude command.
    pub piloting: bool,
    /// The vehicle is inside a meaningful atmosphere.
    pub inside_atmosphere: bool,
    /// The vehicle is close enough to terrain that a warped step could tunnel.
    pub near_terrain: bool,
    /// A planned maneuver is executing.
    pub executing_maneuver: bool,
}

/// The first hazard that limits time warp, in reporting priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeWarpConstraint {
    ManeuverExecution,
    TerrainProximity,
    Atmosphere,
    Piloting,
}

impl TimeWarpConstraint {
    /// Stable identifier for the HUD and diagnostics.
    pub const fn key(self) -> &'static str {
        match self {
            Self::ManeuverExecution => "maneuver-execution",
            Self::TerrainProximity => "terrain-proximity",
            Self::Atmosphere => "atmosphere",
            Self::Piloting => "piloting",
        }
    }
}

impl TimeWarpHazards {
    /// The highest-priority active hazard, if any.
    pub fn constraint(self) -> Option<TimeWarpConstraint> {
        if self.executing_maneuver {
            Some(TimeWarpConstraint::ManeuverExecution)
        } else if self.near_terrain {
            Some(TimeWarpConstraint::TerrainProximity)
        } else if self.inside_atmosphere {
            Some(TimeWarpConstraint::Atmosphere)
        } else if self.piloting {
            Some(TimeWarpConstraint::Piloting)
        } else {
            None
        }
    }
}

/// Highest acceleration allowed under `hazards`.
///
/// Every unsafe condition caps the simulation at real time; without a hazard
/// the request passes through unchanged. A non-finite request falls back to
/// real time instead of propagating `NaN` into the clock.
pub fn gated_time_acceleration(requested: f64, hazards: TimeWarpHazards) -> f64 {
    if !requested.is_finite() {
        return SimulationTime::REALTIME;
    }
    if hazards.constraint().is_some() {
        requested.min(SimulationTime::REALTIME)
    } else {
        requested
    }
}

impl Default for SimulationTime {
    fn default() -> Self {
        Self::new(DEFAULT_FIXED_TIMESTEP_S)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_uses_the_authoritative_fixed_timestep() {
        let sim = SimulationTime::default();
        assert_eq!(sim.fixed_timestep(), DEFAULT_FIXED_TIMESTEP_S);
        assert!((sim.fixed_update_hz() - 64.0).abs() < 1e-9);
    }

    #[test]
    fn time_acceleration_keeps_physics_frequency_bounded() {
        let mut sim = SimulationTime::new(1.0 / 60.0);
        sim.set_time_acceleration(10.0);
        assert!((sim.fixed_timestep() - 1.0 / 60.0).abs() < 1e-9);
        assert!((sim.fixed_update_hz() - 60.0).abs() < 1e-9);
    }

    #[test]
    fn pause_stops_sim_time() {
        let mut sim = SimulationTime::new(DEFAULT_FIXED_TIMESTEP_S);
        sim.pause(PauseReason::Operator);
        sim.advance(1.0);
        assert_eq!(sim.sim_time_s, 0.0);
        assert_eq!(sim.real_time_s, 1.0);
    }

    #[test]
    fn pause_reason_distinguishes_an_operator_pause_from_an_automatic_stop() {
        let mut sim = SimulationTime::new(DEFAULT_FIXED_TIMESTEP_S);
        assert_eq!(sim.pause_reason(), None);

        sim.pause(PauseReason::Operator);
        assert!(sim.paused);
        assert_eq!(sim.pause_reason(), Some(PauseReason::Operator));

        sim.pause(PauseReason::EphemerisUnavailable);
        assert_eq!(
            sim.pause_reason(),
            Some(PauseReason::EphemerisUnavailable),
            "an automatic stop must not be reported as an operator pause"
        );

        sim.resume();
        assert!(!sim.paused);
        assert_eq!(sim.pause_reason(), None);

        // Replay restores whatever the live clock held, including its reason.
        sim.set_pause_reason(Some(PauseReason::EphemerisUnavailable));
        assert!(sim.paused);
        sim.set_pause_reason(None);
        assert!(!sim.paused);
        assert_eq!(sim.pause_reason(), None);
    }

    #[test]
    fn fixed_steps_advance_simulation_time_independently_of_warp() {
        let mut sim = SimulationTime::new(0.25);
        sim.set_time_acceleration(100.0);
        sim.advance_real_time(0.0025);
        sim.advance_fixed_step();

        assert_eq!(sim.real_time_s, 0.0025);
        assert_eq!(sim.sim_time_s, 0.25);
    }

    #[test]
    fn selecting_an_epoch_inside_coverage_clears_an_automatic_stop_but_not_an_operator_pause() {
        let mut sim = SimulationTime::new(DEFAULT_FIXED_TIMESTEP_S);
        sim.configure_scientific_epoch(
            LeapSecondTable::parse_lsk(include_str!(
                "../../../assets/large_files/kernels/de440/naif0012.tls"
            ))
            .unwrap(),
        )
        .unwrap();

        sim.pause(PauseReason::EphemerisUnavailable);
        sim.set_scientific_epoch_from_utc(UtcDateTime {
            year: 2005,
            month: 3,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0.0,
        })
        .expect("2005 is inside leap-second coverage");
        assert!(
            !sim.paused,
            "a valid epoch is the way out of an automatic stop"
        );
        assert_eq!(sim.pause_reason(), None);

        sim.pause(PauseReason::Operator);
        sim.set_scientific_epoch_from_utc(UtcDateTime {
            year: 2004,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0.0,
        })
        .expect("2004 is inside leap-second coverage");
        assert!(
            sim.paused,
            "selecting an epoch must not override an operator pause"
        );
        assert_eq!(sim.pause_reason(), Some(PauseReason::Operator));
    }

    #[test]
    fn elapsed_si_duration_is_tt_and_tdb_stays_bounded() {
        let mut sim = SimulationTime::new(60.0);
        sim.configure_scientific_epoch(
            LeapSecondTable::parse_lsk(include_str!(
                "../../../assets/large_files/kernels/de440/naif0012.tls"
            ))
            .unwrap(),
        )
        .unwrap();
        let start = sim.scientific_epoch().unwrap();
        let elapsed_s = 365.25 * 86_400.0;
        sim.sim_time_s = elapsed_s;

        let now = sim.scientific_epoch().unwrap();
        let tt_elapsed_s = (now.tt_julian_date() - start.tt_julian_date()) * 86_400.0;
        assert!(
            (tt_elapsed_s - elapsed_s).abs() < 1.0e-6,
            "elapsed SI must be TT, got {tt_elapsed_s} s"
        );
        let utc_elapsed_s = (now.utc_julian_date() - start.utc_julian_date()) * 86_400.0;
        assert!(
            (utc_elapsed_s - elapsed_s).abs() < 1.0e-6,
            "the 2000–2001 interval has no leap second"
        );

        // TDB−TT is bounded by the LSK periodic amplitude; it does not
        // accumulate 1.55e-8 per second into a growing drift.
        let tdb_excess_s = (now.tdb_epoch().julian_date() - start.tdb_epoch().julian_date())
            * 86_400.0
            - elapsed_s;
        assert!(
            tdb_excess_s.abs() < 0.01,
            "TDB−TT elapsed excess must stay bounded, got {tdb_excess_s} s"
        );
    }

    #[test]
    fn completed_fixed_time_maps_to_tdb_epoch() {
        let mut sim = SimulationTime::new(60.0);
        sim.configure_scientific_epoch(
            LeapSecondTable::parse_lsk(include_str!(
                "../../../assets/large_files/kernels/de440/naif0012.tls"
            ))
            .unwrap(),
        )
        .unwrap();
        let initial_epoch = sim.tdb_epoch().unwrap();
        sim.advance_fixed_step();

        let epoch = sim.tdb_epoch().unwrap();
        assert!(
            (epoch.seconds_since_j2000() - initial_epoch.seconds_since_j2000() - 60.0).abs() < 1e-5
        );
        assert!(
            (epoch.julian_date() - initial_epoch.julian_date() - 60.0 / 86_400.0).abs() < 1e-10
        );
    }

    #[test]
    fn selected_utc_start_advances_only_after_completed_fixed_ticks() {
        let mut sim = SimulationTime::new(60.0);
        sim.configure_scientific_epoch(
            LeapSecondTable::parse_lsk(include_str!(
                "../../../assets/large_files/kernels/de440/naif0012.tls"
            ))
            .unwrap(),
        )
        .unwrap();
        sim.set_scientific_epoch_from_utc(UtcDateTime {
            year: 2017,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0.0,
        })
        .unwrap();

        let initial = sim.scientific_epoch().unwrap();
        sim.accrue_warp(60.0);
        assert_eq!(sim.scientific_epoch().unwrap(), initial);
        sim.advance_fixed_step();
        assert!(
            (sim.scientific_epoch()
                .unwrap()
                .tdb_epoch()
                .seconds_since_j2000()
                - initial.tdb_epoch().seconds_since_j2000()
                - 60.0)
                .abs()
                < 1.0e-5
        );
    }

    #[test]
    fn selected_utc_start_publishes_the_correct_utc_across_a_leap_second() {
        let mut sim = SimulationTime::new(60.0);
        sim.configure_scientific_epoch(
            LeapSecondTable::parse_lsk(include_str!(
                "../../../assets/large_files/kernels/de440/naif0012.tls"
            ))
            .unwrap(),
        )
        .unwrap();
        let selected = UtcDateTime {
            year: 2015,
            month: 7,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0.0,
        };
        sim.set_scientific_epoch_from_utc(selected).unwrap();

        let epoch = sim.scientific_epoch().unwrap();
        let error_s = (epoch.utc_julian_date() - selected.julian_date().unwrap()).abs() * 86_400.0;
        assert!(
            error_s < 1.0e-6,
            "selected UTC start published an epoch {error_s} s away"
        );
    }

    #[test]
    fn selected_utc_start_discards_unexecuted_warp_backlog() {
        let mut sim = SimulationTime::new(1.0);
        sim.configure_scientific_epoch(
            LeapSecondTable::parse_lsk(include_str!(
                "../../../assets/large_files/kernels/de440/naif0012.tls"
            ))
            .unwrap(),
        )
        .unwrap();
        sim.accrue_warp(5.0);
        assert!(sim.pending_simulation_s() >= 1.0);

        sim.set_scientific_epoch_from_utc(UtcDateTime {
            year: 2004,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0.0,
        })
        .unwrap();

        assert_eq!(sim.sim_time_s, 0.0);
        assert_eq!(sim.pending_simulation_s(), 0.0);
        assert_eq!(
            sim.take_pending_fixed_steps(),
            0,
            "queued warp from the previous epoch must not advance the new start"
        );
    }

    #[test]
    fn high_warp_backlog_is_bounded_without_discarding_simulation_time() {
        let mut sim = SimulationTime::new(0.1);
        sim.set_time_acceleration(100.0);
        sim.accrue_warp(0.1);

        assert_eq!(
            sim.take_pending_fixed_steps(),
            MAX_FIXED_STEPS_PER_RENDER_FRAME
        );
        assert!((sim.pending_simulation_s() - 6.8).abs() < 1e-9);

        let mut integrated_s = MAX_FIXED_STEPS_PER_RENDER_FRAME as f64 * sim.fixed_timestep();
        while sim.pending_simulation_s() >= sim.fixed_timestep() {
            let steps = sim.take_pending_fixed_steps();
            assert!(steps > 0);
            integrated_s += steps as f64 * sim.fixed_timestep();
        }
        assert!((integrated_s - 10.0).abs() < 1e-9);
        assert!(sim.pending_simulation_s() < sim.fixed_timestep());
    }

    #[test]
    fn paused_warp_does_not_create_catch_up_work() {
        let mut sim = SimulationTime::new(0.1);
        sim.pause(PauseReason::Operator);
        sim.accrue_warp(1.0);
        assert_eq!(sim.pending_simulation_s(), 0.0);
        assert_eq!(sim.take_pending_fixed_steps(), 0);
    }

    #[test]
    fn cancelling_unexecuted_warp_preserves_completed_simulation_time() {
        let mut sim = SimulationTime::new(0.1);
        sim.accrue_warp(10.0);
        sim.advance_fixed_step();
        sim.cancel_pending_simulation();

        assert_eq!(sim.sim_time_s, 0.1);
        assert_eq!(sim.pending_simulation_s(), 0.0);
    }

    #[test]
    fn clamp_time_acceleration() {
        let mut sim = SimulationTime::default();
        sim.set_time_acceleration(-5.0);
        assert_eq!(sim.time_acceleration, TIME_ACCELERATION_MIN);
        sim.set_time_acceleration(20000.0);
        assert_eq!(sim.time_acceleration, 10000.0);
    }

    #[test]
    fn non_finite_time_acceleration_falls_back_to_realtime() {
        let mut sim = SimulationTime::new(1.0);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            sim.set_time_acceleration(10.0);
            sim.set_time_acceleration(bad);
            assert_eq!(sim.time_acceleration, SimulationTime::REALTIME);
            sim.accrue_warp(2.0);
            assert!(
                sim.pending_simulation_s().is_finite(),
                "non-finite acceleration poisoned the warp backlog"
            );
            assert_eq!(
                sim.take_pending_fixed_steps(),
                2,
                "clock must keep advancing after a rejected acceleration"
            );
            assert_eq!(sim.pending_simulation_s(), 0.0);
            for direction in [-1, 0, 1] {
                assert_eq!(
                    stepped_time_acceleration(bad, direction),
                    SimulationTime::REALTIME
                );
            }
        }
    }

    #[test]
    fn stepped_acceleration_stays_within_usable_range() {
        let up = stepped_time_acceleration(SimulationTime::REALTIME, 1);
        assert_eq!(up, SimulationTime::ACCEL_10X);
        // Decade down from real time stops at the 0.1 floor.
        let down = stepped_time_acceleration(SimulationTime::REALTIME, -1);
        assert_eq!(down, TIME_ACCELERATION_MIN);
        // Ceiling: cannot exceed 10000×.
        let maxed = stepped_time_acceleration(SimulationTime::ACCEL_10000X, 1);
        assert_eq!(maxed, SimulationTime::ACCEL_10000X);
        // Direction 0 clamps the current value without stepping.
        assert_eq!(stepped_time_acceleration(0.05, 0), TIME_ACCELERATION_MIN);
    }

    #[test]
    fn time_warp_gate_caps_each_hazard_at_real_time() {
        for hazards in [
            TimeWarpHazards {
                piloting: true,
                ..TimeWarpHazards::default()
            },
            TimeWarpHazards {
                inside_atmosphere: true,
                ..TimeWarpHazards::default()
            },
            TimeWarpHazards {
                near_terrain: true,
                ..TimeWarpHazards::default()
            },
            TimeWarpHazards {
                executing_maneuver: true,
                ..TimeWarpHazards::default()
            },
        ] {
            assert_eq!(
                gated_time_acceleration(SimulationTime::ACCEL_10000X, hazards),
                SimulationTime::REALTIME,
                "{hazards:?} must cap acceleration at real time"
            );
        }
    }

    #[test]
    fn time_warp_gate_passes_through_without_hazards() {
        let hazards = TimeWarpHazards::default();
        assert_eq!(
            gated_time_acceleration(SimulationTime::ACCEL_10000X, hazards),
            SimulationTime::ACCEL_10000X
        );
        assert_eq!(
            gated_time_acceleration(SimulationTime::REALTIME, hazards),
            SimulationTime::REALTIME
        );
        assert_eq!(
            gated_time_acceleration(f64::NAN, hazards),
            SimulationTime::REALTIME
        );
    }

    #[test]
    fn time_warp_constraint_reports_the_first_hazard() {
        let all = TimeWarpHazards {
            piloting: true,
            inside_atmosphere: true,
            near_terrain: true,
            executing_maneuver: true,
        };
        assert_eq!(
            all.constraint(),
            Some(TimeWarpConstraint::ManeuverExecution)
        );
        assert_eq!(
            TimeWarpHazards {
                near_terrain: true,
                inside_atmosphere: true,
                piloting: true,
                ..TimeWarpHazards::default()
            }
            .constraint(),
            Some(TimeWarpConstraint::TerrainProximity)
        );
        assert_eq!(
            TimeWarpHazards {
                inside_atmosphere: true,
                piloting: true,
                ..TimeWarpHazards::default()
            }
            .constraint(),
            Some(TimeWarpConstraint::Atmosphere)
        );
        assert_eq!(
            TimeWarpHazards {
                piloting: true,
                ..TimeWarpHazards::default()
            }
            .constraint(),
            Some(TimeWarpConstraint::Piloting)
        );
        assert_eq!(TimeWarpHazards::default().constraint(), None);
        assert_eq!(
            TimeWarpConstraint::ManeuverExecution.key(),
            "maneuver-execution"
        );
    }
}
