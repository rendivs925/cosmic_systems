// Depth-prepass vertex stage for the terrain.
//
// The colour pass displaces every vertex radially by the LOD morph offset
// (`vertex.color.r`) between `morph_start_m` and `morph_end_m`. The default
// prepass vertex shader does not, so without this file the depth prepass would
// disagree with the rendered surface by the morph distance. The contact
// occlusion in `terrain_surface.wgsl` reads that depth, so the mismatch would
// show up as false contact darkening.
//
// This is the vegetation prepass pattern: the material's own uniform supplies
// the per-patch morph band, and the base `StandardMaterial` prepass fragment
// stage writes depth and normal. The normal prepass is what binds the vertex
// normal in the first place, so the camera must enable it alongside depth.
//
// `TerrainMorph` mirrors the leading fields of `TerrainSurfaceExtension` in
// `terrain_surface.wgsl`. Uniform layout depends on the fields before
// `morph_start_m`, so keep the two declarations in step.

#define_import_path cosmic_systems::terrain_prepass

#import bevy_pbr::{
    mesh_functions,
    mesh_view_bindings::view,
    prepass_io::{Vertex, VertexOutput},
    view_transformations::position_world_to_clip,
}

struct TerrainMorph {
    local_detail_weight: f32,
    imagery_weight: f32,
    imagery_bounds: vec4<f32>,
    imagery_feather_deg: f32,
    morph_start_m: f32,
    morph_end_m: f32,
}

@group(#{MATERIAL_BIND_GROUP}) @binding(104) var<uniform> terrain_morph: TerrainMorph;

@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    var out: VertexOutput;

    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    var local_position = vertex.position;

#ifdef VERTEX_COLORS
#ifdef VERTEX_NORMALS
    let world_before = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(local_position, 1.0),
    );
    let view_distance = distance(world_before.xyz, view.world_position);
    let morph_factor = clamp(
        (view_distance - terrain_morph.morph_start_m)
            / max(terrain_morph.morph_end_m - terrain_morph.morph_start_m, 1.0),
        0.0,
        1.0,
    );
    local_position += vertex.normal * (vertex.color.r * morph_factor);
#endif
#endif

    out.world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(local_position, 1.0),
    );
    out.position = position_world_to_clip(out.world_position.xyz);

#ifdef VERTEX_UVS_A
    out.uv = vertex.uv;
#endif
#ifdef VERTEX_UVS_B
    out.uv_b = vertex.uv_b;
#endif
#ifdef VERTEX_COLORS
    out.color = vertex.color;
#endif
#ifdef NORMAL_PREPASS_OR_DEFERRED_PREPASS
#ifdef VERTEX_NORMALS
    out.world_normal = mesh_functions::mesh_normal_local_to_world(
        vertex.normal,
        vertex.instance_index,
    );
#endif
#endif
#ifdef VERTEX_OUTPUT_INSTANCE_INDEX
    out.instance_index = vertex.instance_index;
#endif

    return out;
}
