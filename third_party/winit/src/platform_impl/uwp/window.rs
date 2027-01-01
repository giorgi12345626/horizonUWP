use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Foundation::Point;
use windows::Graphics::Display::DisplayInformation;
use windows::UI::Core::{CoreCursor, CoreCursorType, CoreWindow};
use windows_core::Interface;

use cursor_icon::CursorIcon;

use crate::cursor::Cursor;
use crate::dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use crate::platform_impl::Fullscreen;
use crate::window::ImePurpose;
use crate::{error, window};

use super::{ActiveEventLoop, MonitorHandle, OsError, WindowId};

fn cursor_type_from_cursor(cursor: &Cursor) -> CoreCursorType {
    match cursor {
        Cursor::Icon(icon) => match icon {
            CursorIcon::Pointer => CoreCursorType::Hand,
            CursorIcon::Text | CursorIcon::VerticalText => CoreCursorType::IBeam,
            CursorIcon::Crosshair => CoreCursorType::Cross,
            CursorIcon::Move | CursorIcon::AllScroll => CoreCursorType::SizeAll,
            CursorIcon::NsResize | CursorIcon::NResize | CursorIcon::SResize | CursorIcon::RowResize => {
                CoreCursorType::SizeNorthSouth
            }
            CursorIcon::EwResize | CursorIcon::EResize | CursorIcon::WResize | CursorIcon::ColResize => {
                CoreCursorType::SizeWestEast
            }
            CursorIcon::NeswResize | CursorIcon::NeResize | CursorIcon::SwResize => {
                CoreCursorType::SizeNortheastSouthwest
            }
            CursorIcon::NwseResize | CursorIcon::NwResize | CursorIcon::SeResize => {
                CoreCursorType::SizeNorthwestSoutheast
            }
            CursorIcon::NotAllowed | CursorIcon::NoDrop => CoreCursorType::UniversalNo,
            CursorIcon::Wait | CursorIcon::Progress => CoreCursorType::Wait,
            CursorIcon::Help => CoreCursorType::Help,
            _ => CoreCursorType::Arrow,
        },
        Cursor::Custom(_) => CoreCursorType::Arrow,
    }
}

static CACHED_SCALE_BITS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn refresh_scale() -> f64 {
    let scale = DisplayInformation::GetForCurrentView()
        .and_then(|d| d.RawPixelsPerViewPixel())
        .ok()
        .filter(|&s| s.is_finite() && s >= 0.5 && s <= 8.0)
        .unwrap_or(1.0);
    CACHED_SCALE_BITS.store(scale.to_bits(), Ordering::Relaxed);
    scale
}

#[inline]
pub(crate) fn current_scale() -> f64 {
    let bits = CACHED_SCALE_BITS.load(Ordering::Relaxed);
    if bits != 0 {
        f64::from_bits(bits)
    } else {
        refresh_scale()
    }
}

/// Lock-free, thread-safe cached DPI scale safe for non-UI WinRT callbacks
/// (never touches `DisplayInformation::GetForCurrentView()`).
#[inline]
pub(crate) fn cached_scale_or_one() -> f64 {
    let bits = CACHED_SCALE_BITS.load(Ordering::Relaxed);
    if bits != 0 {
        f64::from_bits(bits)
    } else {
        1.0
    }
}

pub(crate) fn current_bounds() -> Option<(u32, u32)> {
    let win = CoreWindow::GetForCurrentThread().ok()?;
    let b = win.Bounds().ok()?;
    let scale = current_scale();
    Some((
        ((b.Width as f64 * scale).round().max(1.0)) as u32,
        ((b.Height as f64 * scale).round().max(1.0)) as u32,
    ))
}

pub struct Window {
    core_window: CoreWindow,
    title: Mutex<String>,
    size: Arc<Mutex<(u32, u32)>>,
    focused: Arc<AtomicBool>,
    redraw: Arc<AtomicBool>,
    cursor_visible: Arc<AtomicBool>,
    cursor_grabbed: Arc<AtomicBool>,
    last_cursor_phys: Arc<Mutex<Option<(f64, f64)>>>,
    cursor_type: Mutex<CoreCursorType>,
}

// SAFETY: `CoreWindow` is accessed on the UI thread; wgpu only reads the COM pointer to call
// `CreateSwapChainForCoreWindow` on that same thread.
unsafe impl Send for Window {}
unsafe impl Sync for Window {}

impl Window {
    pub(crate) fn new(
        el: &ActiveEventLoop,
        attrs: window::WindowAttributes,
    ) -> Result<Self, error::OsError> {
        let core_window = el
            .core_window
            .borrow()
            .clone()
            .or_else(|| CoreWindow::GetForCurrentThread().ok())
            .ok_or_else(|| os_error!(OsError::new("No UWP CoreWindow available on current thread")))?;
        let scale = refresh_scale();
        let bounds = core_window
            .Bounds()
            .map(|b| {
                (
                    ((b.Width as f64 * scale).round().max(1.0)) as u32,
                    ((b.Height as f64 * scale).round().max(1.0)) as u32,
                )
            })
            .unwrap_or((1920, 1080));
        if let Ok(mut guard) = el.window_size.lock() {
            *guard = bounds;
        }
        let _ = core_window.Activate();
        if let Ok(cursor) = CoreCursor::CreateCursor(CoreCursorType::Arrow, 0) {
            let _ = core_window.SetPointerCursor(&cursor);
        }
        el.cursor_visible.store(true, Ordering::Relaxed);
        el.cursor_grabbed.store(false, Ordering::Relaxed);
        el.redraw_requested.store(true, Ordering::Relaxed);
        Ok(Self {
            core_window,
            title: Mutex::new(attrs.title),
            size: el.window_size.clone(),
            focused: el.focused.clone(),
            redraw: el.redraw_requested.clone(),
            cursor_visible: el.cursor_visible.clone(),
            cursor_grabbed: el.cursor_grabbed.clone(),
            last_cursor_phys: el.last_cursor_phys.clone(),
            cursor_type: Mutex::new(CoreCursorType::Arrow),
        })
    }

    pub(crate) fn maybe_queue_on_main(&self, f: impl FnOnce(&Self) + Send + 'static) {
        f(self)
    }

    pub(crate) fn maybe_wait_on_main<R: Send>(&self, f: impl FnOnce(&Self) -> R + Send) -> R {
        f(self)
    }

    #[inline]
    pub fn id(&self) -> WindowId {
        WindowId::main()
    }

    #[inline]
    pub fn primary_monitor(&self) -> Option<MonitorHandle> {
        Some(MonitorHandle::current())
    }

    #[inline]
    pub fn available_monitors(&self) -> std::collections::VecDeque<MonitorHandle> {
        let mut v = std::collections::VecDeque::with_capacity(1);
        v.push_back(MonitorHandle::current());
        v
    }

    #[inline]
    pub fn current_monitor(&self) -> Option<MonitorHandle> {
        Some(MonitorHandle::current())
    }

    #[inline]
    pub fn scale_factor(&self) -> f64 {
        current_scale()
    }

    #[inline]
    pub fn request_redraw(&self) {
        self.redraw.store(true, Ordering::Relaxed);
    }

    #[inline]
    pub fn pre_present_notify(&self) {}

    #[inline]
    pub fn inner_size(&self) -> PhysicalSize<u32> {
        let sz = self.size.lock().map(|g| *g).unwrap_or((1920, 1080));
        PhysicalSize::new(sz.0, sz.1)
    }

    #[inline]
    pub fn outer_size(&self) -> PhysicalSize<u32> {
        self.inner_size()
    }

    #[inline]
    pub fn inner_position(&self) -> Result<PhysicalPosition<i32>, error::NotSupportedError> {
        Ok(PhysicalPosition::new(0, 0))
    }

    #[inline]
    pub fn outer_position(&self) -> Result<PhysicalPosition<i32>, error::NotSupportedError> {
        Ok(PhysicalPosition::new(0, 0))
    }

    #[inline]
    pub fn set_outer_position(&self, _position: Position) {}

    #[inline]
    pub fn request_inner_size(&self, _size: Size) -> Option<PhysicalSize<u32>> {
        Some(self.inner_size())
    }

    #[inline]
    pub fn set_min_inner_size(&self, _dimensions: Option<Size>) {}

    #[inline]
    pub fn set_max_inner_size(&self, _dimensions: Option<Size>) {}

    #[inline]
    pub fn resize_increments(&self) -> Option<PhysicalSize<u32>> {
        None
    }

    #[inline]
    pub fn set_resize_increments(&self, _increments: Option<Size>) {}

    #[inline]
    pub fn set_title(&self, title: &str) {
        if let Ok(mut t) = self.title.lock() {
            *t = title.to_owned();
        }
    }

    #[inline]
    pub fn title(&self) -> String {
        self.title.lock().map(|t| t.clone()).unwrap_or_default()
    }

    #[inline]
    pub fn set_transparent(&self, _transparent: bool) {}

    #[inline]
    pub fn set_blur(&self, _blur: bool) {}

    #[inline]
    pub fn set_visible(&self, _visible: bool) {}

    #[inline]
    pub fn is_visible(&self) -> Option<bool> {
        Some(true)
    }

    #[inline]
    pub fn set_resizable(&self, _resizable: bool) {}

    #[inline]
    pub fn is_resizable(&self) -> bool {
        false
    }

    #[inline]
    pub fn set_minimized(&self, _minimized: bool) {}

    #[inline]
    pub fn is_minimized(&self) -> Option<bool> {
        Some(false)
    }

    #[inline]
    pub fn set_maximized(&self, _maximized: bool) {}

    #[inline]
    pub fn is_maximized(&self) -> bool {
        true
    }

    #[inline]
    pub fn set_fullscreen(&self, _fullscreen: Option<Fullscreen>) {}

    #[inline]
    pub fn fullscreen(&self) -> Option<Fullscreen> {
        Some(Fullscreen::Borderless(Some(MonitorHandle::current())))
    }

    #[inline]
    pub fn set_decorations(&self, _decorations: bool) {}

    #[inline]
    pub fn is_decorated(&self) -> bool {
        false
    }

    #[inline]
    pub fn set_window_level(&self, _level: window::WindowLevel) {}

    #[inline]
    pub fn set_window_icon(&self, _window_icon: Option<window::Icon>) {}

    #[inline]
    pub fn set_ime_cursor_area(&self, _position: Position, _size: Size) {}

    #[inline]
    pub fn set_ime_allowed(&self, _allowed: bool) {}

    #[inline]
    pub fn set_ime_purpose(&self, _purpose: ImePurpose) {}

    #[inline]
    pub fn focus_window(&self) {
        let _ = self.core_window.Activate();
    }

    #[inline]
    pub fn request_user_attention(&self, _request_type: Option<window::UserAttentionType>) {}

    #[inline]
    pub fn set_cursor(&self, cursor: Cursor) {
        let kind = cursor_type_from_cursor(&cursor);
        if let Ok(mut guard) = self.cursor_type.lock() {
            *guard = kind;
        }
        if self.cursor_visible.load(Ordering::Relaxed) {
            if let Ok(c) = CoreCursor::CreateCursor(kind, 0) {
                let _ = self.core_window.SetPointerCursor(&c);
            }
        }
    }

    #[inline]
    pub fn set_cursor_position(&self, position: Position) -> Result<(), error::ExternalError> {
        let scale = current_scale();
        let phys = position.to_physical::<f64>(scale);
        if let Ok(mut last) = self.last_cursor_phys.lock() {
            *last = Some((phys.x, phys.y));
        }
        if let Ok(bounds) = self.core_window.Bounds() {
            let pt = Point {
                X: bounds.X + (phys.x / scale) as f32,
                Y: bounds.Y + (phys.y / scale) as f32,
            };
            let _ = self.core_window.SetPointerPosition(pt);
        }
        Ok(())
    }

    #[inline]
    pub fn set_cursor_grab(&self, mode: window::CursorGrabMode) -> Result<(), error::ExternalError> {
        self.cursor_grabbed
            .store(mode != window::CursorGrabMode::None, Ordering::Relaxed);
        Ok(())
    }

    #[inline]
    pub fn set_cursor_visible(&self, visible: bool) {
        let was_visible = self.cursor_visible.swap(visible, Ordering::Relaxed);
        if visible {
            let kind = self
                .cursor_type
                .lock()
                .map(|g| *g)
                .unwrap_or(CoreCursorType::Arrow);
            if let Ok(cursor) = CoreCursor::CreateCursor(kind, 0) {
                let _ = self.core_window.SetPointerCursor(&cursor);
            }
            if !was_visible {
                if let Some((px, py)) = self.last_cursor_phys.lock().ok().and_then(|g| *g) {
                    if let Ok(bounds) = self.core_window.Bounds() {
                        let scale = current_scale();
                        let pt = Point {
                            X: bounds.X + (px / scale) as f32,
                            Y: bounds.Y + (py / scale) as f32,
                        };
                        let _ = self.core_window.SetPointerPosition(pt);
                    }
                }
            }
        } else {
            let _ = self.core_window.SetPointerCursor(None);
        }
    }

    #[inline]
    pub fn drag_window(&self) -> Result<(), error::ExternalError> {
        Ok(())
    }

    #[inline]
    pub fn drag_resize_window(&self, _direction: window::ResizeDirection) -> Result<(), error::ExternalError> {
        Ok(())
    }

    #[inline]
    pub fn show_window_menu(&self, _position: Position) {}

    #[inline]
    pub fn set_cursor_hittest(&self, _hittest: bool) -> Result<(), error::ExternalError> {
        Err(error::ExternalError::NotSupported(error::NotSupportedError::new()))
    }

    #[cfg(feature = "rwh_04")]
    #[inline]
    pub fn raw_window_handle_rwh_04(&self) -> rwh_04::RawWindowHandle {
        let mut handle = rwh_04::WinRtHandle::empty();
        handle.core_window = self.core_window.as_raw() as *mut c_void;
        rwh_04::RawWindowHandle::WinRt(handle)
    }

    #[cfg(feature = "rwh_05")]
    #[inline]
    pub fn raw_window_handle_rwh_05(&self) -> rwh_05::RawWindowHandle {
        let mut handle = rwh_05::WinRtWindowHandle::empty();
        handle.core_window = self.core_window.as_raw() as *mut c_void;
        rwh_05::RawWindowHandle::WinRt(handle)
    }

    #[cfg(feature = "rwh_05")]
    #[inline]
    pub fn raw_display_handle_rwh_05(&self) -> rwh_05::RawDisplayHandle {
        rwh_05::RawDisplayHandle::Windows(rwh_05::WindowsDisplayHandle::empty())
    }

    #[cfg(feature = "rwh_06")]
    #[inline]
    pub fn raw_window_handle_rwh_06(&self) -> Result<rwh_06::RawWindowHandle, rwh_06::HandleError> {
        let ptr = self.core_window.as_raw() as *mut c_void;
        let nn = NonNull::new(ptr).expect("UWP CoreWindow pointer is null");
        Ok(rwh_06::RawWindowHandle::WinRt(rwh_06::WinRtWindowHandle::new(nn)))
    }

    #[cfg(feature = "rwh_06")]
    #[inline]
    pub fn raw_display_handle_rwh_06(
        &self,
    ) -> Result<rwh_06::RawDisplayHandle, rwh_06::HandleError> {
        Ok(rwh_06::RawDisplayHandle::Windows(rwh_06::WindowsDisplayHandle::new()))
    }

    #[inline]
    pub fn set_enabled_buttons(&self, _buttons: window::WindowButtons) {}

    #[inline]
    pub fn enabled_buttons(&self) -> window::WindowButtons {
        window::WindowButtons::empty()
    }

    #[inline]
    pub fn theme(&self) -> Option<window::Theme> {
        Some(window::Theme::Dark)
    }

    #[inline]
    pub fn has_focus(&self) -> bool {
        self.focused.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn set_theme(&self, _theme: Option<window::Theme>) {}

    pub fn set_content_protected(&self, _protected: bool) {}

    pub fn reset_dead_keys(&self) {}

    pub fn set_ime_allowed_impl(&self, _allowed: bool) {}
}
