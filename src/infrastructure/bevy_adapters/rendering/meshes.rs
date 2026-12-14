use bevy::asset::RenderAssetUsages;
use bevy::math::*;
use bevy::prelude::*;
use bevy_mesh::Indices;
use bevy_mesh::PrimitiveTopology;
use std::f32::consts::TAU;

use crate::domain::services::physics;

/// Static solar-system orbit geometry uses a fixed high-fidelity tessellation.
/// Adaptive frame quality must not change an ellipse into visible chords.
pub const ORBIT_RIBBON_SEGMENTS: usize = 1024;
/// Initial orbit-ribbon width before the presentation system derives a
/// body-relative width.
pub const ORBIT_RIBBON_NEAR_WIDTH_UNITS: f32 = 0.2;

pub fn create_uv_sphere_mesh(meshes: &mut ResMut<Assets<Mesh>>, radius: f32) -> Handle<Mesh> {
    #[cfg(target_arch = "wasm32")]
    let (sectors, stacks) = (32, 16);
    #[cfg(not(target_arch = "wasm32"))]
    let (sectors, stacks) = (64, 32);

    meshes.add(terrain_frame_uv_sphere_mesh(radius, sectors, stacks))
}

/// Create the continuous globe used outside the local terrain streaming window.
/// The resolution keeps the Earth horizon smooth at orbital altitudes while the
/// local cube-sphere terrain supplies close-range surface detail.
pub fn create_flight_globe_mesh(meshes: &mut ResMut<Assets<Mesh>>, radius: f32) -> Handle<Mesh> {
    let (sectors, stacks) = flight_globe_resolution();

    meshes.add(terrain_frame_uv_sphere_mesh(radius, sectors, stacks))
}

/// UV sphere in the project's terrain body-fixed axes.
///
/// Bevy's built-in UV sphere puts its pole on +Z and advances longitude from
/// +X toward +Y. The project's body-fixed frame is Y-up (+Y north, +Z east),
/// and the terrain material UVs are `(lon+180)/360, (90-lat)/180`. Rotating the
/// Bevy mesh by the body orientation therefore leaves the texture rotated and
/// mirrored. This mesh uses the terrain convention directly:
///
/// - `v = 0` is the north pole (+Y), `v = 1` the south pole;
/// - `u = 0` is longitude -180°, `u = 1` longitude +180°;
/// - longitude increases toward +Z (east), matching the terrain UVs.
fn terrain_frame_uv_sphere_mesh(radius: f32, sectors: u32, stacks: u32) -> Mesh {
    let sectors = sectors.max(3);
    let stacks = stacks.max(2);
    let row = (sectors + 1) as usize;
    let vertex_count = row * (stacks + 1) as usize;
    let mut positions = Vec::with_capacity(vertex_count);
    let mut normals = Vec::with_capacity(vertex_count);
    let mut uvs = Vec::with_capacity(vertex_count);

    for stack in 0..=stacks {
        let v = stack as f32 / stacks as f32;
        let latitude = std::f32::consts::FRAC_PI_2 - v * std::f32::consts::PI;
        let (sin_latitude, cos_latitude) = latitude.sin_cos();
        for sector in 0..=sectors {
            let u = sector as f32 / sectors as f32;
            let longitude = -std::f32::consts::PI + u * TAU;
            let (sin_longitude, cos_longitude) = longitude.sin_cos();
            let direction = [
                cos_latitude * cos_longitude,
                sin_latitude,
                cos_latitude * sin_longitude,
            ];
            positions.push([
                direction[0] * radius,
                direction[1] * radius,
                direction[2] * radius,
            ]);
            normals.push(direction);
            uvs.push([u, v]);
        }
    }

    let mut indices = Vec::with_capacity((sectors * stacks * 6) as usize);
    for stack in 0..stacks {
        let first = stack * (sectors + 1);
        for current in first..first + sectors {
            let next = current + sectors + 1;
            if stack != 0 {
                indices.extend_from_slice(&[current, current + 1, next]);
            }
            if stack != stacks - 1 {
                indices.extend_from_slice(&[current + 1, next + 1, next]);
            }
        }
    }

    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_indices(Indices::U32(indices))
}

fn flight_globe_resolution() -> (u32, u32) {
    #[cfg(target_arch = "wasm32")]
    return (128, 64);
    #[cfg(not(target_arch = "wasm32"))]
    (256, 128)
}

pub fn create_orbit_ribbon_mesh(
    meshes: &mut ResMut<Assets<Mesh>>,
    orbit_shape: &physics::OrbitShape,
    orbit_color: Color,
    thickness: f32,
    segments: usize,
) -> Handle<Mesh> {
    // Uniform eccentric-anomaly samples keep high-eccentricity ellipses smooth
    // near periapsis without changing their shared orbital-element geometry.
    let segments = segments.max(ORBIT_RIBBON_SEGMENTS);
    let vertex_count = segments * 2;
    let mut positions = Vec::with_capacity(vertex_count);
    let mut normals = Vec::with_capacity(vertex_count);
    let mut uvs = Vec::with_capacity(vertex_count);
    let mut colors = Vec::with_capacity(vertex_count);
    let mut indices = Vec::with_capacity(segments * 6);

    // Compute all orbit positions first
    let mut orbit_positions: Vec<Vec3> = Vec::with_capacity(segments);
    for i in 0..segments {
        let eccentric_anomaly = (i as f64 / segments as f64) * std::f64::consts::TAU;
        orbit_positions.push(physics::orbit_point_f64(orbit_shape, eccentric_anomaly).as_vec3());
    }

    // Use edge vectors so moving the render origin never changes the plane normal.
    let orbit_normal = (orbit_positions[segments / 4] - orbit_positions[0])
        .cross(orbit_positions[segments / 2] - orbit_positions[0])
        .normalize_or_zero();

    // Presentation computes a physical-scale-aware width. Do not reintroduce a
    // global minimum here: it would overwhelm small-body orbits such as Phobos.
    let thickness = thickness.max(f32::EPSILON);

    let linear_color: LinearRgba = orbit_color.into();
    let color_arr = [
        linear_color.red,
        linear_color.green,
        linear_color.blue,
        linear_color.alpha,
    ];

    for i in 0..segments {
        let pos = orbit_positions[i];
        let prev = orbit_positions[(i + segments - 1) % segments];
        let next = orbit_positions[(i + 1) % segments];
        let tangent = (next - prev).normalize_or_zero();
        let normal = tangent.cross(orbit_normal).normalize_or_zero();

        let left = pos - normal * (thickness * 0.5);
        let right = pos + normal * (thickness * 0.5);

        let u = i as f32 / segments as f32;
        positions.push([left.x, left.y, left.z]);
        positions.push([right.x, right.y, right.z]);
        normals.push([0.0, 1.0, 0.0]);
        normals.push([0.0, 1.0, 0.0]);
        uvs.push([u, 0.0]);
        uvs.push([u, 1.0]);
        colors.push(color_arr);
        colors.push(color_arr);

        let i0 = (i * 2) as u32;
        let i1 = i0 + 1;
        let i2 = ((i + 1) % segments * 2) as u32;
        let i3 = i2 + 1;
        indices.extend_from_slice(&[i1, i0, i2, i1, i2, i3]);
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(Indices::U32(indices));
    meshes.add(mesh)
}

/// Build an open ribbon around a sampled path. Unlike orbital elements, a
/// predicted flight path is not necessarily planar or closed.
pub fn create_polyline_ribbon_mesh(points: &[Vec3], color: Color, thickness: f32) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    if points.len() < 2 {
        return mesh;
    }

    let mut positions = Vec::with_capacity(points.len() * 2);
    let mut normals = Vec::with_capacity(points.len() * 2);
    let mut uvs = Vec::with_capacity(points.len() * 2);
    let mut colors = Vec::with_capacity(points.len() * 2);
    let mut indices = Vec::with_capacity((points.len() - 1) * 6);
    let linear_color: LinearRgba = color.into();
    let color = [
        linear_color.red,
        linear_color.green,
        linear_color.blue,
        linear_color.alpha,
    ];
    let half_width = thickness.clamp(0.1, 15.0) * 0.5;

    let first_tangent = (points[1] - points[0]).normalize_or_zero();
    let first_reference = if first_tangent.y.abs() < 0.9 {
        Vec3::Y
    } else {
        Vec3::X
    };
    let mut side = first_tangent.cross(first_reference).normalize_or_zero();

    for (index, point) in points.iter().copied().enumerate() {
        let previous = points[index.saturating_sub(1)];
        let next = points[(index + 1).min(points.len() - 1)];
        let tangent = (next - previous).normalize_or_zero();
        // Parallel transport avoids the discontinuous width flips caused by
        // switching a global reference axis along a steep flight path.
        let transported_side = (side - tangent * side.dot(tangent)).normalize_or_zero();
        if transported_side != Vec3::ZERO {
            side = transported_side;
        } else {
            let reference_axis = if tangent.y.abs() < 0.9 {
                Vec3::Y
            } else {
                Vec3::X
            };
            side = tangent.cross(reference_axis).normalize_or_zero();
        }
        let left = point - side * half_width;
        let right = point + side * half_width;
        let u = index as f32 / (points.len() - 1) as f32;

        positions.extend_from_slice(&[left.to_array(), right.to_array()]);
        normals.extend_from_slice(&[[0.0, 1.0, 0.0]; 2]);
        uvs.extend_from_slice(&[[u, 0.0], [u, 1.0]]);
        colors.extend_from_slice(&[color; 2]);
    }

    for index in 0..points.len() - 1 {
        let start = (index * 2) as u32;
        indices.extend_from_slice(&[start, start + 2, start + 1, start + 1, start + 2, start + 3]);
    }

    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

/// Build a presentation ribbon from authoritative sampled positions.
/// Orbit paths are sampled in the solar frame, so this avoids reconstructing
/// primary-body geometry from analytic orbital elements.
pub fn create_sampled_orbit_ribbon_mesh(
    meshes: &mut ResMut<Assets<Mesh>>,
    points: &[DVec3],
    render_anchor_units: DVec3,
    color: Color,
    thickness: f32,
    closed: bool,
) -> Handle<Mesh> {
    if points.is_empty() {
        return meshes.add(Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        ));
    }
    let mut closed_points = Vec::with_capacity(points.len() + 1);
    closed_points.extend(
        points
            .iter()
            .map(|point| (*point - render_anchor_units).as_vec3()),
    );
    if closed {
        closed_points.push((points[0] - render_anchor_units).as_vec3());
    }
    meshes.add(create_polyline_ribbon_mesh(
        &closed_points,
        color,
        thickness,
    ))
}

/// Returns the center of an orbit path's bounds so its mesh vertices remain
/// close to zero after the presentation-only f64-to-f32 conversion.
pub fn sampled_orbit_render_anchor_units(points: &[DVec3]) -> DVec3 {
    let Some(&first) = points.first() else {
        return DVec3::ZERO;
    };

    let (minimum, maximum) = points
        .iter()
        .copied()
        .fold((first, first), |(min, max), point| {
            (min.min(point), max.max(point))
        });
    (minimum + maximum) * 0.5
}

pub fn create_ring_mesh(
    meshes: &mut ResMut<Assets<Mesh>>,
    inner_radius: f32,
    outer_radius: f32,
) -> Handle<Mesh> {
    #[cfg(target_arch = "wasm32")]
    const SEGMENTS: usize = 128;
    #[cfg(not(target_arch = "wasm32"))]
    const SEGMENTS: usize = 256;
    let mut positions = Vec::with_capacity((SEGMENTS + 1) * 2);
    let mut normals = Vec::with_capacity((SEGMENTS + 1) * 2);
    let mut uvs = Vec::with_capacity((SEGMENTS + 1) * 2);
    let mut indices = Vec::with_capacity(SEGMENTS * 6);

    for i in 0..=SEGMENTS {
        let t = i as f32 / SEGMENTS as f32;
        let angle = t * TAU;
        let (sin_a, cos_a) = angle.sin_cos();

        positions.push([inner_radius * cos_a, 0.0, inner_radius * sin_a]);
        positions.push([outer_radius * cos_a, 0.0, outer_radius * sin_a]);
        normals.push([0.0, 1.0, 0.0]);
        normals.push([0.0, 1.0, 0.0]);
        uvs.push([0.0, t]);
        uvs.push([1.0, t]);
    }

    for i in 0..SEGMENTS {
        let inner0 = (i * 2) as u32;
        let outer0 = inner0 + 1;
        let inner1 = inner0 + 2;
        let outer1 = inner0 + 3;

        indices.extend_from_slice(&[inner0, outer0, outer1, inner0, outer1, inner1]);
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(Indices::U32(indices));
    meshes.add(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_globe_has_orbital_horizon_detail() {
        let (sectors, stacks) = flight_globe_resolution();
        assert!(sectors >= 128);
        assert!(stacks >= 64);
    }

    #[test]
    fn orbit_ribbons_never_degrade_below_the_scientific_render_resolution() {
        assert_eq!(ORBIT_RIBBON_SEGMENTS, 1024);
    }

    #[test]
    fn sampled_orbit_anchor_keeps_local_mesh_coordinates_small() {
        let points = [
            DVec3::new(2_000_000.0, -25.0, 500.0),
            DVec3::new(2_000_100.0, 75.0, -500.0),
        ];

        let anchor = sampled_orbit_render_anchor_units(&points);

        assert_eq!(anchor, DVec3::new(2_000_050.0, 25.0, 0.0));
        assert!((points[0] - anchor).abs().max_element() <= 500.0);
        assert!((points[1] - anchor).abs().max_element() <= 500.0);
    }

    #[test]
    fn uv_sphere_uses_the_terrain_y_up_convention_and_outward_winding() {
        let sectors = 64u32;
        let stacks = 32u32;
        let mesh = terrain_frame_uv_sphere_mesh(1.0, sectors, stacks);
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .expect("positions")
            .as_float3()
            .expect("f32 positions");
        let normals = mesh
            .attribute(Mesh::ATTRIBUTE_NORMAL)
            .expect("normals")
            .as_float3()
            .expect("f32 normals");
        let uvs = mesh.attribute(Mesh::ATTRIBUTE_UV_0).expect("uvs");
        let bevy_mesh::VertexAttributeValues::Float32x2(uvs) = uvs else {
            panic!("expected f32x2 uvs");
        };

        // v = 0 is the north pole on +Y, not Bevy's +Z.
        assert!(Vec3::from(positions[0]).distance(Vec3::Y) < 1.0e-6);
        // u = 0.5, v = 0.5 is longitude 0 on the equator (+X).
        let equator_index = (stacks / 2) as usize * (sectors as usize + 1) + (sectors / 2) as usize;
        assert!(Vec3::from(positions[equator_index]).distance(Vec3::X) < 1.0e-6);

        // A known geographic coordinate lands on the authoritative terrain
        // direction (within one grid cell).
        let latitude_deg = 28.6084;
        let longitude_deg = -80.6043;
        let u = (longitude_deg as f32 + 180.0) / 360.0;
        let v = (90.0 - latitude_deg as f32) / 180.0;
        let sector = (u * sectors as f32).round() as usize;
        let stack = (v * stacks as f32).round() as usize;
        let index = stack * (sectors as usize + 1) + sector;
        let expected = crate::domain::services::reference_frames::terrain_lat_lon_to_body_fixed(
            latitude_deg,
            longitude_deg,
        )
        .as_vec3();
        let actual = Vec3::from(positions[index]).normalize();
        assert!(
            actual.dot(expected) > 0.997,
            "terrain UV vertex was {actual:?}, expected {expected:?}"
        );
        assert!((uvs[index][0] - sector as f32 / sectors as f32).abs() < 1.0e-6);
        assert!((uvs[index][1] - stack as f32 / stacks as f32).abs() < 1.0e-6);

        // Every triangle must wind outward, or the globe renders inside-out.
        let indices = mesh.indices().expect("indices");
        let bevy_mesh::Indices::U32(indices) = indices else {
            panic!("expected u32 indices");
        };
        let triangle_count = indices.len() / 3;
        for triangle in 0..triangle_count {
            let a = indices[triangle * 3] as usize;
            let b = indices[triangle * 3 + 1] as usize;
            let c = indices[triangle * 3 + 2] as usize;
            let face_normal = (Vec3::from(positions[b]) - Vec3::from(positions[a]))
                .cross(Vec3::from(positions[c]) - Vec3::from(positions[a]));
            let vertex_normal =
                (Vec3::from(normals[a]) + Vec3::from(normals[b]) + Vec3::from(normals[c]))
                    .normalize_or_zero();
            assert!(
                face_normal.dot(vertex_normal) > 0.0,
                "triangle {triangle} winds inward"
            );
        }
    }
}
