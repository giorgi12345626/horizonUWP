use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use smol_str::SmolStr;
use windows::ApplicationModel::Activation::IActivatedEventArgs;
use windows::ApplicationModel::Core::{
    CoreApplication, CoreApplicationView, IFrameworkView, IFrameworkViewSource,
    IFrameworkViewSource_Impl, IFrameworkView_Impl,
};
use windows::Devices::Input::{
    MouseCapabilities, MouseDevice, MouseEventArgs, PointerDeviceType,
};
use windows::Foundation::{EventHandler, TypedEventHandler};
use windows::System::VirtualKey;
use windows::UI::Core::{
    BackRequestedEventArgs, CharacterReceivedEventArgs, CoreCursor, CoreCursorType,
    CoreProcessEventsOption, CoreWindow, CoreWindowActivationState, CoreWindowEventArgs,
    KeyEventArgs, PointerEventArgs, SystemNavigationManager, VisibilityChangedEventArgs,
    WindowActivatedEventArgs, WindowSizeChangedEventArgs,
};
use windows::UI::Input::{PointerPointProperties, PointerUpdateKind};
use windows::UI::ViewManagement::{ApplicationView, ApplicationViewBoundsMode};
use windows_core::{implement, Result as WinResult, HSTRING};

use crate::dpi::{PhysicalPosition, PhysicalSize};
use crate::error::EventLoopError;
use crate::event::{
    self, DeviceEvent, ElementState, KeyEvent, Modifiers, MouseButton, MouseScrollDelta,
    StartCause, WindowEvent,
};
use crate::event_loop::{self, ControlFlow, DeviceEvents};
use crate::keyboard::{
    Key, KeyCode, KeyLocation, ModifiersKeys, ModifiersState, NamedKey, NativeKey, NativeKeyCode,
    PhysicalKey,
};
use crate::window::{CustomCursor as RootCustomCursor, CustomCursorSource, Theme};

use super::{
    DeviceId, KeyEventExtra, MonitorHandle, PlatformSpecificEventLoopAttributes, WindowId,
};

type EventCallback = Box<dyn FnMut(event::Event<()>, &event_loop::ActiveEventLoop)>;

struct RunState {
    callback: EventCallback,
    active_el: event_loop::ActiveEventLoop,
}

/// Transfers `RunState` once from the thread calling `CoreApplication::Run` to the
/// ASTA UI thread where `IFrameworkViewSource::CreateView` / `IFrameworkView::Run` executes.
/// SAFETY: `CoreApplication::Run` blocks the caller until the view exits; only one thread
/// ever accesses `RunState` at a time.
struct SendRunState(RunState);
unsafe impl Send for SendRunState {}

static PENDING_RUN: Mutex<Option<SendRunState>> = Mutex::new(None);
static LOGGED_POINTER_MOVED: AtomicBool = AtomicBool::new(false);
static LOGGED_POINTER_PRESSED: AtomicBool = AtomicBool::new(false);
static LOGGED_POINTER_RELEASED: AtomicBool = AtomicBool::new(false);
static LOGGED_POINTER_WHEEL: AtomicBool = AtomicBool::new(false);
static LOGGED_MOUSE_DELTA: AtomicBool = AtomicBool::new(false);

pub struct EventLoop<T: 'static> {
    window_target: event_loop::ActiveEventLoop,
    _marker: PhantomData<T>,
}

impl<T: 'static> EventLoop<T> {
    pub(crate) fn new(
        _attributes: &PlatformSpecificEventLoopAttributes,
    ) -> Result<Self, EventLoopError> {
        let p = ActiveEventLoop {
            control_flow: Cell::new(ControlFlow::Poll),
            exit: Cell::new(false),
            core_window: RefCell::new(None),
            mouse_device: RefCell::new(None),
            focused: Arc::new(AtomicBool::new(true)),
            visible: Arc::new(AtomicBool::new(true)),
            closed: Arc::new(AtomicBool::new(false)),
            redraw_requested: Arc::new(AtomicBool::new(true)),
            cursor_visible: Arc::new(AtomicBool::new(true)),
            cursor_grabbed: Arc::new(AtomicBool::new(false)),
            last_cursor_phys: Arc::new(Mutex::new(None)),
            window_size: Arc::new(Mutex::new((1920, 1080))),
            pending_events: Arc::new(Mutex::new(VecDeque::new())),
        };
        Ok(Self {
            window_target: event_loop::ActiveEventLoop { p, _marker: PhantomData },
            _marker: PhantomData,
        })
    }

    pub fn window_target(&self) -> &event_loop::ActiveEventLoop {
        &self.window_target
    }

    pub fn create_proxy(&self) -> EventLoopProxy<T> {
        EventLoopProxy {
            _marker: PhantomData,
        }
    }

    pub fn run<F>(mut self, event_handler: F) -> Result<(), EventLoopError>
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop),
    {
        self.run_on_demand(event_handler)
    }

    pub fn run_on_demand<F>(&mut self, mut event_handler: F) -> Result<(), EventLoopError>
    where
        F: FnMut(event::Event<T>, &event_loop::ActiveEventLoop),
    {
        // SAFETY: `CoreApplication::Run` executes synchronously on this thread and returns
        // before `event_handler` is dropped; we clear `RUN_STATE` unconditionally afterwards.
        let callback: EventCallback = unsafe {
            std::mem::transmute::<
                Box<dyn FnMut(event::Event<()>, &event_loop::ActiveEventLoop) + '_>,
                EventCallback,
            >(Box::new(move |ev: event::Event<()>, el: &event_loop::ActiveEventLoop| {
                let mapped: event::Event<T> = match ev {
                    event::Event::NewEvents(c) => event::Event::NewEvents(c),
                    event::Event::WindowEvent { window_id, event } => {
                        event::Event::WindowEvent { window_id, event }
                    }
                    event::Event::DeviceEvent { device_id, event } => {
                        event::Event::DeviceEvent { device_id, event }
                    }
                    event::Event::UserEvent(()) => return,
                    event::Event::Suspended => event::Event::Suspended,
                    event::Event::Resumed => event::Event::Resumed,
                    event::Event::AboutToWait => event::Event::AboutToWait,
                    event::Event::LoopExiting => event::Event::LoopExiting,
                    event::Event::MemoryWarning => event::Event::MemoryWarning,
                };
                event_handler(mapped, el);
            }))
        };

        let active_el = event_loop::ActiveEventLoop {
            p: ActiveEventLoop {
                control_flow: Cell::new(self.window_target.p.control_flow.get()),
                exit: Cell::new(false),
                core_window: RefCell::new(None),
                mouse_device: RefCell::new(None),
                focused: self.window_target.p.focused.clone(),
                visible: self.window_target.p.visible.clone(),
                closed: self.window_target.p.closed.clone(),
                redraw_requested: self.window_target.p.redraw_requested.clone(),
                cursor_visible: self.window_target.p.cursor_visible.clone(),
                cursor_grabbed: self.window_target.p.cursor_grabbed.clone(),
                last_cursor_phys: self.window_target.p.last_cursor_phys.clone(),
                window_size: self.window_target.p.window_size.clone(),
                pending_events: self.window_target.p.pending_events.clone(),
            },
            _marker: PhantomData,
        };

        struct ClearGuard;
        impl Drop for ClearGuard {
            fn drop(&mut self) {
                if let Ok(mut pending) = PENDING_RUN.lock() {
                    pending.take();
                }
            }
        }
        let _guard = ClearGuard;
        if let Ok(mut pending) = PENDING_RUN.lock() {
            *pending = Some(SendRunState(RunState { callback, active_el }));
        }

        let source: IFrameworkViewSource = WinitViewSource.into();
        CoreApplication::Run(&source).map_err(|_| EventLoopError::ExitFailure(1))?;
        Ok(())
    }
}

pub struct EventLoopProxy<T: 'static> {
    _marker: PhantomData<T>,
}

impl<T> EventLoopProxy<T> {
    pub fn send_event(&self, event: T) -> Result<(), event_loop::EventLoopClosed<T>> {
        Err(event_loop::EventLoopClosed(event))
    }
}

impl<T> Clone for EventLoopProxy<T> {
    fn clone(&self) -> Self {
        Self { _marker: PhantomData }
    }
}

impl<T> Unpin for EventLoopProxy<T> {}

pub(crate) enum PendingEvent {
    Window(WindowEvent),
    KeyDown {
        event: KeyEvent,
        scan_code: u32,
        is_extended: bool,
    },
    Device(DeviceEvent),
}

const BTN_LEFT: u8 = 1 << 0;
const BTN_RIGHT: u8 = 1 << 1;
const BTN_MIDDLE: u8 = 1 << 2;
const BTN_BACK: u8 = 1 << 3;
const BTN_FORWARD: u8 = 1 << 4;

const MOUSE_BUTTONS: [(u8, MouseButton); 5] = [
    (BTN_LEFT, MouseButton::Left),
    (BTN_RIGHT, MouseButton::Right),
    (BTN_MIDDLE, MouseButton::Middle),
    (BTN_BACK, MouseButton::Back),
    (BTN_FORWARD, MouseButton::Forward),
];

fn sync_mouse_buttons(
    q: &mut VecDeque<PendingEvent>,
    pressed_buttons: &AtomicU8,
    props: &PointerPointProperties,
) {
    let mut mask: u8 = 0;
    if props.IsLeftButtonPressed().unwrap_or(false) {
        mask |= BTN_LEFT;
    }
    if props.IsRightButtonPressed().unwrap_or(false) {
        mask |= BTN_RIGHT;
    }
    if props.IsMiddleButtonPressed().unwrap_or(false) {
        mask |= BTN_MIDDLE;
    }
    if props.IsXButton1Pressed().unwrap_or(false) {
        mask |= BTN_BACK;
    }
    if props.IsXButton2Pressed().unwrap_or(false) {
        mask |= BTN_FORWARD;
    }

    let kind = props.PointerUpdateKind().ok();
    let pressed_kind = match kind {
        Some(PointerUpdateKind::LeftButtonPressed) => Some((BTN_LEFT, MouseButton::Left)),
        Some(PointerUpdateKind::RightButtonPressed) => Some((BTN_RIGHT, MouseButton::Right)),
        Some(PointerUpdateKind::MiddleButtonPressed) => Some((BTN_MIDDLE, MouseButton::Middle)),
        Some(PointerUpdateKind::XButton1Pressed) => Some((BTN_BACK, MouseButton::Back)),
        Some(PointerUpdateKind::XButton2Pressed) => Some((BTN_FORWARD, MouseButton::Forward)),
        _ => None,
    };
    if let Some((bit, _)) = pressed_kind {
        mask |= bit;
    }
    match kind {
        Some(PointerUpdateKind::LeftButtonReleased) => mask &= !BTN_LEFT,
        Some(PointerUpdateKind::RightButtonReleased) => mask &= !BTN_RIGHT,
        Some(PointerUpdateKind::MiddleButtonReleased) => mask &= !BTN_MIDDLE,
        Some(PointerUpdateKind::XButton1Released) => mask &= !BTN_BACK,
        Some(PointerUpdateKind::XButton2Released) => mask &= !BTN_FORWARD,
        _ => {}
    }

    let mut prev = pressed_buttons.load(Ordering::Relaxed);
    if let Some((bit, button)) = pressed_kind {
        if (prev & bit) != 0 {
            q.push_back(PendingEvent::Window(WindowEvent::MouseInput {
                device_id: crate::event::DeviceId(DeviceId),
                state: ElementState::Released,
                button,
            }));
            prev &= !bit;
        }
    }

    for &(bit, button) in &MOUSE_BUTTONS {
        let was_down = (prev & bit) != 0;
        let is_down = (mask & bit) != 0;
        if is_down && !was_down {
            q.push_back(PendingEvent::Window(WindowEvent::MouseInput {
                device_id: crate::event::DeviceId(DeviceId),
                state: ElementState::Pressed,
                button,
            }));
        } else if !is_down && was_down {
            q.push_back(PendingEvent::Window(WindowEvent::MouseInput {
                device_id: crate::event::DeviceId(DeviceId),
                state: ElementState::Released,
                button,
            }));
        }
    }

    pressed_buttons.store(mask, Ordering::Relaxed);
}

fn release_all_mouse_buttons(q: &mut VecDeque<PendingEvent>, pressed_buttons: &AtomicU8) {
    let prev = pressed_buttons.swap(0, Ordering::Relaxed);
    if prev == 0 {
        return;
    }
    for &(bit, button) in &MOUSE_BUTTONS {
        if (prev & bit) != 0 {
            q.push_back(PendingEvent::Window(WindowEvent::MouseInput {
                device_id: crate::event::DeviceId(DeviceId),
                state: ElementState::Released,
                button,
            }));
        }
    }
}

#[derive(Default, Clone, Copy)]
struct ModifierTracker {
    pressed_mods: ModifiersKeys,
}

impl ModifierTracker {
    fn update(&mut self, code: KeyCode, pressed: bool) -> Option<Modifiers> {
        let flag = match code {
            KeyCode::ShiftLeft => ModifiersKeys::LSHIFT,
            KeyCode::ShiftRight => ModifiersKeys::RSHIFT,
            KeyCode::ControlLeft => ModifiersKeys::LCONTROL,
            KeyCode::ControlRight => ModifiersKeys::RCONTROL,
            KeyCode::AltLeft => ModifiersKeys::LALT,
            KeyCode::AltRight => ModifiersKeys::RALT,
            KeyCode::SuperLeft => ModifiersKeys::LSUPER,
            KeyCode::SuperRight => ModifiersKeys::RSUPER,
            _ => return None,
        };
        let before = self.pressed_mods;
        self.pressed_mods.set(flag, pressed);
        if self.pressed_mods == before {
            return None;
        }
        Some(self.to_modifiers())
    }

    fn clear(&mut self) -> Option<Modifiers> {
        if self.pressed_mods.is_empty() {
            return None;
        }
        self.pressed_mods = ModifiersKeys::empty();
        Some(self.to_modifiers())
    }

    fn to_modifiers(&self) -> Modifiers {
        let mut state = ModifiersState::empty();
        if self
            .pressed_mods
            .intersects(ModifiersKeys::LSHIFT | ModifiersKeys::RSHIFT)
        {
            state.insert(ModifiersState::SHIFT);
        }
        if self
            .pressed_mods
            .intersects(ModifiersKeys::LCONTROL | ModifiersKeys::RCONTROL)
        {
            state.insert(ModifiersState::CONTROL);
        }
        if self
            .pressed_mods
            .intersects(ModifiersKeys::LALT | ModifiersKeys::RALT)
        {
            state.insert(ModifiersState::ALT);
        }
        if self
            .pressed_mods
            .intersects(ModifiersKeys::LSUPER | ModifiersKeys::RSUPER)
        {
            state.insert(ModifiersState::SUPER);
        }
        Modifiers {
            state,
            pressed_mods: self.pressed_mods,
        }
    }
}

pub struct ActiveEventLoop {
    control_flow: Cell<ControlFlow>,
    exit: Cell<bool>,
    pub(crate) core_window: RefCell<Option<CoreWindow>>,
    pub(crate) mouse_device: RefCell<Option<MouseDevice>>,
    pub(crate) focused: Arc<AtomicBool>,
    pub(crate) visible: Arc<AtomicBool>,
    pub(crate) closed: Arc<AtomicBool>,
    pub(crate) redraw_requested: Arc<AtomicBool>,
    pub(crate) cursor_visible: Arc<AtomicBool>,
    pub(crate) cursor_grabbed: Arc<AtomicBool>,
    pub(crate) last_cursor_phys: Arc<Mutex<Option<(f64, f64)>>>,
    pub(crate) window_size: Arc<Mutex<(u32, u32)>>,
    pub(crate) pending_events: Arc<Mutex<VecDeque<PendingEvent>>>,
}

impl ActiveEventLoop {
    pub fn create_custom_cursor(&self, _source: CustomCursorSource) -> RootCustomCursor {
        RootCustomCursor { inner: super::PlatformCustomCursor }
    }

    pub fn primary_monitor(&self) -> Option<MonitorHandle> {
        Some(MonitorHandle::current())
    }

    pub fn available_monitors(&self) -> VecDeque<MonitorHandle> {
        let mut v = VecDeque::with_capacity(1);
        v.push_back(MonitorHandle::current());
        v
    }

    #[inline]
    pub fn listen_device_events(&self, _allowed: DeviceEvents) {}

    #[cfg(feature = "rwh_05")]
    #[inline]
    pub fn raw_display_handle_rwh_05(&self) -> rwh_05::RawDisplayHandle {
        rwh_05::RawDisplayHandle::Windows(rwh_05::WindowsDisplayHandle::empty())
    }

    #[inline]
    pub fn system_theme(&self) -> Option<Theme> {
        Some(Theme::Dark)
    }

    #[cfg(feature = "rwh_06")]
    #[inline]
    pub fn raw_display_handle_rwh_06(
        &self,
    ) -> Result<rwh_06::RawDisplayHandle, rwh_06::HandleError> {
        Ok(rwh_06::RawDisplayHandle::Windows(rwh_06::WindowsDisplayHandle::new()))
    }

    pub fn set_control_flow(&self, control_flow: ControlFlow) {
        self.control_flow.set(control_flow)
    }

    pub fn control_flow(&self) -> ControlFlow {
        self.control_flow.get()
    }

    pub(crate) fn exit(&self) {
        self.exit.set(true);
    }

    pub(crate) fn exiting(&self) -> bool {
        self.exit.get()
    }

    pub(crate) fn owned_display_handle(&self) -> OwnedDisplayHandle {
        OwnedDisplayHandle
    }
}

#[derive(Clone)]
pub(crate) struct OwnedDisplayHandle;

impl OwnedDisplayHandle {
    #[cfg(feature = "rwh_05")]
    #[inline]
    pub fn raw_display_handle_rwh_05(&self) -> rwh_05::RawDisplayHandle {
        rwh_05::WindowsDisplayHandle::empty().into()
    }

    #[cfg(feature = "rwh_06")]
    #[inline]
    pub fn raw_display_handle_rwh_06(
        &self,
    ) -> Result<rwh_06::RawDisplayHandle, rwh_06::HandleError> {
        Ok(rwh_06::WindowsDisplayHandle::new().into())
    }
}

#[implement(IFrameworkViewSource)]
struct WinitViewSource;

impl IFrameworkViewSource_Impl for WinitViewSource_Impl {
    fn CreateView(&self) -> WinResult<IFrameworkView> {
        let taken = PENDING_RUN
            .lock()
            .ok()
            .and_then(|mut p| p.take())
            .map(|s| s.0);
        Ok(WinitView {
            state: RefCell::new(taken),
        }
        .into())
    }
}

#[implement(IFrameworkView)]
struct WinitView {
    state: RefCell<Option<RunState>>,
}

impl IFrameworkView_Impl for WinitView_Impl {
    fn Initialize(&self, application_view: windows_core::Ref<'_, CoreApplicationView>) -> WinResult<()> {
        if let Some(view) = application_view.as_ref() {
            view.Activated(&TypedEventHandler::<CoreApplicationView, IActivatedEventArgs>::new(
                |_, _| {
                    if let Ok(win) = CoreWindow::GetForCurrentThread() {
                        let _ = win.Activate();
                    }
                    Ok(())
                },
            ))?;
        }
        Ok(())
    }

    fn SetWindow(&self, window: windows_core::Ref<'_, CoreWindow>) -> WinResult<()> {
        let Some(win) = window.as_ref() else {
            return Ok(());
        };
        let (
            focused,
            visible,
            closed,
            cursor_visible,
            cursor_grabbed,
            last_cursor_phys,
            window_size,
            pending,
        ) = {
            let mut guard = self.state.borrow_mut();
            let state = guard.as_mut().expect("winit UWP RunState missing in SetWindow");
            *state.active_el.p.core_window.borrow_mut() = Some(win.clone());
            (
                state.active_el.p.focused.clone(),
                state.active_el.p.visible.clone(),
                state.active_el.p.closed.clone(),
                state.active_el.p.cursor_visible.clone(),
                state.active_el.p.cursor_grabbed.clone(),
                state.active_el.p.last_cursor_phys.clone(),
                state.active_el.p.window_size.clone(),
                state.active_el.p.pending_events.clone(),
            )
        };

        if let Ok(view) = ApplicationView::GetForCurrentView() {
            let _ = view.SetDesiredBoundsMode(ApplicationViewBoundsMode::UseCoreWindow);
        }
        if let Ok(cursor) = CoreCursor::CreateCursor(CoreCursorType::Arrow, 0) {
            let _ = win.SetPointerCursor(&cursor);
        }
        if let Ok(nav) = SystemNavigationManager::GetForCurrentView() {
            let _ = nav.BackRequested(&EventHandler::<BackRequestedEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        let _ = a.SetHandled(true);
                    }
                    Ok(())
                },
            ));
        }

        let modifiers = Arc::new(Mutex::new(ModifierTracker::default()));
        let pressed_buttons = Arc::new(AtomicU8::new(0));

        {
            let closed = closed.clone();
            let pending = pending.clone();
            win.Closed(&TypedEventHandler::<CoreWindow, CoreWindowEventArgs>::new(
                move |_, _| {
                    closed.store(true, Ordering::Relaxed);
                    if let Ok(mut q) = pending.lock() {
                        q.push_back(PendingEvent::Window(WindowEvent::CloseRequested));
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let visible = visible.clone();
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
        }
        {
            let pending = pending.clone();
            let window_size = window_size.clone();
            win.SizeChanged(&TypedEventHandler::<CoreWindow, WindowSizeChangedEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        if let Ok(sz) = a.Size() {
                            let scale = super::window::refresh_scale();
                            let w = ((sz.Width as f64 * scale).round().max(1.0)) as u32;
                            let h = ((sz.Height as f64 * scale).round().max(1.0)) as u32;
                            if let Ok(mut ws) = window_size.lock() {
                                *ws = (w, h);
                            }
                            if let Ok(mut q) = pending.lock() {
                                q.push_back(PendingEvent::Window(WindowEvent::Resized(
                                    PhysicalSize::new(w, h),
                                )));
                            }
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let focused = focused.clone();
            let pending = pending.clone();
            let modifiers = modifiers.clone();
            let pressed_buttons = pressed_buttons.clone();
            win.Activated(&TypedEventHandler::<CoreWindow, WindowActivatedEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        let is_focused = a.WindowActivationState().ok()
                            != Some(CoreWindowActivationState::Deactivated);
                        focused.store(is_focused, Ordering::Relaxed);
                        let cleared_mods = if !is_focused {
                            modifiers.lock().ok().and_then(|mut m| m.clear())
                        } else {
                            None
                        };
                        if let Ok(mut q) = pending.lock() {
                            if !is_focused {
                                release_all_mouse_buttons(&mut q, &pressed_buttons);
                            }
                            if let Some(mods) = cleared_mods {
                                q.push_back(PendingEvent::Window(
                                    WindowEvent::ModifiersChanged(mods),
                                ));
                            }
                            q.push_back(PendingEvent::Window(WindowEvent::Focused(is_focused)));
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let pending = pending.clone();
            let modifiers = modifiers.clone();
            win.KeyDown(&TypedEventHandler::<CoreWindow, KeyEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        if let Ok(vk) = a.VirtualKey() {
                            if is_uwp_gamepad_virtual_key(vk) {
                                return Ok(());
                            }
                            let status = a.KeyStatus().ok();
                            let scan_code = status.as_ref().map(|k| k.ScanCode).unwrap_or(0);
                            let is_extended =
                                status.as_ref().map(|k| k.IsExtendedKey).unwrap_or(false);
                            let repeat = status.as_ref().map(|k| k.WasKeyDown).unwrap_or(false);
                            let event = make_key_event(
                                vk,
                                scan_code,
                                is_extended,
                                ElementState::Pressed,
                                repeat,
                            );
                            let mods_change = match event.physical_key {
                                PhysicalKey::Code(code) => {
                                    modifiers.lock().ok().and_then(|mut m| m.update(code, true))
                                }
                                _ => None,
                            };
                            if let Ok(mut q) = pending.lock() {
                                if let Some(mods) = mods_change {
                                    q.push_back(PendingEvent::Window(
                                        WindowEvent::ModifiersChanged(mods),
                                    ));
                                }
                                q.push_back(PendingEvent::KeyDown {
                                    event,
                                    scan_code,
                                    is_extended,
                                });
                            }
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let pending = pending.clone();
            let modifiers = modifiers.clone();
            win.KeyUp(&TypedEventHandler::<CoreWindow, KeyEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        if let Ok(vk) = a.VirtualKey() {
                            if is_uwp_gamepad_virtual_key(vk) {
                                return Ok(());
                            }
                            let status = a.KeyStatus().ok();
                            let scan_code = status.as_ref().map(|k| k.ScanCode).unwrap_or(0);
                            let is_extended =
                                status.as_ref().map(|k| k.IsExtendedKey).unwrap_or(false);
                            let event = make_key_event(
                                vk,
                                scan_code,
                                is_extended,
                                ElementState::Released,
                                false,
                            );
                            let mods_change = match event.physical_key {
                                PhysicalKey::Code(code) => {
                                    modifiers.lock().ok().and_then(|mut m| m.update(code, false))
                                }
                                _ => None,
                            };
                            if let Ok(mut q) = pending.lock() {
                                if let Some(mods) = mods_change {
                                    q.push_back(PendingEvent::Window(
                                        WindowEvent::ModifiersChanged(mods),
                                    ));
                                }
                                q.push_back(PendingEvent::Window(WindowEvent::KeyboardInput {
                                    device_id: crate::event::DeviceId(DeviceId),
                                    event,
                                    is_synthetic: false,
                                }));
                            }
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let pending = pending.clone();
            let _ = win.PointerEntered(&TypedEventHandler::<CoreWindow, PointerEventArgs>::new(
                move |_, _| {
                    if let Ok(mut q) = pending.lock() {
                        q.push_back(PendingEvent::Window(WindowEvent::CursorEntered {
                            device_id: crate::event::DeviceId(DeviceId),
                        }));
                    }
                    Ok(())
                },
            ));
        }
        {
            let pending = pending.clone();
            let _ = win.PointerExited(&TypedEventHandler::<CoreWindow, PointerEventArgs>::new(
                move |_, _| {
                    if let Ok(mut q) = pending.lock() {
                        q.push_back(PendingEvent::Window(WindowEvent::CursorLeft {
                            device_id: crate::event::DeviceId(DeviceId),
                        }));
                    }
                    Ok(())
                },
            ));
        }
        {
            let pending = pending.clone();
            let cursor_visible = cursor_visible.clone();
            let cursor_grabbed = cursor_grabbed.clone();
            let last_cursor_phys = last_cursor_phys.clone();
            let pressed_buttons = pressed_buttons.clone();
            win.PointerMoved(&TypedEventHandler::<CoreWindow, PointerEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        if let Ok(pt) = a.CurrentPoint() {
                            let dev_type = pt
                                .PointerDevice()
                                .and_then(|d| d.PointerDeviceType())
                                .ok();
                            if dev_type == Some(PointerDeviceType::Touch) {
                                return Ok(());
                            }
                            // Sync chorded mouse button transitions (e.g. pressing/releasing a
                            // second button while another is held) BEFORE skipping grabbed 3D
                            // cursor motion or sub-pixel jitter.
                            if let Ok(props) = pt.Properties() {
                                if let Ok(mut q) = pending.lock() {
                                    sync_mouse_buttons(&mut q, &pressed_buttons, &props);
                                }
                            }
                            // While the pointer is grabbed for 3D look or hidden
                            // (`SetPointerCursor(None)` relative mode), motion comes strictly
                            // from MouseDevice::MouseMoved; ignore stale CoreWindow
                            // PointerMoved echoes (including warps and chorded drags).
                            if cursor_grabbed.load(Ordering::Relaxed)
                                || !cursor_visible.load(Ordering::Relaxed)
                            {
                                return Ok(());
                            }
                            if let Ok(pos) = pt.Position() {
                                let scale = super::window::current_scale();
                                let phys_x = pos.X as f64 * scale;
                                let phys_y = pos.Y as f64 * scale;
                                if let Ok(mut last) = last_cursor_phys.lock() {
                                    if let Some((lx, ly)) = *last {
                                        if (phys_x - lx).abs() < 0.25 && (phys_y - ly).abs() < 0.25
                                        {
                                            return Ok(());
                                        }
                                    }
                                    *last = Some((phys_x, phys_y));
                                }
                                if !LOGGED_POINTER_MOVED.load(Ordering::Relaxed)
                                    && !LOGGED_POINTER_MOVED.swap(true, Ordering::Relaxed)
                                {
                                    log::info!(
                                        "winit-uwp: first PointerMoved (device={dev_type:?}, dip=({:.1}, {:.1}), phys=({:.1}, {:.1}), scale={:.2})",
                                        pos.X,
                                        pos.Y,
                                        phys_x,
                                        phys_y,
                                        scale
                                    );
                                }
                                if let Ok(mut q) = pending.lock() {
                                    q.push_back(PendingEvent::Window(WindowEvent::CursorMoved {
                                        device_id: crate::event::DeviceId(DeviceId),
                                        position: PhysicalPosition::new(phys_x, phys_y),
                                    }));
                                }
                            }
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let pending = pending.clone();
            let cursor_visible = cursor_visible.clone();
            let cursor_grabbed = cursor_grabbed.clone();
            let last_cursor_phys = last_cursor_phys.clone();
            let pressed_buttons = pressed_buttons.clone();
            win.PointerPressed(&TypedEventHandler::<CoreWindow, PointerEventArgs>::new(
                move |_, args| {
                    let pt = args.as_ref().and_then(|a| a.CurrentPoint().ok());
                    let dev_type = pt
                        .as_ref()
                        .and_then(|p| p.PointerDevice().ok())
                        .and_then(|d| d.PointerDeviceType().ok());
                    if dev_type == Some(PointerDeviceType::Touch) {
                        return Ok(());
                    }
                    let pos = pt.as_ref().and_then(|p| p.Position().ok());
                    let props = pt.as_ref().and_then(|p| p.Properties().ok());
                    let logged_button = props
                        .as_ref()
                        .map(|props| match props.PointerUpdateKind().ok() {
                            Some(PointerUpdateKind::LeftButtonPressed) => MouseButton::Left,
                            Some(PointerUpdateKind::RightButtonPressed) => MouseButton::Right,
                            Some(PointerUpdateKind::MiddleButtonPressed) => MouseButton::Middle,
                            Some(PointerUpdateKind::XButton1Pressed) => MouseButton::Back,
                            Some(PointerUpdateKind::XButton2Pressed) => MouseButton::Forward,
                            _ => {
                                if props.IsRightButtonPressed().unwrap_or(false) {
                                    MouseButton::Right
                                } else if props.IsMiddleButtonPressed().unwrap_or(false) {
                                    MouseButton::Middle
                                } else {
                                    MouseButton::Left
                                }
                            }
                        })
                        .unwrap_or(MouseButton::Left);
                    if !LOGGED_POINTER_PRESSED.load(Ordering::Relaxed)
                        && !LOGGED_POINTER_PRESSED.swap(true, Ordering::Relaxed)
                    {
                        log::info!(
                            "winit-uwp: first PointerPressed (device={dev_type:?}, button={logged_button:?}, dip={:?})",
                            pos.map(|p| (p.X, p.Y))
                        );
                    }
                    if let Ok(mut q) = pending.lock() {
                        if cursor_visible.load(Ordering::Relaxed)
                            && !cursor_grabbed.load(Ordering::Relaxed)
                        {
                            if let Some(pos) = pos {
                                let scale = super::window::current_scale();
                                let phys_x = pos.X as f64 * scale;
                                let phys_y = pos.Y as f64 * scale;
                                if let Ok(mut last) = last_cursor_phys.lock() {
                                    *last = Some((phys_x, phys_y));
                                }
                                q.push_back(PendingEvent::Window(WindowEvent::CursorMoved {
                                    device_id: crate::event::DeviceId(DeviceId),
                                    position: PhysicalPosition::new(phys_x, phys_y),
                                }));
                            }
                        }
                        if let Some(props) = props.as_ref() {
                            sync_mouse_buttons(&mut q, &pressed_buttons, props);
                        } else {
                            let prev = pressed_buttons.load(Ordering::Relaxed);
                            if (prev & BTN_LEFT) != 0 {
                                q.push_back(PendingEvent::Window(WindowEvent::MouseInput {
                                    device_id: crate::event::DeviceId(DeviceId),
                                    state: ElementState::Released,
                                    button: MouseButton::Left,
                                }));
                            }
                            q.push_back(PendingEvent::Window(WindowEvent::MouseInput {
                                device_id: crate::event::DeviceId(DeviceId),
                                state: ElementState::Pressed,
                                button: MouseButton::Left,
                            }));
                            pressed_buttons.store(prev | BTN_LEFT, Ordering::Relaxed);
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let pending = pending.clone();
            let pressed_buttons = pressed_buttons.clone();
            win.PointerReleased(&TypedEventHandler::<CoreWindow, PointerEventArgs>::new(
                move |_, args| {
                    let pt = args.as_ref().and_then(|a| a.CurrentPoint().ok());
                    let dev_type = pt
                        .as_ref()
                        .and_then(|p| p.PointerDevice().ok())
                        .and_then(|d| d.PointerDeviceType().ok());
                    if dev_type == Some(PointerDeviceType::Touch) {
                        return Ok(());
                    }
                    let props = pt.as_ref().and_then(|p| p.Properties().ok());
                    let logged_button = props
                        .as_ref()
                        .and_then(|props| props.PointerUpdateKind().ok())
                        .map(|kind| match kind {
                            PointerUpdateKind::LeftButtonReleased => MouseButton::Left,
                            PointerUpdateKind::RightButtonReleased => MouseButton::Right,
                            PointerUpdateKind::MiddleButtonReleased => MouseButton::Middle,
                            PointerUpdateKind::XButton1Released => MouseButton::Back,
                            PointerUpdateKind::XButton2Released => MouseButton::Forward,
                            _ => MouseButton::Left,
                        })
                        .unwrap_or(MouseButton::Left);
                    if !LOGGED_POINTER_RELEASED.load(Ordering::Relaxed)
                        && !LOGGED_POINTER_RELEASED.swap(true, Ordering::Relaxed)
                    {
                        log::info!(
                            "winit-uwp: first PointerReleased (device={dev_type:?}, button={logged_button:?})"
                        );
                    }
                    if let Ok(mut q) = pending.lock() {
                        if let Some(props) = props.as_ref() {
                            sync_mouse_buttons(&mut q, &pressed_buttons, props);
                        } else {
                            release_all_mouse_buttons(&mut q, &pressed_buttons);
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let pending = pending.clone();
            let pressed_buttons = pressed_buttons.clone();
            let _ = win.PointerCaptureLost(&TypedEventHandler::<CoreWindow, PointerEventArgs>::new(
                move |_, args| {
                    let dev_type = args
                        .as_ref()
                        .and_then(|a| a.CurrentPoint().ok())
                        .and_then(|p| p.PointerDevice().ok())
                        .and_then(|d| d.PointerDeviceType().ok());
                    if dev_type == Some(PointerDeviceType::Touch) {
                        return Ok(());
                    }
                    if let Ok(mut q) = pending.lock() {
                        release_all_mouse_buttons(&mut q, &pressed_buttons);
                    }
                    Ok(())
                },
            ));
        }
        {
            let pending = pending.clone();
            win.PointerWheelChanged(&TypedEventHandler::<CoreWindow, PointerEventArgs>::new(
                move |_, args| {
                    if let Some(a) = args.as_ref() {
                        if let Ok(pt) = a.CurrentPoint() {
                            let dev_type = pt
                                .PointerDevice()
                                .and_then(|d| d.PointerDeviceType())
                                .ok();
                            if dev_type == Some(PointerDeviceType::Touch) {
                                return Ok(());
                            }
                            if let Ok(props) = pt.Properties() {
                                if let Ok(delta) = props.MouseWheelDelta() {
                                    if delta == 0 {
                                        return Ok(());
                                    }
                                    let lines = delta as f32 / 120.0;
                                    let horiz = props.IsHorizontalMouseWheel().unwrap_or(false);
                                    if !LOGGED_POINTER_WHEEL.load(Ordering::Relaxed)
                                        && !LOGGED_POINTER_WHEEL.swap(true, Ordering::Relaxed)
                                    {
                                        log::info!(
                                            "winit-uwp: first PointerWheelChanged (device={dev_type:?}, delta={delta}, horiz={horiz})"
                                        );
                                    }
                                    let scroll = if horiz {
                                        MouseScrollDelta::LineDelta(lines, 0.0)
                                    } else {
                                        MouseScrollDelta::LineDelta(0.0, lines)
                                    };
                                    if let Ok(mut q) = pending.lock() {
                                        q.push_back(PendingEvent::Window(
                                            WindowEvent::MouseWheel {
                                                device_id: crate::event::DeviceId(DeviceId),
                                                delta: scroll,
                                                phase: event::TouchPhase::Moved,
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                },
            ))?;
        }
        {
            let pending = pending.clone();
            let _ = win.CharacterReceived(&TypedEventHandler::<
                CoreWindow,
                CharacterReceivedEventArgs,
            >::new(move |_, args| {
                if let Some(a) = args.as_ref() {
                    if let Ok(code) = a.KeyCode() {
                        if let Some(ch) = char::from_u32(code) {
                            if !ch.is_control() {
                                let mut buf = [0u8; 4];
                                let s = SmolStr::new(ch.encode_utf8(&mut buf));
                                let key = Key::Character(s.clone());
                                let char_status = a.KeyStatus().ok();
                                let char_scan =
                                    char_status.as_ref().map(|k| k.ScanCode).unwrap_or(0);
                                let char_ext = char_status
                                    .as_ref()
                                    .map(|k| k.IsExtendedKey)
                                    .unwrap_or(false);
                                if let Ok(mut q) = pending.lock() {
                                    let mut coalesced = false;
                                    if char_scan != 0 {
                                        for pending_ev in q.iter_mut().rev() {
                                            if let PendingEvent::KeyDown {
                                                event,
                                                scan_code,
                                                is_extended,
                                            } = pending_ev
                                            {
                                                if *scan_code == char_scan
                                                    && *is_extended == char_ext
                                                    && event.text.is_none()
                                                {
                                                    event.text = Some(s.clone());
                                                    event
                                                        .platform_specific
                                                        .text_with_all_modifiers = Some(s.clone());
                                                    if matches!(
                                                        event.logical_key,
                                                        Key::Unidentified(_)
                                                    ) {
                                                        event.logical_key = key.clone();
                                                        event
                                                            .platform_specific
                                                            .key_without_modifiers = key.clone();
                                                    }
                                                    coalesced = true;
                                                    break;
                                                }
                                            }
                                        }
                                    } else {
                                        for pending_ev in q.iter_mut().rev() {
                                            if let PendingEvent::KeyDown { event, .. } = pending_ev
                                            {
                                                if event.text.is_none() {
                                                    event.text = Some(s.clone());
                                                    event
                                                        .platform_specific
                                                        .text_with_all_modifiers = Some(s.clone());
                                                    if matches!(
                                                        event.logical_key,
                                                        Key::Unidentified(_)
                                                    ) {
                                                        event.logical_key = key.clone();
                                                        event
                                                            .platform_specific
                                                            .key_without_modifiers = key.clone();
                                                    }
                                                    coalesced = true;
                                                }
                                                break;
                                            }
                                        }
                                    }
                                    if !coalesced {
                                        q.push_back(PendingEvent::Window(
                                            WindowEvent::KeyboardInput {
                                                device_id: crate::event::DeviceId(DeviceId),
                                                event: KeyEvent {
                                                    physical_key: PhysicalKey::Unidentified(
                                                        NativeKeyCode::Unidentified,
                                                    ),
                                                    logical_key: key.clone(),
                                                    text: Some(s.clone()),
                                                    location: KeyLocation::Standard,
                                                    state: ElementState::Pressed,
                                                    repeat: false,
                                                    platform_specific: KeyEventExtra {
                                                        key_without_modifiers: key,
                                                        text_with_all_modifiers: Some(s),
                                                    },
                                                },
                                                is_synthetic: false,
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(())
            }));
        }

        Ok(())
    }

    fn Load(&self, _entry_point: &HSTRING) -> WinResult<()> {
        Ok(())
    }

    fn Run(&self) -> WinResult<()> {
        let (
            win,
            focused,
            closed,
            redraw,
            cursor_visible,
            cursor_grabbed,
            last_cursor_phys,
            window_size,
            pending,
        ) = {
            let guard = self.state.borrow();
            let state = guard.as_ref().expect("winit UWP RunState missing in Run");
            let win = state.active_el.p.core_window.borrow().clone();
            (
                win,
                state.active_el.p.focused.clone(),
                state.active_el.p.closed.clone(),
                state.active_el.p.redraw_requested.clone(),
                state.active_el.p.cursor_visible.clone(),
                state.active_el.p.cursor_grabbed.clone(),
                state.active_el.p.last_cursor_phys.clone(),
                state.active_el.p.window_size.clone(),
                state.active_el.p.pending_events.clone(),
            )
        };
        let Some(win) = win else {
            return Ok(());
        };
        let activate_res = win.Activate();
        let cursor_res = CoreCursor::CreateCursor(CoreCursorType::Arrow, 0)
            .and_then(|c| win.SetPointerCursor(&c));
        let mouse_present = MouseCapabilities::new().and_then(|c| c.MousePresent());
        let scale = super::window::refresh_scale();
        log::info!(
            "winit-uwp: CoreWindow activated (activate={:?}, set_cursor={:?}, mouse_present={:?}, scale={:.2})",
            activate_res.as_ref().map(|_| ()),
            cursor_res.as_ref().map(|_| ()),
            mouse_present,
            scale
        );

        // Subscribe to MouseDevice strictly after CoreWindow::Activate() and retain
        // the COM object for the full lifetime of ActiveEventLoop so MouseMoved stays active.
        match MouseDevice::GetForCurrentView() {
            Ok(mouse) => {
                let pending_mouse = pending.clone();
                let focused_mouse = focused.clone();
                let cursor_visible_mouse = cursor_visible.clone();
                let cursor_grabbed_mouse = cursor_grabbed.clone();
                let last_cursor_mouse = last_cursor_phys.clone();
                let window_size_mouse = window_size.clone();
                let sub_res = mouse.MouseMoved(&TypedEventHandler::<MouseDevice, MouseEventArgs>::new(
                    move |_, args| {
                        if let Some(a) = args.as_ref() {
                            if let Ok(delta) = a.MouseDelta() {
                                if delta.X != 0 || delta.Y != 0 {
                                    if !LOGGED_MOUSE_DELTA.load(Ordering::Relaxed)
                                        && !LOGGED_MOUSE_DELTA.swap(true, Ordering::Relaxed)
                                    {
                                        log::info!(
                                            "winit-uwp: first MouseDevice::MouseMoved (delta=({}, {}))",
                                            delta.X,
                                            delta.Y
                                        );
                                    }
                                    if focused_mouse.load(Ordering::Relaxed)
                                        && !cursor_grabbed_mouse.load(Ordering::Relaxed)
                                        && !cursor_visible_mouse.load(Ordering::Relaxed)
                                    {
                                        let (w, h) = window_size_mouse
                                            .lock()
                                            .map(|g| *g)
                                            .unwrap_or((0, 0));
                                        if w > 0 && h > 0 {
                                            let scale = super::window::cached_scale_or_one();
                                            let max_x = (w - 1) as f64;
                                            let max_y = (h - 1) as f64;
                                            let (nx, ny) =
                                                if let Ok(mut last) = last_cursor_mouse.lock() {
                                                    let (cx, cy) = last.unwrap_or((
                                                        w as f64 / 2.0,
                                                        h as f64 / 2.0,
                                                    ));
                                                    let nx = (cx + delta.X as f64 * scale)
                                                        .clamp(0.0, max_x);
                                                    let ny = (cy + delta.Y as f64 * scale)
                                                        .clamp(0.0, max_y);
                                                    *last = Some((nx, ny));
                                                    (nx, ny)
                                                } else {
                                                    return Ok(());
                                                };
                                            if let Ok(mut q) = pending_mouse.lock() {
                                                q.push_back(PendingEvent::Window(
                                                    WindowEvent::CursorMoved {
                                                        device_id: crate::event::DeviceId(DeviceId),
                                                        position: PhysicalPosition::new(nx, ny),
                                                    },
                                                ));
                                            }
                                        }
                                    } else if let Ok(mut q) = pending_mouse.lock() {
                                        q.push_back(PendingEvent::Device(
                                            DeviceEvent::MouseMotion {
                                                delta: (delta.X as f64, delta.Y as f64),
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                        Ok(())
                    },
                ));
                log::info!(
                    "winit-uwp: MouseDevice::GetForCurrentView() ok, MouseMoved subscribe={:?}",
                    sub_res.as_ref().map(|_| ())
                );
                if let Some(state) = self.state.borrow().as_ref() {
                    *state.active_el.p.mouse_device.borrow_mut() = Some(mouse);
                }
            }
            Err(e) => {
                log::warn!("winit-uwp: MouseDevice::GetForCurrentView() failed: {e:?}");
            }
        }

        let dispatcher = win.Dispatcher()?;
        let window_id = crate::window::WindowId(WindowId::main());

        if let Some(state) = self.state.borrow_mut().as_mut() {
            (state.callback)(event::Event::NewEvents(StartCause::Init), &state.active_el);
            (state.callback)(event::Event::Resumed, &state.active_el);
        }

        while !closed.load(Ordering::Relaxed) {
            let _ = dispatcher.ProcessEvents(CoreProcessEventsOption::ProcessAllIfPresent);
            let exiting = {
                let mut guard = self.state.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    break;
                };
                if state.active_el.p.exiting() {
                    true
                } else {
                    (state.callback)(event::Event::NewEvents(StartCause::Poll), &state.active_el);
                    loop {
                        let next = pending.lock().ok().and_then(|mut q| q.pop_front());
                        let Some(ev) = next else { break };
                        match ev {
                            PendingEvent::Window(event) => {
                                (state.callback)(
                                    event::Event::WindowEvent { window_id, event },
                                    &state.active_el,
                                );
                            }
                            PendingEvent::KeyDown { event, .. } => {
                                (state.callback)(
                                    event::Event::WindowEvent {
                                        window_id,
                                        event: WindowEvent::KeyboardInput {
                                            device_id: crate::event::DeviceId(DeviceId),
                                            event,
                                            is_synthetic: false,
                                        },
                                    },
                                    &state.active_el,
                                );
                            }
                            PendingEvent::Device(event) => {
                                (state.callback)(
                                    event::Event::DeviceEvent {
                                        device_id: crate::event::DeviceId(DeviceId),
                                        event,
                                    },
                                    &state.active_el,
                                );
                            }
                        }
                    }
                    (state.callback)(event::Event::AboutToWait, &state.active_el);
                    if redraw.swap(false, Ordering::Relaxed)
                        || matches!(state.active_el.p.control_flow(), ControlFlow::Poll)
                    {
                        (state.callback)(
                            event::Event::WindowEvent {
                                window_id,
                                event: WindowEvent::RedrawRequested,
                            },
                            &state.active_el,
                        );
                    }
                    state.active_el.p.exiting()
                }
            };
            if exiting {
                break;
            }
            let has_pending = redraw.load(Ordering::Relaxed)
                || pending.lock().is_ok_and(|q| !q.is_empty());
            if !has_pending {
                let flow = self
                    .state
                    .borrow()
                    .as_ref()
                    .map(|st| st.active_el.p.control_flow());
                if let Some(ControlFlow::WaitUntil(at)) = flow {
                    if let Some(wait) = at.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait.min(Duration::from_millis(16)));
                    }
                } else if matches!(flow, Some(ControlFlow::Wait)) {
                    std::thread::sleep(Duration::from_millis(4));
                }
            }
        }

        if let Some(state) = self.state.borrow_mut().as_mut() {
            (state.callback)(event::Event::LoopExiting, &state.active_el);
        }
        Ok(())
    }

    fn Uninitialize(&self) -> WinResult<()> {
        if let Some(state) = self.state.borrow_mut().as_mut() {
            *state.active_el.p.mouse_device.borrow_mut() = None;
            *state.active_el.p.core_window.borrow_mut() = None;
        }
        self.state.borrow_mut().take();
        Ok(())
    }
}

fn make_key_event(
    vk: VirtualKey,
    scan_code: u32,
    is_extended: bool,
    state: ElementState,
    repeat: bool,
) -> KeyEvent {
    let (physical_key, logical_key, location) = map_virtual_key(vk, scan_code, is_extended);
    KeyEvent {
        physical_key,
        logical_key: logical_key.clone(),
        text: None,
        location,
        state,
        repeat,
        platform_specific: KeyEventExtra {
            key_without_modifiers: logical_key,
            text_with_all_modifiers: None,
        },
    }
}

/// Xbox UWP `CoreWindow` synthesizes `KeyDown`/`KeyUp` (with OS auto-repeat) for
/// Xbox controller buttons, triggers, D-pad, and thumbstick directions
/// (`VirtualKey::GamepadA` = 195..=`GamepadRightThumbstickLeft` = 218) as well as
/// UI navigation keys (`VirtualKey::NavigationView` = 136..=`NavigationCancel` = 143).
/// Physical USB keyboard keys (A–Z, 0–9, F1–F12, arrows 37..=40, Enter/Escape/Space,
/// modifiers, numpad, and OEM keys 0xBA..=0xC0 / 0xDB..=0xDE) are all outside these ranges.
#[inline]
fn is_uwp_gamepad_virtual_key(vk: VirtualKey) -> bool {
    matches!(vk.0, 136..=143 | 195..=218)
}

fn map_virtual_key(vk: VirtualKey, scan_code: u32, is_extended: bool) -> (PhysicalKey, Key, KeyLocation) {
    // Disambiguate generic UWP VirtualKey::Shift / Control / Menu via ScanCode & IsExtendedKey.
    match vk {
        VirtualKey::Shift => {
            if scan_code == 0x36 {
                return (
                    PhysicalKey::Code(KeyCode::ShiftRight),
                    Key::Named(NamedKey::Shift),
                    KeyLocation::Right,
                );
            }
            return (
                PhysicalKey::Code(KeyCode::ShiftLeft),
                Key::Named(NamedKey::Shift),
                KeyLocation::Left,
            );
        }
        VirtualKey::LeftShift => {
            return (
                PhysicalKey::Code(KeyCode::ShiftLeft),
                Key::Named(NamedKey::Shift),
                KeyLocation::Left,
            );
        }
        VirtualKey::RightShift => {
            return (
                PhysicalKey::Code(KeyCode::ShiftRight),
                Key::Named(NamedKey::Shift),
                KeyLocation::Right,
            );
        }
        VirtualKey::Control => {
            if is_extended {
                return (
                    PhysicalKey::Code(KeyCode::ControlRight),
                    Key::Named(NamedKey::Control),
                    KeyLocation::Right,
                );
            }
            return (
                PhysicalKey::Code(KeyCode::ControlLeft),
                Key::Named(NamedKey::Control),
                KeyLocation::Left,
            );
        }
        VirtualKey::LeftControl => {
            return (
                PhysicalKey::Code(KeyCode::ControlLeft),
                Key::Named(NamedKey::Control),
                KeyLocation::Left,
            );
        }
        VirtualKey::RightControl => {
            return (
                PhysicalKey::Code(KeyCode::ControlRight),
                Key::Named(NamedKey::Control),
                KeyLocation::Right,
            );
        }
        VirtualKey::Menu => {
            if is_extended {
                return (
                    PhysicalKey::Code(KeyCode::AltRight),
                    Key::Named(NamedKey::Alt),
                    KeyLocation::Right,
                );
            }
            return (
                PhysicalKey::Code(KeyCode::AltLeft),
                Key::Named(NamedKey::Alt),
                KeyLocation::Left,
            );
        }
        VirtualKey::LeftMenu => {
            return (
                PhysicalKey::Code(KeyCode::AltLeft),
                Key::Named(NamedKey::Alt),
                KeyLocation::Left,
            );
        }
        VirtualKey::RightMenu => {
            return (
                PhysicalKey::Code(KeyCode::AltRight),
                Key::Named(NamedKey::Alt),
                KeyLocation::Right,
            );
        }
        VirtualKey::LeftWindows => {
            return (
                PhysicalKey::Code(KeyCode::SuperLeft),
                Key::Named(NamedKey::Super),
                KeyLocation::Left,
            );
        }
        VirtualKey::RightWindows => {
            return (
                PhysicalKey::Code(KeyCode::SuperRight),
                Key::Named(NamedKey::Super),
                KeyLocation::Right,
            );
        }
        _ => {}
    }

    let code = match vk {
        VirtualKey::A => KeyCode::KeyA,
        VirtualKey::B => KeyCode::KeyB,
        VirtualKey::C => KeyCode::KeyC,
        VirtualKey::D => KeyCode::KeyD,
        VirtualKey::E => KeyCode::KeyE,
        VirtualKey::F => KeyCode::KeyF,
        VirtualKey::G => KeyCode::KeyG,
        VirtualKey::H => KeyCode::KeyH,
        VirtualKey::I => KeyCode::KeyI,
        VirtualKey::J => KeyCode::KeyJ,
        VirtualKey::K => KeyCode::KeyK,
        VirtualKey::L => KeyCode::KeyL,
        VirtualKey::M => KeyCode::KeyM,
        VirtualKey::N => KeyCode::KeyN,
        VirtualKey::O => KeyCode::KeyO,
        VirtualKey::P => KeyCode::KeyP,
        VirtualKey::Q => KeyCode::KeyQ,
        VirtualKey::R => KeyCode::KeyR,
        VirtualKey::S => KeyCode::KeyS,
        VirtualKey::T => KeyCode::KeyT,
        VirtualKey::U => KeyCode::KeyU,
        VirtualKey::V => KeyCode::KeyV,
        VirtualKey::W => KeyCode::KeyW,
        VirtualKey::X => KeyCode::KeyX,
        VirtualKey::Y => KeyCode::KeyY,
        VirtualKey::Z => KeyCode::KeyZ,
        VirtualKey::Number0 => KeyCode::Digit0,
        VirtualKey::Number1 => KeyCode::Digit1,
        VirtualKey::Number2 => KeyCode::Digit2,
        VirtualKey::Number3 => KeyCode::Digit3,
        VirtualKey::Number4 => KeyCode::Digit4,
        VirtualKey::Number5 => KeyCode::Digit5,
        VirtualKey::Number6 => KeyCode::Digit6,
        VirtualKey::Number7 => KeyCode::Digit7,
        VirtualKey::Number8 => KeyCode::Digit8,
        VirtualKey::Number9 => KeyCode::Digit9,
        VirtualKey::NumberPad0 => return (PhysicalKey::Code(KeyCode::Numpad0), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad1 => return (PhysicalKey::Code(KeyCode::Numpad1), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad2 => return (PhysicalKey::Code(KeyCode::Numpad2), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad3 => return (PhysicalKey::Code(KeyCode::Numpad3), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad4 => return (PhysicalKey::Code(KeyCode::Numpad4), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad5 => return (PhysicalKey::Code(KeyCode::Numpad5), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad6 => return (PhysicalKey::Code(KeyCode::Numpad6), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad7 => return (PhysicalKey::Code(KeyCode::Numpad7), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad8 => return (PhysicalKey::Code(KeyCode::Numpad8), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::NumberPad9 => return (PhysicalKey::Code(KeyCode::Numpad9), Key::Unidentified(NativeKey::Unidentified), KeyLocation::Numpad),
        VirtualKey::F1 => return (PhysicalKey::Code(KeyCode::F1), Key::Named(NamedKey::F1), KeyLocation::Standard),
        VirtualKey::F2 => return (PhysicalKey::Code(KeyCode::F2), Key::Named(NamedKey::F2), KeyLocation::Standard),
        VirtualKey::F3 => return (PhysicalKey::Code(KeyCode::F3), Key::Named(NamedKey::F3), KeyLocation::Standard),
        VirtualKey::F4 => return (PhysicalKey::Code(KeyCode::F4), Key::Named(NamedKey::F4), KeyLocation::Standard),
        VirtualKey::F5 => return (PhysicalKey::Code(KeyCode::F5), Key::Named(NamedKey::F5), KeyLocation::Standard),
        VirtualKey::F6 => return (PhysicalKey::Code(KeyCode::F6), Key::Named(NamedKey::F6), KeyLocation::Standard),
        VirtualKey::F7 => return (PhysicalKey::Code(KeyCode::F7), Key::Named(NamedKey::F7), KeyLocation::Standard),
        VirtualKey::F8 => return (PhysicalKey::Code(KeyCode::F8), Key::Named(NamedKey::F8), KeyLocation::Standard),
        VirtualKey::F9 => return (PhysicalKey::Code(KeyCode::F9), Key::Named(NamedKey::F9), KeyLocation::Standard),
        VirtualKey::F10 => return (PhysicalKey::Code(KeyCode::F10), Key::Named(NamedKey::F10), KeyLocation::Standard),
        VirtualKey::F11 => return (PhysicalKey::Code(KeyCode::F11), Key::Named(NamedKey::F11), KeyLocation::Standard),
        VirtualKey::F12 => return (PhysicalKey::Code(KeyCode::F12), Key::Named(NamedKey::F12), KeyLocation::Standard),
        VirtualKey::Enter => return (PhysicalKey::Code(KeyCode::Enter), Key::Named(NamedKey::Enter), KeyLocation::Standard),
        VirtualKey::Escape => return (PhysicalKey::Code(KeyCode::Escape), Key::Named(NamedKey::Escape), KeyLocation::Standard),
        VirtualKey::Space => return (PhysicalKey::Code(KeyCode::Space), Key::Named(NamedKey::Space), KeyLocation::Standard),
        VirtualKey::Back => return (PhysicalKey::Code(KeyCode::Backspace), Key::Named(NamedKey::Backspace), KeyLocation::Standard),
        VirtualKey::Tab => return (PhysicalKey::Code(KeyCode::Tab), Key::Named(NamedKey::Tab), KeyLocation::Standard),
        VirtualKey::Delete => return (PhysicalKey::Code(KeyCode::Delete), Key::Named(NamedKey::Delete), KeyLocation::Standard),
        VirtualKey::Insert => return (PhysicalKey::Code(KeyCode::Insert), Key::Named(NamedKey::Insert), KeyLocation::Standard),
        VirtualKey::Home => return (PhysicalKey::Code(KeyCode::Home), Key::Named(NamedKey::Home), KeyLocation::Standard),
        VirtualKey::End => return (PhysicalKey::Code(KeyCode::End), Key::Named(NamedKey::End), KeyLocation::Standard),
        VirtualKey::PageUp => return (PhysicalKey::Code(KeyCode::PageUp), Key::Named(NamedKey::PageUp), KeyLocation::Standard),
        VirtualKey::PageDown => return (PhysicalKey::Code(KeyCode::PageDown), Key::Named(NamedKey::PageDown), KeyLocation::Standard),
        VirtualKey::CapitalLock => return (PhysicalKey::Code(KeyCode::CapsLock), Key::Named(NamedKey::CapsLock), KeyLocation::Standard),
        VirtualKey::Left => return (PhysicalKey::Code(KeyCode::ArrowLeft), Key::Named(NamedKey::ArrowLeft), KeyLocation::Standard),
        VirtualKey::Right => return (PhysicalKey::Code(KeyCode::ArrowRight), Key::Named(NamedKey::ArrowRight), KeyLocation::Standard),
        VirtualKey::Up => return (PhysicalKey::Code(KeyCode::ArrowUp), Key::Named(NamedKey::ArrowUp), KeyLocation::Standard),
        VirtualKey::Down => return (PhysicalKey::Code(KeyCode::ArrowDown), Key::Named(NamedKey::ArrowDown), KeyLocation::Standard),
        other => match other.0 {
            0xBD => KeyCode::Minus,
            0xBB => KeyCode::Equal,
            0xDB => KeyCode::BracketLeft,
            0xDD => KeyCode::BracketRight,
            0xDC => KeyCode::Backslash,
            0xBA => KeyCode::Semicolon,
            0xDE => KeyCode::Quote,
            0xC0 => KeyCode::Backquote,
            0xBC => KeyCode::Comma,
            0xBE => KeyCode::Period,
            0xBF => KeyCode::Slash,
            _ => {
                return (
                    PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
                    Key::Unidentified(NativeKey::Unidentified),
                    KeyLocation::Standard,
                );
            }
        },
    };
    (
        PhysicalKey::Code(code),
        Key::Unidentified(NativeKey::Unidentified),
        KeyLocation::Standard,
    )
}
