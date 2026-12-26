//! Horizon Xbox Series X|S Dev Mode (UWP AppContainer) host.
//!
//! Pure-Rust `IFrameworkViewSource` + `IFrameworkView` entry point using:
//! - `Windows::UI::Core::CoreWindow` (no Win32 HWND, no `winit`, no `user32.dll`)
//! - `wgpu 31` DirectX 12 with Horizon's `third_party/wgpu-hal` `CoreWindow` patch
//!   (`IDXGIFactory2::CreateSwapChainForCoreWindow`)
//! - `Windows::System::MemoryManager` wired into `horizon_threads::memory_budget`
//!   so Horizon sees Xbox Dev Mode's exact ~5 GiB RAM cap
//! - `Windows::Gaming::Input::Gamepad` for native Xbox controller input
//! - `Windows::Storage::ApplicationData::Current().LocalFolder()` for game data
//!   and pre-prepared Minecraft Java 26.4.1 resources
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("horizon-uwp only runs on Windows/Xbox UWP targets");
}

#[cfg(windows)]
mod uwp {
    use horizon_threads::memory_budget::{self, Reading};
    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
        RawWindowHandle, WinRtWindowHandle, WindowsDisplayHandle,
    };
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::PathBuf;
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;
    use windows::ApplicationModel::Activation::IActivatedEventArgs;
    use windows::ApplicationModel::Core::{
        CoreApplication, CoreApplicationView, IFrameworkView, IFrameworkViewSource,
        IFrameworkViewSource_Impl, IFrameworkView_Impl,
    };
    use windows::ApplicationModel::SuspendingEventArgs;
    use windows::Foundation::{EventHandler, TypedEventHandler};
    use windows::Gaming::Input::Gamepad;
    use windows::Storage::ApplicationData;
    use windows::System::MemoryManager;
    use windows::UI::Core::{
        CoreProcessEventsOption, CoreWindow, CoreWindowActivationState, CoreWindowEventArgs,
        VisibilityChangedEventArgs, WindowActivatedEventArgs, WindowSizeChangedEventArgs,
    };
    use windows_core::{implement, Interface, Result, HSTRING};

    /// Reads the exact AppContainer memory usage and limit from WinRT `MemoryManager`.
    /// On Xbox Series X|S Dev Mode this reflects the real ~5 GiB ceiling.
    fn uwp_memory_reading() -> Option<Reading> {
        let limit = MemoryManager::AppMemoryUsageLimit().ok()?;
        let used = MemoryManager::AppMemoryUsage().ok()?;
        Some(Reading {
            total: limit,
            available: limit.saturating_sub(used),
        })
    }

    fn local_state_dir() -> Option<PathBuf> {
        let folder = ApplicationData::Current().ok()?.LocalFolder().ok()?;
        let path = folder.Path().ok()?.to_string();
        if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        }
    }

    static LOG_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

    struct FileLogger;

    impl log::Log for FileLogger {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Info
        }

        fn log(&self, record: &log::Record<'_>) {
            if !self.enabled(record.metadata()) {
                return;
            }
            if let Ok(guard) = LOG_FILE.lock() {
                if let Some(path) = guard.as_ref() {
                    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
                        let _ = writeln!(f, "[{:5}] [{}] {}", record.level(), record.target(), record.args());
                    }
                }
            }
        }

        fn flush(&self) {}
    }

    static LOGGER: FileLogger = FileLogger;

    fn init_logging(log_path: &Option<PathBuf>) {
        if let Some(path) = log_path {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(mut f) = fs::File::create(path) {
                let _ = writeln!(f, "=== Horizon UWP run started ===");
            }
            if let Ok(mut guard) = LOG_FILE.lock() {
                *guard = Some(path.clone());
            }
        }
        let _ = log::set_logger(&LOGGER);
        log::set_max_level(log::LevelFilter::Info);

        let panic_path = log_path.clone();
        std::panic::set_hook(Box::new(move |info| {
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown>".to_owned());
            let msg = format!("PANIC at {loc}: {info}");
            append_log(&panic_path, &msg);
        }));
    }

    fn append_log(log_path: &Option<PathBuf>, msg: &str) {
        if let Some(path) = log_path {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{msg}");
            }
        }
    }

    /// Lightweight `HasWindowHandle` + `HasDisplayHandle` wrapper around WinRT `CoreWindow`.
    /// SAFETY: Only constructed and used on the CoreWindow's UI thread while `HorizonView`
    /// keeps the underlying `CoreWindow` alive.
    struct CoreWindowSurfaceTarget {
        window: CoreWindow,
    }
    unsafe impl Send for CoreWindowSurfaceTarget {}
    unsafe impl Sync for CoreWindowSurfaceTarget {}

    impl HasWindowHandle for CoreWindowSurfaceTarget {
        fn window_handle(&self) -> std::result::Result<raw_window_handle::WindowHandle<'_>, HandleError> {
            let ptr = self.window.as_raw() as *mut c_void;
            let nn = NonNull::new(ptr).expect("CoreWindow raw pointer is null");
            let handle = RawWindowHandle::WinRt(WinRtWindowHandle::new(nn));
            // SAFETY: `self.window` is a live `CoreWindow` owned for the duration of the borrow.
            Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(handle) })
        }
    }

    impl HasDisplayHandle for CoreWindowSurfaceTarget {
        fn display_handle(&self) -> std::result::Result<DisplayHandle<'_>, HandleError> {
            let handle = RawDisplayHandle::Windows(WindowsDisplayHandle::new());
            // SAFETY: Windows display handle carries no pointer.
            Ok(unsafe { DisplayHandle::borrow_raw(handle) })
        }
    }

    /// Minimal DX12 renderer proving `CoreWindow` + `wgpu 31` + `wgpu-hal` work end-to-end on Xbox Dev Mode.
    struct Dx12Surface {
        surface: wgpu::Surface<'static>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: wgpu::SurfaceConfiguration,
        pipeline: wgpu::RenderPipeline,
        uniform_buf: wgpu::Buffer,
        bind_group: wgpu::BindGroup,
        started: Instant,
    }

    const SHADER_WGSL: &str = r#"
struct Uniforms {
    time: f32,
    mem_ratio: f32,
    pad_active: f32,
    aspect: f32,
    stick: vec2<f32>,
    triggers: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = p * 0.5 + vec2<f32>(0.5, 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Deep sky-to-horizon gradient echoing Horizon's palette
    let grad = mix(vec3<f32>(0.04, 0.07, 0.14), vec3<f32>(0.08, 0.22, 0.34), in.uv.y);
    // Subtle animated horizon band
    let band = exp(-abs(in.uv.y - (0.48 + 0.03 * sin(u.time * 0.8))) * 22.0);
    var col = grad + band * vec3<f32>(0.12, 0.55, 0.72);

    // Bottom RAM usage bar vs Xbox Dev Mode 5 GiB cap (green -> amber -> red)
    if in.uv.y > 0.06 && in.uv.y < 0.095 && in.uv.x > 0.1 && in.uv.x < 0.9 {
        let bx = (in.uv.x - 0.1) / 0.8;
        if bx <= u.mem_ratio {
            col = mix(vec3<f32>(0.18, 0.85, 0.42), vec3<f32>(0.95, 0.28, 0.22), smoothstep(0.5, 0.95, u.mem_ratio));
        } else {
            col = vec3<f32>(0.12, 0.14, 0.18);
        }
    }

    // Interactive cursor dot controlled by Xbox left thumbstick
    let cursor_pos = vec2<f32>(0.5, 0.52) + u.stick * vec2<f32>(0.28, 0.28);
    let d = vec2<f32>((in.uv.x - cursor_pos.x) * u.aspect, in.uv.y - cursor_pos.y);
    let r = length(d);
    let dot_r = 0.032 + 0.02 * (u.triggers.x + u.triggers.y);
    if r < dot_r {
        col = mix(vec3<f32>(0.95, 0.95, 0.98), vec3<f32>(0.25, 0.92, 0.55), u.pad_active);
    }

    return vec4<f32>(col, 1.0);
}
"#;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Uniforms {
        time: f32,
        mem_ratio: f32,
        pad_active: f32,
        aspect: f32,
        stick: [f32; 2],
        triggers: [f32; 2],
    }

    fn uniforms_as_bytes(u: &Uniforms) -> &[u8] {
        // SAFETY: `Uniforms` is `#[repr(C)]` plain floats with no padding.
        unsafe {
            std::slice::from_raw_parts(
                (u as *const Uniforms).cast::<u8>(),
                std::mem::size_of::<Uniforms>(),
            )
        }
    }

    impl Dx12Surface {
        fn new(window: &CoreWindow, width: u32, height: u32, log_path: &Option<PathBuf>) -> Option<Self> {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::DX12,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let target = Arc::new(CoreWindowSurfaceTarget {
                window: window.clone(),
            });
            let surface = match instance.create_surface(target) {
                Ok(s) => s,
                Err(e) => {
                    append_log(log_path, &format!("create_surface failed: {e}"));
                    return None;
                }
            };
            let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                ..Default::default()
            })) {
                Ok(a) => a,
                Err(e) => {
                    append_log(log_path, &format!("request_adapter failed: {e}"));
                    return None;
                }
            };
            let info = adapter.get_info();
            append_log(
                log_path,
                &format!(
                    "DX12 adapter: {} ({:?}, {:?}), driver={} {}",
                    info.name, info.backend, info.device_type, info.driver, info.driver_info
                ),
            );
            append_log(log_path, "step: request_device...");
            let (device, queue) = match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("horizon-uwp-device"),
                ..Default::default()
            })) {
                Ok(pair) => pair,
                Err(e) => {
                    append_log(log_path, &format!("request_device failed: {e}"));
                    return None;
                }
            };
            append_log(log_path, "step: request_device OK; get_capabilities...");

            let caps = surface.get_capabilities(&adapter);
            append_log(
                log_path,
                &format!(
                    "caps: formats={:?} alpha_modes={:?} present_modes={:?} usages={:?}",
                    caps.formats, caps.alpha_modes, caps.present_modes, caps.usages
                ),
            );
            let Some(format) = caps
                .formats
                .iter()
                .copied()
                .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
                .or_else(|| caps.formats.first().copied())
            else {
                append_log(log_path, "ERROR: surface.get_capabilities returned no formats");
                return None;
            };
            let alpha_mode = caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Opaque);

            let mut config = match surface.get_default_config(&adapter, width.max(1), height.max(1)) {
                Some(c) => c,
                None => {
                    append_log(log_path, "ERROR: get_default_config returned None");
                    return None;
                }
            };
            config.usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
            config.format = format;
            config.present_mode = wgpu::PresentMode::Fifo;
            config.alpha_mode = alpha_mode;
            config.view_formats = vec![];
            config.desired_maximum_frame_latency = 2;
            append_log(
                log_path,
                &format!(
                    "step: surface.configure({}x{} {:?} alpha={:?})...",
                    config.width, config.height, config.format, config.alpha_mode
                ),
            );
            surface.configure(&device, &config);
            append_log(log_path, "step: surface.configure OK; create_shader_module...");

            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("horizon-uwp-boot"),
                source: wgpu::ShaderSource::Wgsl(SHADER_WGSL.into()),
            });
            append_log(log_path, "step: create_shader_module OK; create_buffer...");
            let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("horizon-uwp-uniforms"),
                size: std::mem::size_of::<Uniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("horizon-uwp-bgl"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("horizon-uwp-bg"),
                layout: &bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                }],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("horizon-uwp-pl"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });
            append_log(log_path, "step: create_render_pipeline...");
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("horizon-uwp-pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

            append_log(
                log_path,
                &format!("DX12 swapchain configured: {}x{} {:?}", config.width, config.height, config.format),
            );

            Some(Self {
                surface,
                device,
                queue,
                config,
                pipeline,
                uniform_buf,
                bind_group,
                started: Instant::now(),
            })
        }

        fn resize(&mut self, width: u32, height: u32) {
            if width > 0 && height > 0 && (width != self.config.width || height != self.config.height) {
                self.config.width = width;
                self.config.height = height;
                self.surface.configure(&self.device, &self.config);
            }
        }

        fn render(&mut self, stick: [f32; 2], triggers: [f32; 2], pad_active: bool) {
            let status = memory_budget::status();
            let mem_ratio = if status.total_mb > 0 {
                let used = status
                    .available_mb
                    .map(|a| status.total_mb.saturating_sub(a))
                    .unwrap_or(0);
                (used as f32 / status.total_mb as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
            let uniforms = Uniforms {
                time: self.started.elapsed().as_secs_f32(),
                mem_ratio,
                pad_active: if pad_active { 1.0 } else { 0.0 },
                aspect,
                stick,
                triggers,
            };
            self.queue
                .write_buffer(&self.uniform_buf, 0, uniforms_as_bytes(&uniforms));

            let frame = match self.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(tex)
                | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    self.surface.configure(&self.device, &self.config);
                    return;
                }
                _ => return,
            };
            let view = frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("horizon-uwp-encoder"),
                });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("horizon-uwp-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.queue.submit(std::iter::once(encoder.finish()));
            self.queue.present(frame);
        }
    }

    #[implement(IFrameworkViewSource)]
    struct HorizonViewSource;

    impl IFrameworkViewSource_Impl for HorizonViewSource_Impl {
        fn CreateView(&self) -> Result<IFrameworkView> {
            Ok(HorizonView::new().into())
        }
    }

    #[implement(IFrameworkView)]
    struct HorizonView {
        window: RefCell<Option<CoreWindow>>,
        gfx: RefCell<Option<Dx12Surface>>,
        closed: Arc<AtomicBool>,
        visible: Arc<AtomicBool>,
        pending_size: Arc<Mutex<Option<(u32, u32)>>>,
        log_path: RefCell<Option<PathBuf>>,
    }

    impl HorizonView {
        fn new() -> Self {
            Self {
                window: RefCell::new(None),
                gfx: RefCell::new(None),
                closed: Arc::new(AtomicBool::new(false)),
                visible: Arc::new(AtomicBool::new(true)),
                pending_size: Arc::new(Mutex::new(None)),
                log_path: RefCell::new(None),
            }
        }
    }

    impl IFrameworkView_Impl for HorizonView_Impl {
        fn Initialize(&self, application_view: windows_core::Ref<'_, CoreApplicationView>) -> Result<()> {
            memory_budget::set_provider(uwp_memory_reading);
            let local = local_state_dir();
            let log_path = local.as_ref().map(|d| d.join("logs").join("horizon-uwp.log"));
            init_logging(&log_path);
            *self.log_path.borrow_mut() = log_path.clone();

            let machine = horizon_system::Machine::detect();
            let status = memory_budget::status();
            append_log(
                &log_path,
                &format!(
                    "Horizon UWP initialized | OS={} arch={} cores={:?} threads={} | MemoryManager total={} MiB avail={:?} MiB pressure={:?}",
                    machine.os, machine.arch, machine.cores, machine.threads, status.total_mb, status.available_mb, status.pressure
                ),
            );
            if let Some(dir) = &local {
                let prepared = dir.join("resources").join("26.4.1");
                append_log(
                    &log_path,
                    &format!(
                        "LocalState={} | prepared 26.4.1 exists={}",
                        dir.display(),
                        prepared.exists()
                    ),
                );
            }

            if let Some(view) = application_view.as_ref() {
                let log_act = log_path.clone();
                view.Activated(&TypedEventHandler::<CoreApplicationView, IActivatedEventArgs>::new(
                    move |_, _| {
                        if let Ok(win) = CoreWindow::GetForCurrentThread() {
                            let _ = win.Activate();
                            append_log(&log_act, "CoreWindow activated");
                        }
                        Ok(())
                    },
                ))?;
            }

            let log_susp = log_path.clone();
            CoreApplication::Suspending(&EventHandler::<SuspendingEventArgs>::new(
                move |_, _| {
                    horizon_threads::release_everywhere();
                    append_log(&log_susp, "App suspending: released allocator pages");
                    Ok(())
                },
            ))?;
            Ok(())
        }

        fn SetWindow(&self, window: windows_core::Ref<'_, CoreWindow>) -> Result<()> {
            let Some(win) = window.as_ref() else {
                return Ok(());
            };
            *self.window.borrow_mut() = Some(win.clone());

            let closed = self.closed.clone();
            win.Closed(&TypedEventHandler::<CoreWindow, CoreWindowEventArgs>::new(
                move |_, _| {
                    closed.store(true, Ordering::Relaxed);
                    Ok(())
                },
            ))?;

            let visible = self.visible.clone();
            win.VisibilityChanged(&TypedEventHandler::<CoreWindow, VisibilityChangedEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        if let Ok(v) = a.Visible() {
                            visible.store(v, Ordering::Relaxed);
                        }
                    }
                    Ok(())
                },
            ))?;

            let pending_size = self.pending_size.clone();
            win.SizeChanged(&TypedEventHandler::<CoreWindow, WindowSizeChangedEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        if let Ok(sz) = a.Size() {
                            let w = sz.Width.max(1.0) as u32;
                            let h = sz.Height.max(1.0) as u32;
                            if let Ok(mut pending) = pending_size.lock() {
                                *pending = Some((w, h));
                            }
                        }
                    }
                    Ok(())
                },
            ))?;

            let log_focus = self.log_path.borrow().clone();
            win.Activated(&TypedEventHandler::<CoreWindow, WindowActivatedEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        let state = a.WindowActivationState().ok();
                        if state == Some(CoreWindowActivationState::Deactivated) {
                            append_log(&log_focus, "Window deactivated");
                        }
                    }
                    Ok(())
                },
            ))?;

            Ok(())
        }

        fn Load(&self, _entry_point: &HSTRING) -> Result<()> {
            Ok(())
        }

        fn Run(&self) -> Result<()> {
            let win = match self.window.borrow().clone() {
                Some(w) => w,
                None => return Ok(()),
            };
            let _ = win.Activate();
            let bounds = win.Bounds()?;
            let init_w = bounds.Width.max(1.0) as u32;
            let init_h = bounds.Height.max(1.0) as u32;
            let log_path = self.log_path.borrow().clone();
            *self.gfx.borrow_mut() = Dx12Surface::new(&win, init_w, init_h, &log_path);

            let dispatcher = win.Dispatcher()?;
            while !self.closed.load(Ordering::Relaxed) {
                let _ = dispatcher.ProcessEvents(CoreProcessEventsOption::ProcessAllIfPresent);
                if let Some((w, h)) = self.pending_size.lock().ok().and_then(|mut p| p.take()) {
                    if let Some(gfx) = self.gfx.borrow_mut().as_mut() {
                        gfx.resize(w, h);
                    }
                }
                if self.visible.load(Ordering::Relaxed) {
                    let (stick, triggers, pad_active) = poll_xbox_gamepad();
                    if let Some(gfx) = self.gfx.borrow_mut().as_mut() {
                        gfx.render(stick, triggers, pad_active);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                }
            }
            Ok(())
        }

        fn Uninitialize(&self) -> Result<()> {
            *self.gfx.borrow_mut() = None;
            *self.window.borrow_mut() = None;
            Ok(())
        }
    }

    fn poll_xbox_gamepad() -> ([f32; 2], [f32; 2], bool) {
        let Ok(pads) = Gamepad::Gamepads() else {
            return ([0.0, 0.0], [0.0, 0.0], false);
        };
        let Ok(size) = pads.Size() else {
            return ([0.0, 0.0], [0.0, 0.0], false);
        };
        if size == 0 {
            return ([0.0, 0.0], [0.0, 0.0], false);
        }
        let Ok(pad) = pads.GetAt(0) else {
            return ([0.0, 0.0], [0.0, 0.0], false);
        };
        let Ok(r) = pad.GetCurrentReading() else {
            return ([0.0, 0.0], [0.0, 0.0], false);
        };
        (
            [r.LeftThumbstickX as f32, r.LeftThumbstickY as f32],
            [r.LeftTrigger as f32, r.RightTrigger as f32],
            true,
        )
    }

    pub fn run() -> Result<()> {
        let source: IFrameworkViewSource = HorizonViewSource.into();
        CoreApplication::Run(&source)
    }
}

#[cfg(windows)]
fn main() {
    if let Err(e) = uwp::run() {
        log::error!("Horizon UWP exited with error: {e}");
    }
}
