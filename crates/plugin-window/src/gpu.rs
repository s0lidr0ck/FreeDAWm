//! wgpu surface + egui renderer for one window.
#![allow(unsafe_code)]

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use egui_wgpu::wgpu;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

/// Wait for a wgpu future. On native backends they're ready at once; give up after a few seconds
/// rather than hang the host.
fn block_on<F: Future>(f: F) -> Option<F::Output> {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return Some(v);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub(crate) struct Gpu {
    // Field order is drop order: the renderer and surface go before the device and instance.
    renderer: egui_wgpu::Renderer,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    _instance: wgpu::Instance,
    pub max_texture_side: usize,
    pub info: String,
}

impl Gpu {
    /// # Safety
    /// `window` (and `display`) must stay valid until the returned `Gpu` is dropped.
    pub unsafe fn new(
        display: Option<RawDisplayHandle>,
        kept_display: &dyn Fn() -> Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>,
        window: RawWindowHandle,
        size: (u32, u32),
    ) -> Result<Gpu, String> {
        // The native API first; GL (EGL/WGL) only when it finds nothing: probing GL costs time and
        // log noise on every open. `WGPU_BACKEND` overrides.
        let candidates: Vec<wgpu::Backends> = match wgpu::Backends::from_env() {
            Some(b) => vec![b],
            None if cfg!(target_os = "macos") => vec![wgpu::Backends::METAL],
            None => vec![wgpu::Backends::PRIMARY, wgpu::Backends::GL],
        };
        let mut errors = Vec::new();
        let mut found = None;
        for backends in candidates {
            let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
            desc.backends = backends;
            desc.flags = wgpu::InstanceFlags::empty();
            desc.display = kept_display();
            let instance = wgpu::Instance::new(desc);
            // SAFETY: the caller keeps the window and display alive for the Gpu's lifetime.
            let surface = match unsafe {
                instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: display, raw_window_handle: window })
            } {
                Ok(s) => s,
                Err(e) => {
                    errors.push(format!("{backends:?}: create surface: {e}"));
                    continue;
                }
            };
            let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: Some(&surface),
                apply_limit_buckets: false,
            }));
            match adapter {
                Some(Ok(adapter)) => {
                    found = Some((instance, surface, adapter));
                    break;
                }
                Some(Err(e)) => errors.push(format!("{backends:?}: no adapter: {e}")),
                None => errors.push(format!("{backends:?}: adapter request timed out")),
            }
        }
        let Some((instance, surface, adapter)) = found else { return Err(errors.join("; ")) };
        let adapter_info = adapter.get_info();
        let limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("plugin-window"),
            required_limits: limits.clone(),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .ok_or("device request timed out")?
        .map_err(|e| format!("no device: {e}"))?;
        let caps = surface.get_capabilities(&adapter);
        let format = egui_wgpu::preferred_framebuffer_format(&caps.formats).map_err(|e| format!("surface format: {e}"))?;
        let present_mode =
            if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) { wgpu::PresentMode::Mailbox } else { wgpu::PresentMode::Fifo };
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };
        let max_side = limits.max_texture_dimension_2d;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.0.clamp(1, max_side),
            height: size.1.clamp(1, max_side),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&device, &config);
        let renderer = egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
        Ok(Gpu {
            renderer,
            surface,
            device,
            queue,
            config,
            _instance: instance,
            max_texture_side: max_side as usize,
            info: format!("{:?} {}", adapter_info.backend, adapter_info.name),
        })
    }

    fn configure(&mut self, size: (u32, u32)) {
        let max = self.max_texture_side as u32;
        let (w, h) = (size.0.clamp(1, max), size.1.clamp(1, max));
        if (w, h) != (self.config.width, self.config.height) {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(&self.device, &self.config);
        }
    }

    pub fn paint(
        &mut self,
        size: (u32, u32),
        pixels_per_point: f32,
        primitives: &[egui::ClippedPrimitive],
        textures: &egui::TexturesDelta,
    ) -> Result<(), String> {
        self.configure(size);
        for (id, deltas) in &textures.set {
            for delta in deltas {
                self.renderer.update_texture(&self.device, &self.queue, *id, delta);
            }
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Err("surface outdated (reconfigured)".into());
            }
            other => return Err(format!("no surface texture ({})", surface_status_name(&other))),
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [self.config.width, self.config.height], pixels_per_point };
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("plugin-window") });
        let mut buffers = self.renderer.update_buffers(&self.device, &self.queue, &mut encoder, primitives, &screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("plugin-window"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.08, g: 0.08, b: 0.09, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let mut pass = pass.forget_lifetime();
            self.renderer.render(&mut pass, primitives, &screen);
        }
        buffers.push(encoder.finish());
        self.queue.submit(buffers);
        self.queue.present(frame);
        for id in &textures.free {
            self.renderer.free_texture(id);
        }
        Ok(())
    }
}

fn surface_status_name(s: &wgpu::CurrentSurfaceTexture) -> &'static str {
    match s {
        wgpu::CurrentSurfaceTexture::Timeout => "timeout",
        wgpu::CurrentSurfaceTexture::Occluded => "occluded",
        wgpu::CurrentSurfaceTexture::Validation => "validation",
        _ => "other",
    }
}
