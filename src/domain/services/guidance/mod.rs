//! Mission guidance: where the vehicle should go.
//!
//! Guidance is the first layer of the flight loop (AGENTS.md section 18):
//! mission → guidance → control → actuation → physics → state → guidance.
//! Guidance computes a target attitude (and phase transitions) from the
//! mission and the current state; it never commands actuators or writes the
//! vehicle's motion. All target generation is a pure function so it is
//! testable without Bevy.
//!
//! ## Ascent guidance
//!
//! A gravity-turn pitch-over: the vehicle holds the local vertical on the pad,
//! then pitches over toward the downrange direction by an angle that grows with
//! altitude, reaching [`ascent::AscentGuidanceProfile::max_turn_angle_rad`] by
//! [`ascent::AscentGuidanceProfile::turn_end_altitude_m`]. Orbit insertion
//! aligns the vehicle prograde (with the velocity vector).
//!
//! ## Descent guidance
//!
//! - Deorbit burn: computes retrograde burn to lower periapsis to entry interface.
//! - Reentry corridor: bank-angle profile to manage g-load, q, and heat flux.
//! - Powered descent: convex optimization for minimum-fuel landing.
//! - Unpowered descent: parafoil lateral acceleration tracking.
//!
//! The implementation is split into cohesive submodules: [`ascent`], [`entry`],
//! [`landing`], [`transfer`], [`boostback`], and the shared [`attitude`]
//! helpers. [`AutopilotMode`] is the one flight-computer mode enum.

mod ascent;
mod attitude;
mod boostback;
mod entry;
mod landing;
mod recovery_burn;
mod transfer;

pub use ascent::{
    advance_ascent_phase, ascent_pitch_gate_clear, ascent_pitch_gate_engaged,
    ascent_plane_steering_heading, gravity_turn_direction, gravity_turn_direction_engaged,
    gravity_turn_direction_gated, gravity_turn_pitch_angle, gravity_turn_pitch_angle_combined,
    gravity_turn_pitch_angle_engaged, gravity_turn_pitch_angle_gated,
    gravity_turn_pitch_angle_time, prograde_ascending_node_launch_heading,
    target_attitude_for_phase, AscendingNodeLaunchHeading, AscendingNodeLaunchHeadingError,
    AscentGuidanceProfile,
};
pub use attitude::{
    attitude_from_direction, banked_attitude_from_direction, pitch_axis_from_reference,
    prograde_attitude, roll_preserving_attitude_from_direction,
};
pub use boostback::{
    boostback_guidance, BoostbackCommand, BOOSTBACK_COMPLETE_DISTANCE_M,
    BOOSTBACK_COMPLETE_SPEED_MPS, BOOSTBACK_POSITION_GAIN_INV_S2, BOOSTBACK_VELOCITY_GAIN_INV_S,
};
pub use entry::{
    advance_descent_phase, reentry_bank_angle, reentry_bank_angle_enhanced,
    reentry_corridor_exceeded, target_surface_range_errors_m, DescentGuidanceConfig,
    SurfaceRangeErrors,
};
pub use landing::{
    default_surface_landing_target, hover_slam_guidance, powered_descent_guidance,
    powered_descent_guidance_convex, suicide_burn_guidance, terminal_landing_guidance,
    LandingBurnSequence, TERMINAL_ALIGNMENT_HOLD_ALTITUDE_M, TERMINAL_ALIGNMENT_LIMIT_M,
    TERMINAL_ALIGNMENT_MIN_ALTITUDE_M, TERMINAL_DIVERT_SPEED_MPS,
};
pub use recovery_burn::{EntryBurnCommand, EntryBurnPlan, EntryBurnSequence};
pub use transfer::{
    bielliptic_potentially_favorable, bielliptic_transfer, combined_maneuver_dv, deorbit_burn_dv,
    deorbit_burn_targeting, hohmann_transfer, plane_change_guidance, transfer_burn_phase,
    BiellipticSolution, PlaneChangeCommand, TransferBurnPhase, TransferSolution,
    BIELLIPTIC_FAVORABLE_RATIO,
};

/// Autopilot mode for the flight computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutopilotMode {
    #[default]
    Off,
    /// Gravity-turn ascent to orbit insertion.
    Ascent,
    /// Circularization burn at apoapsis.
    OrbitInsertion,
    /// Retrograde burn to lower periapsis for entry.
    Deorbit,
    /// Bank-angle management for atmospheric entry.
    Reentry,
    /// Powered descent with convex optimization (suicide burn / hover-slam).
    PoweredDescent,
    /// Booster flyback skeleton: retrograde pitch-over burn targeting
    /// return-to-launch-site downrange zeroing; hands off to
    /// [`AutopilotMode::EntryDescent`] for the unpowered atmospheric phase.
    Boostback,
    /// Unpowered booster descent: hold the stage engines-first along the
    /// air-relative velocity so grid fins trim a small angle of attack, then
    /// hand off to powered/terminal descent near the surface.
    EntryDescent,
    /// Terminal landing guidance.
    Landing,
    /// Two-impulse orbit transfer (Hohmann, or bi-elliptic when favorable):
    /// departure burn → coast to apsis → arrival burn. Target radius comes
    /// from [`crate::infrastructure::bevy_adapters::rocket::components::RocketAutopilot::
    /// transfer_target_radius_m`].
    Transfer,
    /// Station keeping / orbital maintenance.
    StationKeep,
    /// Rendezvous with target vehicle (future).
    Rendezvous,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::entities::rocket::RocketMissionState;
    use crate::domain::math::{DQuat, DVec3};
    use crate::domain::services::gravity::{
        circular_orbit_speed_mps, gravitational_acceleration, gravitational_parameter,
    };
    use crate::domain::services::physics_orbital::plane_change_dv;
    use crate::domain::services::reference_frames::{
        planet_inertial_enu_basis, PlanetInertialEnuError,
    };

    fn profile() -> AscentGuidanceProfile {
        AscentGuidanceProfile::new(0.0, 0.0, 80_000.0, 80.0_f64.to_radians())
    }

    fn up_dir() -> DVec3 {
        DVec3::new(0.0, 1.0, 0.0)
    }

    #[test]
    fn equatorial_orbit_from_equator_launches_due_east() {
        let spin_axis = DVec3::Z;
        let position_m = DVec3::X * 6_378_137.0;
        let basis = planet_inertial_enu_basis(position_m, spin_axis).unwrap();
        let heading = prograde_ascending_node_launch_heading(position_m, spin_axis, 0.0).unwrap();

        assert!((heading.azimuth_east_of_north_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        assert!((heading.direction_pci - basis.east).length() < 1e-12);
        assert!(heading.direction_pci.dot(basis.up).abs() < 1e-12);
    }

    #[test]
    fn ksc_28_5_degree_target_uses_the_eastward_ascending_solution() {
        use crate::domain::services::body_orientation::BodyOrientation;
        use crate::domain::services::ephemeris::{NaifBodyId, TdbEpoch};
        use crate::domain::services::planet_factory::PlanetFactory;
        use crate::domain::services::reference_frames::{
            body_fixed_to_planet_inertial, geodetic_to_body_fixed, planet_inertial_spin_axis,
        };
        use crate::domain::value_objects::launch_site_coordinates::predefined_sites;

        let orientation = BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "guidance-heading-test".to_owned(),
            DQuat::IDENTITY,
            DVec3::Z,
        );
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let position_m = body_fixed_to_planet_inertial(
            geodetic_to_body_fixed(&predefined_sites::kennedy_space_center(), &earth),
            &orientation,
        );
        let spin_axis = planet_inertial_spin_axis(&orientation);
        let basis = planet_inertial_enu_basis(position_m, spin_axis).unwrap();
        let target_inclination_rad = 28.5_f64.to_radians();
        let heading =
            prograde_ascending_node_launch_heading(position_m, spin_axis, target_inclination_rad)
                .unwrap();

        assert!(heading.azimuth_east_of_north_rad.to_degrees() > 80.0);
        assert!(heading.direction_pci.dot(basis.east) > 0.98);
        assert!(
            (target_inclination_rad.cos()
                - (1.0 - spin_axis.dot(basis.up).powi(2)).sqrt()
                    * heading.azimuth_east_of_north_rad.sin())
            .abs()
                < 1e-12
        );
    }

    #[test]
    fn papua_site_targets_its_own_latitude_inclination_due_east() {
        use crate::domain::services::body_orientation::BodyOrientation;
        use crate::domain::services::ephemeris::{NaifBodyId, TdbEpoch};
        use crate::domain::services::planet_factory::PlanetFactory;
        use crate::domain::services::reference_frames::{
            body_fixed_to_planet_inertial, geodetic_to_body_fixed, planet_inertial_spin_axis,
        };
        use crate::domain::value_objects::launch_site_coordinates::predefined_sites;

        let orientation = BodyOrientation::from_kernel(
            NaifBodyId::EARTH,
            TdbEpoch::j2000(),
            "guidance-papua-heading-test".to_owned(),
            DQuat::IDENTITY,
            DVec3::Z,
        );
        let earth = PlanetFactory::create_by_name("Earth").unwrap();
        let site = predefined_sites::papua_indonesia_coastal_lowland();
        let position_m =
            body_fixed_to_planet_inertial(geodetic_to_body_fixed(&site, &earth), &orientation);
        let spin_axis = planet_inertial_spin_axis(&orientation);
        let basis = planet_inertial_enu_basis(position_m, spin_axis).unwrap();
        let target_inclination_rad = site.latitude_deg.abs().to_radians();
        let heading =
            prograde_ascending_node_launch_heading(position_m, spin_axis, target_inclination_rad)
                .unwrap();

        // A prograde launch to an inclination equal to the site latitude is
        // (near) due east and reaches the target plane. Geodetic site latitude
        // differs slightly from the geocentric latitude the heading uses, so
        // the azimuth is close to, not exactly, 90 degrees.
        assert!(heading.azimuth_east_of_north_rad.to_degrees() > 80.0);
        assert!(heading.direction_pci.dot(basis.east) > 0.98);
    }

    #[test]
    fn launch_heading_achieves_the_target_inclination_about_the_rotation_axis() {
        // The heading formula uses the geometric pole for the local ENU
        // frame, but orbital inclination is measured about the physical
        // rotation axis (SC-08). For a prograde body in the reflected solar
        // frame that axis is the negative of the geometric pole. A horizontal
        // launch along the returned heading must therefore produce an orbit
        // whose angular momentum is `target` away from the rotation axis, not
        // from the pole.
        let spin_axis = DVec3::Z;
        let rotation_axis = -spin_axis;
        let latitude_rad = 28.5_f64.to_radians();
        let position_m = DVec3::X * latitude_rad.cos() + spin_axis * latitude_rad.sin();

        for target_deg in [28.5_f64, 45.0, 97.0, 135.0] {
            let target = target_deg.to_radians();
            let heading =
                prograde_ascending_node_launch_heading(position_m, spin_axis, target).unwrap();
            let h = position_m.cross(heading.direction_pci).normalize();
            let achieved = h.dot(rotation_axis).clamp(-1.0, 1.0).acos();
            assert!(
                (achieved - target).abs() < 1e-9,
                "target {target_deg} deg produced {:.6} deg about the rotation axis",
                achieved.to_degrees()
            );
        }
    }

    #[test]
    fn polar_orbit_from_equator_launches_northbound() {
        let spin_axis = DVec3::Z;
        let position_m = DVec3::X;
        let basis = planet_inertial_enu_basis(position_m, spin_axis).unwrap();
        let heading = prograde_ascending_node_launch_heading(
            position_m,
            spin_axis,
            std::f64::consts::FRAC_PI_2,
        )
        .unwrap();

        assert!(heading.azimuth_east_of_north_rad.abs() < 1e-12);
        assert!((heading.direction_pci - basis.north).length() < 1e-12);
    }

    #[test]
    fn arbitrary_tilted_spin_axis_defines_the_local_heading_frame() {
        let spin_axis = DVec3::new(0.2, 0.7, 0.68).normalize();
        let position_m = (DVec3::Y - spin_axis * spin_axis.y).normalize() * 7_000_000.0;
        let basis = planet_inertial_enu_basis(position_m, spin_axis).unwrap();
        let inclination_rad = 45.0_f64.to_radians();
        let heading =
            prograde_ascending_node_launch_heading(position_m, spin_axis, inclination_rad).unwrap();

        let expected =
            (basis.north * inclination_rad.cos() + basis.east * inclination_rad.sin()).normalize();
        assert!((heading.direction_pci - expected).length() < 1e-12);
        assert!(heading.direction_pci.dot(basis.up).abs() < 1e-12);
    }

    #[test]
    fn target_below_launch_site_latitude_is_rejected() {
        let spin_axis = DVec3::Z;
        let latitude_rad = 30.0_f64.to_radians();
        let position_m = DVec3::X * latitude_rad.cos() + spin_axis * latitude_rad.sin();

        assert_eq!(
            prograde_ascending_node_launch_heading(position_m, spin_axis, 10.0_f64.to_radians(),),
            Err(AscendingNodeLaunchHeadingError::UnreachableInclination)
        );
    }

    #[test]
    fn polar_launch_site_returns_an_explicit_safe_error() {
        assert_eq!(
            prograde_ascending_node_launch_heading(DVec3::Z, DVec3::Z, std::f64::consts::FRAC_PI_2),
            Err(AscendingNodeLaunchHeadingError::InvalidLocalFrame(
                PlanetInertialEnuError::PolarPosition
            ))
        );
    }

    #[test]
    fn gravity_turn_ramps_pitch_with_altitude() {
        let p = profile();
        assert_eq!(gravity_turn_pitch_angle(&p, 0.0), 0.0);
        assert_eq!(
            gravity_turn_pitch_angle(&p, 40_000.0),
            40.0_f64.to_radians()
        );
        assert!((gravity_turn_pitch_angle(&p, 80_000.0) - 80.0_f64.to_radians()).abs() < 1e-12);
        // Clamps beyond the profile.
        assert!((gravity_turn_pitch_angle(&p, 200_000.0) - 80.0_f64.to_radians()).abs() < 1e-12);
    }

    #[test]
    fn gravity_turn_direction_pitches_toward_azimuth() {
        let p = profile();
        let axis = pitch_axis_from_reference(up_dir(), DVec3::Z).unwrap();
        let dir = gravity_turn_direction(&p, up_dir(), axis, 80_000.0);
        // Rotated 80° from vertical toward the horizontal plane.
        assert!((dir.dot(up_dir()) - 80.0_f64.to_radians().cos()).abs() < 1e-9);
        // Horizontal component grows with altitude.
        let vertical = gravity_turn_direction(&p, up_dir(), axis, 0.0);
        assert!((vertical - up_dir()).length() < 1e-9);
    }

    #[test]
    fn pitch_axis_is_horizontal_and_normalized() {
        let axis = pitch_axis_from_reference(up_dir(), DVec3::Z).unwrap();
        assert!((axis.length() - 1.0).abs() < 1e-12);
        assert!(axis.dot(up_dir()).abs() < 1e-12);
        assert!(pitch_axis_from_reference(DVec3::Z, DVec3::Z).is_none());
    }

    #[test]
    fn gated_pitch_holds_vertical_until_gate_passes() {
        let p = profile();
        // Well past the time schedule start (10 s) but low and slow: the
        // gate must keep the vehicle exactly vertical (electron tower-tip
        // regression).
        assert!((gravity_turn_pitch_angle_gated(&p, 65.0, 30.0, 13.0)).abs() < 1e-12);
        assert!((gravity_turn_pitch_angle_gated(&p, 0.0, 60.0, 0.0)).abs() < 1e-12);
        // High enough but still slow: altitude condition alone is not enough.
        assert!((gravity_turn_pitch_angle_gated(&p, 500.0, 30.0, 10.0)).abs() < 1e-12);
        // Fast but too low: vertical-speed condition alone is not enough.
        assert!((gravity_turn_pitch_angle_gated(&p, 100.0, 30.0, 80.0)).abs() < 1e-12);
    }

    #[test]
    fn gated_pitch_engages_combined_schedule_once_gate_clears() {
        let p = profile();
        let alt = 2_000.0;
        let t = 20.0;
        let vs = 100.0;
        assert!(ascent_pitch_gate_clear(&p, alt, vs));
        let gated = gravity_turn_pitch_angle_gated(&p, alt, t, vs);
        let combined = gravity_turn_pitch_angle_combined(&p, alt, t);
        assert!((gated - combined).abs() < 1e-12);

        // Inclusive thresholds: a gate met exactly engages the turn.
        assert!(ascent_pitch_gate_clear(
            &p,
            p.pitch_gate_min_altitude_m,
            p.pitch_gate_min_vertical_speed_mps
        ));
    }

    #[test]
    fn latched_pitch_over_survives_high_altitude_vertical_speed_drop() {
        // Regression: a vehicle that has already cleared the tower and pitched
        // over must keep its gravity-turn attitude when vertical speed dips
        // below the gate while coasting near apogee. The stateless gate would
        // command a return to vertical, which is the "almost upright at high
        // altitude" defect.
        let p = profile();
        let mut engaged = false;
        engaged = ascent_pitch_gate_engaged(engaged, &p, 200.0, 60.0);
        assert!(engaged, "clearing the gate engages the pitch-over");

        // Later, high and nearly out of vertical speed (through apogee).
        engaged = ascent_pitch_gate_engaged(engaged, &p, 298_000.0, -40.0);
        assert!(engaged, "the gate must not disengage for the ascent");

        let t = 200.0;
        let angle = gravity_turn_pitch_angle_engaged(&p, 298_000.0, t, engaged);
        let combined = gravity_turn_pitch_angle_combined(&p, 298_000.0, t);
        assert!(
            (angle - combined).abs() < 1e-12,
            "engaged ascent must keep following the pitch schedule, got {angle}"
        );
        assert!(
            angle > 1.0,
            "the vehicle must remain pitched over, not revert vertical"
        );

        let axis = pitch_axis_from_reference(up_dir(), DVec3::Z).unwrap();
        let dir = gravity_turn_direction_engaged(&p, up_dir(), axis, 298_000.0, t, true);
        assert!(
            dir.dot(up_dir()) < 0.5,
            "the latched direction must not snap back to the local vertical"
        );
    }

    #[test]
    fn gated_direction_matches_gated_pitch() {
        let p = profile();
        let axis = pitch_axis_from_reference(up_dir(), DVec3::Z).unwrap();
        // Below the gate: direction is exactly the local vertical.
        let dir = gravity_turn_direction_gated(&p, up_dir(), axis, 50.0, 30.0, 5.0);
        assert!((dir - up_dir()).length() < 1e-9);
        // Above the gate: tilted away from vertical by the schedule angle.
        let angle = gravity_turn_pitch_angle_gated(&p, 40_000.0, 90.0, 300.0);
        let dir = gravity_turn_direction_gated(&p, up_dir(), axis, 40_000.0, 90.0, 300.0);
        assert!((dir.dot(up_dir()) - angle.cos()).abs() < 1e-9);
    }

    #[test]
    fn attitude_points_body_y_along_direction() {
        let dir = DVec3::new(0.0, 1.0, 0.0);
        let q = attitude_from_direction(dir);
        let body_y = q * DVec3::Y;
        assert!((body_y - dir).length() < 1e-9);
    }

    #[test]
    fn prograde_aligns_with_velocity() {
        let vel = DVec3::new(7_600.0, 0.0, 0.0);
        let q = prograde_attitude(vel);
        assert!((q * DVec3::Y - DVec3::X).length() < 1e-9);
        assert_eq!(prograde_attitude(DVec3::ZERO), DQuat::IDENTITY);
    }

    #[test]
    fn phase_selects_distinct_targets() {
        let p = profile();
        let axis = pitch_axis_from_reference(up_dir(), DVec3::Z).unwrap();
        let vel = DVec3::new(7_600.0, 0.0, 0.0);

        let launch =
            target_attitude_for_phase(RocketMissionState::Launch, &p, up_dir(), axis, 0.0, vel);
        let ascent = target_attitude_for_phase(
            RocketMissionState::Ascent,
            &p,
            up_dir(),
            axis,
            80_000.0,
            vel,
        );
        let orbit =
            target_attitude_for_phase(RocketMissionState::Orbit, &p, up_dir(), axis, 80_000.0, vel);

        assert!((launch * DVec3::Y - up_dir()).length() < 1e-9);
        // Ascent tilts from vertical.
        assert!((ascent * DVec3::Y).dot(up_dir()) < 1.0 - 1e-3);
        // Orbit aligns with the velocity.
        assert!((orbit * DVec3::Y - DVec3::X).length() < 1e-9);
    }

    #[test]
    fn phase_advances_launch_ascent_orbit() {
        assert_eq!(
            advance_ascent_phase(RocketMissionState::Launch, 1_000.0, 5_000.0, false,),
            RocketMissionState::Launch
        );
        assert_eq!(
            advance_ascent_phase(RocketMissionState::Launch, 6_000.0, 5_000.0, false,),
            RocketMissionState::Ascent
        );
        assert_eq!(
            advance_ascent_phase(RocketMissionState::Ascent, 200_000.0, 5_000.0, true,),
            RocketMissionState::Orbit
        );
        // An unsafe or incomplete target state stays in ascent.
        assert_eq!(
            advance_ascent_phase(RocketMissionState::Ascent, 200_000.0, 5_000.0, false,),
            RocketMissionState::Ascent
        );
    }

    #[test]
    fn deorbit_burn_dv_positive_for_lower_periapsis() {
        let mu = 3.986e14; // Earth
        let orbit_r = 6_771_000.0; // 400 km altitude
        let target_peri = 6_471_000.0; // 100 km periapsis
        let dv = deorbit_burn_dv(orbit_r, target_peri, mu);
        assert!(dv > 0.0);
        assert!(dv < 200.0); // Reasonable deorbit burn
    }

    #[test]
    fn hohmann_matches_reference_values() {
        let mu = 3.986e14; // Earth
        let leo = 6_678_000.0; // ~300 km altitude
        let geo = 42_164_000.0;
        let t = hohmann_transfer(leo, geo, mu);
        // Classical LEO→GEO figures: Δv ≈ 2.43 + 1.47 km/s over ≈ 5.27 h.
        assert!(
            (t.departure_dv_mps - 2_430.0).abs() < 60.0,
            "departure dv {}",
            t.departure_dv_mps
        );
        assert!(
            (t.arrival_dv_mps - 1_470.0).abs() < 60.0,
            "arrival dv {}",
            t.arrival_dv_mps
        );
        assert!(
            (t.transfer_time_s - 18_930.0).abs() < 300.0,
            "transfer time {}",
            t.transfer_time_s
        );

        // Direction-symmetric: lowering costs the same impulses.
        let back = hohmann_transfer(geo, leo, mu);
        assert!((back.total_dv_mps() - t.total_dv_mps()).abs() < 1e-9);
        assert!((back.transfer_time_s - t.transfer_time_s).abs() < 1e-6);

        // Degenerate: same orbit → zero cost.
        let none = hohmann_transfer(leo, leo, mu);
        assert!(none.total_dv_mps() < 1e-9);
    }

    #[test]
    fn bielliptic_ratio_boundary_and_budget() {
        // Below the classical ratio the Hohmann wins (or ties) by rule.
        assert!(!bielliptic_potentially_favorable(7_000_000.0, 80_000_000.0));
        assert!(bielliptic_potentially_favorable(7_000_000.0, 90_000_000.0));

        // A tall bi-elliptic for a >11.94 ratio must be a valid maneuver:
        // positive finite impulses and a longer coast than the Hohmann.
        let mu = 3.986e14;
        let r1 = 7_000_000.0;
        let r2 = 100_000_000.0;
        let rb = 500_000_000.0;
        let b = bielliptic_transfer(r1, r2, rb, mu);
        assert!(b.departure_dv_mps > 0.0 && b.mid_dv_mps.is_finite());
        assert!(b.arrival_dv_mps > 0.0 && b.arrival_dv_mps < 1_000.0);
        let h = hohmann_transfer(r1, r2, mu);
        assert!(
            b.transfer_time_s > h.transfer_time_s * 5.0,
            "bi-elliptic via {} m must take far longer",
            rb
        );
        // Independent half-period sum for a1 = 253,500,000 m and
        // a2 = 300,000,000 m at mu = 3.986e14 m^3/s^2. Factoring the square
        // root over a1^3 + a2^3 understates this by ~29 %.
        assert!(
            (b.transfer_time_s - 1_452_750.700_852_619).abs() < 1.0e-6,
            "bi-elliptic duration {} s is not the sum of the two half-periods",
            b.transfer_time_s
        );
    }

    #[test]
    fn plane_change_and_combined_identity() {
        // Pure rotation: Δv = 2 v sin(i/2).
        let speed = 7_600.0;
        let i = 30.0_f64.to_radians();
        let expected = 2.0 * speed * (i / 2.0).sin();
        assert!((plane_change_dv(speed, i) - expected).abs() < 1e-9);
        // Zero change costs nothing.
        assert_eq!(plane_change_dv(speed, 0.0), 0.0);

        // The combined-maneuver identity is the law of cosines: at a right
        // angle it degenerates to the hypotenuse; with equal magnitudes and
        // a nearly-opposed angle it stays below the sequential sum.
        let (a, b) = (300.0_f64, 400.0_f64);
        let right_angle = std::f64::consts::FRAC_PI_2;
        assert!((combined_maneuver_dv(a, b, right_angle) - 500.0).abs() < 1e-9);

        let v = 1_000.0_f64;
        let almost_opposed = 170.0_f64.to_radians();
        let combined = combined_maneuver_dv(v, v, almost_opposed);
        assert!(
            combined < 2.0 * v && combined > std::f64::consts::SQRT_2 * v * 0.99,
            "combined {combined} outside the geometric expectation"
        );
        // Zero angle between identical vectors cancels completely.
        assert_eq!(combined_maneuver_dv(v, v, 0.0), 0.0);
    }

    /// Scenario `hohmann_simulated` (Phase 17): apply both solver burns to a
    /// real two-body integration (authoritative gravity + the production
    /// semi-implicit Euler, dt = 1 s) and verify the vehicle actually arrives
    /// on the target circle. Tolerances: arrival radius 0.1 % of r2 (bounded
    /// integration error at 1 s steps), final speed 0.1 %.
    #[test]
    fn hohmann_burns_simulate_to_a_circular_arrival() {
        let earth_mass_kg = 5.97237e24;
        let mu = gravitational_parameter(earth_mass_kg);
        let (r1, r2) = (6_678_000.0_f64, 42_164_000.0_f64);
        let t = hohmann_transfer(r1, r2, mu);

        let dt = 1.0;
        let mut pos = DVec3::new(r1, 0.0, 0.0);
        let mut vel = DVec3::new(0.0, 0.0, (mu / r1).sqrt());

        // Departure burn: prograde (tangential +Z here).
        vel += DVec3::new(0.0, 0.0, t.departure_dv_mps);

        // Coast half an ellipse.
        let coast_steps = (t.transfer_time_s / dt).round() as u32;
        for _ in 0..coast_steps {
            vel += gravitational_acceleration(earth_mass_kg, pos, DVec3::ZERO) * dt;
            pos += vel * dt;
        }
        assert!(
            ((pos.length() - r2) / r2).abs() < 1e-3,
            "transfer did not arrive at apoapsis r2: {}",
            pos.length()
        );

        // Arrival burn: prograde along the local tangential direction.
        let radial = pos.normalize();
        let tangential = DVec3::new(-radial.z, 0.0, radial.x);
        vel += tangential * t.arrival_dv_mps;

        // One full revolution later the orbit must still be the target circle.
        let period2 = std::f64::consts::PI * 2.0 * (r2 * r2 * r2 / mu).sqrt();
        let mut worst = 0.0_f64;
        for _ in 0..((period2 / dt) as u32) {
            vel += gravitational_acceleration(earth_mass_kg, pos, DVec3::ZERO) * dt;
            pos += vel * dt;
            worst = worst.max(((pos.length() - r2) / r2).abs());
        }
        assert!(
            worst < 1e-3,
            "arrival orbit not circular: worst drift {worst}"
        );
        assert!(
            ((vel.length() - (mu / r2).sqrt()) / (mu / r2).sqrt()).abs() < 1e-3,
            "arrival speed {} vs circular {}",
            vel.length(),
            (mu / r2).sqrt()
        );
    }

    #[test]
    fn transfer_phase_classification_walks_burn_coast_burn() {
        let r_now = 7_000_000.0_f64;
        let target = 10_000_000.0_f64;

        // Still in the parking orbit: apoapsis not yet raised.
        assert_eq!(
            transfer_burn_phase(r_now, target, r_now + 50_000.0, r_now, 0.007),
            TransferBurnPhase::Departure
        );
        // Apoapsis at the target but still elliptical: coasting.
        assert_eq!(
            transfer_burn_phase(r_now, target, target, r_now, 0.15),
            TransferBurnPhase::Coast
        );
        // Circularized at the target: done.
        assert_eq!(
            transfer_burn_phase(target, target, target, target, 0.001),
            TransferBurnPhase::Done
        );

        // Lowering: the transfer's current point is apoapsis, and the burn
        // ends when periapsis reaches the target.
        let parking = 10_000_000.0_f64;
        let lower_target = 7_000_000.0_f64;
        assert_eq!(
            transfer_burn_phase(parking, lower_target, parking, parking, 0.0),
            TransferBurnPhase::Departure
        );
        assert_eq!(
            transfer_burn_phase(parking, lower_target, parking, lower_target, 0.1),
            TransferBurnPhase::Coast
        );
    }

    #[test]
    fn deorbit_burn_targeting_returns_retrograde() {
        let pos = DVec3::new(6_771_000.0, 0.0, 0.0);
        let vel = DVec3::new(0.0, 7_600.0, 0.0);
        let mu = 3.986e14;
        let (dv, att) = deorbit_burn_targeting(pos, vel, 6_471_000.0, mu);
        assert!(dv > 0.0);
        // Attitude should point opposite to velocity (retrograde).
        let body_y = att * DVec3::Y;
        let retrograde = -vel.normalize();
        assert!((body_y - retrograde).length() < 1e-6);
    }

    #[test]
    fn boostback_burns_opposing_downrange_velocity() {
        // Vehicle ~100 km downrange of the pad, flying further away.
        let radius = 6_371_000.0;
        let site = DVec3::new(radius, 0.0, 0.0);
        let theta = 100_000.0 / radius; // central angle for ~100 km arc
        let position = DVec3::new(
            radius * theta.cos() * (radius + 200_000.0) / radius,
            radius * theta.sin() * (radius + 200_000.0) / radius,
            0.0,
        )
        .normalize()
            * (radius + 200_000.0);
        // Tangential unit vector at the vehicle (direction of increasing θ).
        let tangent = DVec3::new(-position.y, position.x, 0.0).normalize();
        let velocity = tangent * 300.0;

        let cmd = boostback_guidance(position, velocity, site, 25_000.0, 1_000_000.0);

        assert!(!cmd.complete, "far and fast must not be complete");
        assert!(cmd.throttle > 0.0, "must command a burn");
        // Thrust direction opposes the receding horizontal velocity.
        let thrust_dir = cmd.attitude * DVec3::Y;
        assert!(
            thrust_dir.dot(tangent) < 0.0,
            "must burn back toward pad (against tangent)"
        );
    }

    #[test]
    fn boostback_completes_over_the_pad_when_slow() {
        let radius = 6_371_000.0;
        let site = DVec3::new(radius, 0.0, 0.0);
        // Radially above the pad at 200 km with a ~100 m tangential offset.
        let position = site + DVec3::X * 200_000.0 + DVec3::Y * 100.0;
        let velocity = DVec3::new(-5.0, 0.0, 0.0); // nearly null horizontally
        let cmd = boostback_guidance(position, velocity, site, 25_000.0, 1_000_000.0);
        assert!(cmd.complete);
    }

    #[test]
    fn boostback_zero_horizontal_error_gives_no_burn() {
        let site = DVec3::new(6_371_000.0, 0.0, 0.0);
        // Vehicle radially above the pad: no horizontal error.
        let up = site.normalize();
        let pos = site + up * 200_000.0;
        let cmd = boostback_guidance(pos, DVec3::ZERO, site, 25_000.0, 1_000_000.0);
        assert_eq!(cmd.throttle, 0.0, "no horizontal state error → coast");
        // Pad is directly below: boostback hands off to the landing leg.
        assert!(cmd.complete);
    }

    #[test]
    fn reentry_bank_angle_zero_when_within_corridor() {
        let config = DescentGuidanceConfig::default();
        let bank = reentry_bank_angle(80_000.0, 3000.0, 10_000.0, 100_000.0, 2.0, &config, 0.0);
        assert!((bank - 0.0).abs() < 1e-6);
    }

    #[test]
    fn reentry_bank_angle_90_deg_when_violating_constraints() {
        let config = DescentGuidanceConfig::default();
        let bank = reentry_bank_angle(50_000.0, 5000.0, 100_000.0, 2_000_000.0, 6.0, &config, 0.0);
        assert!((bank.abs() - 90.0_f64.to_radians()).abs() < 1e-6);
    }

    #[test]
    fn reentry_bank_angle_keeps_the_left_negative_sign_in_both_corridor_states() {
        let config = DescentGuidanceConfig::default();
        let max_crossrange_bank = 30.0_f64.to_radians();
        let left_target = reentry_bank_angle(
            80_000.0, 3_000.0, 10_000.0, 100_000.0, 2.0, &config, 10_000.0,
        );
        let right_target = reentry_bank_angle(
            80_000.0, 3_000.0, 10_000.0, 100_000.0, 2.0, &config, -10_000.0,
        );
        let expected_magnitude = 0.1 * max_crossrange_bank;
        assert!(
            (left_target + expected_magnitude).abs() < 1e-9,
            "positive (left) crossrange must command a negative bank, got {left_target}"
        );
        assert!(
            (right_target - expected_magnitude).abs() < 1e-9,
            "negative (right) crossrange must command a positive bank, got {right_target}"
        );

        let violating_left = reentry_bank_angle(
            50_000.0, 5_000.0, 100_000.0, 100_000.0, 6.0, &config, 10_000.0,
        );
        let violating_right = reentry_bank_angle(
            50_000.0, 5_000.0, 100_000.0, 100_000.0, 6.0, &config, -10_000.0,
        );
        assert!((violating_left + 90.0_f64.to_radians()).abs() < 1e-9);
        assert!((violating_right - 90.0_f64.to_radians()).abs() < 1e-9);
    }

    #[test]
    fn enhanced_reentry_bank_angle_corrects_constraints_with_zero_reference_bank() {
        let config = DescentGuidanceConfig::default();
        let violating = reentry_bank_angle_enhanced(
            50_000.0, 5_000.0, 10_000.0, 100_000.0, 6.0, &config, 10_000.0, 0.0, 0.0,
        );
        let expected_violation = -(2.0 * 10.0_f64.to_radians());
        assert!(
            (violating - expected_violation).abs() < 1e-9,
            "violating g-load with zero reference must increase bank to -20 deg, got {} deg",
            violating.to_degrees()
        );

        let approaching = reentry_bank_angle_enhanced(
            80_000.0, 3_000.0, 10_000.0, 100_000.0, 3.0, &config, 10_000.0, 0.0, 0.0,
        );
        let expected_approach = -(2.0_f64.to_radians());
        assert!(
            (approaching - expected_approach).abs() < 1e-9,
            "approaching margin with zero reference must add 2 deg, got {} deg",
            approaching.to_degrees()
        );

        // A negative reference bank is a magnitude; crossrange owns the sign.
        let negative_reference = reentry_bank_angle_enhanced(
            50_000.0,
            5_000.0,
            10_000.0,
            100_000.0,
            6.0,
            &config,
            -10_000.0,
            0.0,
            -30.0_f64.to_radians(),
        );
        let expected_negative_reference = 50.0_f64.to_radians();
        assert!(
            (negative_reference - expected_negative_reference).abs() < 1e-9,
            "magnitude and right-crossrange sign mismatch: {} deg",
            negative_reference.to_degrees()
        );

        // A negative downrange adjustment clamps at zero instead of flipping
        // the bank to the opposite side.
        let clamped = reentry_bank_angle_enhanced(
            80_000.0,
            3_000.0,
            10_000.0,
            100_000.0,
            2.0,
            &config,
            10_000.0,
            -2_000_000.0,
            0.0,
        );
        assert_eq!(clamped, 0.0);
    }

    #[test]
    fn surface_range_errors_follow_the_local_flight_frame() {
        let radius_m = 6_371_000.0;
        let position = DVec3::new(radius_m, 0.0, 0.0);
        let velocity = DVec3::Y * 1_000.0;

        // A target ahead along +Y has positive downrange and no crossrange.
        let ahead = DVec3::new(radius_m, 100_000.0, 0.0).normalize() * radius_m;
        let range_errors = target_surface_range_errors_m(position, velocity, ahead, radius_m);
        assert!(range_errors.crossrange_m.abs() < 1e-6);
        assert!(range_errors.downrange_m > 99_000.0 && range_errors.downrange_m < 100_000.0);

        // At this location the vehicle's left is -Z, matching the bank sign
        // convention used by `reentry_bank_angle_enhanced`.
        let left = DVec3::new(radius_m, 0.0, -100_000.0).normalize() * radius_m;
        let range_errors = target_surface_range_errors_m(position, velocity, left, radius_m);
        assert!(range_errors.crossrange_m > 99_000.0 && range_errors.crossrange_m < 100_000.0);
        assert!(range_errors.downrange_m.abs() < 1e-6);
    }

    #[test]
    fn banked_attitude_rolls_about_the_longitudinal_axis() {
        let direction = DVec3::new(0.2, 0.9, 0.3).normalize();
        let bank = 30.0_f64.to_radians();
        let attitude = banked_attitude_from_direction(direction, bank);
        assert!((attitude * DVec3::Y).dot(direction) > 1.0 - 1e-12);
        let unbanked = attitude_from_direction(direction) * DVec3::X;
        let banked = attitude * DVec3::X;
        assert!(unbanked.angle_between(banked) > 0.1);
    }

    #[test]
    fn default_landing_target_is_on_surface_directly_below_vehicle() {
        let position = DVec3::new(6_371_000.0 + 5_000.0, 0.0, 0.0);
        let target = default_surface_landing_target(position, 6_371_000.0);
        assert!((target.length() - 6_371_000.0).abs() < 1e-9);
        assert!(target.normalize().dot(position.normalize()) > 1.0 - 1e-12);
    }

    #[test]
    fn descent_phase_transitions() {
        let config = DescentGuidanceConfig::default();

        // Orbit -> DeorbitBurn (external)
        let p = advance_descent_phase(
            RocketMissionState::Orbit,
            400_000.0,
            7600.0,
            0.0,
            false,
            true,
            &config,
        );
        assert_eq!(p, RocketMissionState::Orbit); // External command needed

        // DeorbitBurn -> ReentryCorridor
        let p = advance_descent_phase(
            RocketMissionState::DeorbitBurn,
            100_000.0,
            7000.0,
            1000.0,
            true,
            true,
            &config,
        );
        assert_eq!(p, RocketMissionState::ReentryCorridor);

        // ReentryCorridor -> PoweredDescent
        let p = advance_descent_phase(
            RocketMissionState::ReentryCorridor,
            5_000.0,
            200.0,
            1000.0,
            true,
            true,
            &config,
        );
        assert_eq!(p, RocketMissionState::PoweredDescent);

        // PoweredDescent -> Landing
        let p = advance_descent_phase(
            RocketMissionState::PoweredDescent,
            50.0,
            1.0,
            100.0,
            true,
            true,
            &config,
        );
        assert_eq!(p, RocketMissionState::Landing);

        // ReentryCorridor -> UnpoweredDescent (no engines)
        let p = advance_descent_phase(
            RocketMissionState::ReentryCorridor,
            5_000.0,
            200.0,
            1000.0,
            true,
            false,
            &config,
        );
        assert_eq!(p, RocketMissionState::UnpoweredDescent);

        // A failed ascent below the entry interface must no longer keep its
        // ascent phase and full-throttle command while descending.
        let p = advance_descent_phase(
            RocketMissionState::Ascent,
            12_000.0,
            220.0,
            8_000.0,
            true,
            false,
            &config,
        );
        assert_eq!(p, RocketMissionState::UnpoweredDescent);
    }

    /// Item 2.9: a domain-level integration of the whole descent chain —
    /// deorbit targeting → reentry-corridor bank management → powered descent →
    /// terminal hover-slam/suicide-burn. Not a full 6-DOF flight, but it drives
    /// one representative state through every guidance phase and checks the
    /// physical ordering the phase logic depends on.
    #[test]
    fn full_descent_chain_deorbit_reentry_terminal() {
        const EARTH_MASS_KG: f64 = 5.97237e24;
        const EARTH_RADIUS_M: f64 = 6_371_000.0;
        let mu = gravitational_parameter(EARTH_MASS_KG);
        let config = DescentGuidanceConfig::default();
        let pad = DVec3::new(EARTH_RADIUS_M, 0.0, 0.0);
        let up = pad.normalize();

        // 1) Deorbit: circular LEO at 200 km. Burn must be positive delta-v and
        // retrograde (body +Y opposite the velocity vector).
        let r_orbit = EARTH_RADIUS_M + 200_000.0;
        let v_orbit = circular_orbit_speed_mps(EARTH_MASS_KG, r_orbit);
        let pos = DVec3::new(r_orbit, 0.0, 0.0);
        let vel = DVec3::new(0.0, 0.0, v_orbit);
        let target_periapsis = EARTH_RADIUS_M + config.entry_interface_altitude_m;
        let (dv, attitude) = deorbit_burn_targeting(pos, vel, target_periapsis, mu);
        assert!(dv > 0.0, "deorbit burn delta-v must be positive");
        let body_y = attitude * DVec3::Y;
        assert!(body_y.dot(vel) < 0.0, "deorbit burn must be retrograde");

        // 2) Reentry corridor: nominal state in the corridor ⇒ small crossrange
        // bank; violating g-load ⇒ bank to ~90° with the crossrange sign.
        let nominal = reentry_bank_angle(
            80_000.0, 7_000.0, 20_000.0, 300_000.0, 2.0, &config, 10_000.0,
        );
        assert!(nominal.abs() <= 30.0_f64.to_radians());

        let violating_g = reentry_bank_angle(
            80_000.0,
            7_000.0,
            20_000.0,
            300_000.0,
            config.max_g_load + 1.0,
            &config,
            10_000.0,
        );
        assert!(
            (violating_g.abs() - 90.0_f64.to_radians()).abs() < 1e-9,
            "violating g-load must bank to 90°, got {}°",
            violating_g.to_degrees()
        );
        assert!(
            violating_g < 0.0,
            "positive crossrange ⇒ left (negative) bank"
        );

        // 3) Powered descent (convex): a plausible initiation state — subsonic,
        // descending fast enough that braking is required. The command must be
        // bounded to the engine envelope and finite.
        let descent_pos = DVec3::new(EARTH_RADIUS_M + 1_500.0, 0.0, 0.0);
        let descent_vel = -up * 80.0; // falling at 80 m/s
        let (thrust, _) = powered_descent_guidance_convex(
            descent_pos,
            descent_vel,
            pad,
            40_000.0,
            8.0e5,
            3.0e5,
            20.0_f64.to_radians(),
            9.81,
            12.0,
        );
        assert!(thrust.length().is_finite());
        assert!(
            thrust.length() >= 3.0e5 - 1.0 && thrust.length() <= 8.0e5 + 1.0,
            "thrust {} outside engine envelope",
            thrust.length()
        );

        // 4) Terminal hover-slam brake: descending well below the target rate,
        // the commanded thrust must point up (brake the fall) and contain a
        // component opposing any horizontal drift (nulls it).
        let (h_thrust, _) = hover_slam_guidance(
            descent_pos,
            -up * 30.0 + DVec3::new(0.0, 0.0, 25.0), // descend + drift +Z
            pad,
            40_000.0,
            8.0e5,
            9.81,
            -1.0, // target descent rate
        );
        assert!(h_thrust.dot(up) > 0.0, "hover-slam must brake the fall");
        let horizontal_thrust = h_thrust - up * h_thrust.dot(up);
        assert!(
            horizontal_thrust.dot(DVec3::Z) < 0.0,
            "hover-slam must oppose the horizontal drift"
        );

        // 5) Suicide burn: gates on the computed arrest altitude — too high, no
        // burn; within it, burn. `up` is the radial (+X) direction at the pad.
        let (_, _, _, should_burn_high) =
            suicide_burn_guidance(pad + up * 60_000.0, -up * 100.0, pad, 40_000.0, 8.0e5, 9.81);
        assert!(
            !should_burn_high,
            "must not burn while far above the suicide altitude"
        );

        // ~100 m up at 50 m/s: 50²/(2·(20−9.81)) ≈ 123 m arrest altitude, so a
        // 100 m start is inside it and the burn must ignite.
        let (_, _, _, should_burn_near) =
            suicide_burn_guidance(pad + up * 100.0, -up * 50.0, pad, 40_000.0, 8.0e5, 9.81);
        assert!(
            should_burn_near,
            "must ignite once inside the suicide burn altitude"
        );
    }

    #[test]
    fn terminal_landing_guidance_keeps_main_thrust_above_the_horizon() {
        let up = DVec3::X;
        let target = up * 6_371_000.0;
        let position = target + up * 100.0;
        let (thrust, attitude) = terminal_landing_guidance(
            position,
            up * 12.0 + DVec3::Z * 8.0,
            target,
            100.0,
            40_000.0,
            800_000.0,
            9.81,
            &mut LandingBurnSequence::default(),
        );

        assert!(thrust.dot(up) > 0.0, "terminal thrust must remain upward");
        assert!(
            (attitude * DVec3::Y).angle_between(up) <= 12.0_f64.to_radians() + 1e-9,
            "terminal attitude must remain inside the landing tilt envelope"
        );
    }

    /// Above the divert speed the law must coast until a maximum-thrust retro
    /// burn can null the velocity within the remaining distance, then point the
    /// engine opposite the velocity. A target beyond that distance must not
    /// spend propellant: the high-speed stage has no way to stop short of it.
    #[test]
    fn terminal_guidance_retro_burns_only_inside_the_stopping_distance() {
        let up = DVec3::X;
        let position = up * 5_000.0;
        // 600 m/s on a ~60-degree flight path toward +Z.
        let velocity = -up * 520.0 + DVec3::Z * 150.0;
        let along_track_target = position - up * 5_000.0 + DVec3::Z * 1_800.0;
        let (thrust, attitude) = terminal_landing_guidance(
            position,
            velocity,
            along_track_target,
            5_000.0,
            30_000.0,
            845_000.0,
            9.81,
            &mut LandingBurnSequence::default(),
        );
        assert!(
            thrust.dot(velocity) < 0.0,
            "the divert must oppose velocity: {thrust:?}"
        );
        assert!((thrust.length() - 845_000.0).abs() < 1e-6);
        assert!(
            (attitude * DVec3::Y).angle_between(-velocity.normalize()) < 1e-9,
            "the divert attitude must point retrograde"
        );

        let beyond_stopping_distance = position - up * 5_000.0 + DVec3::Z * 700_000.0;
        let (coast, _) = terminal_landing_guidance(
            position,
            velocity,
            beyond_stopping_distance,
            5_000.0,
            30_000.0,
            845_000.0,
            9.81,
            &mut LandingBurnSequence::default(),
        );
        assert_eq!(
            coast,
            DVec3::ZERO,
            "a target beyond the stopping distance must not burn propellant"
        );
    }

    /// The ignition margin commits the burn before the idealized stopping
    /// point. It is a control margin (throttle slew and engine start are not
    /// instantaneous), not extra thrust: the returned force is still the real
    /// maximum.
    #[test]
    fn ignition_margin_commits_before_the_idealized_stopping_point() {
        let up = DVec3::X;
        let position = up * 5_000.0;
        let velocity = -up * 520.0 + DVec3::Z * 150.0;

        // Inside the margin envelope, outside the idealized stopping point.
        let speed = velocity.length();
        let net_deceleration = 845_000.0 / 30_000.0 - (-up * 9.81).dot(velocity / speed);
        let ideal_stopping_distance = speed * speed / (2.0 * net_deceleration);
        let target = position + velocity.normalize() * ideal_stopping_distance * 1.1;
        let (with_margin, _) = terminal_landing_guidance(
            position,
            velocity,
            target,
            5_000.0,
            30_000.0,
            845_000.0,
            9.81,
            &mut LandingBurnSequence::default(),
        );
        assert!(
            with_margin.dot(velocity) < 0.0,
            "the margin must commit a retrograde burn"
        );
        assert!(
            (with_margin.length() - 845_000.0).abs() < 1e-6,
            "the margin changes ignition timing, not delivered thrust"
        );

        // Beyond the margin envelope the law must still coast.
        let too_far = position - up * 5_000.0 + DVec3::Z * 30_000.0;
        let (coast, _) = terminal_landing_guidance(
            position,
            velocity,
            too_far,
            5_000.0,
            30_000.0,
            845_000.0,
            9.81,
            &mut LandingBurnSequence::default(),
        );
        assert_eq!(
            coast,
            DVec3::ZERO,
            "a target beyond the ignition envelope must not burn propellant"
        );
    }

    #[test]
    fn landing_guidance_fails_closed_on_non_finite_or_invalid_inputs() {
        let up = DVec3::X;
        let target = up * 6_371_000.0;
        let position = target + up * 100.0;
        let velocity = -up * 20.0;
        let config = DescentGuidanceConfig::default();

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                default_surface_landing_target(DVec3::new(bad, 0.0, 0.0), 6_371_000.0),
                DVec3::ZERO
            );
            assert_eq!(default_surface_landing_target(position, bad), DVec3::ZERO);

            // Terminal guidance must not mutate the burn latch or return NaN
            // thrust when any state or parameter is non-finite.
            let mut sequence = LandingBurnSequence::Retrograde;
            let cases = [
                terminal_landing_guidance(
                    DVec3::new(bad, 0.0, 0.0),
                    velocity,
                    target,
                    100.0,
                    30_000.0,
                    845_000.0,
                    9.81,
                    &mut sequence,
                ),
                terminal_landing_guidance(
                    position,
                    DVec3::new(bad, 0.0, 0.0),
                    target,
                    100.0,
                    30_000.0,
                    845_000.0,
                    9.81,
                    &mut sequence,
                ),
                terminal_landing_guidance(
                    position,
                    velocity,
                    DVec3::new(bad, 0.0, 0.0),
                    100.0,
                    30_000.0,
                    845_000.0,
                    9.81,
                    &mut sequence,
                ),
                terminal_landing_guidance(
                    position,
                    velocity,
                    target,
                    bad,
                    30_000.0,
                    845_000.0,
                    9.81,
                    &mut sequence,
                ),
                terminal_landing_guidance(
                    position,
                    velocity,
                    target,
                    100.0,
                    bad,
                    845_000.0,
                    9.81,
                    &mut sequence,
                ),
                terminal_landing_guidance(
                    position,
                    velocity,
                    target,
                    100.0,
                    30_000.0,
                    bad,
                    9.81,
                    &mut sequence,
                ),
                terminal_landing_guidance(
                    position,
                    velocity,
                    target,
                    100.0,
                    30_000.0,
                    845_000.0,
                    bad,
                    &mut sequence,
                ),
            ];
            for (thrust, attitude) in cases {
                assert!(thrust.is_finite());
                assert_eq!(thrust, DVec3::ZERO);
                assert!(attitude.is_finite());
            }
            assert_eq!(sequence, LandingBurnSequence::Retrograde);

            let (thrust, attitude) = powered_descent_guidance(
                DVec3::new(bad, 0.0, 0.0),
                velocity,
                target,
                30_000.0,
                845_000.0,
                0.3,
                9.81,
                1.0 / 64.0,
                &config,
            );
            assert_eq!(thrust, DVec3::ZERO);
            assert!(attitude.is_finite());

            let (thrust, attitude, burn_altitude, should_burn) =
                suicide_burn_guidance(position, velocity, target, bad, 845_000.0, 9.81);
            assert_eq!(thrust, DVec3::ZERO);
            assert!(attitude.is_finite());
            assert_eq!(burn_altitude, 0.0);
            assert!(!should_burn);

            let (thrust, attitude) =
                hover_slam_guidance(position, velocity, target, bad, 845_000.0, 9.81, -1.0);
            assert_eq!(thrust, DVec3::ZERO);
            assert!(attitude.is_finite());
        }

        for mass in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let (thrust, attitude) =
                hover_slam_guidance(position, velocity, target, mass, 845_000.0, 9.81, -1.0);
            assert_eq!(thrust, DVec3::ZERO);
            assert!(attitude.is_finite());
        }
        for thrust_limit in [0.0, f64::NAN, f64::INFINITY, -1.0] {
            let (thrust, attitude, burn_altitude, should_burn) =
                suicide_burn_guidance(position, velocity, target, 30_000.0, thrust_limit, 9.81);
            assert_eq!(thrust, DVec3::ZERO);
            assert!(attitude.is_finite());
            assert_eq!(burn_altitude, 0.0);
            assert!(!should_burn);
        }

        // Convex descent previously panicked when min thrust exceeded max
        // thrust through f64::clamp; invalid limits now fail closed.
        for (min_thrust, max_thrust) in [
            (2_000.0, 1_000.0),
            (f64::NAN, 1_000.0),
            (100.0, f64::NAN),
            (100.0, f64::INFINITY),
            (-1.0, 1_000.0),
        ] {
            let (thrust, attitude) = powered_descent_guidance_convex(
                position, velocity, target, 30_000.0, max_thrust, min_thrust, 0.3, 9.81, 10.0,
            );
            assert_eq!(thrust, DVec3::ZERO);
            assert!(attitude.is_finite());
        }
        let (thrust, attitude) = powered_descent_guidance_convex(
            position,
            velocity,
            target,
            30_000.0,
            845_000.0,
            100_000.0,
            0.3,
            9.81,
            f64::NAN,
        );
        assert_eq!(thrust, DVec3::ZERO);
        assert!(attitude.is_finite());
    }

    #[test]
    fn entry_guidance_fails_closed_on_non_finite_state_and_limits() {
        let config = DescentGuidanceConfig::default();
        let radius_m = 6_371_000.0;
        let position = DVec3::X * (radius_m + 80_000.0);
        let velocity = DVec3::Y * 3_000.0;
        let target = DVec3::X * radius_m;

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                reentry_bank_angle(bad, 3_000.0, 10_000.0, 100_000.0, 2.0, &config, 0.0),
                0.0
            );
            assert_eq!(
                reentry_bank_angle(80_000.0, bad, 10_000.0, 100_000.0, 2.0, &config, 0.0),
                0.0
            );
            assert_eq!(
                reentry_bank_angle(80_000.0, 3_000.0, bad, 100_000.0, 2.0, &config, 0.0),
                0.0
            );
            assert_eq!(
                reentry_bank_angle(80_000.0, 3_000.0, 10_000.0, bad, 2.0, &config, 0.0),
                0.0
            );
            assert_eq!(
                reentry_bank_angle(80_000.0, 3_000.0, 10_000.0, 100_000.0, bad, &config, 0.0),
                0.0
            );
            assert_eq!(
                reentry_bank_angle(80_000.0, 3_000.0, 10_000.0, 100_000.0, 2.0, &config, bad),
                0.0
            );
            assert_eq!(
                reentry_bank_angle_enhanced(
                    80_000.0, 3_000.0, 10_000.0, 100_000.0, 2.0, &config, bad, 0.0, 0.5,
                ),
                0.0
            );
            assert_eq!(
                reentry_bank_angle_enhanced(
                    80_000.0, 3_000.0, 10_000.0, 100_000.0, 2.0, &config, 0.0, 0.0, bad,
                ),
                0.0
            );
            let errors = target_surface_range_errors_m(
                DVec3::new(bad, 0.0, 0.0),
                velocity,
                target,
                radius_m,
            );
            assert_eq!(errors.crossrange_m, 0.0);
            assert_eq!(errors.downrange_m, 0.0);
            let errors = target_surface_range_errors_m(
                DVec3::new(radius_m, 0.0, 0.0),
                DVec3::new(bad, 0.0, 0.0),
                target,
                radius_m,
            );
            assert_eq!(errors.crossrange_m, 0.0);
            assert_eq!(errors.downrange_m, 0.0);
            let errors = target_surface_range_errors_m(
                position,
                velocity,
                DVec3::new(bad, 0.0, 0.0),
                radius_m,
            );
            assert_eq!(errors.crossrange_m, 0.0);
            assert_eq!(errors.downrange_m, 0.0);
            let errors = target_surface_range_errors_m(position, velocity, target, bad);
            assert_eq!(errors.crossrange_m, 0.0);
            assert_eq!(errors.downrange_m, 0.0);

            // Non-finite state cannot advance a descent phase.
            assert_eq!(
                advance_descent_phase(
                    RocketMissionState::PoweredDescent,
                    bad,
                    1.0,
                    100.0,
                    true,
                    true,
                    &config,
                ),
                RocketMissionState::PoweredDescent
            );
            assert_eq!(
                advance_descent_phase(
                    RocketMissionState::ReentryCorridor,
                    5_000.0,
                    200.0,
                    bad,
                    true,
                    true,
                    &config,
                ),
                RocketMissionState::ReentryCorridor
            );
        }

        for mutate in [
            |c: &mut DescentGuidanceConfig| c.max_g_load = f64::NAN,
            |c: &mut DescentGuidanceConfig| c.max_dynamic_pressure_pa = f64::INFINITY,
            |c: &mut DescentGuidanceConfig| c.max_heat_flux_w_m2 = -1.0,
        ] {
            let mut corrupt = DescentGuidanceConfig::default();
            mutate(&mut corrupt);
            assert_eq!(
                reentry_bank_angle(80_000.0, 3_000.0, 10_000.0, 100_000.0, 2.0, &corrupt, 0.0),
                0.0
            );
            assert_eq!(
                reentry_bank_angle_enhanced(
                    80_000.0, 3_000.0, 10_000.0, 100_000.0, 2.0, &corrupt, 0.0, 0.0, 0.5
                ),
                0.0
            );
        }
    }
    #[test]
    fn ascent_guidance_fails_closed_on_non_finite_or_invalid_inputs() {
        let profile = profile();
        let up = up_dir();
        let axis = pitch_axis_from_reference(up, DVec3::Z).unwrap();

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(gravity_turn_pitch_angle(&profile, bad), 0.0);
            assert_eq!(gravity_turn_pitch_angle_time(&profile, bad), 0.0);
            assert_eq!(gravity_turn_pitch_angle_combined(&profile, bad, 30.0), 0.0);
            assert_eq!(
                gravity_turn_pitch_angle_combined(&profile, 40_000.0, bad),
                0.0
            );
            assert!(!ascent_pitch_gate_clear(&profile, bad, 100.0));
            assert!(!ascent_pitch_gate_clear(&profile, 1_000.0, bad));
            for direction in [
                gravity_turn_direction(&profile, DVec3::new(bad, 0.0, 0.0), axis, 40_000.0),
                gravity_turn_direction(&profile, up, DVec3::new(bad, 0.0, 0.0), 40_000.0),
                gravity_turn_direction_engaged(&profile, up, axis, bad, 30.0, true),
                gravity_turn_direction_engaged(&profile, up, axis, 40_000.0, bad, true),
                gravity_turn_direction_gated(&profile, up, axis, bad, 30.0, 100.0),
                gravity_turn_direction_gated(&profile, up, axis, 40_000.0, 30.0, bad),
            ] {
                assert!(direction.is_finite());
                assert!((direction.length() - 1.0).abs() < 1e-12);
            }
            assert_eq!(
                advance_ascent_phase(RocketMissionState::Launch, bad, 5_000.0, false),
                RocketMissionState::Launch
            );
            assert_eq!(
                advance_ascent_phase(RocketMissionState::Launch, 6_000.0, bad, false),
                RocketMissionState::Launch
            );
            assert_eq!(
                advance_ascent_phase(RocketMissionState::Launch, f64::INFINITY, 5_000.0, false),
                RocketMissionState::Launch
            );
        }

        // Degenerate or corrupt schedules stay vertical instead of dividing
        // by zero or producing NaN pitch.
        let corrupt_schedules = [
            AscentGuidanceProfile {
                turn_end_altitude_m: profile.turn_start_altitude_m,
                ..profile
            },
            AscentGuidanceProfile {
                turn_end_altitude_m: f64::NAN,
                ..profile
            },
            AscentGuidanceProfile {
                max_turn_angle_rad: f64::NAN,
                ..profile
            },
            AscentGuidanceProfile {
                max_turn_angle_rad: -0.1,
                ..profile
            },
        ];
        for corrupt in corrupt_schedules {
            assert_eq!(gravity_turn_pitch_angle(&corrupt, 40_000.0), 0.0);
            assert!(gravity_turn_direction(&corrupt, up, axis, 40_000.0).is_finite());
        }
        let corrupt_time_profile = AscentGuidanceProfile {
            turn_end_time_s: profile.turn_start_time_s,
            ..profile
        };
        assert_eq!(
            gravity_turn_pitch_angle_time(&corrupt_time_profile, 30.0),
            0.0
        );
        let corrupt_gate_profile = AscentGuidanceProfile {
            pitch_gate_min_altitude_m: f64::NAN,
            ..profile
        };
        assert!(!ascent_pitch_gate_clear(
            &corrupt_gate_profile,
            1_000.0,
            100.0
        ));

        assert!(gravity_turn_direction(&profile, DVec3::ZERO, axis, 40_000.0).is_finite());
        assert!(gravity_turn_direction(&profile, up, DVec3::ZERO, 40_000.0).is_finite());
    }

    #[test]
    fn transfer_guidance_fails_closed_on_non_finite_or_invalid_inputs() {
        let mu = 3.986e14;
        let bad_values = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];

        for bad in bad_values {
            assert_eq!(deorbit_burn_dv(bad, 6_471_000.0, mu), 0.0);
            assert_eq!(deorbit_burn_dv(6_771_000.0, bad, mu), 0.0);
            assert_eq!(deorbit_burn_dv(6_771_000.0, 6_471_000.0, bad), 0.0);
            assert_eq!(deorbit_burn_dv(0.0, 6_471_000.0, mu), 0.0);
            assert_eq!(deorbit_burn_dv(6_771_000.0, -1.0, mu), 0.0);
            assert_eq!(deorbit_burn_dv(6_771_000.0, 6_471_000.0, 0.0), 0.0);

            let hohmann = hohmann_transfer(bad, 42_164_000.0, mu);
            assert_eq!(hohmann.total_dv_mps(), 0.0);
            assert_eq!(hohmann.transfer_time_s, 0.0);
            let hohmann = hohmann_transfer(6_678_000.0, bad, mu);
            assert_eq!(hohmann.total_dv_mps(), 0.0);
            assert_eq!(hohmann.transfer_time_s, 0.0);
            let hohmann = hohmann_transfer(6_678_000.0, 42_164_000.0, bad);
            assert_eq!(hohmann.total_dv_mps(), 0.0);
            assert_eq!(hohmann.transfer_time_s, 0.0);
            assert_eq!(hohmann_transfer(0.0, 42_164_000.0, mu).total_dv_mps(), 0.0);
            assert_eq!(
                hohmann_transfer(6_678_000.0, 42_164_000.0, 0.0).total_dv_mps(),
                0.0
            );

            let bielliptic = bielliptic_transfer(bad, 100_000_000.0, 500_000_000.0, mu);
            assert_eq!(bielliptic.total_dv_mps(), 0.0);
            assert_eq!(bielliptic.transfer_time_s, 0.0);
            let bielliptic = bielliptic_transfer(7_000_000.0, 100_000_000.0, bad, mu);
            assert_eq!(bielliptic.total_dv_mps(), 0.0);
            assert_eq!(bielliptic.transfer_time_s, 0.0);
            let bielliptic = bielliptic_transfer(7_000_000.0, 100_000_000.0, 500_000_000.0, bad);
            assert_eq!(bielliptic.total_dv_mps(), 0.0);
            assert_eq!(bielliptic.transfer_time_s, 0.0);
            // Intermediate apoapsis must lie outside both circular orbits.
            let bielliptic = bielliptic_transfer(7_000_000.0, 100_000_000.0, 50_000_000.0, mu);
            assert_eq!(bielliptic.total_dv_mps(), 0.0);
            assert_eq!(bielliptic.transfer_time_s, 0.0);

            assert!(!bielliptic_potentially_favorable(bad, 90_000_000.0));
            assert!(!bielliptic_potentially_favorable(7_000_000.0, bad));
            assert!(!bielliptic_potentially_favorable(0.0, 90_000_000.0));

            assert_eq!(combined_maneuver_dv(bad, 400.0, 0.5), 0.0);
            assert_eq!(combined_maneuver_dv(300.0, bad, 0.5), 0.0);
            assert_eq!(combined_maneuver_dv(300.0, 400.0, bad), 0.0);
            assert_eq!(combined_maneuver_dv(-300.0, 400.0, 0.5), 0.0);

            assert_eq!(
                transfer_burn_phase(bad, 10_000_000.0, 7_100_000.0, 7_000_000.0, 0.01),
                TransferBurnPhase::Coast
            );
            assert_eq!(
                transfer_burn_phase(7_000_000.0, bad, 7_100_000.0, 7_000_000.0, 0.01),
                TransferBurnPhase::Coast
            );
            assert_eq!(
                transfer_burn_phase(7_000_000.0, 10_000_000.0, bad, 7_000_000.0, 0.01),
                TransferBurnPhase::Coast
            );
            assert_eq!(
                transfer_burn_phase(7_000_000.0, 10_000_000.0, 7_100_000.0, bad, 0.01),
                TransferBurnPhase::Coast
            );
            assert_eq!(
                transfer_burn_phase(7_000_000.0, 10_000_000.0, 7_100_000.0, 7_000_000.0, bad),
                TransferBurnPhase::Coast
            );
            let (dv, attitude) = deorbit_burn_targeting(
                DVec3::new(bad, 0.0, 0.0),
                DVec3::Y * 7_600.0,
                6_471_000.0,
                mu,
            );
            assert_eq!(dv, 0.0);
            assert_eq!(attitude, DQuat::IDENTITY);
            let (dv, attitude) = deorbit_burn_targeting(
                DVec3::X * 6_771_000.0,
                DVec3::new(0.0, bad, 0.0),
                6_471_000.0,
                mu,
            );
            assert_eq!(dv, 0.0);
            assert_eq!(attitude, DQuat::IDENTITY);
        }

        assert_eq!(
            transfer_burn_phase(0.0, 10_000_000.0, 7_100_000.0, 7_000_000.0, 0.01),
            TransferBurnPhase::Coast
        );
        assert_eq!(
            transfer_burn_phase(7_000_000.0, 10_000_000.0, 7_100_000.0, 7_000_000.0, -0.1),
            TransferBurnPhase::Coast
        );
    }

    #[test]
    fn plane_change_guidance_matches_the_classical_normal_burn() {
        let mu = 3.986_004_418e14;
        let radius = 6_800_000.0_f64;
        let speed = (mu / radius).sqrt();
        let position = DVec3::X * radius;
        let velocity = DVec3::Y * speed;
        let command = plane_change_guidance(
            position,
            velocity,
            DVec3::Z,
            DVec3::X,
            30.0_f64.to_radians(),
            0.001,
            0.02,
        )
        .expect("30 deg inclination change is off nominal");
        assert!(command.at_node);
        assert!((command.inclination_error_rad - 30.0_f64.to_radians()).abs() < 1e-12);
        let expected_dv = 2.0 * speed * (15.0_f64.to_radians()).sin();
        assert!(
            (command.delta_v_mps - expected_dv).abs() < 1e-6,
            "normal burn magnitude {} vs {}",
            command.delta_v_mps,
            expected_dv
        );
        let target_velocity = velocity + command.burn_direction * command.delta_v_mps;
        assert!((target_velocity.length() - speed).abs() < 1e-6);
        let new_normal = position.cross(target_velocity).normalize();
        let achieved = new_normal.dot(DVec3::Z).clamp(-1.0, 1.0).acos();
        assert!((achieved - 30.0_f64.to_radians()).abs() < 1e-6);
        assert!(command.burn_direction.dot(DVec3::X).abs() < 1e-6);

        // Inside tolerance there is no burn; 45 deg off-node waits.
        assert!(plane_change_guidance(
            position,
            velocity,
            DVec3::Z,
            DVec3::X,
            0.0005_f64.to_radians(),
            0.001,
            0.02,
        )
        .is_none());
        let off_node = DVec3::new(
            radius * std::f64::consts::FRAC_1_SQRT_2,
            radius * std::f64::consts::FRAC_1_SQRT_2,
            0.0,
        );
        let waiting = plane_change_guidance(
            off_node,
            DVec3::new(
                -speed * std::f64::consts::FRAC_1_SQRT_2,
                speed * std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ),
            DVec3::Z,
            DVec3::X,
            30.0_f64.to_radians(),
            0.001,
            0.02,
        )
        .expect("valid state needs a plane change");
        assert!(!waiting.at_node);
        assert!(
            (waiting.burn_direction.length() - 1.0).abs() < 1e-9,
            "burn direction stays available for attitude pre-slew while ignition waits"
        );

        for bad in [f64::NAN, f64::INFINITY] {
            assert!(plane_change_guidance(
                DVec3::new(bad, 0.0, 0.0),
                velocity,
                DVec3::Z,
                DVec3::X,
                30.0_f64.to_radians(),
                0.001,
                0.02,
            )
            .is_none());
        }
    }

    #[test]
    fn reentry_corridor_exceeded_reports_each_declared_limit() {
        let config = DescentGuidanceConfig::default();
        assert!(!reentry_corridor_exceeded(
            50_000.0,
            1_000_000.0,
            4.0,
            &config
        ));
        assert!(reentry_corridor_exceeded(50_001.0, 0.0, 1.0, &config));
        assert!(reentry_corridor_exceeded(0.0, 0.0, 4.01, &config));
        assert!(reentry_corridor_exceeded(0.0, 1_000_001.0, 1.0, &config));
        assert!(!reentry_corridor_exceeded(f64::NAN, 0.0, 1.0, &config));
        assert!(!reentry_corridor_exceeded(0.0, 0.0, -1.0, &config));
    }

    #[test]
    fn terminal_guidance_holds_above_the_deck_until_lateral_alignment() {
        let radius = 6_371_000.0;
        let target = DVec3::X * radius;
        let altitude = 10.0; // below the 20 m minimum hold altitude
        let misaligned = target + DVec3::X * altitude + DVec3::Y * 78.0;
        let velocity = -DVec3::X * 1.5 + DVec3::Y * 2.8;
        let mut sequence = LandingBurnSequence::Terminal;
        let (thrust_misaligned, _) = terminal_landing_guidance(
            misaligned,
            velocity,
            target,
            altitude,
            30_000.0,
            2_500_000.0,
            9.81,
            &mut sequence,
        );
        assert!(
            thrust_misaligned.x > 0.0,
            "a misaligned arrival must arrest descent and climb, got {thrust_misaligned:?}"
        );
        let mut aligned_sequence = LandingBurnSequence::Terminal;
        let (thrust_aligned, _) = terminal_landing_guidance(
            target + DVec3::X * altitude,
            -DVec3::X * 1.5,
            target,
            altitude,
            30_000.0,
            2_500_000.0,
            9.81,
            &mut aligned_sequence,
        );
        assert!(
            thrust_misaligned.x > thrust_aligned.x,
            "alignment hold must command more upward thrust than the aligned descent: {} vs {}",
            thrust_misaligned.x,
            thrust_aligned.x
        );
    }
}
