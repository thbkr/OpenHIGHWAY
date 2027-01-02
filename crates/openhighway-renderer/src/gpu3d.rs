//! The three-dimensional view on the GPU: boxes as instances of a cube, with a depth buffer.
//!
//! The boxes of a region are uploaded once. Turning the camera, cutting, stretching, exploding and hiding
//! layers only changes a uniform.

use openhighway_core::Result;
use openhighway_viz_core::{Scene3dGeometry, SceneBox3d, Viewport3dScene};
use std::collections::VecDeque;
use std::num::NonZeroU64;

use crate::gpu::{FORMAT, Target, WgpuBackend, background, color_target, gpu_error};

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const BOX_BYTES: u64 = size_of::<SceneBox3d>() as u64;
/// Two triangles for each of six faces.
const CUBE_VERTICES: u32 = 36;
/// As many as a layout document keeps. The older ones cannot come back.
const MAX_SCENES: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Render3dUniform {
    view_projection: [[f32; 4]; 4],
    clip_min: [f32; 3],
    z_scale: f32,
    clip_max: [f32; 3],
    explode_step: f32,
    layer_mask: [u32; 4],
    bevel: f32,
    height: f32,
    padding: [f32; 2],
}

impl Render3dUniform {
    fn new(scene: &Viewport3dScene) -> Self {
        Self {
            view_projection: scene.view().view_projection(),
            clip_min: scene.clip_min_xyz,
            z_scale: scene.z_scale,
            clip_max: scene.clip_max_xyz,
            explode_step: scene.explode_step_um,
            layer_mask: scene.layer_visibility_mask,
            bevel: crate::cpu3d::bevel_um(scene),
            height: scene.max_exploded_z_um * scene.z_scale,
            padding: [0.0; 2],
        }
    }
}

/// How boxes are drawn. All of them test the depth, but only opaque ones hide what comes later.
pub(crate) struct Pipelines {
    opaque: wgpu::RenderPipeline,
    translucent: wgpu::RenderPipeline,
    xray: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl Pipelines {
    fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("boxes3d.wgsl"));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view 3d"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(size_of::<Render3dUniform>() as u64),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("boxes 3d"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let create = |entry_point: &str, is_opaque: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[wgpu::VertexBufferLayout {
                        array_stride: BOX_BYTES,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x3, 1 => Float32x3, 2 => Unorm8x4, 3 => Uint32
                        ],
                    }],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        // The colors are not premultiplied. The result stays opaque.
                        blend: (!is_opaque).then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: is_opaque,
                    depth_compare: wgpu::CompareFunction::Less,
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            })
        };
        Self {
            opaque: create("fs_opaque", true),
            translucent: create("fs_translucent", false),
            xray: create("fs_xray", false),
            layout,
        }
    }
}

/// Boxes in the memory of the GPU. Buffers must not be empty, so there is none for no boxes.
#[derive(Clone)]
struct Boxes(Option<(wgpu::Buffer, u32)>);

/// A `Scene3dGeometry` on the GPU.
pub(crate) struct GpuScene3d {
    pub(crate) id: u64,
    via: Boxes,
    solid: Boxes,
    translucent: Boxes,
}

impl GpuScene3d {
    fn bytes(&self) -> u64 {
        let buffers = [&self.via, &self.solid, &self.translucent];
        let buffers = buffers.into_iter().filter_map(|boxes| boxes.0.as_ref());
        buffers.map(|(buffer, _)| buffer.size()).sum()
    }
}

/// What only the three-dimensional view needs.
#[derive(Default)]
pub(crate) struct State3d {
    pipelines: Option<Pipelines>,
    /// Not that of the flat view: both may be on the screen, and have different sizes.
    target: Option<Target>,
    /// For a target of this size.
    depth: Option<([u32; 2], wgpu::TextureView)>,
    pub(crate) scenes: SceneCache,
}

/// The regions on the GPU.
#[derive(Default)]
pub(crate) struct SceneCache {
    /// In the order of their last use.
    pub(crate) scenes: VecDeque<GpuScene3d>,
    /// How often the boxes of a region were uploaded.
    pub(crate) uploads: usize,
}

impl WgpuBackend {
    fn upload_boxes(&self, label: &str, boxes: &[SceneBox3d]) -> Result<Boxes> {
        if boxes.is_empty() {
            return Ok(Boxes(None));
        }
        let buffer = self.upload(label, boxes)?;
        Ok(Boxes(Some((buffer, boxes.len() as u32))))
    }

    /// Finds or uploads the geometry and moves it to the end of the cache.
    fn cache_scene_3d<'c>(
        &self,
        SceneCache { scenes, uploads }: &'c mut SceneCache,
        geometry: &Scene3dGeometry,
    ) -> Result<&'c GpuScene3d> {
        if let Some(i) = scenes.iter().position(|scene| scene.id == geometry.id) {
            let entry = scenes.remove(i).expect("position is valid");
            scenes.push_back(entry);
            return Ok(&scenes[scenes.len() - 1]);
        }
        let boxes = [
            &geometry.via_boxes,
            &geometry.solid_boxes,
            &geometry.translucent_boxes,
        ];
        let needed = boxes.iter().map(|b| b.len() as u64).sum::<u64>() * BOX_BYTES;
        let mut used: u64 = scenes.iter().map(GpuScene3d::bytes).sum();
        while scenes.len() >= MAX_SCENES || used + needed > self.cache_bytes() {
            let Some(evicted) = scenes.pop_front() else {
                break;
            };
            used -= evicted.bytes();
        }
        scenes.push_back(GpuScene3d {
            id: geometry.id,
            via: self.upload_boxes("vias 3d", &geometry.via_boxes)?,
            solid: self.upload_boxes("solids 3d", &geometry.solid_boxes)?,
            translucent: self.upload_boxes("translucent 3d", &geometry.translucent_boxes)?,
        });
        *uploads += 1;
        Ok(&scenes[scenes.len() - 1])
    }

    fn create_depth(&self, [width, height]: [u32; 2]) -> wgpu::TextureView {
        let texture = self.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        texture.create_view(&wgpu::TextureViewDescriptor::default())
    }

    /// Everything that is the same for all boxes of a frame.
    fn bind_view(
        &self,
        layout: &wgpu::BindGroupLayout,
        scene: &Viewport3dScene,
    ) -> wgpu::BindGroup {
        let uniform = Render3dUniform::new(scene);
        let buffer = self.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("view 3d"),
            size: size_of::<Render3dUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue()
            .write_buffer(&buffer, 0, bytemuck::bytes_of(&uniform));
        self.device().create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view 3d"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    }

    pub(crate) fn draw_3d(&self, state: &mut State3d, scene: &Viewport3dScene) -> Result<Vec<u8>> {
        let size = [scene.width_px, scene.height_px];
        let target = self.prepare_target(&mut state.target, size)?;
        if state.pipelines.is_none() {
            let pipelines = Pipelines::new(self.device());
            self.check()?;
            state.pipelines = Some(pipelines);
        }
        if state.depth.as_ref().is_none_or(|(s, _)| *s != size) {
            // Release the old one before allocating.
            state.depth = None;
            state.depth = Some((size, self.create_depth(size)));
        }
        let (Some(pipelines), Some((_, depth))) = (&state.pipelines, &state.depth) else {
            return Err(gpu_error("the 3D view is not ready"));
        };
        let boxes = self.cache_scene_3d(&mut state.scenes, &scene.geometry)?;

        // These are few, and may be different in every frame.
        let substrate = scene.substrate_box.iter();
        let floor: Vec<SceneBox3d> = substrate.chain(&scene.heatmap_boxes).copied().collect();
        let floor = self.upload_boxes("floor 3d", &floor)?;
        let overlays = self.upload_boxes("overlays 3d", &scene.overlay_boxes)?;

        // What one can see through comes last, from the bottom to the top: the camera is always above the
        // chip.
        let solids = match scene.dim_non_vias {
            true => &pipelines.xray,
            false => &pipelines.opaque,
        };
        let mut draws = vec![(&pipelines.opaque, &floor), (&pipelines.opaque, &boxes.via)];
        if scene.dim_non_vias {
            draws.push((&pipelines.translucent, &boxes.translucent));
            draws.push((solids, &boxes.solid));
        } else {
            draws.push((solids, &boxes.solid));
            draws.push((&pipelines.translucent, &boxes.translucent));
        }
        draws.push((&pipelines.translucent, &overlays));

        let view = self.bind_view(&pipelines.layout, scene);
        let mut encoder = self
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("layout 3d"),
                color_attachments: &[Some(color_target(target, background()))],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &view, &[]);
            for (pipeline, boxes) in draws {
                if let Boxes(Some((buffer, count))) = boxes {
                    pass.set_pipeline(pipeline);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..CUBE_VERTICES, 0..*count);
                }
            }
        }
        self.finish(encoder, target)
    }
}
