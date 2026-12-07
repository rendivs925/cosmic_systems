use super::components::{PrimaryVehicle, RocketFlightConditions, RocketPhysicsState};
use super::planet::RocketBoundPlanet;
use crate::application::solar_system_startup::SUN_ILLUMINANCE_AT_EARTH_LUX;
use crate::domain::services::atmosphere::{atmosphere_for, SEA_LEVEL_DENSITY_KG_M3};
use crate::domain::services::ephemeris::NaifBodyId;
use crate::domain::units::AU_IN_METERS;
use crate::domain::value_objects::atmospheric_optics::AtmosphericOptics;
use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::terrain::render::RenderOrigin;
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;

/// Rocket shadow cascades are sized to the near-flight scale: sharp vehicle and
/// pad shadows out to a few hundred meters, useful terrain shadows out to the
/// visible horizon range, well inside the flight camera's far plane.
///
/// The far bound is deliberately local. Terrain does not sample the cascade (it
/// uses baked self-shadow), so the only cascade consumers are the pad, tower,
/// vehicle, spent stages and debris. A 20 km second cascade gave each shadow
/// texel a 10 m footprint, so the whole static pad shadow stepped by metres as
/// the camera rotated. Keeping the local coverage inside 5 km makes the coarse
/// cascade texel ~2.4 m; the 150 m first cascade is ~7 cm.
#[cfg(target_os = "android")]
const ROCKET_SHADOW_CASCADES: usize = 2;
#[cfg(not(target_os = "android"))]
const ROCKET_SHADOW_CASCADES: usize = 4;
const ROCKET_SHADOW_MIN_DISTANCE_M: f32 = 1.0;
const ROCKET_SHADOW_FIRST_CASCADE_FAR_M: f32 = 150.0;
const ROCKET_SHADOW_MAX_DISTANCE_M: f32 = 5_000.0;

/// Ratio of mean sky radiance to direct solar illuminance for a clear Earth
/// atmosphere. A single-scattering integration of the shared optics gives
/// roughly 1% at the zenith and 13% at the horizon, so the hemisphere average
/// is a few percent; that is the ambient fill used for shadows and the night
/// side. This keeps ambient and direct lighting in one radiometric scale.
const SKY_AMBIENT_FRACTION: f32 = 0.025;

/// Build the directional-light transform for a Sun direction measured from the
/// planet toward the Sun. Light travels along local -Z, so the forward axis is
/// the negated Sun direction.
///
/// `Transform::looking_at` with the default world up degenerates when the Sun is
/// within a fraction of a degree of the zenith: the forward axis becomes
/// parallel to the up reference and the rotation is numerically undefined. That
/// showed up as the light (and every cast shadow) flipping or drifting near
/// local noon. Pick a different up reference there; the required result is only
/// the direction, so any valid perpendicular is correct.
fn sun_light_transform(sun_direction: Vec3) -> Transform {
    let forward = (-sun_direction).normalize_or_zero();
    if !forward.is_finite() || forward.length_squared() < 1.0e-12 {
        return Transform::IDENTITY;
    }
    let up = if forward.dot(Vec3::Y).abs() > 0.995 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    Transform::from_xyz(0.0, 0.0, 0.0).looking_at(forward, up)
}

/// Spawns a directional sunlight source. The Sun's inertial direction comes
/// from the shared ephemeris; the rotating planet moves terrain through that
/// fixed direction to produce the physical day/night cycle.
pub fn setup_rocket_sun_light(
    mut commands: Commands,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    bound_planet: Res<RocketBoundPlanet>,
) {
    let Some(sun) = bound_planet
        .0
        .as_ref()
        .and_then(|id| bound_planet_sun(&ephemeris_snapshot, id))
    else {
        bevy::log::error!(
            "cannot initialize rocket sunlight without a bound-planet ephemeris state"
        );
        return;
    };
    let sun_direction = sun.direction.as_vec3();
    #[cfg(target_os = "android")]
    crate::android::diagnostics::log(&format!(
        "shadows: sun_dir=({:.3},{:.3},{:.3}) cascades={} first={:.0}m max={:.0}m",
        sun_direction.x,
        sun_direction.y,
        sun_direction.z,
        ROCKET_SHADOW_CASCADES,
        ROCKET_SHADOW_FIRST_CASCADE_FAR_M,
        ROCKET_SHADOW_MAX_DISTANCE_M,
    ));

    commands.spawn((
        bevy::light::DirectionalLight {
            illuminance: solar_illuminance_lux(sun.distance_m),
            color: Color::srgb(1.0, 1.0, 0.98),
            // Directional shadow cascades are configured with the light and the
            // enclosing far-field globe is excluded as a caster, so terrain
            // self-shadowing does not produce a planet-scale dark arc.
            shadows_enabled: true,
            ..default()
        },
        // Light travels along local -Z toward the scene; orient it so the Sun
        // appears in its ephemeris direction.
        sun_light_transform(sun_direction),
        bevy::light::CascadeShadowConfig::from(bevy::light::CascadeShadowConfigBuilder {
            num_cascades: ROCKET_SHADOW_CASCADES,
            minimum_distance: ROCKET_SHADOW_MIN_DISTANCE_M,
            first_cascade_far_bound: ROCKET_SHADOW_FIRST_CASCADE_FAR_M,
            maximum_distance: ROCKET_SHADOW_MAX_DISTANCE_M,
            ..default()
        }),
        SunLight,
    ));
}

/// Sky fill is derived from the same Sun and local surface normal as direct
/// lighting. It keeps sunlit shadows readable without making the night side a
/// permanently lit gray scene.
pub fn update_rocket_sky_ambient_light(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    bound_planet: Res<RocketBoundPlanet>,
    render_origin: Res<RenderOrigin>,
    planet_query: Query<&PlanetComponent>,
    rocket_query: Query<&RocketPhysicsState, PrimaryVehicle>,
    camera_query: Query<(&Transform, &Camera), With<Camera3d>>,
    mut ambient: ResMut<AmbientLight>,
) {
    let Some(bound_id) = bound_planet.0.as_ref() else {
        return;
    };
    let Some(sun) = bound_planet_sun(&ephemeris_snapshot, bound_id) else {
        return;
    };
    let Some(planet) = planet_query
        .iter()
        .find(|planet| planet.matches_body(bound_id))
    else {
        return;
    };
    let Some(rocket) = rocket_query.iter().next() else {
        return;
    };
    let observer_m = observer_position_m(&render_origin, &camera_query, rocket.dynamics.position_m);
    let surface_radius_m = planet.domain_planet.radius_km as f64 * 1_000.0;
    let altitude_m = (observer_m.length() - surface_radius_m).max(0.0);
    let density_kg_m3 = atmosphere_for(bound_id.as_str())
        .properties(altitude_m)
        .density_kg_m3;
    let daylight = twilight_daylight_unit(solar_altitude_rad(observer_m, sun.direction));
    let presentation = atmospheric_presentation(density_kg_m3, altitude_m, daylight);
    ambient.color = Color::srgb(0.56, 0.68, 0.82);
    // `AmbientLight::brightness` is a sky radiance in cd/m^2, so it must scale
    // with the same solar illuminance that drives the directional light. A
    // 127 klx sun needs a few percent of that as sky fill (~10% of the sunlit
    // surface radiance); the previous fixed 35 cd/m^2 was ~100x too dark and
    // crushed every shadow to black. A tiny floor preserves a genuinely dark
    // vacuum/night presentation.
    let sky_ambient_cd_m2 = solar_illuminance_lux(sun.distance_m) * SKY_AMBIENT_FRACTION;
    ambient.brightness = 0.01 + sky_ambient_cd_m2 * presentation.ambient_unit;
}

/// Tag component marking the sun directional light for day/night rotation.
#[derive(Component, Debug)]
pub struct SunLight;

/// Linear RGB of the reference sunlight colour before atmospheric attenuation.
const SUN_LIGHT_LINEAR: [f32; 3] = [1.0, 1.0, 0.956];

/// Attenuate the directional sunlight by the atmosphere between the Sun and the
/// observer.
///
/// `solar_illuminance_lux` is the top-of-atmosphere value, which is the correct
/// source for the sky's scattering integral, but the direct beam that reaches
/// the ground is extinguished by the slant optical depth. Without this the
/// scene stays full-bright and neutral at a low Sun. Presentation only: the
/// flight atmosphere keeps its own authoritative density and pressure.
pub fn update_rocket_sun_attenuation(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    bound_planet: Res<RocketBoundPlanet>,
    rocket_query: Query<&RocketPhysicsState, PrimaryVehicle>,
    planet_query: Query<&PlanetComponent>,
    mut lights: Query<&mut DirectionalLight, With<SunLight>>,
) {
    let Some(bound_id) = bound_planet.0.as_ref() else {
        return;
    };
    let Some(sun) = bound_planet_sun(&ephemeris_snapshot, bound_id) else {
        return;
    };
    let Some(rocket) = rocket_query.iter().next() else {
        return;
    };
    let Some(planet) = planet_query
        .iter()
        .find(|planet| planet.matches_body(bound_id))
    else {
        return;
    };
    let surface_radius_m = planet.domain_planet.radius_km * 1_000.0;
    let optics = AtmosphericOptics::for_body(bound_id.as_str(), surface_radius_m);
    let top_of_atmosphere_lux = solar_illuminance_lux(sun.distance_m);

    let (illuminance, color) = match optics {
        Some(optics) => {
            let sun_cos = rocket
                .dynamics
                .position_m
                .normalize_or_zero()
                .dot(sun.direction)
                .clamp(0.0, 1.0) as f32;
            let altitude_m =
                (rocket.dynamics.position_m.length() - f64::from(surface_radius_m)).max(0.0) as f32;
            attenuated_sunlight(
                top_of_atmosphere_lux,
                optics.sun_transmittance(altitude_m, sun_cos),
            )
        }
        // Airless bodies have no atmosphere to remove.
        None => attenuated_sunlight(top_of_atmosphere_lux, [1.0, 1.0, 1.0]),
    };

    for mut light in &mut lights {
        light.illuminance = illuminance;
        light.color = color;
    }
}

/// Split a top-of-atmosphere illuminance and a per-channel beam transmittance
/// into the directional light's scalar illuminance and linear colour.
///
/// The brightest channel carries the illuminance, so the light keeps the
/// atmosphere's chromaticity without exposing per-channel intensity.
fn attenuated_sunlight(top_of_atmosphere_lux: f32, transmittance: [f32; 3]) -> (f32, Color) {
    let peak = transmittance[0]
        .max(transmittance[1])
        .max(transmittance[2])
        .max(1.0e-3);
    let color = Color::linear_rgb(
        SUN_LIGHT_LINEAR[0] * transmittance[0] / peak,
        SUN_LIGHT_LINEAR[1] * transmittance[1] / peak,
        SUN_LIGHT_LINEAR[2] * transmittance[2] / peak,
    );
    (top_of_atmosphere_lux * peak, color)
}

/// Initialize rocket rendering with space-black until the first atmosphere
/// update evaluates the rocket's authoritative altitude and solar geometry.
pub fn setup_rocket_sky_color(mut clear_color: ResMut<ClearColor>) {
    *clear_color = ClearColor(Color::srgb(0.002, 0.002, 0.006));
}

/// Approximate local atmospheric presentation from the same flight conditions
/// and ephemeris Sun as terrain lighting. Aerial perspective is derived from the
/// bound body's authoritative atmospheric optics, so distant terrain recedes
/// through the same Rayleigh/Mie/ozone model as the sky. It does not alter any
/// atmospheric physics or the solar direction.
pub fn update_rocket_sky_color(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    bound_planet: Res<RocketBoundPlanet>,
    rocket_query: Query<(&RocketPhysicsState, &RocketFlightConditions), PrimaryVehicle>,
    planet_query: Query<&PlanetComponent>,
    mut clear_color: ResMut<ClearColor>,
    render_origin: Res<RenderOrigin>,
    mut fog_query: Query<(&mut DistanceFog, &Transform, &Camera), With<Camera3d>>,
) {
    let Some(bound_id) = bound_planet.0.as_ref() else {
        return;
    };
    let Some(sun) = bound_planet_sun(&ephemeris_snapshot, bound_id) else {
        return;
    };
    let Some((rocket, conditions)) = rocket_query.iter().next() else {
        return;
    };
    let planet = planet_query
        .iter()
        .find(|planet| planet.matches_body(bound_id));
    let observer_m = fog_query
        .iter()
        .find(|(_, _, camera)| camera.is_active)
        .map(|(_, transform, _)| render_origin.origin + transform.translation.as_dvec3())
        .unwrap_or(rocket.dynamics.position_m);
    let altitude_m = planet.map_or(conditions.altitude_m, |planet| {
        observer_m.length() - planet.domain_planet.radius_km as f64 * 1_000.0
    });
    let density_kg_m3 = atmosphere_for(bound_id.as_str())
        .properties(altitude_m)
        .density_kg_m3;
    let daylight = twilight_daylight_unit(solar_altitude_rad(observer_m, sun.direction));
    let presentation = atmospheric_presentation(density_kg_m3, altitude_m, daylight);
    let sky = presentation.sky_unit;
    *clear_color = ClearColor(Color::srgb(
        0.002 + 0.3 * sky,
        0.002 + 0.52 * sky,
        0.006 + 0.79 * sky,
    ));

    let optics = planet.and_then(|planet| {
        AtmosphericOptics::for_body(bound_id.as_str(), planet.domain_planet.radius_km * 1_000.0)
    });

    for (mut fog, transform, camera) in fog_query.iter_mut() {
        if !camera.is_active {
            continue;
        }
        // Detached cameras do not share the rocket's altitude or local horizon.
        let observer_m = render_origin.origin + transform.translation.as_dvec3();
        let altitude_m = optics.as_ref().map_or(conditions.altitude_m, |optics| {
            observer_m.length() - optics.bottom_radius_m as f64
        });
        let camera_daylight = twilight_daylight_unit(solar_altitude_rad(observer_m, sun.direction));
        apply_aerial_perspective(&mut fog, optics.as_ref(), altitude_m, camera_daylight);
    }
}

/// Configure per-fragment aerial perspective from the body's atmospheric
/// optics. Bevy's atmospheric fog applies per-channel optical depth, so the
/// transmittance and sky-coloured in-scattering match the modelled atmosphere.
fn apply_aerial_perspective(
    fog: &mut DistanceFog,
    optics: Option<&AtmosphericOptics>,
    altitude_m: f64,
    daylight: f32,
) {
    let daylight = daylight.clamp(0.0, 1.0);
    // Rayleigh-dominated airlight: blue-biased base with a warm sun lobe for Mie
    // forward scattering. Bevy adds `pow(NdotL, exponent) * light.color *
    // exposure` on top of the base, and `light.color` is premultiplied by the
    // solar illuminance, so the lobe alpha must stay small or the haze saturates
    // to white. The base color alone already matches the sky's radiance scale.
    fog.color = Color::srgba(
        0.45 * daylight + 0.002,
        0.55 * daylight + 0.002,
        0.72 * daylight + 0.006,
        daylight,
    );
    fog.directional_light_color = Color::srgba(1.0, 0.94, 0.82, 0.04 * daylight);
    fog.directional_light_exponent = 16.0;
    fog.falloff = match optics {
        Some(optics) => {
            let altitude_m = altitude_m.max(0.0) as f32;
            FogFalloff::Atmospheric {
                extinction: Vec3::from(optics.extinction_per_m(altitude_m)),
                inscattering: Vec3::from(optics.scattering_per_m(altitude_m)),
            }
        }
        None => FogFalloff::from_visibility(25_000.0),
    };
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AtmosphericPresentation {
    sky_unit: f32,
    ambient_unit: f32,
}

/// Smooth render controls from the authoritative atmosphere sample at the
/// observer. The constants are visual thresholds only and never feed
/// atmospheric physics.
///
/// The observer is the active camera, not the vehicle: a camera parked at
/// 400 km above a pad on the ground must see a black sky, and a chase camera
/// beside the vehicle sees the same air the vehicle flies through. Both pass
/// the same authoritative density from `atmosphere_for`.
fn atmospheric_presentation(
    density_kg_m3: f64,
    altitude_m: f64,
    daylight: f32,
) -> AtmosphericPresentation {
    let density_unit = (density_kg_m3.max(0.0) / SEA_LEVEL_DENSITY_KG_M3).clamp(0.0, 1.0) as f32;
    let altitude_unit = (altitude_m.max(0.0) / 100_000.0).clamp(0.0, 1.0) as f32;
    let atmosphere_unit = (density_unit * (1.0 - altitude_unit * 0.35)).clamp(0.0, 1.0);
    let daylight = daylight.clamp(0.0, 1.0);
    AtmosphericPresentation {
        sky_unit: daylight * atmosphere_unit,
        ambient_unit: daylight * atmosphere_unit,
    }
}

/// The active camera's planet-centred position, or the vehicle's when no
/// camera is active yet.
fn observer_position_m(
    render_origin: &RenderOrigin,
    camera_query: &Query<(&Transform, &Camera), With<Camera3d>>,
    fallback_m: bevy::math::DVec3,
) -> bevy::math::DVec3 {
    camera_query
        .iter()
        .find(|(_, camera)| camera.is_active)
        .map(|(transform, _)| render_origin.origin + transform.translation.as_dvec3())
        .unwrap_or(fallback_m)
}

/// Solar altitude of the observer above its own local horizon, in radians.
/// Positive is day, negative is night. The observer's planet-centered position
/// normal is the local vertical in the planet-centered inertial frame.
fn solar_altitude_rad(
    observer_position_m: bevy::math::DVec3,
    sun_direction: bevy::math::DVec3,
) -> f64 {
    let local_up = observer_position_m.normalize_or_zero();
    local_up.dot(sun_direction).clamp(-1.0, 1.0).asin()
}

/// Fraction of full daylight used only for non-direct sky, ambient, and cloud
/// presentation. It follows the civil/nautical/astronomical twilight bands and
/// reaches zero at -18 degrees solar altitude. Direct PBR lighting terminates
/// geometrically and is unaffected by this curve.
fn twilight_daylight_unit(solar_altitude_rad: f64) -> f32 {
    let astronomical_twilight_rad = -18.0_f64.to_radians();
    let t = ((solar_altitude_rad - astronomical_twilight_rad) / -astronomical_twilight_rad)
        .clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

/// Updates rocket-mode sunlight from the same ephemeris state used by the Sun
/// proxy. Planet and terrain rotation, rather than an artificial light orbit,
/// produces the local day/night cycle. Direct illuminance tracks the true
/// planet-Sun distance so bodies other than the reference distance receive the
/// inverse-square-correct radiance.
pub fn update_sun_day_night_cycle(
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    bound_planet: Res<RocketBoundPlanet>,
    mut sun_query: Query<(&mut Transform, &mut bevy::light::DirectionalLight), With<SunLight>>,
) {
    let Some(sun) = bound_planet
        .0
        .as_ref()
        .and_then(|id| bound_planet_sun(&ephemeris_snapshot, id))
    else {
        return;
    };
    let sun_direction = sun.direction.as_vec3();
    let illuminance = solar_illuminance_lux(sun.distance_m);

    for (mut light_transform, mut light) in sun_query.iter_mut() {
        *light_transform = sun_light_transform(sun_direction);
        light.illuminance = illuminance;
    }
}

/// Direct normal solar illuminance at a planet-Sun distance, scaled from the
/// single calibrated reference value by the inverse square of the distance.
pub(crate) fn solar_illuminance_lux(planet_sun_distance_m: f64) -> f32 {
    if !planet_sun_distance_m.is_finite() || planet_sun_distance_m <= 0.0 {
        return 0.0;
    }
    let distance_ratio = AU_IN_METERS / planet_sun_distance_m;
    (SUN_ILLUMINANCE_AT_EARTH_LUX as f64 * distance_ratio * distance_ratio) as f32
}

/// Bound planet Sun geometry in the existing planet-centered inertial axes: the
/// unit direction from the planet toward the Sun and the planet-Sun range in
/// meters. The input snapshot is SSB/ICRF; the reference frame service performs
/// the one explicit ICRF-to-solar-inertial conversion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BoundPlanetSun {
    pub(super) direction: bevy::math::DVec3,
    pub(super) distance_m: f64,
}

pub(super) fn bound_planet_sun(
    ephemeris_snapshot: &EphemerisSnapshot,
    bound_planet_id: &CelestialBodyId,
) -> Option<BoundPlanetSun> {
    let bound_body = NaifBodyId::for_catalog_name(bound_planet_id.as_str())?;
    let position_m = ephemeris_snapshot
        .solar_inertial_relative_state(NaifBodyId::SUN, bound_body)?
        .position_m;
    let distance_m = position_m.length();
    (distance_m.is_finite() && distance_m > 0.0).then_some(BoundPlanetSun {
        direction: position_m / distance_m,
        distance_m,
    })
}

#[cfg(test)]
mod attenuation_tests {
    use super::*;

    #[test]
    fn vacuum_leaves_the_light_unchanged() {
        let (illuminance, color) = attenuated_sunlight(127_000.0, [1.0, 1.0, 1.0]);
        assert!((illuminance - 127_000.0).abs() < 1e-3);
        let linear = LinearRgba::from(color);
        assert!((linear.red - SUN_LIGHT_LINEAR[0]).abs() < 1e-4);
        assert!((linear.blue - SUN_LIGHT_LINEAR[2]).abs() < 1e-4);
    }

    #[test]
    fn attenuation_scales_by_the_brightest_channel_and_keeps_chromaticity() {
        let transmittance = [0.94, 0.88, 0.72];
        let (illuminance, color) = attenuated_sunlight(127_000.0, transmittance);
        assert!((illuminance - 127_000.0 * 0.94).abs() < 1.0);
        let linear = LinearRgba::from(color);
        // Red carries the peak, green and blue are proportionally warmer.
        assert!((linear.red - SUN_LIGHT_LINEAR[0]).abs() < 1e-4);
        assert!((linear.blue - SUN_LIGHT_LINEAR[2] * 0.72 / 0.94).abs() < 1e-4);
        assert!(linear.blue < linear.green && linear.green < linear.red);
    }

    #[test]
    fn a_dark_beam_never_divides_by_zero() {
        let (illuminance, color) = attenuated_sunlight(127_000.0, [0.0, 0.0, 0.0]);
        assert!(illuminance.is_finite());
        let linear = LinearRgba::from(color);
        assert!(linear.red.is_finite() && linear.green.is_finite() && linear.blue.is_finite());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::ephemeris::{BodyState, TdbEpoch};
    use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
    use bevy::math::DVec3;

    #[test]
    fn rocket_sunlight_matches_the_shared_ephemeris_direction() {
        let epoch = TdbEpoch::j2000();
        let snapshot = EphemerisSnapshot::from_states(vec![
            BodyState {
                target: NaifBodyId::EARTH,
                center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
                epoch,
                position_m: DVec3::ZERO,
                velocity_mps: DVec3::ZERO,
            },
            BodyState {
                target: NaifBodyId::SUN,
                center: NaifBodyId::SOLAR_SYSTEM_BARYCENTER,
                epoch,
                position_m: -DVec3::X,
                velocity_mps: DVec3::ZERO,
            },
        ]);

        assert_eq!(
            bound_planet_sun(&snapshot, &CelestialBodyId::earth()).map(|sun| sun.direction),
            Some(-DVec3::X)
        );
    }

    #[test]
    fn direct_illuminance_follows_the_inverse_square_law() {
        let reference = solar_illuminance_lux(AU_IN_METERS);
        assert!((reference as f64 - SUN_ILLUMINANCE_AT_EARTH_LUX as f64).abs() < 0.1);

        let twice_as_far = solar_illuminance_lux(2.0 * AU_IN_METERS);
        assert!((twice_as_far as f64 - reference as f64 / 4.0).abs() < 0.1);
        assert!(solar_illuminance_lux(1.52 * AU_IN_METERS) < reference);
    }

    #[test]
    fn solar_altitude_is_positive_by_day_and_negative_by_night() {
        let day = solar_altitude_rad(DVec3::X, DVec3::X);
        let night = solar_altitude_rad(DVec3::X, -DVec3::X);
        let horizon = solar_altitude_rad(DVec3::X, DVec3::Y);

        assert!((day - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        assert!((night + std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        assert!(horizon.abs() < 1e-12);
    }

    #[test]
    fn twilight_daylight_reaches_night_beyond_astronomical_twilight() {
        assert_eq!(twilight_daylight_unit(0.0), 1.0);
        assert_eq!(twilight_daylight_unit(-18.0_f64.to_radians()), 0.0);
        assert!(twilight_daylight_unit(-6.0_f64.to_radians()) < 1.0);
        assert!(twilight_daylight_unit(0.5) == 1.0);
    }

    /// AT-02 samples the transition at 10, 30, 70 and 200 km. The presentation
    /// must follow the authoritative density table monotonically and remain
    /// continuous at those points; a step would be the "altitude colour switch"
    /// the acceptance forbids.
    #[test]
    fn atmospheric_presentation_follows_the_table_across_the_atmosphere() {
        let earth = atmosphere_for("Earth");
        let presentation = |altitude_m: f64| {
            let density = earth.properties(altitude_m).density_kg_m3;
            atmospheric_presentation(density, altitude_m, 1.0)
        };

        let mut previous = f32::INFINITY;
        for altitude_m in [0.0, 3_000.0, 10_000.0, 30_000.0, 70_000.0, 200_000.0] {
            let current = presentation(altitude_m).sky_unit;
            assert!((0.0..=1.0).contains(&current));
            assert!(current <= previous, "sky brightness rose at {altitude_m} m");
            previous = current;
        }
        assert!(presentation(200_000.0).sky_unit < presentation(10_000.0).sky_unit);

        for altitude_m in [10_000.0, 30_000.0, 70_000.0, 200_000.0] {
            let below = presentation(altitude_m - 0.5);
            let above = presentation(altitude_m + 0.5);
            assert!(
                (above.sky_unit - below.sky_unit).abs() < 1e-3,
                "presentation steps at {altitude_m} m"
            );
            assert!((above.ambient_unit - below.ambient_unit).abs() < 1e-3);
        }
    }

    #[test]
    fn aerial_perspective_uses_per_channel_optics_and_sun_glow() {
        let optics = AtmosphericOptics::earth(6_371_000.0);
        let mut fog = DistanceFog::default();
        apply_aerial_perspective(&mut fog, Some(&optics), 0.0, 1.0);

        match fog.falloff {
            FogFalloff::Atmospheric {
                extinction,
                inscattering,
            } => {
                assert!(extinction.z > extinction.x);
                assert!(inscattering.z > inscattering.x);
                assert!(inscattering.length() > 0.0);
            }
            other => panic!("expected atmospheric falloff, got {other:?}"),
        }
        assert!(fog.directional_light_color.to_srgba().alpha > 0.0);
    }

    #[test]
    fn vacuum_aerial_perspective_falls_back_without_sun_glow() {
        let mut fog = DistanceFog::default();
        apply_aerial_perspective(&mut fog, None, 0.0, 0.0);

        assert!(matches!(fog.falloff, FogFalloff::Exponential { .. }));
        assert_eq!(fog.directional_light_color.to_srgba().alpha, 0.0);
    }

    #[test]
    fn sun_light_transform_is_defined_at_the_zenith_and_horizon() {
        let zenith = sun_light_transform(Vec3::Y);
        assert!(zenith.rotation.is_finite());
        assert!(
            zenith.forward().dot(-Vec3::Y) > 0.9999,
            "an overhead Sun must still light downward"
        );

        let horizon = sun_light_transform(Vec3::X);
        assert!(horizon.rotation.is_finite());
        assert!(horizon.forward().dot(-Vec3::X) > 0.9999);

        let undefined = sun_light_transform(Vec3::ZERO);
        assert!(undefined.rotation.is_finite());
        assert!(undefined.translation.is_finite());
    }

    #[test]
    fn shadow_cascades_stay_local_and_keep_a_small_texel_footprint() {
        let config =
            bevy::light::CascadeShadowConfig::from(bevy::light::CascadeShadowConfigBuilder {
                num_cascades: ROCKET_SHADOW_CASCADES,
                minimum_distance: ROCKET_SHADOW_MIN_DISTANCE_M,
                first_cascade_far_bound: ROCKET_SHADOW_FIRST_CASCADE_FAR_M,
                maximum_distance: ROCKET_SHADOW_MAX_DISTANCE_M,
                ..default()
            });
        assert_eq!(config.bounds.first().copied(), Some(150.0));
        assert_eq!(config.bounds.last().copied(), Some(5_000.0));
        let coarse_texel_m = config.bounds.last().copied().unwrap()
            / bevy::light::DirectionalLightShadowMap::default().size as f32;
        assert!(
            coarse_texel_m <= 3.0,
            "the far cascade must not step by metres as the camera rotates"
        );
    }
}
