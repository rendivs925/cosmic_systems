//! Exterior atmosphere shells for solar-map bodies.
//!
//! A shell is a sphere at the body's true top-of-atmosphere radius, shaded by
//! the same single-scattering integral the rocket sky uses. The integral runs in
//! solar display units rather than meters: it is homogeneous in `sigma * length`,
//! and the smaller magnitudes keep f32 ray/sphere arithmetic conditioned at one
//! AU. Nothing here is simulation authority — the shell never feeds terrain,
//! collision, atmosphere density or ephemeris state.

use crate::domain::value_objects::atmospheric_optics::AtmosphericOptics;
use crate::infrastructure::bevy_adapters::entity_components::PlanetComponent;
use crate::infrastructure::bevy_adapters::physical_scale::PhysicalScale;
use crate::infrastructure::bevy_adapters::rendering::sky::SkyParams;
use crate::infrastructure::bevy_adapters::rocket::environment::solar_illuminance_lux;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin};
use bevy::prelude::*;
use bevy::render::alpha::AlphaMode;
use bevy::render::render_resource::{
    AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError,
};
use bevy::shader::ShaderRef;
use bevy::transform::TransformSystems;

const ATMOSPHERE_SHELL_SHADER: &str = "shaders/atmosphere_shell.wgsl";

/// Uniform parameters for the exterior shell. Field order and types must match
/// the `SkyParams` WGSL block in `assets/shaders/sky_radiance.wgsl`.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
pub struct AtmosphereShellMaterial {
    #[uniform(0)]
    pub params: SkyParams,
}

impl Material for AtmosphereShellMaterial {
    fn fragment_shader() -> ShaderRef {
        ATMOSPHERE_SHELL_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        // Premultiplied: `shell_radiance + planet * transmittance`, exactly the
        // composite the shared radiance function returns.
        AlphaMode::Premultiplied
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Rasterize both hemispheres and keep exactly one in the fragment stage.
        // Culling the back faces made the shell vanish the moment the camera
        // crossed the top-of-atmosphere radius (low orbit or a close solar-map
        // flyby): from inside, the only visible wall is back-facing. The shader
        // keeps the near wall from outside and the far wall from inside, so the
        // atmosphere hands over continuously at the boundary instead of blinking
        // off, and the far wall is still never blended twice.
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// Marks a shell and carries the body's optics so the per-frame update needs no
/// second query.
#[derive(Component, Debug, Clone, Copy)]
pub struct AtmosphereShell {
    pub optics: AtmosphericOptics,
}

/// Registers the shell material and its per-frame parameter update. Added by
/// the solar-system mode plugin only: rocket mode has no solar map to shade.
pub struct AtmosphereShellPlugin;

impl Plugin for AtmosphereShellPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(MaterialPlugin::<AtmosphereShellMaterial>::default());
        // Global transforms are staged in `PostUpdate`. Reading them from
        // `Update` used the previous frame's body position, so a camera-relative
        // solar map (which rebases every frame) integrated the atmosphere around
        // a point that had already moved: the shell's glow shifted and its
        // opacity changed while the planet itself was drawn at the new position.
        // The uniform must be built in the same frame and frame-space as the
        // planet it composites over.
        app.add_systems(
            PostUpdate,
            update_atmosphere_shells.after(TransformSystems::Propagate),
        );
    }
}

/// Rebuild each shell's uniform from the body's current render position, the
/// shared ephemeris Sun and the illuminance at that distance.
///
/// The shell is a child of its body, so `GlobalTransform` already carries the
/// render-origin-rebased position. One small uniform upload per body per frame;
/// no allocation and no raymarch beyond the fixed view-sample loop in the
/// shader.
pub fn update_atmosphere_shells(
    physical_scale: Res<PhysicalScale>,
    planets: Query<(&PlanetComponent, &GlobalTransform)>,
    mut shells: Query<(
        &AtmosphereShell,
        &MeshMaterial3d<AtmosphereShellMaterial>,
        &GlobalTransform,
    )>,
    mut materials: ResMut<Assets<AtmosphereShellMaterial>>,
) {
    if shells.is_empty() {
        return;
    }
    let Some((_, sun_transform)) = planets
        .iter()
        .find(|(planet, _)| planet.domain_planet.name == "Sun")
    else {
        return;
    };

    let units_per_meter = physical_scale.solar_display_units_per_meter as f32;
    let meters_per_unit = physical_scale.solar_meters_per_display_unit;
    // The point light and the shell share this colour; it is the only source of
    // the Sun's tint in the solar map.
    let sun_color = Color::srgb(1.0, 1.0, 0.98).to_linear();
    let sun_tint = Vec3::new(sun_color.red, sun_color.green, sun_color.blue);

    let sun_position = sun_transform.translation();

    for (shell, material_handle, transform) in &mut shells {
        let planet_position = transform.translation();
        let to_sun = sun_position - planet_position;
        let distance_units = to_sun.length();
        let sun_direction = if distance_units > f32::EPSILON {
            to_sun / distance_units
        } else {
            Vec3::X
        };
        let distance_m = f64::from(distance_units) * meters_per_unit;
        let irradiance = sun_tint * solar_illuminance_lux(distance_m);

        let params = SkyParams::for_exterior_shell(
            shell.optics,
            units_per_meter,
            planet_position,
            sun_direction,
            irradiance,
        );

        // An `Assets::get_mut` write re-extracts the material and re-uploads its
        // uniform. In an inspection view neither the body nor the Sun moves, so
        // the parameters are bit-identical frame to frame; skip the upload then.
        let changed = materials
            .get(&material_handle.0)
            .is_none_or(|material| material.params != params);
        if changed {
            if let Some(material) = materials.get_mut(&material_handle.0) {
                material.params = params;
            }
        }
    }
}

/// Display-unit radius of a body's top of atmosphere.
///
/// This is the body radius plus the modelled thickness, converted with the one
/// shared `PhysicalScale`. It is never scaled up for visibility: the ratio to
/// the body radius is the real atmosphere-to-radius ratio.
pub fn shell_radius_units(optics: &AtmosphericOptics, display_units_per_meter: f32) -> f32 {
    optics.top_radius_m * display_units_per_meter
}

/// Spawn a shell as a child of its body. The child inherits the body's
/// transform, so the shell follows the orbit, the render-origin rebase and the
/// body's spin without a second position authority.
pub fn spawn_atmosphere_shell(
    parent: &mut ChildSpawnerCommands,
    optics: AtmosphericOptics,
    mesh: Handle<Mesh>,
    materials: &mut Assets<AtmosphereShellMaterial>,
) {
    parent.spawn((
        Mesh3d(mesh),
        MeshMaterial3d(materials.add(AtmosphereShellMaterial::default())),
        Transform::default(),
        AtmosphereShell { optics },
        NotShadowCaster,
        NotShadowReceiver,
        Name::new("AtmosphereShell"),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_radius_is_the_true_top_of_atmosphere() {
        let optics = AtmosphericOptics::earth(6_371_000.0);
        let units_per_meter = 75_000.0 / 149_597_870_700.0_f32;
        let shell_radius = shell_radius_units(&optics, units_per_meter);
        let body_radius = optics.bottom_radius_m * units_per_meter;

        // The shell must sit above the body by the modelled thickness, not by an
        // artistic halo.
        let expected = (optics.top_radius_m - optics.bottom_radius_m) * units_per_meter;
        assert!((shell_radius - body_radius - expected).abs() < 1e-4);
        assert!(shell_radius > body_radius);
    }

    #[test]
    fn airless_body_has_no_optics_to_shell() {
        assert!(AtmosphericOptics::for_body("Moon", 1_737_400.0).is_none());
    }

    #[test]
    fn shell_shader_reuses_the_shared_radiance_model() {
        let shader = include_str!("../../../../assets/shaders/atmosphere_shell.wgsl");

        // One scattering implementation: the shell must import the same
        // function the sky dome, the sea and the cloud haze use.
        assert!(shader.contains("#import \"shaders/sky_radiance.wgsl\"::sky_radiance_direction"));
        assert!(shader.contains("sky_radiance_direction("));
        // A local ray/sphere or scattering copy would drift from the shared
        // model; the shell is not allowed to grow one.
        assert!(!shader.contains("fn sky_ray_sphere"));
        assert!(!shader.contains("fn sky_extinction_at"));
    }

    #[test]
    fn shell_keeps_one_wall_and_survives_an_interior_camera() {
        let shader = include_str!("../../../../assets/shaders/atmosphere_shell.wgsl");

        // The material rasterizes both hemispheres, so the fragment stage must
        // discard the duplicate wall. It also has to flip which wall it keeps
        // when the camera is inside the shell; otherwise the atmosphere
        // disappears as soon as the camera crosses the top-of-atmosphere radius.
        assert!(shader.contains("let inside_atmosphere = length(position) < shell.top_radius;"));
        assert!(shader.contains("if is_front == inside_atmosphere {"));
        assert!(shader.contains("discard;"));
        assert!(shader.contains("@builtin(front_facing) is_front: bool"));
    }
}
