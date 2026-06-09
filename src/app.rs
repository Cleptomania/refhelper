//! Windowing (winit), GPU surface (wgpu) and egui integration / frame loop.

use std::sync::Arc;

use anyhow::{Context, Result};
use egui::Pos2;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

use crate::config::{Config, Theme};
use crate::editor::Editor;

struct Gfx {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
}

impl Gfx {
    fn new(window: Arc<Window>) -> Result<Self> {
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window.clone()).context("creating surface")?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .context("no suitable GPU adapter")?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("refhelper device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .context("requesting GPU device")?;

        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        Ok(Self { surface, device, queue, config })
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }
}

struct State {
    window: Arc<Window>,
    gfx: Gfx,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,
    editor: Editor,
    /// Last cursor position in egui points, for placing dropped files.
    last_cursor: Pos2,
    last_title: String,
    /// Current modifier state as (command, shift, alt), kept for shortcuts.
    mods: (bool, bool, bool),
}

impl State {
    fn new(event_loop: &ActiveEventLoop) -> Result<Self> {
        let attrs = Window::default_attributes()
            .with_title("refhelper")
            .with_inner_size(LogicalSize::new(1280.0, 820.0));
        let window = Arc::new(event_loop.create_window(attrs).context("creating window")?);

        let gfx = Gfx::new(window.clone())?;

        let egui_ctx = egui::Context::default();
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            // Without this egui falls back to a conservative 2048px texture limit,
            // rejecting larger images. Use the GPU's real max texture dimension.
            Some(gfx.device.limits().max_texture_dimension_2d as usize),
        );
        let egui_renderer = egui_wgpu::Renderer::new(
            &gfx.device,
            gfx.config.format,
            egui_wgpu::RendererOptions::default(),
        );

        let editor = Editor::new(Config::load());

        Ok(Self {
            window,
            gfx,
            egui_ctx,
            egui_state,
            egui_renderer,
            editor,
            last_cursor: Pos2::new(640.0, 410.0),
            last_title: String::new(),
            mods: (false, false, false),
        })
    }

    fn clear_color(&self) -> wgpu::Color {
        match self.editor.config.theme {
            Theme::Dark => wgpu::Color { r: 0.09, g: 0.09, b: 0.10, a: 1.0 },
            Theme::Light => wgpu::Color { r: 0.96, g: 0.96, b: 0.97, a: 1.0 },
        }
    }

    fn render(&mut self) {
        // Process any files dropped onto the window since the last frame.
        let drops = std::mem::take(&mut self.editor.dropped_files);
        for path in drops {
            self.editor.import_dropped(&path, self.last_cursor);
        }

        let raw_input = self.egui_state.take_egui_input(&self.window);
        let ctx = self.egui_ctx.clone();
        let editor = &mut self.editor;
        let full_output = ctx.run_ui(raw_input, |ui| editor.ui(ui));

        self.egui_state.handle_platform_output(&self.window, full_output.platform_output);

        let ppp = self.egui_ctx.pixels_per_point();
        let paint_jobs = self.egui_ctx.tessellate(full_output.shapes, ppp);

        for (id, delta) in &full_output.textures_delta.set {
            self.egui_renderer.update_texture(&self.gfx.device, &self.gfx.queue, *id, delta);
        }

        let output = match self.gfx.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                t
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.gfx.surface.configure(&self.gfx.device, &self.gfx.config);
                return;
            }
            // Timeout / Occluded / Validation: skip this frame and try again later.
            _ => return,
        };
        let view = output.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .gfx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });

        let screen_desc = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.gfx.config.width, self.gfx.config.height],
            pixels_per_point: ppp,
        };
        self.egui_renderer.update_buffers(
            &self.gfx.device,
            &self.gfx.queue,
            &mut encoder,
            &paint_jobs,
            &screen_desc,
        );

        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear_color()),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut pass = pass.forget_lifetime();
            self.egui_renderer.render(&mut pass, &paint_jobs, &screen_desc);
        }

        for id in &full_output.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }

        self.gfx.queue.submit(std::iter::once(encoder.finish()));
        self.window.pre_present_notify();
        output.present();

        // Keep the title in sync with the document state.
        let title = self.editor.title();
        if title != self.last_title {
            self.window.set_title(&title);
            self.last_title = title;
        }

        if self.egui_ctx.has_requested_repaint() {
            self.window.request_redraw();
        }
    }
}

#[derive(Default)]
pub struct App {
    state: Option<State>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        match State::new(event_loop) {
            Ok(state) => {
                state.window.request_redraw();
                self.state = Some(state);
            }
            Err(e) => {
                log::error!("failed to initialize: {e:#}");
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(state) = self.state.as_mut() else { return };

        let response = state.egui_state.on_window_event(&state.window, &event);

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                state.gfx.resize(size.width, size.height);
                state.window.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = state.window.scale_factor();
                state.last_cursor =
                    Pos2::new((position.x / scale) as f32, (position.y / scale) as f32);
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                let s = modifiers.state();
                let command = if cfg!(target_os = "macos") {
                    s.super_key()
                } else {
                    s.control_key()
                };
                state.mods = (command, s.shift_key(), s.alt_key());
            }
            WindowEvent::KeyboardInput { event: ref key_event, .. } => {
                if key_event.state.is_pressed() && !key_event.repeat {
                    if let winit::keyboard::PhysicalKey::Code(code) = key_event.physical_key {
                        if let Some(key) = crate::input::translate_key(code) {
                            let (command, shift, alt) = state.mods;
                            let shortcut = crate::config::Shortcut::new(command, shift, alt, key);
                            state.editor.handle_key(shortcut);
                            state.window.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::DroppedFile(path) => {
                state.editor.dropped_files.push(path);
                state.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                state.render();
            }
            _ => {}
        }

        if response.repaint {
            state.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        // Repaints are driven on demand via request_redraw.
    }
}
