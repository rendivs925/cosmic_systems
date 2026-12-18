//! Render-boundary horizontal reflection for the reflected solar-inertial frame.
//!
//! The domain's solar-inertial frame is the improper image of ICRF
//! (`det = -1`), so the scene is mirrored relative to the physical universe.
//! Physics and all presentation geometry remain in that frame; this node flips
//! only the final Core3d view texture horizontally after tonemapping and before
//! UI compositing/upscaling. It does not touch physics, mesh winding, lighting,
//! or the Core2d UI hierarchy.

use bevy::app::App;
use bevy::asset::Handle;
use bevy::core_pipeline::core_3d::graph::{Core3d, Node3d};
use bevy::core_pipeline::FullscreenShader;
use bevy::ecs::query::QueryItem;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_graph::{
    NodeRunError, RenderGraphContext, RenderGraphExt, RenderLabel, ViewNode, ViewNodeRunner,
};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayout, BindGroupLayoutEntries, ColorTargetState, ColorWrites,
    FragmentState, LoadOp, MultisampleState, Operations, PipelineCache, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
    ShaderStages, SpecializedRenderPipeline, SpecializedRenderPipelines, StoreOp, TextureFormat,
    TextureSampleType, TextureViewId,
};
use bevy::render::renderer::RenderContext;
use bevy::render::view::ViewTarget;
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use std::sync::Mutex;

/// Shader source for the display-boundary horizontal reflection.
pub const DISPLAY_FLIP_SHADER_PATH: &str = "shaders/display_flip.wgsl";
#[cfg(test)]
const DISPLAY_FLIP_SHADER_SOURCE: &str =
    include_str!("../../../../assets/shaders/display_flip.wgsl");

/// Reflect a logical viewport position about the viewport's vertical centre line.
///
/// The Core3d display node reflects the image horizontally, while Bevy's camera
/// projection and `viewport_to_world` still work in the unreflected image.
/// Screen-space raycasts must feed the unreflected position so a click lands on
/// the body the user sees.
pub fn mirror_viewport_position_horizontal(position: Vec2, viewport: Rect) -> Vec2 {
    Vec2::new(viewport.min.x + viewport.max.x - position.x, position.y)
}

/// Map a displayed-window cursor position to the unreflected viewport position
/// expected by [`bevy::camera::Camera::viewport_to_world`].
pub fn unmirrored_camera_viewport_position(
    camera: &Camera,
    displayed_position: Vec2,
) -> Option<Vec2> {
    camera
        .logical_viewport_rect()
        .map(|viewport| mirror_viewport_position_horizontal(displayed_position, viewport))
}

/// Render graph label for the display-boundary horizontal reflection.
#[derive(Debug, Hash, PartialEq, Eq, Clone, RenderLabel)]
pub struct DisplayFlipLabel;

/// Adds the display-boundary reflection to the Core3d render graph.
pub struct DisplayFlipPlugin;

impl Plugin for DisplayFlipPlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_resource::<SpecializedRenderPipelines<DisplayFlipPipeline>>()
            .add_systems(RenderStartup, init_display_flip_pipeline)
            .add_systems(
                Render,
                prepare_display_flip_pipelines.in_set(RenderSystems::Prepare),
            )
            .add_render_graph_node::<ViewNodeRunner<DisplayFlipNode>>(Core3d, DisplayFlipLabel)
            // Flip the tonemapped Core3d view before the UI pass and upscaling
            // consume the same main texture.
            .add_render_graph_edges(
                Core3d,
                (
                    Node3d::Tonemapping,
                    DisplayFlipLabel,
                    Node3d::EndMainPassPostProcessing,
                ),
            );
    }
}

#[derive(Resource)]
struct DisplayFlipPipeline {
    layout: BindGroupLayout,
    sampler: Sampler,
    fullscreen_shader: FullscreenShader,
    fragment_shader: Handle<Shader>,
}

fn init_display_flip_pipeline(
    mut commands: Commands,
    render_device: Res<bevy::render::renderer::RenderDevice>,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    let layout = render_device.create_bind_group_layout(
        "display_flip_bind_group_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                bevy::render::render_resource::binding_types::texture_2d(
                    TextureSampleType::Float { filterable: false },
                ),
                bevy::render::render_resource::binding_types::sampler(
                    SamplerBindingType::NonFiltering,
                ),
            ),
        ),
    );
    let sampler = render_device.create_sampler(&SamplerDescriptor::default());
    commands.insert_resource(DisplayFlipPipeline {
        layout,
        sampler,
        fullscreen_shader: fullscreen_shader.clone(),
        fragment_shader: asset_server.load(DISPLAY_FLIP_SHADER_PATH),
    });
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct DisplayFlipPipelineKey {
    texture_format: TextureFormat,
}

impl SpecializedRenderPipeline for DisplayFlipPipeline {
    type Key = DisplayFlipPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("display flip pipeline".into()),
            layout: vec![self.layout.clone()],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.fragment_shader.clone(),
                targets: vec![Some(ColorTargetState {
                    format: key.texture_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            multisample: MultisampleState::default(),
            ..default()
        }
    }
}

#[derive(Component)]
struct DisplayFlipPipelineId(bevy::render::render_resource::CachedRenderPipelineId);

fn prepare_display_flip_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<DisplayFlipPipeline>>,
    pipeline: Res<DisplayFlipPipeline>,
    view_targets: Query<(Entity, &ViewTarget, Option<&ExtractedCamera>)>,
) {
    for (entity, view_target, camera) in view_targets.iter() {
        if camera.is_none() {
            continue;
        }
        let key = DisplayFlipPipelineKey {
            texture_format: view_target.main_texture_format(),
        };
        let pipeline_id = pipelines.specialize(&pipeline_cache, &pipeline, key);
        commands
            .entity(entity)
            .insert(DisplayFlipPipelineId(pipeline_id));
    }
}

#[derive(Default)]
struct DisplayFlipNode {
    cached_bind_group: Mutex<Option<(TextureViewId, bevy::render::render_resource::BindGroup)>>,
}

impl ViewNode for DisplayFlipNode {
    type ViewQuery = (&'static ViewTarget, &'static DisplayFlipPipelineId);

    fn run(
        &self,
        _graph: &mut RenderGraphContext,
        render_context: &mut RenderContext,
        (target, pipeline_id): QueryItem<Self::ViewQuery>,
        world: &World,
    ) -> Result<(), NodeRunError> {
        let pipeline_cache = world.resource::<PipelineCache>();
        let Some(pipeline) = pipeline_cache.get_render_pipeline(pipeline_id.0) else {
            return Ok(());
        };
        let display_flip = world.resource::<DisplayFlipPipeline>();

        let diagnostics = render_context.diagnostic_recorder();
        let post_process = target.post_process_write();
        let source = post_process.source;
        let destination = post_process.destination;

        let mut cached_bind_group = self.cached_bind_group.lock().unwrap();
        let bind_group = match &mut *cached_bind_group {
            Some((source_id, bind_group)) if source.id() == *source_id => bind_group,
            cached_bind_group => {
                let bind_group = render_context.render_device().create_bind_group(
                    None,
                    &display_flip.layout,
                    &BindGroupEntries::sequential((source, &display_flip.sampler)),
                );
                let (_, bind_group) = cached_bind_group.insert((source.id(), bind_group));
                bind_group
            }
        };

        let pass_descriptor = RenderPassDescriptor {
            label: Some("display flip"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Default::default()),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        };

        let mut render_pass = render_context
            .command_encoder()
            .begin_render_pass(&pass_descriptor);
        let pass_span = diagnostics.pass_span(&mut render_pass, "display flip");
        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.draw(0..3, 0..1);
        pass_span.end(&mut render_pass);

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Rect;

    #[test]
    fn viewport_mirror_reflects_about_the_viewport_center() {
        let full = Rect::from_corners(Vec2::ZERO, Vec2::new(1280.0, 720.0));
        let reflected = mirror_viewport_position_horizontal(Vec2::new(200.0, 300.0), full);
        assert_eq!(reflected, Vec2::new(1080.0, 300.0));
        assert_eq!(
            mirror_viewport_position_horizontal(reflected, full),
            Vec2::new(200.0, 300.0)
        );

        let centered = mirror_viewport_position_horizontal(Vec2::new(640.0, 360.0), full);
        assert_eq!(centered, Vec2::new(640.0, 360.0));

        let offset_viewport = Rect::from_corners(Vec2::new(100.0, 50.0), Vec2::new(300.0, 250.0));
        assert_eq!(
            mirror_viewport_position_horizontal(Vec2::new(120.0, 60.0), offset_viewport),
            Vec2::new(280.0, 60.0)
        );
    }

    #[test]
    fn display_flip_shader_reflects_only_horizontal_uv() {
        assert!(
            DISPLAY_FLIP_SHADER_SOURCE.contains("1.0 - in.uv.x"),
            "shader must mirror the horizontal texture coordinate"
        );
        assert!(
            DISPLAY_FLIP_SHADER_SOURCE.contains("in.uv.y"),
            "shader must preserve the vertical texture coordinate"
        );
        assert!(
            DISPLAY_FLIP_SHADER_SOURCE.contains("textureSample(in_texture, in_sampler"),
            "shader must sample the tonemapped view texture"
        );
        // The reflection is self-inverse: applying x -> 1-x twice is identity.
        let x = 0.37_f32;
        assert!(((1.0_f32 - (1.0_f32 - x)) - x).abs() < f32::EPSILON);
    }
}
