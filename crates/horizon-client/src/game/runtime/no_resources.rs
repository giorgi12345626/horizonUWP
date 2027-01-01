//! A game started without its prepared files (the game build run by hand, not
//! through a launcher): a window that says where to get them
//! (`horizon_client::no_resources`) and quits when it is closed. On Xbox UWP
//! (`target_abi = "uwp"`), runs the interactive Minecraft 26.4.1 autonomous
//! downloader and `facts::assemble` setup screen with gamepad, keyboard, and mouse.
use super::*;
#[cfg(not(target_abi = "uwp"))]
use horizon_client::no_resources::{Action, NoResources};
#[cfg(target_abi = "uwp")]
use horizon_client::no_resources::uwp_setup::{ScreenCommand, UwpSetupScreen};
use winit::event::MouseButton;

#[cfg(target_abi = "uwp")]
struct UwpPadPoller {
    prev_mask: u32,
    stick_dir: Option<horizon_client::gamepad::Button>,
    repeat_dir: Option<(horizon_client::gamepad::Button, Instant, bool)>,
}

#[cfg(target_abi = "uwp")]
impl UwpPadPoller {
    fn new() -> Self {
        Self {
            prev_mask: 0,
            stick_dir: None,
            repeat_dir: None,
        }
    }

    fn poll(&mut self) -> Vec<horizon_client::gamepad::Button> {
        use horizon_client::gamepad::Button;
        use windows::Gaming::Input::{Gamepad, GamepadButtons};

        let mut events = Vec::new();
        let Ok(list) = Gamepad::Gamepads() else {
            return events;
        };
        let count = list.Size().unwrap_or(0);
        let mut mask: u32 = 0;
        let mut stick_x = 0.0f32;
        let mut stick_y = 0.0f32;
        for i in 0..count {
            let Ok(gp) = list.GetAt(i) else { continue };
            let Ok(r) = gp.GetCurrentReading() else {
                continue;
            };
            let b = r.Buttons;
            if b.contains(GamepadButtons::A) {
                mask |= 1 << 0;
            }
            if b.contains(GamepadButtons::B) {
                mask |= 1 << 1;
            }
            if b.contains(GamepadButtons::X) {
                mask |= 1 << 2;
            }
            if b.contains(GamepadButtons::Y) {
                mask |= 1 << 3;
            }
            if b.contains(GamepadButtons::DPadUp) {
                mask |= 1 << 4;
            }
            if b.contains(GamepadButtons::DPadDown) {
                mask |= 1 << 5;
            }
            if b.contains(GamepadButtons::DPadLeft) {
                mask |= 1 << 6;
            }
            if b.contains(GamepadButtons::DPadRight) {
                mask |= 1 << 7;
            }
            if b.contains(GamepadButtons::LeftShoulder) {
                mask |= 1 << 8;
            }
            if b.contains(GamepadButtons::RightShoulder) {
                mask |= 1 << 9;
            }
            if b.contains(GamepadButtons::Menu) {
                mask |= 1 << 10;
            }
            if b.contains(GamepadButtons::LeftThumbstick) {
                mask |= 1 << 11;
            }
            let lx = if r.LeftThumbstickX.is_finite() {
                r.LeftThumbstickX as f32
            } else {
                0.0
            };
            let ly = if r.LeftThumbstickY.is_finite() {
                r.LeftThumbstickY as f32
            } else {
                0.0
            };
            if lx.hypot(ly) > stick_x.hypot(stick_y) {
                stick_x = lx;
                stick_y = ly;
            }
        }
        // Dominant-axis left-stick digital direction with hysteresis (avoids simultaneous diagonal steps).
        let stick = horizon_client::gamepad::radial([stick_x, stick_y], 0.15);
        self.stick_dir =
            horizon_client::gamepad::stick_direction_held(stick, 0.55, self.stick_dir);
        match self.stick_dir {
            Some(Button::DPadUp) => mask |= 1 << 4,
            Some(Button::DPadDown) => mask |= 1 << 5,
            Some(Button::DPadLeft) => mask |= 1 << 6,
            Some(Button::DPadRight) => mask |= 1 << 7,
            _ => {}
        }

        let newly_pressed = mask & !self.prev_mask;
        self.prev_mask = mask;

        const MAP: [(u32, Button); 12] = [
            (1 << 0, Button::South),
            (1 << 1, Button::East),
            (1 << 2, Button::West),
            (1 << 3, Button::North),
            (1 << 4, Button::DPadUp),
            (1 << 5, Button::DPadDown),
            (1 << 6, Button::DPadLeft),
            (1 << 7, Button::DPadRight),
            (1 << 8, Button::LeftBumper),
            (1 << 9, Button::RightBumper),
            (1 << 10, Button::Start),
            (1 << 11, Button::LeftStick),
        ];

        let mut dir_pressed = None;
        for (bit, btn) in MAP {
            if newly_pressed & bit != 0 {
                events.push(btn);
                if matches!(
                    btn,
                    Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight
                ) {
                    dir_pressed = Some(btn);
                }
            }
        }

        let now = Instant::now();
        if let Some(dir) = dir_pressed {
            self.repeat_dir = Some((dir, now, false));
        } else if let Some((dir, since, repeating)) = self.repeat_dir {
            let bit = match dir {
                Button::DPadUp => 1 << 4,
                Button::DPadDown => 1 << 5,
                Button::DPadLeft => 1 << 6,
                Button::DPadRight => 1 << 7,
                _ => 0,
            };
            if mask & bit == 0 {
                self.repeat_dir = None;
            } else {
                let delay = if repeating {
                    Duration::from_millis(110)
                } else {
                    Duration::from_millis(360)
                };
                if now.duration_since(since) >= delay {
                    events.push(dir);
                    self.repeat_dir = Some((dir, now, true));
                }
            }
        }

        events
    }
}

struct Missing {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    gui: UiResources,
    #[cfg(not(target_abi = "uwp"))]
    screen: NoResources,
    #[cfg(target_abi = "uwp")]
    uwp_screen: UwpSetupScreen,
    #[cfg(target_abi = "uwp")]
    pad_poller: UwpPadPoller,
    /// The pointer in physical pixels.
    pointer: (f64, f64),
    api: horizon_client::graphics::GraphicsApi,
    settings: Settings,
    error: Option<Box<dyn std::error::Error>>,
}

/// Shows the screen until the player closes it.
pub(super) fn show(looked_in: &std::path::Path, settings: &Settings) -> Result<()> {
    // The player's language, from the strings compiled in: there are no prepared ones.
    horizon_client::lang::set(horizon_client::lang::Language::load(
        &[],
        &settings.language,
    ));
    let mut app = Missing {
        window: None,
        renderer: None,
        gui: UiResources {
            atlas: HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
                looked_in.to_path_buf(),
            ))?,
            panorama: Arc::new(horizon_client::gfx::panorama::Faces::colour([0; 4])),
            splashes: Arc::from(""),
        },
        #[cfg(not(target_abi = "uwp"))]
        screen: NoResources::new(looked_in, horizon_hooks::engine::get_the_game()),
        #[cfg(target_abi = "uwp")]
        uwp_screen: UwpSetupScreen::new(looked_in),
        #[cfg(target_abi = "uwp")]
        pad_poller: UwpPadPoller::new(),
        pointer: (0.0, 0.0),
        api: settings.horizon.effective_api(),
        settings: settings.clone(),
        error: None,
    };

    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

impl Missing {
    fn size(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height])
    }

    /// `f` over a Ui of the window's size, the cursor where the pointer is.
    #[cfg(not(target_abi = "uwp"))]
    fn with_ui<R>(
        &self,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        f: impl FnOnce(&mut horizon_client::ui_theme::Ui) -> R,
    ) -> R {
        let mut ui = horizon_client::ui_theme::Ui::new(&self.gui.atlas, batch, cursor);
        let result = f(&mut ui);
        ui.finish();
        result
    }

    fn draw(&mut self) {
        let mut batch = HudBatch::new(self.size(), self.settings.gui_scale_inputs());
        let cursor = Game::gui_metrics(self.size(), self.settings.gui_scale_inputs())
            .project(self.pointer.into());
        #[cfg(not(target_abi = "uwp"))]
        self.with_ui(&mut batch, cursor.pixel(), |ui| self.screen.draw(ui));
        #[cfg(target_abi = "uwp")]
        {
            let screen = &self.uwp_screen;
            let mut ui =
                horizon_client::ui_theme::Ui::new(&self.gui.atlas, &mut batch, cursor.pixel());
            screen.draw(&mut ui);
            ui.finish();
        }
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        match renderer.render(&loading_frame(&batch)) {
            Ok(true) => return,
            Ok(false) => {}
            Err(e) => log::warn!("Horizon: frame failed: {e}"),
        }
        // The frame was not shown (the first one often isn't): the glyphs it
        // rasterized never reached the atlas, so draw them again next frame.
        horizon_client::ui_theme::reset_atlas();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn click(&mut self, event_loop: &ActiveEventLoop) {
        let mut batch = HudBatch::new(self.size(), self.settings.gui_scale_inputs());
        let cursor = Game::gui_metrics(self.size(), self.settings.gui_scale_inputs())
            .project(self.pointer.into());
        #[cfg(not(target_abi = "uwp"))]
        match self.with_ui(&mut batch, cursor.input(), |ui| self.screen.click(ui)) {
            Some(Action::Open(address)) => packs::open_uri(address),
            Some(Action::Quit) => event_loop.exit(),
            None => {}
        }
        #[cfg(target_abi = "uwp")]
        {
            let cmd = {
                let ui =
                    horizon_client::ui_theme::Ui::new(&self.gui.atlas, &mut batch, cursor.input());
                self.uwp_screen.on_click(&ui)
            };
            if cmd == ScreenCommand::Exit {
                event_loop.exit();
            } else if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler for Missing {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[cfg(target_os = "android")]
        let previous_window = if let Some(renderer) = &mut self.renderer {
            match renderer.resume_android_surface() {
                Ok(window) if renderer.device_lost() => {
                    // This screen has no recovery on redraw. Rebuild on the active window.
                    self.renderer = None;
                    Some(window)
                }
                Ok(window) => {
                    window.request_redraw();
                    self.window = Some(window);
                    return;
                }
                Err(error) => {
                    self.error = Some(error);
                    event_loop.exit();
                    return;
                }
            }
        } else {
            None
        };
        let attributes =
            horizon_client::window::with_icon(Window::default_attributes().with_title("Horizon"))
                .with_inner_size(winit::dpi::LogicalSize::new(1040.0, 700.0));
        let create = || -> Result<Arc<Window>> {
            #[cfg(target_os = "android")]
            if let Some(window) = &previous_window {
                return Ok(window.clone());
            }
            Ok(Arc::new(event_loop.create_window(attributes.clone())?))
        };
        let made = create().and_then(|window| {
            #[cfg(windows)]
            let mut create = create;
            #[cfg(windows)]
            let window = horizon_client::gfx::RendererWindow::startup(window, &mut create);
            #[cfg(not(windows))]
            let window = window.into();
            let renderer = loading_renderer(
                window,
                false,
                Some(&self.gui.atlas),
                Some(&self.gui.panorama),
                None,
                self.api,
                false,
                horizon_client::graphics::RayTracingMode::Auto,
            )?;
            Ok((
                renderer
                    .surface_window()
                    .cloned()
                    .ok_or("missing startup window")?,
                renderer,
            ))
        });
        match made {
            Ok((window, renderer)) => {
                window.request_redraw();
                self.window = Some(window);
                self.renderer = Some(renderer);
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    #[cfg(target_os = "android")]
    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        if self.window.take().is_some()
            && let Some(renderer) = &mut self.renderer
        {
            renderer.suspend_android_surface();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone().filter(|w| w.id() == id) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
                window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x, position.y);
                #[cfg(target_abi = "uwp")]
                self.uwp_screen.set_mouse_active(true);
                window.request_redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.click(event_loop),
            #[cfg(not(target_abi = "uwp"))]
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape) =>
            {
                event_loop.exit()
            }
            #[cfg(target_abi = "uwp")]
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let text = event.text.as_deref();
                    if self.uwp_screen.on_key_press(code, text) == ScreenCommand::Exit {
                        event_loop.exit();
                    } else {
                        window.request_redraw();
                    }
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if horizon_threads::stop_requests() > 0 {
            event_loop.exit();
            return;
        }
        #[cfg(target_abi = "uwp")]
        {
            let mut needs_redraw = self.uwp_screen.poll_worker();
            for btn in self.pad_poller.poll() {
                if self.uwp_screen.on_pad_button(btn) == ScreenCommand::Exit {
                    event_loop.exit();
                    return;
                }
                needs_redraw = true;
            }
            if needs_redraw && let Some(window) = &self.window {
                window.request_redraw();
            }
            let interval = if self.uwp_screen.is_running() || self.uwp_screen.osk_open() {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(33)
            };
            event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + interval));
            return;
        }
        // Wake now and then for Ctrl+C in the console; redraws come with events.
        #[cfg(not(target_abi = "uwp"))]
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(250),
        ));
    }
}
