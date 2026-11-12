//! Window ownership, message dispatch and frame pacing for one widget.

use crate::platform::{self, SingleInstance, Tray};
use crate::renderer::{self, MARGIN, Renderer};
use crate::scene::{Look, Rect, Scene, TextMeasure};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo};
use windows::Win32::Graphics::Gdi::{CreateRectRgn, ScreenToClient, SetWindowRgn};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::WTSRegisterSessionNotification;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

include!("shell/api.rs");

const WM_TRAY: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3; // defined in a `windows` feature nothing else here needs
const SECOND_TIMER: usize = 1;
// Session and power notifications, by their documented values: their `windows` features are not enabled.
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 7;
const WTS_SESSION_UNLOCK: usize = 8;
const PBT_APMSUSPEND: usize = 4;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

/// Tells the app about a system event and runs what it queued (a save, usually) before returning.
fn system<A: App>(hwnd: HWND, event: SystemEvent) {
    let ops = with::<A, _>(hwnd, |s| {
        let now = s.now();
        s.widget.system(event, now);
        s.changed()
    });
    run_ops::<A>(hwnd, ops.unwrap_or_default());
}

// Keep the small IMM boundary here: the existing windows feature set has no IME bindings.
#[repr(C)]
struct CompositionForm {
    style: u32,
    position: POINT,
    area: RECT,
}
#[repr(C)]
struct CandidateForm {
    index: u32,
    style: u32,
    position: POINT,
    area: RECT,
}
#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: HWND) -> *mut std::ffi::c_void;
    fn ImmReleaseContext(hwnd: HWND, context: *mut std::ffi::c_void) -> BOOL;
    fn ImmSetCompositionWindow(context: *mut std::ffi::c_void, form: *const CompositionForm) -> BOOL;
    fn ImmSetCandidateWindow(context: *mut std::ffi::c_void, form: *const CandidateForm) -> BOOL;
}

fn position_ime<A: App>(hwnd: HWND) {
    let Some((caret, height, config)) = with::<A, _>(hwnd, |s| {
        let now = s.now();
        (s.widget.caret_rect(now), s.widget.height(now), s.config)
    }) else {
        return;
    };
    let Some(caret) = caret else { return };
    // SAFETY: our window's DPI and IMM context; forms are valid until the calls return, then released.
    unsafe {
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let x = ((caret.x + MARGIN) * scale).round() as i32;
        let y = ((caret.y + config.top() + config.height - height) * scale).round() as i32;
        let bottom = y + (caret.h * scale).ceil() as i32;
        let context = ImmGetContext(hwnd);
        if context.is_null() {
            return;
        }
        let _ = ImmSetCompositionWindow(
            context,
            &CompositionForm {
                style: 2, // CFS_POINT
                position: POINT { x, y },
                area: RECT::default(),
            },
        );
        let _ = ImmSetCandidateWindow(
            context,
            &CandidateForm {
                index: 0,
                style: 0x80, // CFS_EXCLUDE: candidates below the caret, never over the text.
                position: POINT { x, y: bottom },
                area: RECT {
                    left: x,
                    top: y,
                    right: x + (scale.ceil() as i32),
                    bottom,
                },
            },
        );
        let _ = ImmReleaseContext(hwnd, context);
    }
}

struct Shell<A: App> {
    config: Config,
    hwnd: HWND,
    started: Instant,
    widget: A,
    renderer: Renderer<A::Look>,
    /// The scene on screen, to skip a frame that would look the same.
    shown: Option<Scene<A::Look>>,
    /// An event reached the widget since the last frame.
    dirty: bool,
    tray: Option<Rc<Tray>>,
    show_message: u32,
    /// WM_MOUSELEAVE has been requested.
    tracking: bool,
    /// The first half of a surrogate pair from WM_CHAR.
    high_surrogate: Option<u16>,
    region: Option<f32>,
    refresh_text: bool,
    trim_at: Option<f64>,
    device_retry: bool,
    /// A frame slot of the swap chain was waited for and nothing has been presented since.
    held: bool,
    /// Vertical blanks sat out since the last pass that sampled the clock for a frame.
    blanks: u32,
    /// The session is locked: nobody can see the window.
    locked: bool,
}

/// The time from one vertical blank to the next.
fn blank() -> Duration {
    let mut info = DWM_TIMING_INFO {
        cbSize: size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    // SAFETY: fills the local struct, whose size it was told.
    let answered = unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.is_ok();
    let rate = info.rateRefresh;
    if answered && rate.uiNumerator > 0 {
        Duration::from_secs_f64(rate.uiDenominator as f64 / rate.uiNumerator as f64)
    } else {
        Duration::from_millis(16) // the compositor is not answering, as with the display off
    }
}

/// The whole vertical blanks nearest to a frame interval of `interval` ms.
fn blanks_per_frame(interval: u32, blank: Duration) -> u32 {
    ((f64::from(interval) / 1000.0 / blank.as_secs_f64()).round() as u32).max(1)
}

/// Sleeps until the next vertical blank.
fn vblank() {
    let started = Instant::now();
    // SAFETY: takes no arguments.
    let flushed = unsafe { DwmFlush() };
    // With the display off the compositor returns at once: sleep instead of spinning.
    if flushed.is_err() || started.elapsed() < Duration::from_millis(1) {
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// State is owned by run(), and the HWND holds only its stable borrowed address.
/// Never call message-sending Win32 functions while f holds the mutable borrow.
fn with<A: App, R>(hwnd: HWND, f: impl FnOnce(&mut Shell<A>) -> R) -> Option<R> {
    // SAFETY: Only our matching window procedure reads this slot, cleared before its Box is dropped.
    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<Option<Shell<A>>>;
    // SAFETY: The run-owned allocation outlives all dispatched messages; null means startup/cleanup.
    let slot = unsafe { state.as_ref() }?;
    slot.try_borrow_mut().ok()?.as_mut().map(f)
}

fn now(started: Instant) -> Now {
    // SAFETY: GetLocalTime only fills the struct it returns.
    let t = unsafe { GetLocalTime() };
    Now {
        wall: Wall {
            year: t.wYear as i32,
            month: t.wMonth as u8,
            day: t.wDay as u8,
            hour: t.wHour as u32,
            minute: t.wMinute as u32,
            second: t.wSecond as f64 + t.wMilliseconds as f64 / 1000.0,
        },
        mono: started.elapsed().as_secs_f64(),
    }
}

/// (Re)arms the timer to fire just after the next wall-clock second begins.
fn arm_second_timer(hwnd: HWND) {
    // SAFETY: a timer on our own window; GetLocalTime only fills the struct it returns.
    unsafe {
        SetTimer(
            Some(hwnd),
            SECOND_TIMER,
            1001 - GetLocalTime().wMilliseconds as u32,
            None,
        );
    }
}

impl<A: App> Shell<A> {
    fn now(&self) -> Now {
        now(self.started)
    }

    /// Client pixels to scene coordinates.
    fn to_scene(&self, x: i32, y: i32, now: Now) -> (f32, f32) {
        // SAFETY: input uses the window's current DPI, including messages before the next redraw.
        let scale = unsafe { GetDpiForWindow(self.hwnd).max(96) } as f32 / 96.0;
        (
            x as f32 / scale - MARGIN,
            y as f32 / scale - self.config.top() - (self.config.height - self.widget.height(now)),
        )
    }

    /// After an event went to the widget: a frame is due, and these are the operations it queued.
    fn changed(&mut self) -> Vec<Op<A::Effect>> {
        self.dirty = true;
        self.widget.take_ops()
    }

    fn pointer(&mut self, kind: Pointer, x: i32, y: i32) -> Vec<Op<A::Effect>> {
        if !self.tracking {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: asks for one WM_MOUSELEAVE on our own window; this call sends no message itself.
            self.tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
        }
        self.locked = false; // a pointer on the window: the lock screen is gone, even if its message got lost
        let now = self.now();
        let (x, y) = self.to_scene(x, y, now);
        self.widget.pointer(kind, x, y, now);
        self.changed()
    }

    /// One UTF-16 unit from WM_CHAR: typed text, an IME result, or a control character.
    fn char(&mut self, unit: u16) -> Vec<Op<A::Effect>> {
        let now = self.now();
        match unit {
            0x01 => self.widget.key(Key::SelectAll, now), // Ctrl+A arrives as this control character
            0xD800..=0xDBFF => self.high_surrogate = Some(unit),
            0x00..=0x1F | 0x7F => {} // Backspace, Enter, Esc …: the ones that matter come as WM_KEYDOWN
            _ => {
                let units = [self.high_surrogate.take().unwrap_or(0), unit];
                let text: String = char::decode_utf16(units.into_iter().filter(|&u| u != 0))
                    .filter_map(|c| c.ok())
                    .collect();
                if !text.is_empty() {
                    self.widget.text(&text, now);
                }
            }
        }
        self.changed()
    }

    /// Somebody can see the window: it is neither hidden nor behind the lock screen.
    fn showing(&self) -> bool {
        // SAFETY: a query on our own window handle.
        !self.locked && unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    fn animating(&self) -> bool {
        // An unseen window draws nothing, however much the widget would like to move.
        self.showing() && !self.device_retry && self.widget.animating(self.now())
    }

    fn retry_device(&mut self) {
        self.shown = None;
        self.dirty = false;
        self.device_retry = true;
        self.held = false;
    }

    /// Sits out one vertical blank when the next frame is not due yet, and says whether it did. Ambient
    /// animations name their frame interval, which is counted in blanks of the display's current rate. A pass
    /// that drew nothing waits for one blank: it still holds its frame slot, so the swap chain will not pace the
    /// next pass.
    fn rest(&mut self) -> bool {
        let ambient = self.widget.ambient(self.now());
        let due = ambient.map_or(u32::from(self.held), |interval| blanks_per_frame(interval, blank()));
        let resting = !self.dirty && self.animating() && self.blanks < due;
        if resting {
            vblank();
            self.blanks += 1;
        }
        resting
    }

    /// One pass of the loop: advance the model, draw if the picture changed, and hand back the
    /// operations to execute.
    fn frame(&mut self) -> Result<Vec<Op<A::Effect>>> {
        let animating = self.animating();
        if !animating && !self.dirty {
            return Ok(Vec::new());
        }
        if self.device_retry {
            self.widget.tick(self.now());
            self.dirty = false;
            return Ok(self.widget.take_ops());
        }
        // Unseen windows neither wait nor present, and defer device work until shown.
        if self.showing() {
            let old_scale = self.renderer.scale();
            if !self.renderer.prepare(self.hwnd, self.refresh_text)? {
                self.widget.tick(self.now());
                self.retry_device();
                return Ok(self.widget.take_ops());
            }
            if self.refresh_text || old_scale != self.renderer.scale() {
                self.shown = None;
            }
            self.refresh_text = false;
        }
        if animating && !self.held {
            self.renderer.wait_frame(); // sample the clock only once a frame slot is free
            self.held = true;
        }
        let now = self.now();
        self.blanks = 0;
        self.widget.tick(now);
        // Unseen widgets still settle time and drain operations, but never wait or present.
        if !self.showing() {
            self.dirty = false;
            return Ok(self.widget.take_ops());
        }
        let scene = self.widget.scene(now);
        // An unchanged picture is not presented again: under WARP every present copies pixels.
        if self.shown.as_ref() != Some(&scene) {
            if !self.held {
                // Idle redraws must consume a frame slot too, or signals accumulate.
                self.renderer.wait_frame();
            }
            self.held = false;
            if self.renderer.render(&scene)? {
                if self.shown.as_ref().is_none_or(|s| s.height != scene.height) {
                    self.trim_at = Some(now.mono + 1.0);
                }
                self.shown = Some(scene);
            } else {
                self.retry_device();
                return Ok(self.widget.take_ops());
            }
        }
        if self.trim_at.is_some_and(|at| now.mono >= at) {
            self.renderer.trim()?;
            self.trim_at = None;
        }
        self.dirty = false;
        Ok(self.widget.take_ops())
    }
}

/// Executes what the widget asked for. Runs outside the state borrow: these calls send messages
/// back to the window procedure.
fn run_ops<A: App>(hwnd: HWND, ops: Vec<Op<A::Effect>>) {
    let Some(config) = with::<A, _>(hwnd, |s| s.config) else {
        return;
    };
    for op in ops {
        match op {
            Op::SetRegion(height) => {
                let Some(()) = with::<A, _>(hwnd, |s| s.region = height) else {
                    continue;
                };
                // SAFETY: a DPI query on our own window.
                let scale = unsafe { GetDpiForWindow(hwnd).max(96) } as f32 / 96.0;
                let (w, h) = config.window_size(scale);
                // SAFETY: a region on our own window. The system owns the region once it is set.
                unsafe {
                    // Keep the bottom `keep` DIPs of the content plus the shadow margin around them. Without a
                    // height that is the whole content box: the room above it only ever shows the question,
                    // which asks for its own height.
                    let keep = height.unwrap_or(config.height);
                    let region = CreateRectRgn(0, ((config.head + config.height - keep) * scale).max(0.0) as i32, w, h);
                    SetWindowRgn(hwnd, Some(region), true);
                }
            }
            Op::SetTopmost(on) => {
                // SAFETY: z-order change on our own window.
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
            Op::Hide | Op::Show => {
                if matches!(op, Op::Show) {
                    let _ = ensure_visible::<A>(hwnd);
                    with::<A, _>(hwnd, |s| {
                        s.dirty = true;
                        s.shown = None;
                        s.refresh_text = true;
                    });
                }
                // SAFETY: visibility change on our own window.
                unsafe {
                    let _ = ShowWindow(hwnd, if matches!(op, Op::Show) { SW_SHOW } else { SW_HIDE });
                    if matches!(op, Op::Show) {
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
            }
            Op::Effect(effect) => {
                let cx = Context::<A> {
                    hwnd,
                    app: std::marker::PhantomData,
                };
                A::effect(effect, &cx);
                let (keep, next) = with::<A, _>(hwnd, |s| (s.widget.continue_ops(), s.widget.take_ops()))
                    .unwrap_or((true, Vec::new()));
                if !keep {
                    return;
                }
                run_ops::<A>(hwnd, next);
            }
            Op::Quit => {
                // SAFETY: destroys our own window; WM_DESTROY then ends the loop.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

/// Recheck the currently visible view, not the hidden part of the fixed-height HWND.
fn ensure_visible<A: App>(hwnd: HWND) -> Result<()> {
    let Some((height, config)) = with::<A, _>(hwnd, |s| (s.widget.height(s.now()), s.config)) else {
        return Ok(());
    };
    let mut rect = RECT::default();
    // SAFETY: queries and placement of our own window; no shell borrow crosses SetWindowPos.
    unsafe {
        GetWindowRect(hwnd, &mut rect)?;
        let scale = GetDpiForWindow(hwnd).max(96) as f64 / 96.0;
        let unit = GetDpiForSystem().max(96) as f64 / 96.0;
        let (areas, primary) = platform::work_areas();
        let left = (rect.left as f64 + MARGIN as f64 * scale) / unit;
        let top = (rect.top as f64 + (config.top() + config.height - height) as f64 * scale) / unit;
        let checked = platform::ensure_on_screen(
            left,
            top,
            config.width as f64 * scale / unit,
            height as f64 * scale / unit,
            &areas,
            primary,
        );
        if checked != (left, top) {
            let (left, top) =
                platform::ensure_on_screen(f64::NAN, f64::NAN, config.width.into(), height.into(), &areas, primary);
            let (w, h) = config.window_size(unit as f32);
            SetWindowPos(
                hwnd,
                None,
                ((left - MARGIN as f64) * unit).round() as i32,
                ((top - (config.top() + config.height - height) as f64) * unit).round() as i32,
                w,
                h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
        }
    }
    Ok(())
}

/// Translates one message. `None` leaves it to `DefWindowProc`.
fn on_message<A: App>(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
    let ops = match msg {
        WM_DPICHANGED => {
            let region = with::<A, _>(hwnd, |s| {
                s.dirty = true;
                s.refresh_text = true;
                s.region
            })?;
            // SAFETY: WM_DPICHANGED supplies a RECT valid for this call. Use its position and our
            // fixed DIP dimensions; region restoration happens outside the reentrant shell borrow.
            unsafe {
                if lp.0 != 0 {
                    let rect = *(lp.0 as *const RECT);
                    let config = with::<A, _>(hwnd, |s| s.config)?;
                    let (w, h) = config.window_size((wp.0 & 0xffff) as f32 / 96.0);
                    let _ = SetWindowPos(hwnd, None, rect.left, rect.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
                }
            }
            vec![Op::SetRegion(region)]
        }
        WM_WINDOWPOSCHANGED => {
            with::<A, _>(hwnd, |s| {
                s.dirty = true;
                s.refresh_text = true;
            });
            return None; // DefWindowProc still emits WM_MOVE/WM_SIZE.
        }
        WM_WTSSESSION_CHANGE => {
            if matches!(wp.0, WTS_SESSION_LOCK | WTS_SESSION_UNLOCK) {
                with::<A, _>(hwnd, |s| s.locked = wp.0 == WTS_SESSION_LOCK);
            }
            match wp.0 {
                WTS_SESSION_LOCK => system::<A>(hwnd, SystemEvent::Locked),
                WTS_SESSION_UNLOCK => system::<A>(hwnd, SystemEvent::Unlocked),
                _ => {}
            }
            return Some(LRESULT(0));
        }
        WM_ENDSESSION => {
            if wp.0 != 0 {
                system::<A>(hwnd, SystemEvent::Exit);
            }
            return Some(LRESULT(0));
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_POWERBROADCAST => {
            if msg == WM_POWERBROADCAST {
                match wp.0 {
                    PBT_APMSUSPEND => system::<A>(hwnd, SystemEvent::Suspend),
                    PBT_APMRESUMEAUTOMATIC => system::<A>(hwnd, SystemEvent::Resume),
                    _ => {}
                }
            }
            with::<A, _>(hwnd, |s| {
                s.dirty = true;
                s.refresh_text = true;
            });
            // A failed placement is retried on the next display/show event, without ending rendering.
            let _ = ensure_visible::<A>(hwnd);
            let region = with::<A, _>(hwnd, |s| s.region)?;
            vec![Op::SetRegion(region)]
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => {
            let kind = match msg {
                WM_LBUTTONDOWN => Pointer::Down,
                WM_LBUTTONUP => Pointer::Up,
                _ => Pointer::Move,
            };
            if kind == Pointer::Down {
                // SAFETY: mouse capture on our own window delivers a release even outside it.
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                    SetCapture(hwnd);
                }
            }
            let ops = with::<A, _>(hwnd, |s| s.pointer(kind, x, y))?;
            if kind == Pointer::Up {
                // SAFETY: ReleaseCapture can send WM_CAPTURECHANGED, so finish Up first.
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            ops
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => with::<A, _>(hwnd, |s| {
            let now = s.now();
            // Release outside every hit target clears the model's press without activating it.
            s.widget.pointer(Pointer::Up, f32::NEG_INFINITY, f32::NEG_INFINITY, now);
            s.changed()
        })?,
        WM_MOUSELEAVE => with::<A, _>(hwnd, |s| {
            s.tracking = false;
            let now = s.now();
            s.widget.pointer(Pointer::Leave, 0.0, 0.0, now);
            s.changed()
        })?,
        WM_KEYDOWN => {
            let key = match VIRTUAL_KEY(wp.0 as u16) {
                VK_BACK => Key::Backspace,
                VK_DELETE => Key::Delete,
                VK_LEFT => Key::Left,
                VK_RIGHT => Key::Right,
                VK_HOME => Key::Home,
                VK_END => Key::End,
                // SAFETY: reads the key state of this thread for the message being handled.
                VK_TAB if unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0 => Key::BackTab,
                VK_TAB => Key::Tab,
                VK_RETURN => Key::Enter,
                VK_ESCAPE => Key::Escape,
                _ => return None,
            };
            with::<A, _>(hwnd, |s| {
                let now = s.now();
                s.widget.key(key, now);
                s.changed()
            })?
        }
        WM_CHAR => with::<A, _>(hwnd, |s| s.char(wp.0 as u16))?,
        WM_IME_STARTCOMPOSITION => {
            position_ime::<A>(hwnd);
            return None; // The default IME window handles preedit and forwards committed WM_CHAR text.
        }
        WM_KILLFOCUS => {
            with::<A, _>(hwnd, |s| s.high_surrogate = None);
            return None;
        }
        WM_TIMER if wp.0 == SECOND_TIMER => {
            arm_second_timer(hwnd);
            with::<A, _>(hwnd, |s| {
                // Retry at most once a second, independently of input and the model's animation state.
                s.device_retry = false;
                let now = s.now();
                s.widget.second(now);
                s.widget.tick(now);
                s.changed()
            })?
        }
        WM_NCHITTEST => {
            // The system moves the window itself when the press lands on something we call the caption.
            let mut point = POINT { x, y };
            // SAFETY: converts a local point with our own window handle.
            unsafe {
                let _ = ScreenToClient(hwnd, &mut point);
            }
            let drag = with::<A, _>(hwnd, |s| {
                let now = s.now();
                let (x, y) = s.to_scene(point.x, point.y, now);
                s.widget.is_drag_area(x, y, now)
            })?;
            return drag.then_some(LRESULT(HTCAPTION as isize));
        }
        WM_EXITSIZEMOVE => {
            let mut window = RECT::default();
            // SAFETY: queries on our own window with a local out-param.
            let per_unit = unsafe {
                GetWindowRect(hwnd, &mut window).ok()?;
                // Settings store positions in DIPs at the primary monitor's scale, like the WPF version.
                GetDpiForSystem() as f64 / 96.0
            };
            with::<A, _>(hwnd, |s| {
                // The window's own DPI: the renderer's scale is stale until the next frame after a monitor change.
                // SAFETY: a DPI query on our own window.
                let scale = unsafe { GetDpiForWindow(hwnd).max(96) } as f64 / 96.0;
                let now = s.now();
                s.widget.moved(
                    (window.left as f64 + MARGIN as f64 * scale) / per_unit,
                    (window.top as f64 + s.config.top() as f64 * scale) / per_unit,
                    now,
                );
                s.changed()
            })?
        }
        WM_PAINT => {
            with::<A, _>(hwnd, |s| {
                s.shown = None;
                s.dirty = true;
            });
            return None; // validate the paint region in DefWindowProc
        }
        WM_NCLBUTTONDBLCLK => {
            // Only the title bar outside its buttons is non-client (WM_NCHITTEST): a double click there.
            let mut point = POINT { x, y };
            // SAFETY: converts a local point with our own window handle.
            unsafe {
                let _ = ScreenToClient(hwnd, &mut point);
            }
            with::<A, _>(hwnd, |s| {
                let now = s.now();
                let (x, y) = s.to_scene(point.x, point.y, now);
                s.widget.double_click(x, y, now);
                s.changed()
            })?
        }
        WM_CLOSE => with::<A, _>(hwnd, |s| {
            let now = s.now();
            s.widget.close(now);
            s.changed()
        })?,
        _ if with::<A, _>(hwnd, |s| msg == s.show_message).unwrap_or(false) => with::<A, _>(hwnd, |s| {
            let now = s.now();
            s.widget.show(now);
            s.changed()
        })?,
        WM_TRAY => {
            // The tray menu runs its own message loop, so it is called outside the state borrow.
            let (tray, menu) = with::<A, _>(hwnd, |s| (s.tray.clone(), s.widget.tray_menu()))?;
            let command = tray?.on_message(lp, &menu)?;
            with::<A, _>(hwnd, |s| {
                let now = s.now();
                s.widget.tray(command, now);
                s.changed()
            })?
        }
        WM_DESTROY => {
            system::<A>(hwnd, SystemEvent::Exit);
            // SAFETY: posts WM_QUIT to this thread's queue.
            unsafe { PostQuitMessage(0) };
            return Some(LRESULT(0));
        }
        _ => return None,
    };
    position_ime::<A>(hwnd);
    run_ops::<A>(hwnd, ops);
    if matches!(msg, WM_TIMER | WM_DPICHANGED) {
        // Modal move/menu loops dispatch these too: redraw at the new DPI before returning to them.
        match with::<A, _>(hwnd, |s| s.frame()).transpose() {
            Ok(ops) => run_ops::<A>(hwnd, ops.unwrap_or_default()),
            Err(_) => {
                // SAFETY: a renderer failure ends our own window's message loop.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
    Some(LRESULT(0))
}

unsafe extern "system" fn wndproc<A: App>(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: forwards the system's own arguments unchanged.
    on_message::<A>(hwnd, msg, wp, lp).unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

include!("shell/start.rs");

#[cfg(test)]
shell_tests!();
