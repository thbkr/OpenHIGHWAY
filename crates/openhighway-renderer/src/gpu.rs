use openhighway_core::{CoreError, Result};
use openhighway_viz_core::{
    SceneGeometry, SceneRect, ScreenTransform, Viewport3dScene, ViewportScene,
};
use std::collections::VecDeque;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use crate::gpu3d::State3d;
use crate::{BACKGROUND, RenderBackend, RenderedFrame};

// Not an sRGB format: colors are blended as they are stored, like in the CPU renderer and in
// browsers.
pub(crate) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const RECT_BYTES: u64 = size_of::<SceneRect>() as u64;

/// Which graphics adapters may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterPolicy {
    /// Discrete and integrated GPUs. Software implementations are slower than `CpuTileBackend`.
    HardwareOnly,
    /// Also software implementations, for tests on machines without a GPU.
    AllowSoftware,
}

/// GPU-accelerated instanced layout renderer (`wgpu`: Metal / Vulkan / DX12).
///
/// Draws all rectangles of a scene with one instanced call into an offscreen texture. Scene
/// geometry stays in GPU memory, so panning and zooming only changes a few numbers.
pub struct WgpuBackend {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    transform_layout: wgpu::BindGroupLayout,
    /// CPU and GPU share memory, and the GPU can read buffers that the CPU has written.
    unified_memory: bool,
    cache_bytes: u64,
    failed: Arc<AtomicBool>,
    state: Mutex<State>,
}

#[derive(Default)]
pub(crate) struct State {
    target: Option<Target>,
    /// In the order of their last use.
    geometries: VecDeque<GpuGeometry>,
    pub(crate) view_3d: State3d,
}

/// Offscreen image and the buffer for reading it back.
pub(crate) struct Target {
    size: [u32; 2],
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    /// Rows in the buffer are padded to a multiple of 256 bytes.
    row_bytes: u32,
}

struct GpuGeometry {
    id: u64,
    document_id: String,
    buffer: wgpu::Buffer,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TransformUniform {
    scale: [f32; 2],
    offset: [f32; 2],
    viewport: [f32; 2],
}

pub(crate) fn gpu_error(e: impl std::fmt::Display) -> CoreError {
    CoreError::Runtime(format!("GPU rendering failed: {e}"))
}

/// What is behind everything.
pub(crate) fn background() -> wgpu::Color {
    let [r, g, b] = BACKGROUND.map(|v| f64::from(v) / 255.0);
    wgpu::Color { r, g, b, a: 1.0 }
}

pub(crate) fn color_target(
    target: &Target,
    clear: wgpu::Color,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view: &target.view,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(clear),
            store: wgpu::StoreOp::Store,
        },
    }
}

impl WgpuBackend {
    /// `cache_bytes` limits the GPU memory for geometry that is not needed for the current frame.
    pub fn try_new(policy: AdapterPolicy, cache_bytes: u64) -> Result<Self> {
        Self::create(policy, cache_bytes, true)
    }

    pub(crate) fn create(
        policy: AdapterPolicy,
        cache_bytes: u64,
        allow_shared_buffers: bool,
    ) -> Result<Self> {
        let instance = wgpu::Instance::default();
        let adapter = instance
            .enumerate_adapters(wgpu::Backends::all())
            .into_iter()
            .filter_map(|a| preference(&a.get_info(), policy).map(|p| (p, a)))
            .filter(|(_, a)| {
                let usages = a.get_texture_format_features(FORMAT).allowed_usages;
                usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            })
            .max_by_key(|(preference, _)| *preference)
            .map(|(_, adapter)| adapter)
            .ok_or_else(|| CoreError::NotFound("graphics adapter".into()))?;

        let info = adapter.get_info();
        // Buffers that are visible to both sides are only fast if the memory is the same.
        let unified_memory = allow_shared_buffers
            && matches!(
                info.device_type,
                wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Cpu
            )
            && adapter
                .features()
                .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS);
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("openhighway-renderer"),
            required_features: if unified_memory {
                wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
            } else {
                wgpu::Features::empty()
            },
            // The defaults are far below what is needed for large scenes and big screens.
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::Performance,
        };
        let (device, queue) =
            block_on(adapter.request_device(&descriptor, None)).map_err(gpu_error)?;

        // By default wgpu panics here.
        let failed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&failed);
        device.on_uncaptured_error(Box::new(move |_| flag.store(true, Ordering::SeqCst)));

        let (pipeline, transform_layout) = create_pipeline(&device);
        let backend = Self {
            device,
            queue,
            pipeline,
            transform_layout,
            unified_memory,
            cache_bytes,
            failed,
            state: Mutex::default(),
        };
        backend.check()?;
        Ok(backend)
    }

    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub(crate) fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub(crate) fn cache_bytes(&self) -> u64 {
        self.cache_bytes
    }

    /// Reports errors that happened since the last call.
    pub(crate) fn check(&self) -> Result<()> {
        if self.failed.swap(false, Ordering::SeqCst) {
            return Err(gpu_error("the graphics driver reported an error"));
        }
        Ok(())
    }

    fn create_target(&self, size: [u32; 2]) -> Target {
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("frame"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row_bytes = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(row_bytes) * u64::from(size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Target {
            size,
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            texture,
            readback,
            row_bytes,
        }
    }

    /// Creates a vertex buffer. With unified memory the GPU reads it in place; otherwise wgpu
    /// fills it through a staging buffer, so that it ends up in the memory of the graphics card.
    pub(crate) fn upload<T: bytemuck::Pod>(
        &self,
        label: &str,
        instances: &[T],
    ) -> Result<wgpu::Buffer> {
        let size = size_of_val(instances) as u64;
        if size > self.device.limits().max_buffer_size {
            return Err(gpu_error("the scene is too large for this device"));
        }
        let mut usage = wgpu::BufferUsages::VERTEX;
        if self.unified_memory {
            usage |= wgpu::BufferUsages::MAP_WRITE;
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: true,
        });
        // A buffer whose creation failed cannot be written to.
        self.check()?;
        buffer
            .slice(..)
            .get_mapped_range_mut()
            .copy_from_slice(bytemuck::cast_slice(instances));
        buffer.unmap();
        Ok(buffer)
    }

    /// Finds or uploads the geometry and moves it to the end of the cache.
    fn cache_geometry(
        &self,
        cache: &mut VecDeque<GpuGeometry>,
        geometry: &SceneGeometry,
    ) -> Result<()> {
        if let Some(i) = cache.iter().position(|g| g.id == geometry.id) {
            let entry = cache.remove(i).expect("position is valid");
            cache.push_back(entry);
            return Ok(());
        }
        let needed = geometry.rects.len() as u64 * RECT_BYTES;
        let mut used: u64 = cache.iter().map(|g| g.buffer.size()).sum();
        while used + needed > self.cache_bytes {
            // Documents that are not on display go first, then the oldest scenes.
            let other = cache
                .iter()
                .position(|g| g.document_id != geometry.document_id)
                .unwrap_or(0);
            let Some(evicted) = cache.remove(other) else {
                break;
            };
            used -= evicted.buffer.size();
        }
        cache.push_back(GpuGeometry {
            id: geometry.id,
            document_id: geometry.document_id.clone(),
            buffer: self.upload("geometry", &geometry.rects)?,
        });
        Ok(())
    }

    fn bind_transform(&self, transform: &ScreenTransform, size: [u32; 2]) -> wgpu::BindGroup {
        let uniform = TransformUniform {
            scale: transform.scale.map(|v| v as f32),
            offset: transform.offset.map(|v| v as f32),
            viewport: size.map(|v| v as f32),
        };
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("transform"),
            size: size_of::<TransformUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue
            .write_buffer(&buffer, 0, bytemuck::bytes_of(&uniform));
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("transform"),
            layout: &self.transform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    }

    fn read_back(&self, target: &Target) -> Result<Vec<u8>> {
        let slice = target.readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        let _ = self.device.poll(wgpu::Maintain::Wait);
        rx.recv().map_err(gpu_error)?.map_err(gpu_error)?;
        let row = target.size[0] as usize * 4;
        let rgba = {
            let data = slice.get_mapped_range();
            let mut rgba = Vec::with_capacity(row * target.size[1] as usize);
            for padded in data.chunks_exact(target.row_bytes as usize) {
                rgba.extend_from_slice(&padded[..row]);
            }
            rgba
        };
        target.readback.unmap();
        Ok(rgba)
    }

    /// The image to draw on. It is kept as long as the size stays the same.
    pub(crate) fn prepare_target<'t>(
        &self,
        target: &'t mut Option<Target>,
        size: [u32; 2],
    ) -> Result<&'t Target> {
        if size.iter().max() > Some(&self.device.limits().max_texture_dimension_2d) {
            return Err(gpu_error("the frame is too large for this device"));
        }
        if target.as_ref().is_none_or(|t| t.size != size) {
            // Release the old one before allocating.
            *target = None;
        }
        Ok(target.get_or_insert_with(|| self.create_target(size)))
    }

    /// Draws what was encoded, and returns the pixels.
    pub(crate) fn finish(
        &self,
        mut encoder: wgpu::CommandEncoder,
        target: &Target,
    ) -> Result<Vec<u8>> {
        encoder.copy_texture_to_buffer(
            target.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &target.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(target.row_bytes),
                    rows_per_image: None,
                },
            },
            target.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        // Mapping a buffer after a failed submission would wait for nothing.
        self.check()?;
        let rgba = self.read_back(target)?;
        self.check()?;
        Ok(rgba)
    }

    fn draw(&self, state: &mut State, scene: &ViewportScene) -> Result<Vec<u8>> {
        let size = [scene.width_px, scene.height_px];
        let target = self.prepare_target(&mut state.target, size)?;

        // Buffers must not be empty.
        let mut draws = Vec::new();
        if !scene.geometry.rects.is_empty() {
            self.cache_geometry(&mut state.geometries, &scene.geometry)?;
            let cached = &state.geometries[state.geometries.len() - 1];
            draws.push((
                self.bind_transform(&scene.geometry_transform(), size),
                cached.buffer.clone(),
                scene.geometry.rects.len(),
            ));
        }
        if !scene.overlay_rects.is_empty() {
            let pixels = ScreenTransform {
                scale: [1.0, 1.0],
                offset: [0.0, 0.0],
            };
            draws.push((
                self.bind_transform(&pixels, size),
                self.upload("overlays", &scene.overlay_rects)?,
                scene.overlay_rects.len(),
            ));
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("layout"),
                color_attachments: &[Some(color_target(target, background()))],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            for (transform, buffer, count) in &draws {
                pass.set_bind_group(0, transform, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..4, 0..*count as u32);
            }
        }
        self.finish(encoder, target)
    }

    /// Whether geometry is shared with the CPU instead of copied to the graphics card.
    pub fn uses_unified_memory(&self) -> bool {
        self.unified_memory
    }

    #[cfg(test)]
    pub(crate) fn cached_geometries(&self) -> Vec<u64> {
        let state = self.state.lock().unwrap();
        state.geometries.iter().map(|g| g.id).collect()
    }

    /// The regions of the three-dimensional view on the GPU, and how often one was uploaded.
    #[cfg(test)]
    pub(crate) fn cached_scenes_3d(&self) -> (Vec<u64>, usize) {
        let cache = &self.state.lock().unwrap().view_3d.scenes;
        let scenes = cache.scenes.iter().map(|scene| scene.id);
        (scenes.collect(), cache.uploads)
    }
}

impl RenderBackend for WgpuBackend {
    fn name(&self) -> &'static str {
        "wgpu-gpu"
    }

    fn render(&self, scene: &ViewportScene) -> Result<RenderedFrame> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let result = self.draw(&mut state, scene);
        if result.is_err() {
            // Whatever was created on the way may be unusable.
            *state = State::default();
        }
        Ok(RenderedFrame {
            width_px: scene.width_px,
            height_px: scene.height_px,
            rgba: result?,
            backend_name: self.name(),
            rendered_primitives: scene.geometry.rects.len() + scene.overlay_rects.len(),
        })
    }

    fn render_3d(&self, scene: &Viewport3dScene) -> Result<RenderedFrame> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let result = self.draw_3d(&mut state.view_3d, scene);
        if result.is_err() {
            // Whatever was created on the way may be unusable.
            *state = State::default();
        }
        Ok(RenderedFrame {
            width_px: scene.width_px,
            height_px: scene.height_px,
            rgba: result?,
            backend_name: self.name(),
            rendered_primitives: scene.primitives(),
        })
    }
}

/// Higher is better, `None` is not acceptable.
fn preference(info: &wgpu::AdapterInfo, policy: AdapterPolicy) -> Option<(u8, bool)> {
    let device = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => 3,
        wgpu::DeviceType::IntegratedGpu => 2,
        _ if policy == AdapterPolicy::HardwareOnly => return None,
        wgpu::DeviceType::VirtualGpu => 1,
        _ => 0,
    };
    // The same device may be listed again as an OpenGL adapter, with fewer capabilities.
    Some((device, info.backend != wgpu::Backend::Gl))
}

fn create_pipeline(device: &wgpu::Device) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout) {
    let shader = device.create_shader_module(wgpu::include_wgsl!("rects.wgsl"));
    let transform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("transform"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(size_of::<TransformUniform>() as u64),
            },
            count: None,
        }],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("rects"),
        bind_group_layouts: &[&transform_layout],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rects"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: RECT_BYTES,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Unorm8x4],
            }],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: FORMAT,
                // The colors are not premultiplied. The result stays opaque.
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    });
    (pipeline, transform_layout)
}

/// Native wgpu futures are ready at once or completed by another thread.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            std::task::Poll::Ready(output) => return output,
            std::task::Poll::Pending => std::thread::park(),
        }
    }
}
