// Physically lit planetary water surface with a bounded Gerstner wave sum.
//
// Each terrain patch that contains ocean contributes a sea-level sphere cap.
// The red vertex-colour channel carries normalized depth (0 at the shoreline,
// 1 at the deepest sampled seafloor) and drives the shallow/deep colour blend,
// the opacity ramp, and the shoreline foam band. The cap retains terrain stitch
// topology at sea level; the fragment stage reconstructs the filtered
// analytic wave normal and applies Beer-Lambert depth absorption plus a crest
// subsurface term. Waves are presentation-only and never feed collision or any
// authoritative simulation state.

#define_import_path cosmic_systems::water

#import bevy_pbr::{
    forward_io::{Vertex, VertexOutput, FragmentOutput},
    mesh_functions,
    mesh_view_bindings::{lights, view},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
    pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT,
    view_transformations,
}
#import "shaders/landscape_lighting.wgsl"::direct_sun_self_shadow_correction
// The sea evaluates the volumetric deck's own density field for cloud shadows,
// so a shadow always lines up with the cloud casting it -- and for the deck's
// radiance in the mirror direction, so a reflected cloud is that same cloud.
#import "shaders/cloud_density.wgsl"::CloudShadow
#import "shaders/cloud_density.wgsl"::cloud_deck_density_length
#import "shaders/cloud_density.wgsl"::cloud_deck_diffuse_radiance
#import "shaders/cloud_density.wgsl"::cloud_shadow_visibility
#import "shaders/cloud_density.wgsl"::cloud_lightning_emission
#import "shaders/cloud_density.wgsl"::weather_sample
#import "shaders/cloud_density.wgsl"::LIGHTNING_PEAK
#import "shaders/cloud_density.wgsl"::PI
#import "shaders/cloud_density.wgsl"::rotate_by_quat
// The reflected sky is the sky the dome is drawing: one shared integral.
#import "shaders/sky_radiance.wgsl"::SkyParams
#import "shaders/sky_radiance.wgsl"::sky_radiance_direction

struct WaterParams {
    /// Presentation clock in seconds; advances the wave phase only.
    time_s: f32,
    /// Spatial frequency of the two crossed swell trains, in 1/m.
    wave_scale: f32,
    /// Swell normal-perturbation strength.
    wave_strength: f32,
    shallow_color: vec4<f32>,
    deep_color: vec4<f32>,
    opacity_shallow: f32,
    opacity_deep: f32,
    /// Breaking-wave foam colour blended onto the shoreline band.
    foam_color: vec4<f32>,
    /// Depth of the foam band, as the normalized vertex-depth channel value.
    foam_depth_normalized: f32,
    /// Peak foam coverage at the waterline.
    foam_strength: f32,
    /// Spatial frequency of the fine ripple train, in 1/m.
    ripple_scale: f32,
    /// Fine-ripple normal-perturbation strength.
    ripple_strength: f32,
    /// Peak vertical displacement of the primary swell, in meters.
    wave_height_m: f32,
    /// Beer-Lambert absorption exponent over the normalized visible depth.
    absorption: f32,
    /// Strength of the crest subsurface-scattering tint.
    sss_strength: f32,
    /// Colour scattered through wave crests.
    sss_color: vec4<f32>,
    /// Fraction of the baked terrain self-shadow applied to water shading.
    landscape_shadow_strength: f32,
    /// Number of active Gerstner wave components (1..=4).
    wave_components: f32,
    /// Global foam coverage multiplier.
    foam_coverage: f32,
    /// Phase speed of the flow-directed river ripple, in radians per second.
    /// Zero for the ocean; rivers animate along their per-vertex flow direction.
    flow_speed: f32,
    /// Planet centre in the same rebased inertial metre frame as mesh fragments.
    /// Subtracting it recovers an origin-invariant body position, so the wave and
    /// foam fields do not slide when the render origin recentres.
    planet_center: vec3<f32>,
    /// Developer diagnostic view code, or 0 for production. Only the water modes
    /// reach this shader; a terrain mode leaves it at production.
    diagnostic: u32,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(100) var<uniform> water: WaterParams;
// Baked terrain occlusion sampled with the patch-local UV1: red is the
// self-shadow visibility toward the sun. Neutral (1, 1) when unbound.
@group(#{MATERIAL_BIND_GROUP}) @binding(101) var terrain_occlusion: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(102) var terrain_occlusion_sampler: sampler;
// The volumetric cloud deck's own noise volumes, bound so the sea's cloud
// shadow uses the same field as the deck and the land.
@group(#{MATERIAL_BIND_GROUP}) @binding(103) var cloud_base_noise: texture_3d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(104) var cloud_base_noise_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(105) var cloud_detail_noise: texture_3d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(106) var cloud_detail_noise_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(107) var cloud_weather_map: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(108) var cloud_weather_map_sampler: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(109) var<uniform> cloud_shadow: CloudShadow;
// The atmosphere the sky dome is drawn with, so the sea can reflect it.
@group(#{MATERIAL_BIND_GROUP}) @binding(110) var<uniform> sky: SkyParams;

// Diagnostic views for the water pass. The codes are shared with
// presentation::diagnostics; a test pins these constants to it. The terrain
// material has its own set in the same namespace, so an unknown code stays
// visible rather than silently rendering production colours.
const DIAG_NORMAL: u32 = 0u;
const DIAG_WATER_DEPTH: u32 = 18u;
const DIAG_WATER_UV1: u32 = 19u;
const DIAG_WATER_BODY: u32 = 20u;
const DIAG_WATER_SHADOW: u32 = 21u;
const DIAG_WATER_REFLECTION: u32 = 22u;
const DIAG_WATER_OPACITY: u32 = 23u;
/// Depth contour spacing in normalized-depth units. The cap normalizes by the
/// maximum visible depth, so this is a fixed number of metres on the seafloor.
const DIAG_WATER_DEPTH_CONTOUR: f32 = 0.05;
const DIAG_WATER_CONTOUR_DARKEN: f32 = 0.7;

const GRAVITY: f32 = 9.81;
const TAU: f32 = 6.283185307;
// Fresnel reflectance of water at normal incidence, ((1.33 - 1) / (1.33 + 1))^2.
const WATER_F0: f32 = 0.02;
// The reflection is a low-frequency mirror image, so it does not need the
// dome's full-resolution integral. These counts are the resolution the sea can
// afford per pixel and still keep the horizon's brightness gradient.
const REFLECTION_SKY_VIEW_SAMPLES: u32 = 8u;
const REFLECTION_SKY_SUN_SAMPLES: u32 = 4u;

/// One wave component's contribution in the local tangent plane:
/// `(height_m, d(height)/d(tangent_x), d(height)/d(tangent_y))`.
fn wave_term(p: vec2<f32>, dir: vec2<f32>, wavelength_m: f32, amplitude_m: f32, time_s: f32, footprint_m: f32) -> vec3<f32> {
    let k = TAU / max(wavelength_m, 1e-3);
    // Deep-water dispersion keeps long swells slow and short chop fast.
    let omega = sqrt(GRAVITY * k);
    let phase = k * dot(dir, p) - omega * time_s;
    // Sub-pixel wave trains contribute roughness, never point-sampled glitter.
    let resolved = 1.0 - smoothstep(wavelength_m * 0.25, wavelength_m * 0.5, footprint_m);
    let height = amplitude_m * sin(phase) * resolved;
    let slope = dir * (amplitude_m * k * cos(phase)) * resolved;
    return vec3<f32>(height, slope.x, slope.y);
}

/// Patch-local grid for the water UV view. Lines fall on the patch border and on
/// every subdivision, so the cap's own patch layout is readable in a still frame.
fn diag_water_grid(uv: vec2<f32>, divisions: f32) -> f32 {
    let scaled = fract(uv * divisions);
    let line = min(
        min(scaled.x, 1.0 - scaled.x),
        min(scaled.y, 1.0 - scaled.y),
    );
    return select(1.0, 0.3, line < 0.03);
}

/// False-colour views of the terms the water fragment stage consumes. Lighting,
/// the sky mirror and post-processing are bypassed by the caller, so a mode
/// shows the value production actually used.
fn water_diagnostic_colour(
    mode: u32,
    depth: f32,
    uv1: vec2<f32>,
    body_colour: vec3<f32>,
    opacity: f32,
    landscape_visibility: f32,
    cloud_visibility: f32,
    mirror_contribution: vec3<f32>,
) -> vec3<f32> {
    if mode == DIAG_WATER_DEPTH {
        // Contours make a small depth step visible in a still frame without
        // changing the plotted value away from a contour.
        let phase = fract(depth / DIAG_WATER_DEPTH_CONTOUR);
        let shade = select(1.0, DIAG_WATER_CONTOUR_DARKEN, phase < 0.08);
        return vec3<f32>(depth * shade);
    }
    if mode == DIAG_WATER_UV1 {
        return vec3<f32>(uv1, 0.25) * diag_water_grid(uv1, 8.0);
    }
    if mode == DIAG_WATER_BODY {
        return body_colour;
    }
    if mode == DIAG_WATER_SHADOW {
        // Red is the baked landscape shadow, green the cloud deck, blue their
        // product: white is fully lit, and a patch-shaped term shows up as a
        // patch-shaped step in exactly one channel.
        return vec3<f32>(
            landscape_visibility,
            cloud_visibility,
            landscape_visibility * cloud_visibility,
        );
    }
    if mode == DIAG_WATER_OPACITY {
        // Contours again: alpha moves in small steps across an ocean, and the
        // patch shape of a step matters more than its exact value.
        let phase = fract(opacity / 0.05);
        let shade = select(1.0, DIAG_WATER_CONTOUR_DARKEN, phase < 0.08);
        return vec3<f32>(clamp(opacity, 0.0, 1.0) * shade);
    }
    if mode == DIAG_WATER_REFLECTION {
        let luminance = dot(
            mirror_contribution,
            vec3<f32>(0.2126, 0.7152, 0.0722),
        );
        return vec3<f32>(clamp(luminance, 0.0, 1.0));
    }
    return vec3<f32>(1.0, 0.0, 1.0);
}

struct WaveSample {
    height: f32,
    grad: vec2<f32>,
    tangent: vec3<f32>,
    bitangent: vec3<f32>,
}

/// Sum of a bounded set of Gerstner-style directional waves evaluated in the
/// surface tangent plane. Amplitude derives from the configured swell height so
/// the same field drives both the vertex displacement and the fragment normal.
fn gerstner_sample(world_position: vec3<f32>, normal: vec3<f32>, time_s: f32, footprint_m: f32) -> WaveSample {
    let reference = select(
        vec3<f32>(1.0, 0.0, 0.0),
        vec3<f32>(0.0, 0.0, 1.0),
        abs(normal.y) > 0.9,
    );
    let tangent = normalize(cross(normal, reference));
    let bitangent = cross(normal, tangent);
    let p = vec2<f32>(dot(world_position, tangent), dot(world_position, bitangent));

    let swell_wavelength = 1.0 / max(water.wave_scale, 1e-4);
    let chop_wavelength = 1.0 / max(water.ripple_scale, 1e-4);
    let amplitude = water.wave_height_m;

    // Quality budget: each component is gated by the configured wave count so a
    // lower tier reduces work without changing the shader path.
    let active0 = select(0.0, 1.0, water.wave_components > 0.5);
    let active1 = select(0.0, 1.0, water.wave_components > 1.5);
    let active2 = select(0.0, 1.0, water.wave_components > 2.5);
    let active3 = select(0.0, 1.0, water.wave_components > 3.5);
    let term = wave_term(p, vec2<f32>(0.86, 0.51), swell_wavelength, amplitude, time_s, footprint_m) * active0
        + wave_term(p, vec2<f32>(-0.51, 0.86), swell_wavelength * 0.62, amplitude * 0.5, time_s, footprint_m) * active1
        + wave_term(p, vec2<f32>(0.21, -0.98), chop_wavelength, amplitude * 0.12, time_s, footprint_m) * active2
        + wave_term(p, vec2<f32>(-0.91, -0.42), chop_wavelength * 1.6, amplitude * 0.08, time_s, footprint_m) * active3;

    return WaveSample(term.x, vec2<f32>(term.y, term.z), tangent, bitangent);
}

/// Preserve the stitched sea-level geometry. Sub-grid waves are shading detail;
/// their point-sampled vertex displacement would alias into large facets.
@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    var out: VertexOutput;
    var local_position = vertex.position;

    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    // The streamed grid resolves coastlines, not metre-scale swells. Displacing
    // its vertices aliases the waves into huge facets and tears stitched edges.
    // Keep this cap at sea level and represent resolved waves in shading only.

    out.world_normal = mesh_functions::mesh_normal_local_to_world(
        vertex.normal,
        vertex.instance_index,
    );
    out.world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(local_position, 1.0),
    );
    out.position = view_transformations::position_world_to_clip(out.world_position.xyz);

#ifdef VERTEX_UVS_A
    out.uv = vertex.uv;
#endif
#ifdef VERTEX_UVS_B
    out.uv_b = vertex.uv_b;
#endif
#ifdef VERTEX_COLORS
    out.color = vertex.color;
#endif
#ifdef VERTEX_OUTPUT_INSTANCE_INDEX
    out.instance_index = vertex.instance_index;
#endif

    return out;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr = pbr_input_from_standard_material(in, is_front);

    let depth = clamp(in.color.r, 0.0, 1.0);
    var water_color = mix(water.shallow_color, water.deep_color, depth);
    var opacity = mix(water.opacity_shallow, water.opacity_deep, depth);

    // Shoaling: full wave amplitude in open water, damped at the shoreline.
    let shoal = smoothstep(0.0, 0.06, depth);
    let footprint_m = max(length(dpdx(in.world_position.xyz)), length(dpdy(in.world_position.xyz)));
    // Origin-invariant body position. The shared render origin recentres every
    // few kilometres, translating every fragment's world position by the origin
    // delta; subtracting the planet centre (the negated origin) cancels it, so
    // the wave and foam fields stay pinned to the surface instead of sliding.
    let body_position = in.world_position.xyz - water.planet_center;
    let wave = gerstner_sample(body_position, pbr.N, water.time_s, footprint_m);
    // Analytic gradient of the wave field, projected into the tangent plane.
    let gradient = wave.grad * shoal * water.wave_strength;
    // Flow-directed ripple: rivers carry a normalized flow direction in the
    // vertex-colour green/blue channels (the ocean leaves them neutral). Rebuild
    // the surface east/north frame and advect a travelling ripple along the flow
    // so the channel reads as moving water rather than a still sheet.
    let flow_coded = vec2<f32>(in.color.g, in.color.b) * 2.0 - 1.0;
    let radial_east = normalize(
        cross(vec3<f32>(0.0, 1.0, 0.0), pbr.N) + vec3<f32>(1e-5, 0.0, 1e-5),
    );
    let radial_north = normalize(cross(pbr.N, radial_east));
    let flow_world = radial_east * flow_coded.x + radial_north * flow_coded.y;
    let flow_t = vec2<f32>(
        dot(flow_world, wave.tangent),
        dot(flow_world, wave.bitangent),
    );
    let flow_position = vec2<f32>(
        dot(body_position, wave.tangent),
        dot(body_position, wave.bitangent),
    );
    let flow_phase =
        dot(flow_t, flow_position) * water.ripple_scale * 4.0 - water.time_s * water.flow_speed;
    let flow_resolved = 1.0 - smoothstep(1.5, 3.0, fwidth(flow_phase));
    let flow_slope = cos(flow_phase) * water.flow_speed * 0.08 * flow_resolved;
    let wave_normal = normalize(
        pbr.N
            - wave.tangent * (gradient.x + flow_t.x * flow_slope)
            - wave.bitangent * (gradient.y + flow_t.y * flow_slope),
    );
    pbr.N = normalize(mix(pbr.N, wave_normal, 0.85));

    // Beer-Lambert absorption: deep water extinguishes transmitted light and
    // becomes opaque smoothly instead of relying on a linear opacity ramp.
    let transmittance = exp(-max(water.absorption, 0.0) * depth);
    opacity = max(opacity, (1.0 - transmittance) * water.opacity_deep);

    // Crest subsurface scattering: the highest wave samples glow with the
    // scattering colour, reading as light transmitted through the swell.
    let crest = clamp(wave.height / max(water.wave_height_m, 1e-3), 0.0, 1.0);
    water_color = mix(water_color, water.sss_color, water.sss_strength * crest);

    // Landscape self-shadow: terrain beyond the directional-shadow cascades
    // still darkens the sea through the patch's baked terrain occlusion map.
    // The baked term and the cloud term are kept apart so the shadow diagnostic
    // can show which of the two moved a patch's tone.
    var terrain_visibility = 1.0;
    var diagnostic_uv1 = vec2<f32>(0.0);
#ifdef VERTEX_UVS_B
    diagnostic_uv1 = in.uv_b;
    let landscape = textureSample(
        terrain_occlusion,
        terrain_occlusion_sampler,
        in.uv_b,
    )
    .r;
    terrain_visibility = mix(1.0, landscape, water.landscape_shadow_strength);
#endif
    // Cloud shadow: the same density field, extinction, and diffuse floor the
    // terrain ground uses, so a deck darkens the sea and the land together.
    let cloud_visibility = cloud_shadow_visibility(
        cloud_shadow,
        body_position,
        cloud_base_noise,
        cloud_base_noise_sampler,
        cloud_detail_noise,
        cloud_detail_noise_sampler,
        cloud_weather_map,
        cloud_weather_map_sampler,
    );
    let landscape_visibility = terrain_visibility * cloud_visibility;

    // Shoreline foam: strongest exactly at the waterline and modulated by a
    // slow travelling pattern so the edge reads as moving surf, not a hard line.
    let foam_band = 1.0 - smoothstep(0.0, max(water.foam_depth_normalized, 1e-5), depth);
    let foam_resolved = 1.0 - smoothstep(4.0, 9.0, footprint_m);
    let foam_pattern =
        0.5 + 0.5 * sin(body_position.x * 0.35 + water.time_s * 1.3)
            * sin(body_position.z * 0.31 - water.time_s * 1.05) * foam_resolved;
    // Expose wave crests as whitecaps in open water as the swell steepens.
    let whitecap = smoothstep(0.75, 1.0, wave.height / max(water.wave_height_m, 1e-3))
        * water.foam_strength;
    let foam = clamp(
        foam_band * water.foam_strength * (0.4 + 0.6 * foam_pattern) + whitecap,
        0.0,
        1.0,
    ) * clamp(water.foam_coverage, 0.0, 1.0);
    water_color = mix(water_color, water.foam_color, foam);

    // Grazing angles reflect more and transmit less, so the surface becomes
    // near-opaque at the horizon and stays clear looking straight down. The
    // same grazing factor drives the physical Fresnel term below.
    let n_dot_v = clamp(dot(pbr.V, pbr.N), 0.0, 1.0);
    let grazing = pow(1.0 - n_dot_v, 5.0);
    opacity = mix(opacity, 1.0, grazing * 0.75);
    opacity = mix(opacity, 1.0, foam);

    pbr.material.base_color = vec4<f32>(water_color.rgb, water_color.a * opacity);
    // Smooth water reads as a glossy dielectric: low roughness gives a tight
    // sun glint, zero metallic keeps the body colour alive in shadow.
    pbr.material.perceptual_roughness = mix(0.12, 0.32, smoothstep(0.5, 8.0, footprint_m));
    pbr.material.metallic = 0.0;

    pbr.material.base_color =
        alpha_discard(pbr.material, pbr.material.base_color);

    var out: FragmentOutput;
    // The mirror term is accumulated separately so the reflection diagnostic can
    // show the sea's tone that comes from the sky and deck rather than the body.
    var mirror_contribution = vec3<f32>(0.0);
    if (pbr.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        let lit_color = apply_pbr_lighting(pbr);
        var color = lit_color.rgb
            + direct_sun_self_shadow_correction(pbr, landscape_visibility);
        // A dielectric mirror reflects a growing share of the sky as the view
        // grazes the surface. The PBR path already reflects the uniform ambient
        // fill through its specular ambient term; that fill is a shadow-fill
        // value, not the radiance of the sky in this direction. Replace it by
        // adding the difference, so a clear sky gives the sea its horizon
        // gradient and an overcast deck gives it the grey of the deck instead
        // of a blue that is not there.
        //
        // The deck term is the radiance a nearly conservative, thick scattering
        // layer returns downward, weighted by the deck's opacity along the
        // mirror ray from the same field that casts the sea's shadow.
        let reflected_dir = reflect(-pbr.V, pbr.N);
        if sky.top_radius > sky.bottom_radius && sky.sky_strength > 0.0 {
            var reflected = sky_radiance_direction(
                sky,
                body_position,
                reflected_dir,
                REFLECTION_SKY_VIEW_SAMPLES,
                REFLECTION_SKY_SUN_SAMPLES,
            ).radiance;
            if cloud_shadow.field.bottom_radius > 0.0 {
                let body_pos = rotate_by_quat(
                    cloud_shadow.inertial_to_body,
                    body_position,
                );
                let mirror_body = rotate_by_quat(
                    cloud_shadow.inertial_to_body,
                    reflected_dir,
                );
                let deck_length = cloud_deck_density_length(
                    cloud_shadow.field,
                    body_pos,
                    mirror_body,
                    cloud_base_noise,
                    cloud_base_noise_sampler,
                    cloud_detail_noise,
                    cloud_detail_noise_sampler,
                    cloud_weather_map,
                    cloud_weather_map_sampler,
                );
                let deck_transmittance = exp(
                    -deck_length * cloud_shadow.field.absorption,
                );
                let deck_radiance = cloud_deck_diffuse_radiance(
                    cloud_shadow.field,
                    normalize(rotate_by_quat(
                        cloud_shadow.inertial_to_body,
                        cloud_shadow.sun_direction,
                    )),
                    sky.sun_irradiance,
                    cloud_shadow.sun_transmittance,
                    body_pos,
                );
                reflected = mix(deck_radiance, reflected, deck_transmittance);
            }
            let mirror_fresnel = WATER_F0 + (1.0 - WATER_F0) * grazing;
            mirror_contribution = view.exposure * mirror_fresnel
                * max(reflected - lights.ambient_color.rgb, vec3(0.0));
            color += mirror_contribution;
        }
        // Lightning in this column, from the same body-fixed strike field the
        // deck above evaluates. Additive, like the flash on the land, so the
        // cloud shadow that dims the direct beam does not scale it away.
        let flash_body_dir = normalize(rotate_by_quat(
            cloud_shadow.inertial_to_body,
            body_position,
        ));
        let flash_weather = weather_sample(
            cloud_shadow.field,
            cloud_weather_map,
            cloud_weather_map_sampler,
            flash_body_dir,
        );
        let lightning = cloud_lightning_emission(
            cloud_shadow.field,
            flash_weather,
            flash_body_dir,
        );
        if lightning > 0.0 {
            let ndotl = clamp(dot(pbr.N, normalize(body_position)), 0.0, 1.0);
            color += view.exposure * lightning * LIGHTNING_PEAK
                * cloud_shadow.sun_irradiance * water_color.rgb * (1.0 / PI) * ndotl;
        }
        out.color = vec4<f32>(color, lit_color.a);
    } else {
        out.color = pbr.material.base_color;
    }
    // Developer diagnostic rendering. Every term above is resolved by this
    // point, so each view shows the value production used. Like the terrain
    // views, this bypasses lighting and post-processing: a frame must not be
    // shaded by the terms it is meant to reveal.
    if water.diagnostic != DIAG_NORMAL {
        var diagnostic_out: FragmentOutput;
        diagnostic_out.color = vec4<f32>(
            clamp(
                water_diagnostic_colour(
                    water.diagnostic,
                    depth,
                    diagnostic_uv1,
                    water_color.rgb,
                    opacity,
                    terrain_visibility,
                    cloud_visibility,
                    mirror_contribution,
                ),
                vec3<f32>(0.0),
                vec3<f32>(1.0),
            ),
            1.0,
        );
        return diagnostic_out;
    }
    out.color = main_pass_post_lighting_processing(pbr, out.color);
    return out;
}
