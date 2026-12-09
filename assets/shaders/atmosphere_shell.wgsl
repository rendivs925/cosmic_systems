// Exterior atmosphere shell for a solar-map body.
//
// Reuses the shared single-scattering integral from `sky_radiance.wgsl` — the
// same function that shades the rocket sky and the sea's reflection. Here the
// observer is outside the atmosphere, which the shared function already
// supports: it starts the march at the shell entry and ends at the ground or
// the top of the atmosphere. The material zeroes `ground_albedo`, because the
// real planet is drawn behind the shell and its surface must not be counted
// twice.
//
// Units: the parameters are built in solar display units, not meters. The
// integral is homogeneous in `sigma * length`, so the ratio of shell thickness
// to planet radius is preserved and f32 ray/sphere arithmetic is well
// conditioned at one AU. Presentation only.

#define_import_path cosmic_systems::atmosphere_shell

#import bevy_pbr::mesh_view_bindings::view
#import bevy_pbr::forward_io::{VertexOutput, FragmentOutput}
#import "shaders/sky_radiance.wgsl"::SkyParams
#import "shaders/sky_radiance.wgsl"::sky_radiance_direction

// The shell is a single thin volume: fewer view samples than the interior sky
// dome are enough, because the path is short relative to the shell thickness
// and the result is a limb glow rather than a full sky.
const VIEW_SAMPLES: u32 = 12u;
const SUN_SAMPLES: u32 = 6u;

@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> shell: SkyParams;

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var out: FragmentOutput;

    let camera_world = view.world_position;
    let ray_dir = normalize(in.world_position.xyz - camera_world);
    // `shell.planet_center` is the body centre in the same render frame as
    // `world_position`, so this is the camera position relative to the body.
    let position = camera_world - shell.planet_center;

    // Both hemispheres rasterize, but a view ray meets the shell sphere twice.
    // Keep exactly one wall: the near wall from outside, the far wall from
    // inside. The latter is what makes the atmosphere continuous when the
    // camera crosses the top-of-atmosphere radius instead of the shell blinking
    // away. Blending both walls would apply the same integral twice.
    let inside_atmosphere = length(position) < shell.top_radius;
    if is_front == inside_atmosphere {
        discard;
    }

    let sample = sky_radiance_direction(
        shell,
        position,
        ray_dir,
        VIEW_SAMPLES,
        SUN_SAMPLES,
    );

    // Match the PBR exposure the body behind the shell is drawn with.
    let radiance = sample.radiance * shell.sky_strength * view.exposure;
    let opacity = clamp(1.0 - dot(sample.transmittance, vec3(1.0 / 3.0)), 0.0, 1.0);
    out.color = vec4(radiance, opacity);
    return out;
}
