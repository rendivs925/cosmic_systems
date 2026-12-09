//! Physically based rocket-mode sky.
//!
//! The sky is a camera-anchored dome shaded by a single-scattering atmosphere
//! that honours the true planet centre and the observer's local vertical from
//! the flight reference frame. It replaces the flat clear-colour sky and is
//! driven by the same ephemeris Sun and atmospheric optics as the rest of the
//! presentation. Nothing here is simulation authority.

use super::climate::climate_at_position;
use super::components::{PrimaryVehicle, RocketPhysicsState};
use super::environment::{bound_planet_sun, solar_illuminance_lux};
use super::planet::RocketBoundPlanet;
use crate::domain::services::simulation_time::SimulationTime;
use crate::domain::value_objects::atmospheric_optics::AtmosphericOptics;
use crate::infrastructure::bevy_adapters::climate::MeasuredClimate;
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::ephemeris::EphemerisSnapshot;
use crate::infrastructure::bevy_adapters::rendering::sky::{SkyParams, SkyPresentation};
use crate::infrastructure::bevy_adapters::terrain::render::RenderOrigin;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::alpha::AlphaMode;
use bevy::render::render_resource::{
    AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError,
};
use bevy::shader::ShaderRef;

const SKY_SHADER: &str = "shaders/sky.wgsl";
/// The dome sits just inside the camera far plane so it is always drawn behind
/// scene geometry while still being depth-tested against it.
const SKY_DOME_FAR_FRACTION: f32 = 0.9;
/// Transparent sorting uses view-space depth, where larger means nearer. The
/// dome is centred on the camera, so it must be biased far behind every other
/// transparent surface to be drawn first as the background.
const SKY_SORT_DEPTH_BIAS: f32 = -1.0e6;
/// Physically based single-scattering sky material.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct SkyMaterial {
    /// Shared with the sea's reflection, so both see one atmosphere.
    #[uniform(0)]
    pub params: SkyParams,
}

impl Material for SkyMaterial {
    fn fragment_shader() -> ShaderRef {
        SKY_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        // Premultiplied blending yields `sky_radiance + background * transmittance`,
        // so stars and terrain behind the sky are correctly extinguished.
        AlphaMode::Premultiplied
    }

    fn depth_bias(&self) -> f32 {
        SKY_SORT_DEPTH_BIAS
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // The camera is inside the dome, so both faces must be rasterizable.
        descriptor.primitive.cull_mode = None;
        // The sky integral is a smooth, low-frequency field. The phone needs
        // fewer view/sun samples than the desktop to look identical, and this
        // pass runs behind every terrain and cloud pixel.
        #[cfg(target_os = "android")]
        {
            descriptor.vertex.shader_defs.push("SKY_MOBILE".into());
            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment.shader_defs.push("SKY_MOBILE".into());
            }
        }
        Ok(())
    }
}

/// Marks the single sky dome entity.
#[derive(Component, Debug)]
pub struct RocketSkyDome;

/// Spawn the camera-anchored sky dome with a unit sphere scaled per frame to the
/// active camera far plane.
pub fn spawn_rocket_sky_dome(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<SkyMaterial>>,
) {
    commands.spawn((
        Mesh3d(meshes.add(Sphere::new(1.0))),
        MeshMaterial3d(materials.add(SkyMaterial::default())),
        Transform::default(),
        RocketSkyDome,
        NoFrustumCulling,
        NotShadowCaster,
        NotShadowReceiver,
        Name::new("RocketSkyDome"),
    ));
}

/// Update the sky from the authoritative ephemeris Sun, the bound planet's
/// catalog radius, and the shared render origin. The atmosphere optics come
/// from the single domain source for the bound body.
#[expect(
    clippy::type_complexity,
    clippy::too_many_arguments,
    reason = "The query selects the active camera projection and the disjoint sky dome; the remaining parameters are independent ECS resources."
)]
pub fn update_rocket_sky(
    render_origin: Res<RenderOrigin>,
    ephemeris_snapshot: Res<EphemerisSnapshot>,
    bound_planet: Res<RocketBoundPlanet>,
    planet_query: Query<&PlanetComponent>,
    rocket_query: Query<&RocketPhysicsState, PrimaryVehicle>,
    measured_climate: Option<Res<MeasuredClimate>>,
    simulation_time: Res<SimulationTime>,
    camera_query: Query<
        (&Camera, &Transform, &Projection),
        (With<Camera3d>, Without<RocketSkyDome>),
    >,
    mut dome_query: Query<(&mut Transform, &MeshMaterial3d<SkyMaterial>), With<RocketSkyDome>>,
    mut sky_materials: ResMut<Assets<SkyMaterial>>,
    mut sky_presentation: ResMut<SkyPresentation>,
) {
    let Some((_, camera_transform, projection)) =
        camera_query.iter().find(|(camera, _, _)| camera.is_active)
    else {
        return;
    };
    let Some(bound_planet_id) = bound_planet.0.as_ref() else {
        return;
    };
    let Some(planet) = planet_query
        .iter()
        .find(|planet| planet.matches_body(bound_planet_id))
    else {
        return;
    };
    let Some(sun) = bound_planet_sun(&ephemeris_snapshot, bound_planet_id) else {
        return;
    };

    let surface_radius_m = planet.domain_planet.radius_km * 1_000.0;
    let optics = AtmosphericOptics::for_body(bound_planet_id.as_str(), surface_radius_m);
    let planet_center = (-render_origin.origin).as_vec3();
    let sun_direction = sun.direction.as_vec3();
    let sun_color = LinearRgba::from(Color::srgb(1.0, 1.0, 0.98));
    let sun_irradiance = Vec3::new(sun_color.red, sun_color.green, sun_color.blue)
        * solar_illuminance_lux(sun.distance_m);
    let mut params = SkyParams::for_optics(optics, planet_center, sun_direction, sun_irradiance);
    if let (Some(climate), Some(rocket)) = (measured_climate.as_ref(), rocket_query.iter().next()) {
        if let Some(orientation) =
            ephemeris_snapshot.orientation_for_catalog_body(bound_planet_id.as_str())
        {
            if let Some((_, _, sample)) = climate_at_position(
                climate,
                rocket.dynamics.position_m,
                orientation,
                &simulation_time,
            ) {
                params.apply_measured_surface_pressure(sample.pressure_pa);
            }
        }
    }

    // The sea reflects this exact atmosphere; publish before the material write
    // so a missing dome still leaves a coherent reflection. A write through the
    // resource marks it changed and wakes every consumer, so only touch it when
    // a field actually differs (paused, stationary, or a sub-threshold Sun
    // move). `Assets::get_mut` is avoided for the same reason.
    if sky_presentation.0 != params {
        sky_presentation.0 = params;
    }

    let dome_radius = match projection {
        Projection::Perspective(perspective) => (perspective.far * SKY_DOME_FAR_FRACTION).max(1.0),
        _ => 1.0,
    };
    let dome_scale = Vec3::splat(dome_radius);

    for (mut transform, material_handle) in &mut dome_query {
        if transform.translation != camera_transform.translation || transform.scale != dome_scale {
            transform.translation = camera_transform.translation;
            transform.scale = dome_scale;
        }
        let changed = sky_materials
            .get(&material_handle.0)
            .is_none_or(|material| material.params != params);
        if changed {
            if let Some(material) = sky_materials.get_mut(&material_handle.0) {
                material.params = params;
            }
        }
    }
}

/// Register the sky material pipeline. Called from rocket-mode composition.
pub fn sky_material_plugin() -> MaterialPlugin<SkyMaterial> {
    MaterialPlugin::<SkyMaterial>::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sky dome and the sea's reflection must be given the same parameter
    /// block, or the reflected sky drifts away from the sky above it.
    #[test]
    fn the_published_presentation_is_the_dome_uniform() {
        let optics = AtmosphericOptics::earth(6_371_000.0);
        let mut params = SkyParams::for_optics(
            Some(optics),
            Vec3::new(0.0, -6_371_000.0, 0.0),
            Vec3::X,
            Vec3::splat(127_000.0),
        );
        params.apply_measured_surface_pressure(80_000.0);

        let mut presentation = SkyPresentation::default();
        assert!(!presentation.0.has_atmosphere());
        presentation.0 = params;
        assert!(presentation.0.has_atmosphere());
        assert_eq!(presentation.0.top_radius, optics.top_radius_m);
        assert!(presentation.0.rayleigh_scattering.z > presentation.0.rayleigh_scattering.x);
    }
}
