//! One ordinary window: its title bar, taskbar button, minimising and sizing are the system's, the client area is
//! drawn from a [`Scene`]. It can turn into a small panel without a frame that stays above other windows, and back.
//! For a borderless desktop widget with its own shadow and a tray icon, see [`crate::shell`].

use crate::renderer::Renderer;
use crate::scene::{Look, Scene, TextMeasure};
pub use crate::shell::Pointer;
use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmFlush, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, UnregisterHotKey, VK_CONTROL, VK_LWIN,
    VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Sizes are the client area's, in DIPs.
#[derive(Clone, Copy)]
pub struct Config {
    pub title: &'static str,
    /// Window class name, unique to the application.
    pub class: &'static str,
    pub size: (f32, f32),
    pub min: (f32, f32),
    /// Resource id of the icon in the exe.
    pub icon: Option<u16>,
}

/// Wakes the window from any thread: `App::woken` runs on the window's thread, then a frame is drawn.
#[derive(Clone, Copy)]
pub struct Waker(isize);

impl Waker {
    pub fn wake(&self) {
        // SAFETY: posting to a window that is gone fails without effect.
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), WM_WAKE, WPARAM(0), LPARAM(0));
        }
    }

    pub fn is_zoomed(&self) -> bool {
        let hwnd = HWND(self.0 as _);
        if hwnd.0.is_null() {
            return false;
        }
        // SAFETY: IsZoomed is a read-only query; an invalid or gone window returns FALSE.
        unsafe { IsZoomed(hwnd).as_bool() }
    }
}

pub struct Start {
    pub measure: Box<dyn TextMeasure>,
    pub waker: Waker,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    /// A new client height, at most what fits the screen. The top edge and the width stay. A minimised or
    /// maximised window has it once it is restored.
    Height(f32),
    /// Drop the frame and stay above all other windows, with this client size; see `App::is_drag_area`.
    Panel(f32, f32),
    /// Back to the ordinary window, with this client size, moved so that all of it is on the screen.
    Framed(f32, f32),
    /// Over a panel's drag area the mouse goes through to the window below, so a panel stays where it is; what is not
    /// drag area still answers. Also keeps the panel above windows that come to stay on top later. `Framed` ends it.
    Through(bool),
    /// Dynamic UI scale multiplier (e.g. 0.8, 0.9, 1.0, 1.1) applied to Direct2D, pointer hit-testing, and window sizing.
    Scale(f32),
    /// Register a global hotkey (`WM_HOTKEY` -> `App::hotkey(id)`). Result reported via `App::hotkey_registered`.
    RegisterHotKey {
        id: i32,
        modifiers: u32,
        vk: u32,
    },
    /// Unregister a global hotkey.
    UnregisterHotKey(i32),
    /// Expand into a topmost, non-activating overlay. The mouse goes through it or not as `Through` was last set, and
    /// `Through` still works while it is open; the panel it collapses to takes the setting as it is then.
    OverlayExpand {
        width: f32,
        height: f32,
        from_mini: bool,
    },
    /// Collapse the overlay back to its previous framed window or mini panel.
    OverlayCollapse {
        width: f32,
        height: f32,
        to_mini: bool,
    },
    Quit,
}

/// What the window shows and how it answers. Coordinates are DIPs from the client area's top-left corner.
pub trait App {
    type Look: Look;

    /// Runs before each frame. `now` is in seconds since the start, `scale` in pixels per DIP.
    fn tick(&mut self, now: f64, size: (f32, f32), scale: f32);
    /// As high as the size last given to `tick`.
    fn scene(&self) -> Scene<Self::Look>;
    /// True while the next frame differs from this one without anything happening.
    fn animating(&self) -> bool {
        false
    }
    /// Seconds until the app wants a tick even while `animating()` is false (e.g. hover tooltip delay).
    fn next_wake(&self) -> Option<f64> {
        None
    }
    fn woken(&mut self) {}
    fn pointer(&mut self, _kind: Pointer, _x: f32, _y: f32) {}
    /// The right button let go over the window (`WM_RBUTTONUP`); on a panel's drag area it is not reported.
    fn right_click(&mut self, _x: f32, _y: f32) {}
    /// `notches` of the wheel, positive away from the user.
    fn wheel(&mut self, _x: f32, _y: f32, _notches: f32) {}
    /// True over something that can be clicked: the cursor is a hand.
    fn hand(&self) -> bool {
        false
    }
    /// Where a panel is moved by the mouse. The pointer is not reported there.
    fn is_drag_area(&self, _x: f32, _y: f32) -> bool {
        true
    }
    /// On a panel's drag area.
    fn double_click(&mut self) {}
    /// Global hotkey pressed (`WM_HOTKEY`).
    fn hotkey(&mut self, _id: i32) {}
    /// Result of `Op::RegisterHotKey`.
    fn hotkey_registered(&mut self, _id: i32, _ok: bool) {}
    /// Key pressed while focused (`WM_KEYDOWN` / `WM_SYSKEYDOWN`). Return true if consumed.
    fn key_down(&mut self, _vk: u32, _modifiers: u32) -> bool {
        false
    }
    /// Window lost activation/focus (`WM_ACTIVATE` with `WA_INACTIVE`, e.g. Alt-Tab, clicking away, or minimizing).
    fn focus_lost(&mut self) {}
    /// Asked for after every call above. What is asked for while a scene is made happens before that scene shows.
    fn take_ops(&mut self) -> Vec<Op> {
        Vec::new()
    }
}

const WM_MOUSELEAVE: u32 = 0x02A3; // defined in a `windows` feature nothing else here needs
const WM_WAKE: u32 = WM_APP + 1;
/// Frames go on while the system's own loop moves or sizes the window.
const TIMER_MODAL: usize = 1;
/// Memory is given back once nothing has moved for a while.
const TIMER_TRIM: usize = 2;
/// Whether the pointer is over something that answers, while the mouse goes through the rest: nothing tells a window
/// that does not get the mouse.
const TIMER_THROUGH: usize = 3;
const TIMER_TOP: usize = 4;
/// Scheduled one-shot wakeup when `App::next_wake` asks for a future tick while idle.
const TIMER_WAKE: usize = 5;
/// Other processes' windows get the mouse only with both.
const THROUGH: u32 = WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0;
/// The overlay's own styles; whether the mouse goes through it is `Op::Through`'s, as for a panel.
const OVERLAY_EX: u32 = WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0;
const FRAMED: WINDOW_STYLE = WS_OVERLAPPEDWINDOW;
const PANEL: WINDOW_STYLE = WINDOW_STYLE(WS_POPUP.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);

#[derive(Clone, Copy)]
enum OverlayAnim {
    Morph {
        from: RECT,
        to: RECT,
        started: Instant,
        duration: f64,
        collapsing: bool,
        to_mini: bool,
        restore_size: (f32, f32),
    },
    Fade {
        started: Instant,
        duration: f64,
        collapsing: bool,
        to_mini: bool,
        restore_size: (f32, f32),
    },
}

#[derive(Clone, Copy)]
struct SavedOverlay {
    placement: WINDOWPLACEMENT,
    screen_rect: RECT,
    was_iconic: bool,
    was_maximized: bool,
}

struct Window<A: App> {
    app: A,
    config: Config,
    renderer: Renderer<A::Look>,
    started: Instant,
    shown: Option<Scene<A::Look>>,
    dirty: bool,
    refresh_text: bool,
    tracking: bool,
    panel: bool,
    desired_through: bool,
    overlay: bool,
    overlay_anim: Option<OverlayAnim>,
    saved_overlay: Option<SavedOverlay>,
    registered_hotkeys: Vec<i32>,
    held: bool,
    drew: bool,
    wake_at: Option<Instant>,
    failed: Option<Error>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WakeAction {
    Arm(u32),
    Keep,
    Disarm,
}

fn plan_wake(busy: bool, next_wake: Option<f64>, wake_at: &mut Option<Instant>, now: Instant) -> WakeAction {
    if busy {
        return if wake_at.take().is_some() {
            WakeAction::Disarm
        } else {
            WakeAction::Keep
        };
    }
    let Some(secs) = next_wake else {
        return if wake_at.take().is_some() {
            WakeAction::Disarm
        } else {
            WakeAction::Keep
        };
    };
    let ms = (secs * 1000.0).ceil().clamp(16.0, 60_000.0) as u32;
    let deadline = now + Duration::from_millis(u64::from(ms));
    if wake_at.is_none_or(|armed| deadline < armed) {
        *wake_at = Some(deadline);
        WakeAction::Arm(ms)
    } else {
        WakeAction::Keep
    }
}

/// Runs `f` on the window's state. None before it exists, and inside another call on it.
fn with<A: App, R>(hwnd: HWND, f: impl FnOnce(&mut Window<A>) -> R) -> Option<R> {
    // SAFETY: the pointer is the RefCell `run` keeps alive until it has cleared this slot, on this thread.
    let slot = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Option<Window<A>>>).as_ref() }?;
    slot.try_borrow_mut().ok()?.as_mut().map(f)
}

/// Tells the app something, then does what it asks for.
fn tell<A: App>(hwnd: HWND, f: impl FnOnce(&mut Window<A>)) {
    let ops = with::<A, _>(hwnd, |w| {
        f(w);
        w.dirty = true;
        w.app.take_ops()
    });
    run_ops::<A>(hwnd, ops.unwrap_or_default());
}

fn draw<A: App>(hwnd: HWND) {
    // A size the app asks for while making the scene comes first, and the scene is made again for it.
    for _ in 0..3 {
        let ops = with::<A, _>(hwnd, |w| match w.frame(hwnd) {
            Ok(ops) => ops,
            Err(error) => {
                w.failed = Some(error);
                vec![Op::Quit]
            }
        })
        .unwrap_or_default();
        if ops.is_empty() {
            break;
        }
        run_ops::<A>(hwnd, ops);
    }
}

impl<A: App> Window<A> {
    fn is_animating(&self) -> bool {
        self.app.animating() || self.overlay_anim.is_some()
    }

    fn needs_draw(&self) -> bool {
        self.dirty || (!self.drew && self.is_animating())
    }

    fn frame(&mut self, hwnd: HWND) -> Result<Vec<Op>> {
        let Some((width, height)) = client(hwnd) else {
            return Ok(Vec::new());
        };
        if !self.renderer.has_device() {
            (self.shown, self.held) = (None, false);
        }
        if !self.renderer.prepare(hwnd, self.refresh_text)? {
            (self.shown, self.dirty, self.held) = (None, true, false);
            return Ok(Vec::new()); // the device was lost: the next frame makes another
        }
        if self.refresh_text {
            (self.refresh_text, self.shown) = (false, None);
        }
        let scale = self.renderer.scale();
        let size = (width as f32 / scale, height as f32 / scale);
        if self.is_animating() && !self.held {
            self.renderer.wait_frame();
            self.held = true;
        }
        self.app.tick(self.started.elapsed().as_secs_f64(), size, scale);
        let scene = self.app.scene();
        let ops = self.app.take_ops();
        if !ops.is_empty() {
            return Ok(ops);
        }
        self.dirty = false;
        self.drew = true;
        if self.shown.as_ref() == Some(&scene) {
            if self.is_animating() {
                // SAFETY: waits for the compositor's next frame, instead of one of ours.
                unsafe {
                    let _ = DwmFlush();
                }
            }
            return Ok(ops);
        }
        if !self.held {
            self.renderer.wait_frame();
            self.held = true;
        }
        if self.renderer.render(&scene)? {
            self.shown = Some(scene);
            self.held = false;
        } else {
            (self.shown, self.dirty, self.held) = (None, true, false);
        }
        // SAFETY: a timer on our own window; setting it again starts it anew.
        unsafe {
            SetTimer(Some(hwnd), TIMER_TRIM, 15_000, None);
        }
        Ok(ops)
    }
}

/// Client size in pixels; None when there is nothing to draw on.
fn client(hwnd: HWND) -> Option<(i32, i32)> {
    let mut r = RECT::default();
    // SAFETY: read-only queries on our own window.
    unsafe {
        if IsIconic(hwnd).as_bool() || GetClientRect(hwnd, &mut r).is_err() {
            return None;
        }
    }
    (r.right > 0 && r.bottom > 0).then_some((r.right, r.bottom))
}

/// Outer pixel size for a client size, and the work area of the window's monitor, which limits it.
fn outer(hwnd: HWND, style: WINDOW_STYLE, (width, height): (f32, f32), ui_scale: f32) -> (i32, i32, RECT) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: queries on our own window with local out-parameters.
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let px = |v: f32| (v * (dpi as f32 / 96.0) * ui_scale).round() as i32;
        let mut r = RECT {
            right: px(width),
            bottom: px(height),
            ..Default::default()
        };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WS_EX_NOREDIRECTIONBITMAP, dpi);
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info);
        let work = info.rcWork;
        (
            (r.right - r.left).min(work.right - work.left),
            (r.bottom - r.top).min(work.bottom - work.top),
            work,
        )
    }
}

fn clamp_rect(left: i32, top: i32, width: i32, height: i32, work: RECT) -> RECT {
    let x = left.min(work.right - width).max(work.left);
    let y = top.min(work.bottom - height).max(work.top);
    RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

fn ease_out_cubic(t: f64) -> f64 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

fn finish_overlay_collapse<A: App>(hwnd: HWND, to_mini: bool, restore_size: (f32, f32)) {
    let saved = with::<A, _>(hwnd, |w| {
        w.overlay = false;
        w.overlay_anim = None;
        w.renderer.set_overlay_fx(1.0, 1.0);
        w.dirty = true;
        w.shown = None;
        w.saved_overlay.take()
    })
    .flatten();
    // SAFETY: restoring our own window's style and position after overlay collapse.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & !(WS_EX_NOACTIVATE.0 | THROUGH);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
    }
    if to_mini {
        run_ops::<A>(hwnd, vec![Op::Panel(restore_size.0, restore_size.1)]);
        if let Some(s) = saved {
            // SAFETY: restoring mini-panel screen coordinates and minimized state on our own window.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    s.screen_rect.left,
                    s.screen_rect.top,
                    s.screen_rect.right - s.screen_rect.left,
                    s.screen_rect.bottom - s.screen_rect.top,
                    SWP_NOACTIVATE,
                );
                if s.was_iconic {
                    let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
                }
            }
        }
        // as it is now, not as it was on the way in: `Op::Through` may have come while the overlay was open
        if with::<A, _>(hwnd, |w| w.desired_through) == Some(true) {
            run_ops::<A>(hwnd, vec![Op::Through(true)]);
        }
    } else {
        run_ops::<A>(hwnd, vec![Op::Framed(restore_size.0, restore_size.1)]);
        if let Some(mut s) = saved {
            s.placement.showCmd = if s.was_iconic {
                SW_SHOWMINNOACTIVE.0 as u32
            } else if s.was_maximized {
                SW_SHOWMAXIMIZED.0 as u32
            } else {
                SW_SHOWNOACTIVATE.0 as u32
            };
            // SAFETY: restoring saved WINDOWPLACEMENT (workspace coords + min/max state) without activating the window.
            unsafe {
                if s.was_maximized {
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex | WS_EX_NOACTIVATE.0) as isize);
                    let _ = SetWindowPlacement(hwnd, &s.placement);
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_NOACTIVATE.0) as isize);
                } else {
                    let _ = SetWindowPlacement(hwnd, &s.placement);
                }
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }
}

fn tick_overlay_anim<A: App>(hwnd: HWND) {
    let anim = with::<A, _>(hwnd, |w| {
        w.drew = false;
        w.overlay_anim
    })
    .flatten();
    let Some(anim) = anim else { return };
    match anim {
        OverlayAnim::Morph {
            from,
            to,
            started,
            duration,
            collapsing,
            to_mini,
            restore_size,
        } => {
            let t = (started.elapsed().as_secs_f64() / duration).clamp(0.0, 1.0);
            let k = ease_out_cubic(t);
            let lerp = |a: i32, b: i32| (a as f64 + (b - a) as f64 * k).round() as i32;
            let x = lerp(from.left, to.left);
            let y = lerp(from.top, to.top);
            let w = lerp(from.right - from.left, to.right - to.left).max(1);
            let h = lerp(from.bottom - from.top, to.bottom - to.top).max(1);
            // SAFETY: updating our own window rect during morph animation without activating.
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
            }
            if t >= 1.0 {
                if collapsing {
                    finish_overlay_collapse::<A>(hwnd, to_mini, restore_size);
                } else {
                    with::<A, _>(hwnd, |w| {
                        w.overlay_anim = None;
                        w.dirty = true;
                    });
                }
            }
        }
        OverlayAnim::Fade {
            started,
            duration,
            collapsing,
            to_mini,
            restore_size,
        } => {
            let t = (started.elapsed().as_secs_f64() / duration).clamp(0.0, 1.0);
            let k = ease_out_cubic(t) as f32;
            let (opacity, scale) = if collapsing {
                (1.0 - k, 1.0 - 0.05 * k)
            } else {
                (k, 0.95 + 0.05 * k)
            };
            with::<A, _>(hwnd, |w| {
                w.renderer.set_overlay_fx(opacity, scale);
                w.dirty = true;
                w.shown = None;
            });
            if t >= 1.0 {
                if collapsing {
                    finish_overlay_collapse::<A>(hwnd, to_mini, restore_size);
                } else {
                    with::<A, _>(hwnd, |w| {
                        w.renderer.set_overlay_fx(1.0, 1.0);
                        w.overlay_anim = None;
                        w.dirty = true;
                        w.shown = None;
                    });
                }
            }
        }
    }
}

/// The extended style `old` with the mouse let through, or back in. `layered` is [`Renderer::layered`]: such a window
/// keeps `WS_EX_LAYERED`, as it loses its picture with it.
pub fn through_style(old: u32, through: bool, layered: bool) -> u32 {
    if through {
        old | THROUGH
    } else if layered {
        old & !WS_EX_TRANSPARENT.0
    } else {
        old & !THROUGH
    }
}

/// Lets the mouse through, unless the pointer is over something that answers or holds it.
fn pass<A: App>(hwnd: HWND, through: bool) {
    // SAFETY: queries with local out-parameters, and the styles of our own window.
    unsafe {
        let mut p = POINT::default();
        let mut r = RECT::default();
        let _ = GetCursorPos(&mut p);
        let _ = ScreenToClient(hwnd, &mut p);
        let _ = GetClientRect(hwnd, &mut r);
        let answers = PtInRect(&r, p).as_bool()
            && with::<A, _>(hwnd, |w| {
                let scale = w.renderer.scale();
                !w.app.is_drag_area(p.x as f32 / scale, p.y as f32 / scale)
            }) != Some(false);
        let layered = with::<A, _>(hwnd, |w| w.renderer.layered()).unwrap_or(false);
        let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let new = through_style(old, through && !answers && GetCapture() != hwnd, layered);
        if new != old {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new as isize);
        }
    }
}

fn run_ops<A: App>(hwnd: HWND, ops: Vec<Op>) {
    for op in ops {
        let ui_scale = with::<A, _>(hwnd, |w| w.renderer.ui_scale()).unwrap_or(1.0);
        // SAFETY: changes to our own window while no state is borrowed: the messages they send come back here.
        unsafe {
            let mut at = RECT::default();
            let _ = GetWindowRect(hwnd, &mut at);
            match op {
                Op::Height(height) => {
                    let (_, height, _) = outer(hwnd, FRAMED, (0.0, height), ui_scale);
                    if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
                        let mut placement = WINDOWPLACEMENT {
                            length: size_of::<WINDOWPLACEMENT>() as u32,
                            ..Default::default()
                        };
                        if GetWindowPlacement(hwnd, &mut placement).is_ok() {
                            placement.rcNormalPosition.bottom = placement.rcNormalPosition.top + height;
                            let _ = SetWindowPlacement(hwnd, &placement);
                        }
                    } else {
                        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
                        let _ = SetWindowPos(hwnd, None, 0, 0, at.right - at.left, height, flags);
                    }
                }
                Op::Panel(width, height) | Op::Framed(width, height) => {
                    let panel = matches!(op, Op::Panel(..));
                    if !panel {
                        run_ops::<A>(hwnd, vec![Op::Through(false)]);
                    }
                    if IsZoomed(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = GetWindowRect(hwnd, &mut at);
                    }
                    let (was_overlay, desired_through) = with::<A, _>(hwnd, |w| {
                        let was_overlay = w.overlay;
                        (w.panel, w.overlay, w.overlay_anim, w.saved_overlay, w.dirty) =
                            (panel, false, None, None, true);
                        if was_overlay {
                            w.shown = None;
                        }
                        w.renderer.set_overlay_fx(1.0, 1.0);
                        w.renderer.set_translucent(panel);
                        (was_overlay, w.desired_through)
                    })
                    .unwrap_or((false, false));
                    let mut strip = WS_EX_NOACTIVATE.0;
                    if was_overlay && (!panel || !desired_through) {
                        strip |= THROUGH;
                    }
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                    let new_ex = ex & !strip;
                    if new_ex != ex {
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);
                    }
                    let (style, above) = if panel {
                        (PANEL, HWND_TOPMOST)
                    } else {
                        (FRAMED, HWND_NOTOPMOST)
                    };
                    let visible = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0;
                    SetWindowLongPtrW(hwnd, GWL_STYLE, (style.0 | visible) as isize);
                    let (width, height, work) = outer(hwnd, style, (width, height), ui_scale);
                    let (x, y) = (
                        at.left.min(work.right - width).max(work.left),
                        at.top.min(work.bottom - height).max(work.top),
                    );
                    let flags = SWP_FRAMECHANGED | SWP_NOACTIVATE;
                    let _ = SetWindowPos(hwnd, Some(above), x, y, width, height, flags);
                    if was_overlay && panel && desired_through {
                        run_ops::<A>(hwnd, vec![Op::Through(true)]);
                    }
                }
                Op::Through(on) => {
                    with::<A, _>(hwnd, |w| w.desired_through = on);
                    if on {
                        SetTimer(Some(hwnd), TIMER_THROUGH, 50, None);
                        SetTimer(Some(hwnd), TIMER_TOP, 1000, None);
                    } else {
                        let _ = KillTimer(Some(hwnd), TIMER_THROUGH);
                        let _ = KillTimer(Some(hwnd), TIMER_TOP);
                    }
                    pass::<A>(hwnd, on);
                }
                Op::Scale(scale) => {
                    let min_cfg = with::<A, _>(hwnd, |w| {
                        w.renderer.set_ui_scale(scale);
                        w.dirty = true;
                        w.shown = None;
                        (!w.panel && !w.overlay).then_some(w.config.min)
                    })
                    .flatten();
                    if let Some(min) = min_cfg
                        && !IsIconic(hwnd).as_bool()
                        && !IsZoomed(hwnd).as_bool()
                    {
                        let (min_w, min_h, _) = outer(hwnd, FRAMED, min, scale);
                        let cur_w = at.right - at.left;
                        let cur_h = at.bottom - at.top;
                        if cur_w < min_w || cur_h < min_h {
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                0,
                                0,
                                cur_w.max(min_w),
                                cur_h.max(min_h),
                                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                }
                Op::RegisterHotKey { id, modifiers, vk } => {
                    let _ = UnregisterHotKey(Some(hwnd), id);
                    let ok = RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(modifiers | MOD_NOREPEAT.0), vk).is_ok();
                    let follow = with::<A, _>(hwnd, |w| {
                        if ok && !w.registered_hotkeys.contains(&id) {
                            w.registered_hotkeys.push(id);
                        }
                        w.app.hotkey_registered(id, ok);
                        w.dirty = true;
                        w.app.take_ops()
                    })
                    .unwrap_or_default();
                    if !follow.is_empty() {
                        run_ops::<A>(hwnd, follow);
                    }
                }
                Op::UnregisterHotKey(id) => {
                    let _ = UnregisterHotKey(Some(hwnd), id);
                    with::<A, _>(hwnd, |w| {
                        w.registered_hotkeys.retain(|&x| x != id);
                    });
                }
                Op::OverlayExpand {
                    width,
                    height,
                    from_mini,
                } => {
                    let already_saved = with::<A, _>(hwnd, |w| w.saved_overlay).flatten();
                    let through = with::<A, _>(hwnd, |w| w.desired_through).unwrap_or(false);
                    let was_iconic = IsIconic(hwnd).as_bool();
                    let mut placement = WINDOWPLACEMENT {
                        length: size_of::<WINDOWPLACEMENT>() as u32,
                        ..Default::default()
                    };
                    let _ = GetWindowPlacement(hwnd, &mut placement);
                    let was_maximized = IsZoomed(hwnd).as_bool() || placement.showCmd == SW_SHOWMAXIMIZED.0 as u32;
                    if was_iconic || was_maximized {
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        let _ = GetWindowRect(hwnd, &mut at);
                    }
                    let saved = already_saved.unwrap_or(SavedOverlay {
                        placement,
                        screen_rect: at,
                        was_iconic,
                        was_maximized,
                    });
                    let (tw, th, work) = outer(hwnd, PANEL, (width, height), ui_scale);
                    let to_rect = clamp_rect(at.left, at.top, tw, th, work);
                    let visible = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0;
                    SetWindowLongPtrW(hwnd, GWL_STYLE, (PANEL.0 | visible) as isize);
                    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 | OVERLAY_EX;
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
                    // locked or not as the panel was: the timers of `Op::Through(true)` go on, so what answers still does
                    pass::<A>(hwnd, through);
                    with::<A, _>(hwnd, |w| {
                        w.panel = true;
                        w.overlay = true;
                        if w.saved_overlay.is_none() {
                            w.saved_overlay = Some(saved);
                        }
                        w.dirty = true;
                        w.shown = None;
                        w.renderer.set_translucent(true);
                        if from_mini {
                            w.renderer.set_overlay_fx(1.0, 1.0);
                            w.overlay_anim = Some(OverlayAnim::Morph {
                                from: at,
                                to: to_rect,
                                started: Instant::now(),
                                duration: 0.20,
                                collapsing: false,
                                to_mini: false,
                                restore_size: (width, height),
                            });
                        } else {
                            w.renderer.set_overlay_fx(0.0, 0.95);
                            w.overlay_anim = Some(OverlayAnim::Fade {
                                started: Instant::now(),
                                duration: 0.16,
                                collapsing: false,
                                to_mini: false,
                                restore_size: (width, height),
                            });
                        }
                    });
                    if from_mini {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            at.left,
                            at.top,
                            at.right - at.left,
                            at.bottom - at.top,
                            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    } else {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            to_rect.left,
                            to_rect.top,
                            tw,
                            th,
                            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                }
                Op::OverlayCollapse { width, height, to_mini } => {
                    let saved = with::<A, _>(hwnd, |w| w.saved_overlay).flatten();
                    if to_mini {
                        let to_rect = saved.map(|s| s.screen_rect).unwrap_or_else(|| {
                            let (tw, th, work) = outer(hwnd, PANEL, (width, height), ui_scale);
                            clamp_rect(at.left, at.top, tw, th, work)
                        });
                        with::<A, _>(hwnd, |w| {
                            w.overlay_anim = Some(OverlayAnim::Morph {
                                from: at,
                                to: to_rect,
                                started: Instant::now(),
                                duration: 0.20,
                                collapsing: true,
                                to_mini: true,
                                restore_size: (width, height),
                            });
                            w.dirty = true;
                        });
                    } else {
                        with::<A, _>(hwnd, |w| {
                            w.overlay_anim = Some(OverlayAnim::Fade {
                                started: Instant::now(),
                                duration: 0.16,
                                collapsing: true,
                                to_mini: false,
                                restore_size: (width, height),
                            });
                            w.dirty = true;
                            w.shown = None;
                        });
                    }
                }
                Op::Quit => {
                    let _ = DestroyWindow(hwnd);
                    return;
                }
            }
        }
    }
}

/// The title bar follows the system's light or dark setting for apps.
fn title_colour(hwnd: HWND) {
    let (mut light, mut size) = (1u32, size_of::<u32>() as u32);
    // SAFETY: a registry read into a local of the stated size, and an attribute of our own window.
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        );
        let dark = BOOL::from(light == 0);
        let size = size_of::<BOOL>() as u32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), size);
    }
}

extern "system" fn wndproc<A: App>(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // x and y in lp are signed 16-bit values
    let point = || POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    };
    let dip = |p: POINT, w: &Window<A>| (p.x as f32 / w.renderer.scale(), p.y as f32 / w.renderer.scale());
    let on_screen = || {
        let mut p = point();
        // SAFETY: converts a local point for our own window.
        unsafe {
            let _ = ScreenToClient(hwnd, &mut p);
        }
        p
    };
    let pointer = |kind| {
        tell::<A>(hwnd, |w| {
            let (x, y) = dip(point(), w);
            w.app.pointer(kind, x, y);
        })
    };
    let is_panel = || with::<A, _>(hwnd, |w| w.panel).unwrap_or(false);
    // SAFETY: standard calls on our own window; the structs passed by pointer outlive them, and the one behind
    // WM_GETMINMAXINFO and WM_DPICHANGED is the system's for the length of the message.
    unsafe {
        match msg {
            WM_WAKE => tell::<A>(hwnd, |w| w.app.woken()),
            WM_SIZE => draw::<A>(hwnd), // at once: the system's sizing loop does not return to ours
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                with::<A, _>(hwnd, |w| (w.shown, w.dirty) = (None, true));
            }
            WM_ENTERSIZEMOVE => {
                SetTimer(Some(hwnd), TIMER_MODAL, USER_TIMER_MINIMUM, None);
            }
            WM_EXITSIZEMOVE => {
                let _ = KillTimer(Some(hwnd), TIMER_MODAL);
                with::<A, _>(hwnd, |w| w.dirty = true); // it may be on another monitor now
            }
            WM_TIMER if wp.0 == TIMER_MODAL => {
                if with::<A, _>(hwnd, |w| w.dirty || w.app.animating()).unwrap_or(false) {
                    draw::<A>(hwnd);
                }
            }
            WM_TIMER if wp.0 == TIMER_TRIM => {
                let _ = KillTimer(Some(hwnd), TIMER_TRIM);
                with::<A, _>(hwnd, |w| w.renderer.trim());
            }
            WM_TIMER if wp.0 == TIMER_WAKE => {
                let _ = KillTimer(Some(hwnd), TIMER_WAKE);
                with::<A, _>(hwnd, |w| {
                    w.wake_at = None;
                    w.dirty = true;
                });
            }
            WM_TIMER if wp.0 == TIMER_THROUGH => pass::<A>(hwnd, true),
            WM_TIMER if wp.0 == TIMER_TOP => {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            }
            WM_DPICHANGED => {
                if let Some(r) = (lp.0 as *const RECT).as_ref() {
                    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
                }
                with::<A, _>(hwnd, |w| w.dirty = true);
            }
            WM_GETMINMAXINFO => {
                if let Some((min, ui_scale)) = with::<A, _>(hwnd, |w| {
                    (!w.panel && !w.overlay).then_some((w.config.min, w.renderer.ui_scale()))
                })
                .flatten()
                    && let Some(info) = (lp.0 as *mut MINMAXINFO).as_mut()
                {
                    let (x, y, _) = outer(hwnd, FRAMED, min, ui_scale);
                    info.ptMinTrackSize = POINT { x, y };
                }
            }
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
                title_colour(hwnd);
                with::<A, _>(hwnd, |w| (w.refresh_text, w.dirty) = (true, true));
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_MOUSEMOVE => {
                if with::<A, _>(hwnd, |w| !std::mem::replace(&mut w.tracking, true)).unwrap_or(false) {
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    });
                }
                pointer(Pointer::Move);
            }
            WM_MOUSELEAVE => tell::<A>(hwnd, |w| {
                w.tracking = false;
                w.app.pointer(Pointer::Leave, -1.0, -1.0);
            }),
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                pointer(Pointer::Down);
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                pointer(Pointer::Up);
            }
            WM_RBUTTONUP => tell::<A>(hwnd, |w| {
                let (x, y) = dip(point(), w);
                w.app.right_click(x, y);
            }),
            WM_MOUSEWHEEL => {
                let p = on_screen();
                tell::<A>(hwnd, |w| {
                    let (x, y) = dip(p, w);
                    w.app.wheel(x, y, (wp.0 >> 16) as i16 as f32 / WHEEL_DELTA as f32);
                });
            }
            WM_SETCURSOR if lp.0 as u16 as u32 == HTCLIENT => {
                let hand = with::<A, _>(hwnd, |w| w.app.hand()).unwrap_or(false);
                SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                return LRESULT(1);
            }
            WM_NCHITTEST if is_panel() => {
                let p = on_screen();
                let drag = with::<A, _>(hwnd, |w| {
                    let (x, y) = dip(p, w);
                    w.app.is_drag_area(x, y)
                });
                return LRESULT(if drag == Some(true) { HTCAPTION } else { HTCLIENT } as isize);
            }
            WM_NCLBUTTONDBLCLK if is_panel() => tell::<A>(hwnd, |w| w.app.double_click()),
            WM_ACTIVATE if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE => {
                tell::<A>(hwnd, |w| w.app.focus_lost());
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_HOTKEY => tell::<A>(hwnd, |w| w.app.hotkey(wp.0 as i32)),
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let mut mods = 0u32;
                if GetKeyState(VK_CONTROL.0 as i32) < 0 {
                    mods |= MOD_CONTROL.0;
                }
                if GetKeyState(VK_MENU.0 as i32) < 0 {
                    mods |= MOD_ALT.0;
                }
                if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                    mods |= MOD_SHIFT.0;
                }
                if GetKeyState(VK_LWIN.0 as i32) < 0 || GetKeyState(VK_RWIN.0 as i32) < 0 {
                    mods |= MOD_WIN.0;
                }
                let mut handled = false;
                tell::<A>(hwnd, |w| handled = w.app.key_down(wp.0 as u32, mods));
                if handled {
                    return LRESULT(0);
                }
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_DESTROY => {
                let ids = with::<A, _>(hwnd, |w| std::mem::take(&mut w.registered_hotkeys)).unwrap_or_default();
                for id in ids {
                    let _ = UnregisterHotKey(Some(hwnd), id);
                }
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

/// Creates the window and runs until it is closed.
pub fn run<A: App>(config: Config, make: impl FnOnce(Start) -> A) -> Result<()> {
    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (class, title) = (wide(config.class), wide(config.title));
    // SAFETY: class and window are made from terminated strings that outlive the calls, with a procedure for this A.
    let hwnd = unsafe {
        // fails when a manifest has set it already
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = config
            .icon
            .map(|id| LoadIconW(Some(instance), PCWSTR(id as usize as *const u16)));
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc::<A>),
            hInstance: instance,
            hIcon: icon.transpose()?.unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            FRAMED,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(instance),
            None,
        )?
    };
    let slot = RefCell::new(None);
    let result = pump(hwnd, config, &slot, make);
    // SAFETY: the state goes before the window, and nothing can reach it any more; a closed window is gone already.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        slot.take();
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
    result
}

fn pump<A: App>(
    hwnd: HWND,
    config: Config,
    slot: &RefCell<Option<Window<A>>>,
    make: impl FnOnce(Start) -> A,
) -> Result<()> {
    run_ops::<A>(hwnd, vec![Op::Framed(config.size.0, config.size.1)]);
    title_colour(hwnd);
    let renderer = Renderer::plain(hwnd)?;
    let app = make(Start {
        measure: renderer.measure(),
        waker: Waker(hwnd.0 as isize),
    });
    slot.replace(Some(Window {
        app,
        config,
        renderer,
        started: Instant::now(),
        shown: None,
        dirty: true,
        refresh_text: true,
        tracking: false,
        panel: false,
        desired_through: false,
        overlay: false,
        overlay_anim: None,
        saved_overlay: None,
        registered_hotkeys: Vec::new(),
        held: false,
        drew: false,
        wake_at: None,
        failed: None,
    }));
    // SAFETY: `run` owns the slot and clears this pointer before it goes.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, slot as *const _ as isize);
    }
    tell::<A>(hwnd, |_| {});
    draw::<A>(hwnd); // the first frame is there before the window is
    // SAFETY: shows our own window, and a standard message loop with a local message.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let mut msg = MSG::default();
        loop {
            let busy = client(hwnd).is_some() && with::<A, _>(hwnd, |w| w.dirty || w.is_animating()).unwrap_or(false);
            let action = with::<A, _>(hwnd, |w| {
                let wake = (!busy).then(|| w.app.next_wake()).flatten();
                plan_wake(busy, wake, &mut w.wake_at, Instant::now())
            })
            .unwrap_or(WakeAction::Keep);
            match action {
                WakeAction::Arm(ms) => {
                    if SetTimer(Some(hwnd), TIMER_WAKE, ms, None) == 0 {
                        with::<A, _>(hwnd, |w| w.wake_at = None);
                    }
                }
                WakeAction::Disarm => {
                    let _ = KillTimer(Some(hwnd), TIMER_WAKE);
                }
                WakeAction::Keep => {}
            }
            if !busy && GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            } else if !busy {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return failure(slot);
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            tick_overlay_anim::<A>(hwnd);
            if with::<A, _>(hwnd, |w| w.needs_draw()).unwrap_or(false) {
                draw::<A>(hwnd);
            }
        }
    }
    failure(slot)
}

fn failure<A: App>(slot: &RefCell<Option<Window<A>>>) -> Result<()> {
    slot.borrow_mut()
        .as_mut()
        .and_then(|w| w.failed.take())
        .map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Face;
    use std::rc::Rc;
    use std::sync::{Mutex, MutexGuard};

    // Win32 tests share the desktop Z-order, hotkeys, and process-global DPI awareness.
    static WINDOW_TEST_LOCK: Mutex<()> = Mutex::new(());
    fn window_test_guard() -> MutexGuard<'static, ()> {
        WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[derive(Clone, PartialEq, Debug)]
    struct Plain;
    impl Look for Plain {
        type Id = ();
        type Font = ();
        type Icon = ();
        type Image = ();
        fn font_files() -> &'static [&'static [u8]] {
            &[]
        }
        fn face(_: ()) -> Face {
            Face {
                family: "Microsoft YaHei UI",
                max_weight: 999,
                fallback: None,
            }
        }
        fn icon(_: ()) -> &'static str {
            ""
        }
        fn image(_: ()) -> &'static [u8] {
            &[]
        }
    }

    /// Asks for one thing per frame and writes down every size it is given.
    struct Asks(Vec<Op>, Rc<RefCell<Vec<(i32, i32)>>>);
    impl App for Asks {
        type Look = Plain;
        fn tick(&mut self, _: f64, (w, h): (f32, f32), _: f32) {
            let size = (w.round() as i32, h.round() as i32);
            if self.1.borrow().last() != Some(&size) {
                self.1.borrow_mut().push(size);
            }
        }
        fn scene(&self) -> Scene<Plain> {
            Scene {
                height: 0.0,
                items: Vec::new(),
            }
        }
        fn take_ops(&mut self) -> Vec<Op> {
            self.0.pop().into_iter().collect()
        }
    }

    /// The last thing asked for closes the window before it is ever shown.
    #[test]
    fn the_client_area_has_the_size_asked_for_with_a_frame_and_without() -> Result<()> {
        let _guard = window_test_guard();
        let config = Config {
            title: "",
            class: "KitWindowTest",
            size: (300.0, 200.0),
            min: (250.0, 100.0),
            icon: None,
        };
        let mut ops = vec![
            Op::Height(320.0),
            Op::Panel(120.0, 60.0),
            Op::Framed(400.0, 240.0),
            Op::Height(20.0),
            Op::Quit,
        ];
        ops.reverse();
        let sizes = Rc::<RefCell<_>>::default();
        run(config, |_| Asks(ops, sizes.clone()))?;
        assert_eq!(*sizes.borrow(), [(300, 320), (120, 60), (400, 240), (400, 100)]);
        Ok(())
    }

    /// Asks for one thing per frame and writes down whether the mouse went through the window before it.
    struct Passes(Vec<Op>, Rc<RefCell<Vec<bool>>>);
    impl App for Passes {
        type Look = Plain;
        fn tick(&mut self, _: f64, _: (f32, f32), _: f32) {
            // SAFETY: reads the styles of this test's own window.
            let style = unsafe {
                // one more frame comes after the window is closed
                let Ok(hwnd) = FindWindowW(w!("KitThroughTest"), None) else {
                    return;
                };
                GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32
            };
            self.1.borrow_mut().push(style & THROUGH == THROUGH);
        }
        fn scene(&self) -> Scene<Plain> {
            Scene {
                height: 0.0,
                items: Vec::new(),
            }
        }
        fn animating(&self) -> bool {
            true
        }
        fn take_ops(&mut self) -> Vec<Op> {
            self.0.pop().into_iter().collect()
        }
    }

    #[test]
    fn the_mouse_goes_through_a_panel_until_it_has_its_frame_back() -> Result<()> {
        let _guard = window_test_guard();
        let config = Config {
            title: "",
            class: "KitThroughTest",
            size: (300.0, 200.0),
            min: (250.0, 100.0),
            icon: None,
        };
        let mut ops = vec![
            Op::Panel(120.0, 60.0),
            Op::Through(true),
            Op::Framed(300.0, 200.0),
            Op::Through(true),
            Op::Through(false),
            Op::Quit,
        ];
        ops.reverse();
        let seen = Rc::<RefCell<_>>::default();
        run(config, |_| Passes(ops, seen.clone()))?;
        let mut seen = seen.borrow().clone();
        seen.dedup();
        assert_eq!(seen, [false, true, false, true, false]);
        Ok(())
    }

    #[test]
    fn scale_changes_logical_size_and_scale_factor() -> Result<()> {
        let _guard = window_test_guard();
        struct ScaleApp(Vec<Op>, Rc<RefCell<Vec<(f32, f32)>>>);
        impl App for ScaleApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, (w, _): (f32, f32), scale: f32) {
                self.1.borrow_mut().push((w, scale));
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 0.0,
                    items: Vec::new(),
                }
            }
            fn take_ops(&mut self) -> Vec<Op> {
                self.0.pop().into_iter().collect()
            }
        }
        let config = Config {
            title: "",
            class: "KitScaleTest",
            size: (400.0, 300.0),
            min: (200.0, 150.0),
            icon: None,
        };
        let mut ops = vec![Op::Framed(400.0, 300.0), Op::Scale(0.8), Op::Quit];
        ops.reverse();
        let seen = Rc::<RefCell<Vec<(f32, f32)>>>::default();
        run(config, |_| ScaleApp(ops, seen.clone()))?;
        let seen = seen.borrow();
        assert!(seen.len() >= 2);
        let first = seen[0];
        let last = seen[seen.len() - 1];
        assert!((last.1 / first.1 - 0.8).abs() < 0.01);
        assert!((last.0 / first.0 - 1.25).abs() < 0.02);
        Ok(())
    }

    #[test]
    fn register_hotkey_reports_status_and_overlay_sets_exstyle() -> Result<()> {
        let _guard = window_test_guard();
        struct HotkeyOverlayApp {
            step: usize,
            reg: Rc<RefCell<Vec<(i32, bool)>>>,
            styles: Rc<RefCell<Vec<u32>>>,
        }
        impl App for HotkeyOverlayApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, _: (f32, f32), _: f32) {
                // SAFETY: reads the styles of this test's own window.
                let style = unsafe {
                    let Ok(hwnd) = FindWindowW(w!("KitHotkeyOverlayTest"), None) else {
                        return;
                    };
                    GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32
                };
                self.styles.borrow_mut().push(style);
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 0.0,
                    items: Vec::new(),
                }
            }
            fn hotkey_registered(&mut self, id: i32, ok: bool) {
                self.reg.borrow_mut().push((id, ok));
            }
            fn take_ops(&mut self) -> Vec<Op> {
                self.step += 1;
                match self.step {
                    1 => vec![Op::RegisterHotKey {
                        id: 1,
                        modifiers: MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0,
                        vk: 0x7B, // VK_F12
                    }],
                    2 => vec![Op::OverlayExpand {
                        width: 400.0,
                        height: 300.0,
                        from_mini: false,
                    }],
                    3 => vec![Op::UnregisterHotKey(1), Op::Quit],
                    _ => Vec::new(),
                }
            }
        }
        let config = Config {
            title: "",
            class: "KitHotkeyOverlayTest",
            size: (300.0, 200.0),
            min: (200.0, 150.0),
            icon: None,
        };
        let reg = Rc::<RefCell<Vec<(i32, bool)>>>::default();
        let styles = Rc::<RefCell<Vec<u32>>>::default();
        run(config, |_| HotkeyOverlayApp {
            step: 0,
            reg: reg.clone(),
            styles: styles.clone(),
        })?;
        assert!(!reg.borrow().is_empty());
        assert_eq!(reg.borrow()[0].0, 1);
        assert!(styles.borrow().iter().any(|&s| (s & OVERLAY_EX) == OVERLAY_EX));
        Ok(())
    }

    #[test]
    fn scale_up_clamps_window_to_min_logical_size() -> Result<()> {
        let _guard = window_test_guard();
        struct ScaleUpApp {
            step: usize,
            sizes: Rc<RefCell<Vec<(f32, f32)>>>,
        }
        impl App for ScaleUpApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, size: (f32, f32), _: f32) {
                self.sizes.borrow_mut().push(size);
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 0.0,
                    items: Vec::new(),
                }
            }
            fn take_ops(&mut self) -> Vec<Op> {
                self.step += 1;
                match self.step {
                    1 => vec![Op::Scale(0.8), Op::Framed(480.0, 400.0)],
                    2 => vec![Op::Scale(1.1)],
                    3 => vec![Op::Quit],
                    _ => Vec::new(),
                }
            }
        }
        let config = Config {
            title: "",
            class: "KitScaleUpMinTest",
            size: (480.0, 400.0),
            min: (480.0, 400.0),
            icon: None,
        };
        let sizes = Rc::<RefCell<Vec<(f32, f32)>>>::default();
        run(config, |_| ScaleUpApp {
            step: 0,
            sizes: sizes.clone(),
        })?;
        let last = sizes.borrow().last().copied().unwrap_or((0.0, 0.0));
        assert!(last.0 >= 479.0 && last.1 >= 399.0, "expected >= 480x400, got {last:?}");
        Ok(())
    }

    #[test]
    fn locked_mini_restores_desired_through_after_overlay_round_trip() -> Result<()> {
        let _guard = window_test_guard();
        struct RoundTripApp {
            step: usize,
            collapsed_ticks: usize,
            throughs: Rc<RefCell<Vec<bool>>>,
        }
        impl App for RoundTripApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, _: (f32, f32), _: f32) {
                // SAFETY: reads the styles of this test's own window.
                let ex = unsafe {
                    let Ok(hwnd) = FindWindowW(w!("KitMiniThroughRoundTripTest"), None) else {
                        return;
                    };
                    GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32
                };
                if self.step >= 4 && (ex & WS_EX_NOACTIVATE.0) == 0 {
                    self.collapsed_ticks += 1;
                }
                self.throughs.borrow_mut().push((ex & THROUGH) == THROUGH);
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 0.0,
                    items: Vec::new(),
                }
            }
            fn animating(&self) -> bool {
                self.collapsed_ticks < 2
            }
            fn is_drag_area(&self, _x: f32, _y: f32) -> bool {
                true
            }
            fn take_ops(&mut self) -> Vec<Op> {
                if self.collapsed_ticks >= 2 {
                    return vec![Op::Quit];
                }
                self.step += 1;
                match self.step {
                    1 => vec![Op::Panel(260.0, 174.0)],
                    2 => vec![Op::Through(true)],
                    3 => vec![Op::OverlayExpand {
                        width: 480.0,
                        height: 400.0,
                        from_mini: true,
                    }],
                    4 => vec![Op::OverlayCollapse {
                        width: 260.0,
                        height: 174.0,
                        to_mini: true,
                    }],
                    _ => Vec::new(),
                }
            }
        }
        let config = Config {
            title: "",
            class: "KitMiniThroughRoundTripTest",
            size: (480.0, 400.0),
            min: (480.0, 400.0),
            icon: None,
        };
        let throughs = Rc::<RefCell<Vec<bool>>>::default();
        run(config, |_| RoundTripApp {
            step: 0,
            collapsed_ticks: 0,
            throughs: throughs.clone(),
        })?;
        assert_eq!(throughs.borrow().last().copied(), Some(true));
        Ok(())
    }

    /// The overlay follows `Op::Through`: (overlay, through) of every tick, and of the panel it collapses to.
    fn overlay_through_samples(
        class: PCWSTR,
        name: &'static str,
        script: fn(usize) -> Vec<Op>,
    ) -> Result<Vec<(bool, bool)>> {
        struct LockApp {
            class: PCWSTR,
            script: fn(usize) -> Vec<Op>,
            step: usize,
            collapsed_ticks: usize,
            seen: Rc<RefCell<Vec<(bool, bool)>>>,
        }
        impl App for LockApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, _: (f32, f32), _: f32) {
                // SAFETY: reads the styles of this test's own window.
                let ex = unsafe {
                    let Ok(hwnd) = FindWindowW(self.class, None) else {
                        return;
                    };
                    GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32
                };
                let overlay = (ex & WS_EX_NOACTIVATE.0) != 0;
                // the script is over once a step has nothing to do
                if !overlay && self.step > 0 && (self.script)(self.step).is_empty() {
                    self.collapsed_ticks += 1;
                }
                self.seen.borrow_mut().push((overlay, (ex & THROUGH) == THROUGH));
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 0.0,
                    items: Vec::new(),
                }
            }
            fn animating(&self) -> bool {
                true
            }
            fn is_drag_area(&self, _x: f32, _y: f32) -> bool {
                true
            }
            fn take_ops(&mut self) -> Vec<Op> {
                if self.collapsed_ticks >= 2 {
                    return vec![Op::Quit];
                }
                self.step += 1;
                (self.script)(self.step)
            }
        }
        let config = Config {
            title: "",
            class: name,
            size: (480.0, 400.0),
            min: (480.0, 400.0),
            icon: None,
        };
        let seen = Rc::<RefCell<Vec<(bool, bool)>>>::default();
        run(config, |_| LockApp {
            class,
            script,
            step: 0,
            collapsed_ticks: 0,
            seen: seen.clone(),
        })?;
        Ok(seen.take())
    }

    #[test]
    fn overlay_from_an_unlocked_panel_answers_the_mouse() -> Result<()> {
        let _guard = window_test_guard();
        let seen = overlay_through_samples(
            w!("KitOverlayUnlockedTest"),
            "KitOverlayUnlockedTest",
            |step| match step {
                1 => vec![Op::Panel(260.0, 174.0)],
                2 => vec![Op::OverlayExpand {
                    width: 480.0,
                    height: 400.0,
                    from_mini: true,
                }],
                3..=5 => vec![Op::Through(false)], // a few frames in the overlay
                6 => vec![Op::OverlayCollapse {
                    width: 260.0,
                    height: 174.0,
                    to_mini: true,
                }],
                _ => Vec::new(),
            },
        )?;
        assert!(
            seen.iter().any(|&(overlay, _)| overlay),
            "the overlay was never on show"
        );
        assert!(
            seen.iter().all(|&(_, through)| !through),
            "an unlocked overlay let the mouse through"
        );
        Ok(())
    }

    #[test]
    fn unlocking_in_the_overlay_stays_unlocked_in_the_panel() -> Result<()> {
        let _guard = window_test_guard();
        let seen = overlay_through_samples(w!("KitOverlayUnlockTest"), "KitOverlayUnlockTest", |step| match step {
            1 => vec![Op::Panel(260.0, 174.0)],
            2 => vec![Op::Through(true)],
            3 => vec![Op::OverlayExpand {
                width: 480.0,
                height: 400.0,
                from_mini: true,
            }],
            4 => vec![Op::Through(false)],
            5 => vec![Op::OverlayCollapse {
                width: 260.0,
                height: 174.0,
                to_mini: true,
            }],
            _ => Vec::new(),
        })?;
        assert_eq!(
            seen.last().copied(),
            Some((false, false)),
            "the panel was locked again after the overlay"
        );
        Ok(())
    }

    #[test]
    fn held_slot_tracks_early_returns_device_loss_and_morph_wm_size() -> Result<()> {
        let _guard = window_test_guard();
        struct SlotApp {
            animating: bool,
            height: f32,
            track_height: bool,
            ops: Vec<Op>,
            ticks: usize,
        }
        impl App for SlotApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, (_, h): (f32, f32), _: f32) {
                self.ticks += 1;
                if self.track_height {
                    self.height = h;
                }
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: self.height,
                    items: Vec::new(),
                }
            }
            fn animating(&self) -> bool {
                self.animating
            }
            fn take_ops(&mut self) -> Vec<Op> {
                std::mem::take(&mut self.ops)
            }
        }

        let wide: Vec<u16> = "KitHeldSlotTest".encode_utf16().chain(Some(0)).collect();
        // SAFETY: hidden test-owned window with matching wndproc; GWLP_USERDATA is cleared before drop.
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc::<SlotApp>),
                hInstance: instance,
                lpszClassName: PCWSTR(wide.as_ptr()),
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(wide.as_ptr()),
                w!(""),
                WS_POPUP,
                0,
                0,
                200,
                120,
                None,
                None,
                Some(instance),
                None,
            )?;
            let config = Config {
                title: "",
                class: "KitHeldSlotTest",
                size: (200.0, 120.0),
                min: (100.0, 80.0),
                icon: None,
            };
            let renderer = Renderer::plain(hwnd)?;
            let slot = RefCell::new(Some(Window {
                app: SlotApp {
                    animating: false,
                    height: 100.0,
                    track_height: false,
                    ops: Vec::new(),
                    ticks: 0,
                },
                config,
                renderer,
                started: Instant::now(),
                shown: None,
                dirty: true,
                refresh_text: false,
                tracking: false,
                panel: false,
                desired_through: false,
                overlay: false,
                overlay_anim: None,
                saved_overlay: None,
                registered_hotkeys: Vec::new(),
                held: false,
                drew: false,
                wake_at: None,
                failed: None,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &slot as *const _ as isize);

            let result = (|| -> Result<()> {
                let check = |f: &mut dyn FnMut(&mut Window<SlotApp>) -> Result<()>| -> Result<()> {
                    let mut guard = slot.borrow_mut();
                    let w = guard.as_mut().ok_or(Error::from(E_POINTER))?;
                    f(w)
                };

                // 1. Initial present acquires and releases the frame slot.
                check(&mut |w| {
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(!w.held);
                    assert!(w.drew);
                    Ok(())
                })?;

                // 2. Animating frame with non-empty ops early-returns while keeping `held == true`.
                check(&mut |w| {
                    w.app.animating = true;
                    w.app.ops = vec![Op::Through(false)];
                    let ops = w.frame(hwnd)?;
                    assert_eq!(ops, vec![Op::Through(false)]);
                    assert!(w.held, "pre-waited slot must stay held across ops early return");
                    Ok(())
                })?;

                // 3. Unchanged scene while `held == true` must not re-wait (no 1000ms stall) and stays held.
                check(&mut |w| {
                    let t0 = Instant::now();
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(t0.elapsed() < Duration::from_millis(500), "stalled on held slot");
                    assert!(w.held, "unchanged scene early return must keep slot held");
                    Ok(())
                })?;

                // 4. Changed scene consumes the already-held slot without stalling and clears `held`.
                check(&mut |w| {
                    w.app.height = 110.0;
                    let t0 = Instant::now();
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(t0.elapsed() < Duration::from_millis(500), "stalled before present");
                    assert!(!w.held, "present must release held slot");
                    Ok(())
                })?;

                // 5. Unchanged animating frame acquires `held`; later non-animating change consumes it.
                check(&mut |w| {
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(w.held);
                    w.app.animating = false;
                    w.app.height = 115.0;
                    let t0 = Instant::now();
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(
                        t0.elapsed() < Duration::from_millis(500),
                        "stalled on non-animating present"
                    );
                    assert!(!w.held);
                    Ok(())
                })?;

                // 6. Device loss while `held == true`: `prepare()` recreating DeviceResources clears `held`
                // even if the frame early-returns via ops before `render()`.
                check(&mut |w| {
                    w.app.animating = true;
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(w.held);
                    w.renderer.lose_device();
                    w.app.animating = false;
                    w.app.ops = vec![Op::Through(false)];
                    assert_eq!(w.frame(hwnd)?, vec![Op::Through(false)]);
                    assert!(!w.held, "recreating DeviceResources must clear stale held flag");
                    // Subsequent present on the fresh swap chain works cleanly without stalling.
                    let t0 = Instant::now();
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(t0.elapsed() < Duration::from_millis(500));
                    assert!(!w.held);
                    Ok(())
                })?;

                // 7. Morph tick triggering synchronous WM_SIZE already draws; `needs_draw()` must be false.
                check(&mut |w| {
                    w.app.track_height = true;
                    w.overlay_anim = Some(OverlayAnim::Morph {
                        from: RECT {
                            left: 0,
                            top: 0,
                            right: 200,
                            bottom: 120,
                        },
                        to: RECT {
                            left: 0,
                            top: 0,
                            right: 320,
                            bottom: 220,
                        },
                        started: Instant::now() - Duration::from_millis(50),
                        duration: 1.0,
                        collapsing: false,
                        to_mini: false,
                        restore_size: (320.0, 220.0),
                    });
                    w.dirty = false;
                    Ok(())
                })?;
                let ticks_before = with::<SlotApp, _>(hwnd, |w| w.app.ticks).unwrap_or(0);
                let t0 = Instant::now();
                tick_overlay_anim::<SlotApp>(hwnd);
                assert!(t0.elapsed() < Duration::from_millis(500));
                check(&mut |w| {
                    assert_eq!(w.app.ticks, ticks_before + 1, "WM_SIZE should draw exactly once");
                    assert!(w.drew);
                    assert!(!w.held);
                    assert!(!w.needs_draw(), "must not invoke redundant second draw after WM_SIZE");
                    Ok(())
                })?;

                // 8. Morph tick with unchanged rect (no WM_SIZE) still asks pump to draw; drawing leaves
                // `held == true` on unchanged scene, and the next WM_SIZE resize consumes that held slot.
                let mut cur = RECT::default();
                let _ = GetWindowRect(hwnd, &mut cur);
                check(&mut |w| {
                    w.overlay_anim = Some(OverlayAnim::Morph {
                        from: cur,
                        to: cur,
                        started: Instant::now() - Duration::from_millis(50),
                        duration: 1.0,
                        collapsing: false,
                        to_mini: false,
                        restore_size: (320.0, 220.0),
                    });
                    w.dirty = false;
                    Ok(())
                })?;
                tick_overlay_anim::<SlotApp>(hwnd);
                check(&mut |w| {
                    assert!(!w.drew);
                    assert!(
                        w.needs_draw(),
                        "must still draw when SetWindowPos did not trigger WM_SIZE"
                    );
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(w.held, "unchanged morph frame keeps slot held");
                    w.overlay_anim = Some(OverlayAnim::Morph {
                        from: cur,
                        to: RECT {
                            left: cur.left,
                            top: cur.top,
                            right: cur.right + 40,
                            bottom: cur.bottom + 30,
                        },
                        started: Instant::now() - Duration::from_millis(50),
                        duration: 1.0,
                        collapsing: false,
                        to_mini: false,
                        restore_size: (360.0, 250.0),
                    });
                    Ok(())
                })?;
                let t0 = Instant::now();
                tick_overlay_anim::<SlotApp>(hwnd);
                assert!(
                    t0.elapsed() < Duration::from_millis(500),
                    "WM_SIZE stalled on held slot"
                );
                check(&mut |w| {
                    assert!(w.drew);
                    assert!(!w.held, "WM_SIZE present must release held slot across ResizeBuffers");
                    assert!(!w.needs_draw());
                    Ok(())
                })?;

                Ok(())
            })();

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            slot.take();
            let _ = DestroyWindow(hwnd);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE);
            result
        }
    }

    struct StaticApp;
    impl App for StaticApp {
        type Look = Plain;
        fn tick(&mut self, _: f64, _: (f32, f32), _: f32) {}
        fn scene(&self) -> Scene<Plain> {
            Scene {
                height: 100.0,
                items: Vec::new(),
            }
        }
    }

    #[test]
    fn overlay_morph_paces_unchanged_frames_with_dwm_flush() -> Result<()> {
        let _guard = window_test_guard();
        let wide: Vec<u16> = "KitMorphFlushTest".encode_utf16().chain(Some(0)).collect();
        // SAFETY: hidden test-owned window with matching wndproc; GWLP_USERDATA is cleared before drop.
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc::<StaticApp>),
                hInstance: instance,
                lpszClassName: PCWSTR(wide.as_ptr()),
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(wide.as_ptr()),
                w!(""),
                WS_POPUP,
                0,
                0,
                200,
                120,
                None,
                None,
                Some(instance),
                None,
            )?;
            let config = Config {
                title: "",
                class: "KitMorphFlushTest",
                size: (200.0, 120.0),
                min: (100.0, 80.0),
                icon: None,
            };
            let renderer = Renderer::plain(hwnd)?;
            let slot = RefCell::new(Some(Window {
                app: StaticApp,
                config,
                renderer,
                started: Instant::now(),
                shown: None,
                dirty: true,
                refresh_text: false,
                tracking: false,
                panel: false,
                desired_through: false,
                overlay: false,
                overlay_anim: None,
                saved_overlay: None,
                registered_hotkeys: Vec::new(),
                held: false,
                drew: false,
                wake_at: None,
                failed: None,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &slot as *const _ as isize);

            let result = (|| -> Result<()> {
                let mut cur = RECT::default();
                let _ = GetWindowRect(hwnd, &mut cur);
                {
                    let mut guard = slot.borrow_mut();
                    let w = guard.as_mut().ok_or(Error::from(E_POINTER))?;
                    assert!(w.frame(hwnd)?.is_empty());
                    assert!(!w.is_animating());
                    w.overlay_anim = Some(OverlayAnim::Morph {
                        from: cur,
                        to: cur,
                        started: Instant::now(),
                        duration: 1.0,
                        collapsing: false,
                        to_mini: false,
                        restore_size: (200.0, 120.0),
                    });
                    assert!(w.is_animating(), "overlay_anim alone must count as animating");
                }

                let dwm_active = DwmFlush().is_ok();
                let t0 = Instant::now();
                let mut frames = 0usize;
                while t0.elapsed() < Duration::from_millis(60) {
                    tick_overlay_anim::<StaticApp>(hwnd);
                    let mut guard = slot.borrow_mut();
                    let w = guard.as_mut().ok_or(Error::from(E_POINTER))?;
                    if w.needs_draw() {
                        assert!(w.frame(hwnd)?.is_empty());
                        frames += 1;
                    }
                    if !dwm_active && frames >= 3 {
                        break;
                    }
                }
                if dwm_active {
                    assert!(
                        (1..=45).contains(&frames),
                        "expected VSync-paced morph loop in 60ms, got {frames} frames"
                    );
                }

                let mut guard = slot.borrow_mut();
                let w = guard.as_mut().ok_or(Error::from(E_POINTER))?;
                w.overlay_anim = None;
                assert!(!w.is_animating());
                Ok(())
            })();

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            slot.take();
            let _ = DestroyWindow(hwnd);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE);
            result
        }
    }

    #[test]
    fn direct_framed_and_panel_exit_from_overlay_clears_styles_and_saved_state() -> Result<()> {
        let _guard = window_test_guard();
        let wide: Vec<u16> = "KitOverlayDirectExitTest".encode_utf16().chain(Some(0)).collect();
        // SAFETY: hidden test-owned window with matching wndproc; GWLP_USERDATA is cleared before drop.
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc::<StaticApp>),
                hInstance: instance,
                lpszClassName: PCWSTR(wide.as_ptr()),
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(wide.as_ptr()),
                w!(""),
                FRAMED,
                0,
                0,
                300,
                200,
                None,
                None,
                Some(instance),
                None,
            )?;
            let config = Config {
                title: "",
                class: "KitOverlayDirectExitTest",
                size: (300.0, 200.0),
                min: (200.0, 150.0),
                icon: None,
            };
            let renderer = Renderer::plain(hwnd)?;
            let slot = RefCell::new(Some(Window {
                app: StaticApp,
                config,
                renderer,
                started: Instant::now(),
                shown: None,
                dirty: true,
                refresh_text: false,
                tracking: false,
                panel: false,
                desired_through: false,
                overlay: false,
                overlay_anim: None,
                saved_overlay: None,
                registered_hotkeys: Vec::new(),
                held: false,
                drew: false,
                wake_at: None,
                failed: None,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &slot as *const _ as isize);

            let ex = || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let overlay_bits = WS_EX_NOACTIVATE.0 | THROUGH;

            // 1. Overlay -> direct Op::Framed clears saved_overlay, WS_EX_NOACTIVATE, THROUGH.
            run_ops::<StaticApp>(
                hwnd,
                vec![Op::OverlayExpand {
                    width: 320.0,
                    height: 220.0,
                    from_mini: false,
                }],
            );
            // not locked: the overlay answers the mouse
            assert_eq!(ex() & overlay_bits, WS_EX_NOACTIVATE.0);
            assert!(with::<StaticApp, _>(hwnd, |w| w.overlay && w.saved_overlay.is_some()) == Some(true));

            run_ops::<StaticApp>(hwnd, vec![Op::Framed(280.0, 180.0)]);
            let style = ex();
            assert_eq!(style & WS_EX_NOACTIVATE.0, 0, "Op::Framed must strip WS_EX_NOACTIVATE");
            assert_eq!(style & THROUGH, 0, "Op::Framed must strip THROUGH");
            assert!(
                with::<StaticApp, _>(hwnd, |w| {
                    !w.overlay && w.overlay_anim.is_none() && w.saved_overlay.is_none()
                }) == Some(true)
            );

            // 2. Overlay (desired_through == false) -> direct Op::Panel strips WS_EX_NOACTIVATE and THROUGH.
            run_ops::<StaticApp>(
                hwnd,
                vec![Op::OverlayExpand {
                    width: 320.0,
                    height: 220.0,
                    from_mini: false,
                }],
            );
            assert_eq!(ex() & overlay_bits, WS_EX_NOACTIVATE.0);
            run_ops::<StaticApp>(hwnd, vec![Op::Panel(220.0, 140.0)]);
            let style = ex();
            assert_eq!(style & WS_EX_NOACTIVATE.0, 0, "Op::Panel must strip WS_EX_NOACTIVATE");
            assert_eq!(
                style & THROUGH,
                0,
                "Op::Panel without desired_through must strip THROUGH"
            );
            assert!(
                with::<StaticApp, _>(hwnd, |w| {
                    w.panel && !w.overlay && w.overlay_anim.is_none() && w.saved_overlay.is_none()
                }) == Some(true)
            );

            // 3. Locked panel (desired_through == true) -> Overlay -> direct Op::Panel strips WS_EX_NOACTIVATE
            //    but preserves THROUGH and clears saved_overlay.
            run_ops::<StaticApp>(hwnd, vec![Op::Through(true)]);
            run_ops::<StaticApp>(
                hwnd,
                vec![Op::OverlayExpand {
                    width: 320.0,
                    height: 220.0,
                    from_mini: true,
                }],
            );
            run_ops::<StaticApp>(hwnd, vec![Op::Panel(220.0, 140.0)]);
            let style = ex();
            assert_eq!(style & WS_EX_NOACTIVATE.0, 0, "Op::Panel must strip WS_EX_NOACTIVATE");
            assert_eq!(style & THROUGH, THROUGH, "Op::Panel with desired_through keeps THROUGH");
            assert!(
                with::<StaticApp, _>(hwnd, |w| !w.overlay && w.saved_overlay.is_none() && w.desired_through)
                    == Some(true)
            );
            run_ops::<StaticApp>(hwnd, vec![Op::Through(false)]);

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            slot.take();
            let _ = DestroyWindow(hwnd);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE);
            Ok(())
        }
    }

    #[test]
    fn a_layered_window_stays_layered_when_the_mouse_is_let_back_in() {
        let own = WS_EX_TOPMOST.0;
        for layered in [false, true] {
            assert_eq!(through_style(own, true, layered), own | THROUGH);
        }
        assert_eq!(through_style(own | THROUGH, false, false), own);
        assert_eq!(through_style(own | THROUGH, false, true), own | WS_EX_LAYERED.0);
    }

    #[test]
    fn plan_wake_preserves_armed_deadline_and_allows_earlier_or_disarm() {
        let t0 = Instant::now();
        let mut wake_at = None;

        // First request arms the timer.
        assert_eq!(plan_wake(false, Some(0.5), &mut wake_at, t0), WakeAction::Arm(500));
        assert_eq!(wake_at, Some(t0 + Duration::from_millis(500)));

        // Repeated idle wake (e.g. TIMER_THROUGH every 50ms) must NOT reset the armed deadline.
        let t1 = t0 + Duration::from_millis(50);
        assert_eq!(plan_wake(false, Some(0.5), &mut wake_at, t1), WakeAction::Keep);
        assert_eq!(wake_at, Some(t0 + Duration::from_millis(500)));

        // Equal deadline also keeps the existing timer.
        let t2 = t0 + Duration::from_millis(100);
        assert_eq!(plan_wake(false, Some(0.4), &mut wake_at, t2), WakeAction::Keep);
        assert_eq!(wake_at, Some(t0 + Duration::from_millis(500)));

        // Strictly earlier deadline re-arms to the shorter wait.
        assert_eq!(plan_wake(false, Some(0.1), &mut wake_at, t2), WakeAction::Arm(100));
        assert_eq!(wake_at, Some(t2 + Duration::from_millis(100)));

        // Busy disarms once and clears wake_at; subsequent busy passes are no-ops.
        assert_eq!(plan_wake(true, Some(0.1), &mut wake_at, t2), WakeAction::Disarm);
        assert_eq!(wake_at, None);
        assert_eq!(plan_wake(true, Some(0.1), &mut wake_at, t2), WakeAction::Keep);

        // Returning None when idle disarms and clears wake_at.
        assert_eq!(plan_wake(false, Some(0.25), &mut wake_at, t2), WakeAction::Arm(250));
        assert_eq!(plan_wake(false, None, &mut wake_at, t2), WakeAction::Disarm);
        assert_eq!(wake_at, None);
        assert_eq!(plan_wake(false, None, &mut wake_at, t2), WakeAction::Keep);
    }

    #[test]
    fn wake_timer_fires_on_locked_panel_despite_through_timer() -> Result<()> {
        let _guard = window_test_guard();
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct WakeApp {
            step: usize,
            armed_at: Option<f64>,
            done: Arc<AtomicBool>,
            woke: Rc<RefCell<bool>>,
            quit: bool,
        }
        impl App for WakeApp {
            type Look = Plain;
            fn tick(&mut self, now: f64, _: (f32, f32), _: f32) {
                if self.step >= 1 {
                    match self.armed_at {
                        None => self.armed_at = Some(now),
                        Some(t0) if now - t0 >= 0.12 => {
                            *self.woke.borrow_mut() = true;
                            self.done.store(true, Ordering::Relaxed);
                            self.quit = true;
                        }
                        _ => {}
                    }
                }
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 60.0,
                    items: Vec::new(),
                }
            }
            fn next_wake(&self) -> Option<f64> {
                (self.armed_at.is_some() && !self.quit).then_some(0.16)
            }
            fn woken(&mut self) {
                self.quit = true;
            }
            fn take_ops(&mut self) -> Vec<Op> {
                if self.quit {
                    return vec![Op::Quit];
                }
                if self.step == 0 {
                    self.step = 1;
                    return vec![Op::Panel(120.0, 60.0), Op::Through(true)];
                }
                Vec::new()
            }
        }

        let config = Config {
            title: "",
            class: "KitWakeTimerThroughTest",
            size: (200.0, 120.0),
            min: (100.0, 80.0),
            icon: None,
        };
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let woke = Rc::new(RefCell::new(false));
        run(config, |start| {
            let done_w = done.clone();
            let timed_out_w = timed_out.clone();
            let waker = start.waker;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                if !done_w.load(Ordering::Relaxed) {
                    timed_out_w.store(true, Ordering::Relaxed);
                    waker.wake();
                }
            });
            WakeApp {
                step: 0,
                armed_at: None,
                done: done.clone(),
                woke: woke.clone(),
                quit: false,
            }
        })?;
        assert!(
            *woke.borrow() && !timed_out.load(Ordering::Relaxed),
            "TIMER_WAKE was starved by TIMER_THROUGH"
        );
        Ok(())
    }

    #[test]
    fn waker_is_zoomed_tracks_null_normal_and_maximized_window() -> Result<()> {
        let _guard = window_test_guard();
        extern "system" fn def_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            // SAFETY: delegates directly to DefWindowProcW for this test window.
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        assert!(!Waker(0).is_zoomed());
        let wide: Vec<u16> = "KitWakerZoomedTest".encode_utf16().chain(Some(0)).collect();
        // SAFETY: test-owned hidden windows with standard DefWindowProcW, destroyed before return.
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(def_proc),
                hInstance: instance,
                lpszClassName: PCWSTR(wide.as_ptr()),
                ..Default::default()
            });
            let normal = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(wide.as_ptr()),
                w!(""),
                FRAMED,
                0,
                0,
                300,
                200,
                None,
                None,
                Some(instance),
                None,
            )?;
            let maximized = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(wide.as_ptr()),
                w!(""),
                WINDOW_STYLE(FRAMED.0 | WS_MAXIMIZE.0),
                0,
                0,
                300,
                200,
                None,
                None,
                Some(instance),
                None,
            )?;
            let w_normal = Waker(normal.0 as isize);
            let w_max = Waker(maximized.0 as isize);
            let normal_zoomed = w_normal.is_zoomed();
            let max_zoomed = w_max.is_zoomed();
            let _ = DestroyWindow(normal);
            let _ = DestroyWindow(maximized);
            let destroyed_zoomed = w_max.is_zoomed();

            assert!(!normal_zoomed);
            assert!(max_zoomed);
            assert!(!destroyed_zoomed);
        }
        Ok(())
    }

    #[test]
    fn the_right_button_let_go_is_told_in_dips() -> Result<()> {
        let _guard = window_test_guard();
        struct RightApp {
            scale: f32,
            told: Rc<RefCell<Vec<(i32, i32)>>>,
            quit: bool,
        }
        impl App for RightApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, _: (f32, f32), scale: f32) {
                self.scale = scale;
            }
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 60.0,
                    items: Vec::new(),
                }
            }
            fn right_click(&mut self, x: f32, y: f32) {
                let px = |v: f32| (v * self.scale).round() as i32;
                self.told.borrow_mut().push((px(x), px(y)));
            }
            fn woken(&mut self) {
                self.quit = true;
            }
            fn take_ops(&mut self) -> Vec<Op> {
                if self.quit { vec![Op::Quit] } else { Vec::new() }
            }
        }
        let config = Config {
            title: "",
            class: "KitRightClickTest",
            size: (200.0, 120.0),
            min: (100.0, 80.0),
            icon: None,
        };
        let told = Rc::new(RefCell::new(Vec::new()));
        run(config, |start| {
            // SAFETY: posts to our own window, which is there until `run` returns; the wake after it ends the test.
            unsafe {
                let hwnd = HWND(start.waker.0 as *mut _);
                let _ = PostMessageW(Some(hwnd), WM_RBUTTONUP, WPARAM(0), LPARAM(37 | (21 << 16)));
            }
            start.waker.wake();
            RightApp {
                scale: 1.0,
                told: told.clone(),
                quit: false,
            }
        })?;
        assert_eq!(*told.borrow(), [(37, 21)]);
        Ok(())
    }

    #[test]
    fn wm_activate_inactive_calls_focus_lost_and_runs_ops() -> Result<()> {
        let _guard = WINDOW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct FocusApp {
            lost: usize,
            ops: Vec<Op>,
        }
        impl App for FocusApp {
            type Look = Plain;
            fn tick(&mut self, _: f64, _: (f32, f32), _: f32) {}
            fn scene(&self) -> Scene<Plain> {
                Scene {
                    height: 100.0,
                    items: Vec::new(),
                }
            }
            fn focus_lost(&mut self) {
                self.lost += 1;
                self.ops.push(Op::RegisterHotKey {
                    id: 901,
                    modifiers: 0,
                    vk: 0x7A, // VK_F11
                });
            }
            fn take_ops(&mut self) -> Vec<Op> {
                std::mem::take(&mut self.ops)
            }
        }
        // SAFETY: hidden Win32 test window created and destroyed on the test thread.
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = "WidgetKitFocusLostTest";
            let wide: Vec<u16> = class.encode_utf16().chain(Some(0)).collect();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc::<FocusApp>),
                hInstance: instance,
                lpszClassName: PCWSTR(wide.as_ptr()),
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                PCWSTR(wide.as_ptr()),
                w!(""),
                FRAMED,
                0,
                0,
                300,
                200,
                None,
                None,
                Some(instance),
                None,
            )?;
            let renderer = Renderer::plain(hwnd)?;
            let slot = RefCell::new(Some(Window {
                app: FocusApp {
                    lost: 0,
                    ops: Vec::new(),
                },
                config: Config {
                    title: "",
                    class,
                    size: (300.0, 200.0),
                    min: (200.0, 150.0),
                    icon: None,
                },
                renderer,
                started: Instant::now(),
                shown: None,
                dirty: false,
                refresh_text: false,
                tracking: false,
                panel: false,
                desired_through: false,
                overlay: false,
                overlay_anim: None,
                saved_overlay: None,
                registered_hotkeys: Vec::new(),
                held: false,
                drew: false,
                wake_at: None,
                failed: None,
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &slot as *const _ as isize);

            // Active (WA_ACTIVE = 1) must not call focus_lost
            wndproc::<FocusApp>(hwnd, WM_ACTIVATE, WPARAM(1), LPARAM(0));
            assert_eq!(slot.borrow().as_ref().unwrap().app.lost, 0);

            // Inactive (WA_INACTIVE = 0) must call focus_lost and execute its ops immediately
            wndproc::<FocusApp>(hwnd, WM_ACTIVATE, WPARAM(WA_INACTIVE as usize), LPARAM(0));
            {
                let borrow = slot.borrow();
                let win = borrow.as_ref().unwrap();
                assert_eq!(win.app.lost, 1);
                assert!(win.dirty);
                assert!(win.registered_hotkeys.contains(&901));
            }

            let ids = slot
                .borrow_mut()
                .as_mut()
                .map(|w| std::mem::take(&mut w.registered_hotkeys))
                .unwrap_or_default();
            for id in ids {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            slot.take();
            let _ = DestroyWindow(hwnd);
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE);
            Ok(())
        }
    }
}
