//! The edges of a flat view kept on the GPU (the `wgpu` feature).
//!
//! egui copies every mesh it is given into its own list and uploads that again on each
//! frame. For the edges of a big map that is tens of megabytes a view whenever the pointer
//! moves, though the edges are the same. Here a second [`egui_wgpu::Renderer`], with
//! egui's own shader and settings, is given them only when they change, and a paint
//! callback draws them from its buffers.

use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, epaint};
use eframe::egui_wgpu::{self, wgpu, Renderer, RendererOptions, ScreenDescriptor};

/// A mesh smaller than this costs egui less than a pipeline of its own would.
pub const WORTH_KEEPING: usize = 4096;

struct Picture {
    format: wgpu::TextureFormat,
    renderer: Option<Renderer>,
    /// The one mesh, as the renderer wants it.
    job: [epaint::ClippedPrimitive; 1],
    /// The font's texture the mesh was made for, and whether it is on the GPU.
    texture: Option<(egui::ColorImage, bool)>,
    /// The window size and pixel density the buffers were written for, or `None` when
    /// the mesh is newer.
    written: Option<([u32; 2], f32)>,
}

/// One mesh on the GPU, untextured or drawn from the font's texture.
#[derive(Clone)]
pub struct KeptLines(Arc<Mutex<Picture>>);

impl KeptLines {
    pub fn new(state: &egui_wgpu::RenderState) -> Self {
        Self::with_format(state.target_format)
    }

    fn with_format(format: wgpu::TextureFormat) -> Self {
        Self(Arc::new(Mutex::new(Picture {
            format,
            renderer: None,
            job: [epaint::ClippedPrimitive {
                clip_rect: egui::Rect::NOTHING,
                primitive: epaint::Primitive::Mesh(egui::Mesh::default()),
            }],
            texture: None,
            written: None,
        })))
    }

    fn picture(&self) -> std::sync::MutexGuard<'_, Picture> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces the mesh and returns the one before, for its buffers.
    pub fn replace(&self, mesh: egui::Mesh, clip_rect: egui::Rect) -> egui::Mesh {
        let mut picture = self.picture();
        picture.written = None;
        let job = epaint::ClippedPrimitive {
            clip_rect,
            primitive: epaint::Primitive::Mesh(mesh),
        };
        match std::mem::replace(&mut picture.job, [job]) {
            [epaint::ClippedPrimitive {
                primitive: epaint::Primitive::Mesh(mesh),
                ..
            }] => mesh,
            _ => egui::Mesh::default(),
        }
    }

    /// [`Self::replace`] for a mesh drawn from `texture`, the font's as it is now. The copy
    /// stays right when egui's own grows.
    pub fn replace_texts(&self, mesh: egui::Mesh, clip: egui::Rect, texture: egui::ColorImage) {
        self.replace(mesh, clip);
        let mut picture = self.picture();
        if picture
            .texture
            .as_ref()
            .is_none_or(|(old, _)| *old != texture)
        {
            picture.texture = Some((texture, false));
        }
    }

    /// What paints the mesh at this point of the frame.
    pub fn shape(&self) -> egui::Shape {
        let rect = self.picture().job[0].clip_rect;
        egui_wgpu::Callback::new_paint_callback(rect, self.clone()).into()
    }
}

impl egui_wgpu::CallbackTrait for KeptLines {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        _resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut picture = self.picture();
        let size = Some((screen.size_in_pixels, screen.pixels_per_point));
        if picture.written == size {
            return Vec::new();
        }
        picture.written = size;
        let Picture {
            format,
            renderer,
            job,
            texture,
            ..
        } = &mut *picture;
        let renderer = renderer.get_or_insert_with(|| {
            // The options eframe gives its own renderer when the app sets none.
            let mut renderer = Renderer::new(device, *format, RendererOptions::default());
            // Untextured meshes sample the white corner of the font texture.
            let white = egui::ColorImage::filled([1, 1], egui::Color32::WHITE);
            renderer.update_texture(
                device,
                queue,
                egui::TextureId::default(),
                &epaint::ImageDelta::full(white, egui::TextureOptions::NEAREST),
            );
            renderer
        });
        if let Some((texture, sent @ false)) = texture {
            *sent = true;
            renderer.update_texture(
                device,
                queue,
                egui::TextureId::default(),
                &epaint::ImageDelta::full(texture.clone(), egui::TextureOptions::LINEAR),
            );
        }
        renderer.update_buffers(device, queue, encoder, job, screen)
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _resources: &egui_wgpu::CallbackResources,
    ) {
        let picture = self.picture();
        if let Some(renderer) = &picture.renderer {
            let screen = ScreenDescriptor {
                size_in_pixels: info.screen_size_px,
                pixels_per_point: info.pixels_per_point,
            };
            renderer.render(pass, &picture.job, &screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view2d::Pane2d;
    use editor_core::bench_support::{self as bench, MapSpec, Scratch};
    use editor_core::camera2d::ViewPlane;
    use editor_core::tool::Tool;

    const SIZE: [u32; 2] = [800, 600];
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

    /// A window without a window: egui's renderer and the texture it draws to.
    struct Screen {
        ctx: egui::Context,
        device: wgpu::Device,
        queue: wgpu::Queue,
        renderer: Renderer,
        target: wgpu::Texture,
    }

    impl Screen {
        fn new(ctx: egui::Context) -> Option<Self> {
            let instance = wgpu::Instance::new(
                wgpu::InstanceDescriptor::new_without_display_handle().with_env(),
            );
            let adapter = pollster::block_on(instance.request_adapter(&Default::default()));
            let Ok(adapter) = adapter else {
                assert!(
                    std::env::var("HERON_ALLOW_NO_GPU").as_deref() == Ok("1"),
                    "no GPU adapter; HERON_ALLOW_NO_GPU=1 skips the tests that need one"
                );
                return None;
            };
            let (device, queue) =
                pollster::block_on(adapter.request_device(&Default::default())).unwrap();
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIZE[0],
                    height: SIZE[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            Some(Self {
                renderer: Renderer::new(&device, FORMAT, RendererOptions::default()),
                ctx,
                device,
                queue,
                target,
            })
        }

        /// Draws one frame of `pane` and returns how many vertices egui was given.
        fn draw(&mut self, pane: &mut Pane2d, scale: f32) -> usize {
            let points = egui::vec2(SIZE[0] as f32, SIZE[1] as f32) / scale;
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, points)),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let pane_rect = egui::Rect::from_min_size(egui::pos2(31.0, 17.0), points * 0.8);
            let mut output = self.ctx.run_ui(input, |ui| pane.show(ui, pane_rect));
            assert_eq!(output.pixels_per_point, scale);
            for (id, deltas) in output.textures_delta.set.drain() {
                for delta in &deltas {
                    self.renderer
                        .update_texture(&self.device, &self.queue, id, delta);
                }
            }
            output.textures_delta.clear();
            let jobs = self.ctx.tessellate(output.shapes, scale);
            let vertices = jobs
                .iter()
                .map(|job| match &job.primitive {
                    epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                    epaint::Primitive::Callback(_) => 0,
                })
                .sum();
            let screen = ScreenDescriptor {
                size_in_pixels: SIZE,
                pixels_per_point: scale,
            };
            let mut encoder = self.device.create_command_encoder(&Default::default());
            let mut commands = self.renderer.update_buffers(
                &self.device,
                &self.queue,
                &mut encoder,
                &jobs,
                &screen,
            );
            let view = self.target.create_view(&Default::default());
            {
                let mut pass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                self.renderer.render(&mut pass, &jobs, &screen);
            }
            commands.push(encoder.finish());
            self.queue.submit(commands);
            vertices
        }

        fn wait(&self) {
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }

        fn pixels(&self) -> Vec<u8> {
            let row = SIZE[0] * 4;
            let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded * SIZE[1]),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = self.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                self.target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: None,
                    },
                },
                self.target.size(),
            );
            self.queue.submit([encoder.finish()]);
            buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, Result::unwrap);
            self.wait();
            let bytes = buffer.slice(..).get_mapped_range().unwrap();
            bytes
                .chunks(padded as usize)
                .flat_map(|line| &line[..row as usize])
                .copied()
                .collect()
        }
    }

    /// An editor with a generated map, and two views of it: one that hands its edges to
    /// egui and one that keeps them.
    fn panes(ctx: &egui::Context, map: String) -> (crate::editor::Editor, [Pane2d; 2]) {
        editor_core::preferences::set_current(Default::default());
        crate::theme::install(ctx);
        let scratch = Scratch::new("kept-lines");
        let path = scratch.0.join("map.map");
        std::fs::write(&path, map).unwrap();
        let editor = crate::editor::Editor::open(ctx, None);
        *editor.document.borrow_mut() =
            editor_core::document::Document::open(&path, Default::default()).unwrap();
        let mut panes = [(); 2].map(|()| Pane2d::new(&editor, ViewPlane::Top));
        panes[1].base.keep_on(KeptLines::with_format(FORMAT));
        panes[1].selected.keep_on(KeptLines::with_format(FORMAT));
        for picture in &mut panes[1].pictures {
            picture.gpu = Some([(); 2].map(|()| KeptLines::with_format(FORMAT)));
        }
        (editor, panes)
    }

    /// A whole frame with its upload and the GPU's work, unlike the benchmarks in
    /// `perf_tests`, which stop at egui's meshes.
    #[test]
    #[ignore = "a benchmark"]
    fn perf_egui_kept_lines() {
        let ctx = egui::Context::default();
        let Some(mut screen) = Screen::new(ctx.clone()) else {
            return;
        };
        let (_editor, mut panes) = panes(&ctx, bench::synthetic_map(&MapSpec::brushes(10_000)));
        let mut rows = Vec::new();
        for (pane, name) in panes.iter_mut().zip(["handed to egui", "kept"]) {
            for (pan, what) in [(0.0, "nothing changed"), (3.0, "panning")] {
                screen.draw(pane, 2.0);
                screen.draw(pane, 2.0);
                screen.wait();
                rows.push(bench::measure(
                    &format!("10000: edges {name}, {what}"),
                    30,
                    || (),
                    |_| {
                        pane.flat.pan(pan, 0.0);
                        screen.draw(pane, 2.0);
                        screen.wait();
                    },
                ));
            }
        }
        bench::print_table("Flat view frames on the GPU", &rows);
    }

    /// Edges drawn from the kept buffers look the same as edges egui draws, through
    /// frames that change nothing, a pan, an edit, a zoom to a few brushes and another
    /// pixel density.
    #[test]
    fn kept_edges_give_the_picture_egui_gives() {
        kept_gives_what_egui_gives(bench::synthetic_map(&MapSpec::brushes(1000)), Tool::Select);
    }

    /// The same for the boxes and names of entities.
    #[test]
    fn kept_names_give_the_picture_egui_gives() {
        kept_gives_what_egui_gives(bench::point_entity_map(1000, 100), Tool::Select);
    }

    /// The same for handles.
    #[test]
    fn kept_handles_give_the_picture_egui_gives() {
        kept_gives_what_egui_gives(bench::synthetic_map(&MapSpec::brushes(1000)), Tool::Vertex);
    }

    fn kept_gives_what_egui_gives(map: String, tool: Tool) {
        let ctx = egui::Context::default();
        let Some(mut screen) = Screen::new(ctx.clone()) else {
            return;
        };
        let (editor, [mut plain, mut kept]) = panes(&ctx, map);
        *editor.tool.borrow_mut() = tool;
        if tool != Tool::Select {
            editor.document.borrow_mut().select_all();
        }

        let mut check = |what: &str, scale: f32, plain: &mut Pane2d, kept: &mut Pane2d| {
            for _ in 0..2 {
                let all = screen.draw(plain, scale);
                let expected = screen.pixels();
                let given = screen.draw(kept, scale);
                let actual = screen.pixels();
                assert!(expected.iter().any(|&byte| byte != expected[0]));
                let differing = expected.iter().zip(&actual).filter(|(a, b)| a != b).count();
                assert_eq!(differing, 0, "{what}, scale {scale}");
                assert!(
                    what == "zoom in" || given < all / 4,
                    "{what}: egui still gets {given} of {all}"
                );
            }
        };
        for scale in [1.0, 1.5, 2.0] {
            check("first frame", scale, &mut plain, &mut kept);
            for pane in [&mut plain, &mut kept] {
                pane.flat.pan(33.0, 7.0);
            }
            check("pan", scale, &mut plain, &mut kept);
            {
                let mut document = editor.document.borrow_mut();
                let id = document.selectable_brushes()[0].0;
                document.select_only(id);
                document.translate_selection(geometry_math::vec::Vec3d::new(8.0, 0.0, 0.0));
                if tool == Tool::Select {
                    document.clear_selection();
                } else {
                    document.select_all();
                }
            }
            check("edit", scale, &mut plain, &mut kept);
        }
        let camera = plain.flat.state.borrow().camera;
        for (what, factor) in [("zoom in", 40.0), ("zoom out", 1.0)] {
            for pane in [&mut plain, &mut kept] {
                pane.flat.state.borrow_mut().camera = camera;
                pane.flat.state.borrow_mut().camera.zoom *= factor;
            }
            check(what, 1.0, &mut plain, &mut kept);
        }
    }
}
