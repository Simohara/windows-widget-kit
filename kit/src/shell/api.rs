#[derive(Clone, Copy)]
pub struct Config {
    pub name: &'static str,
    pub id: &'static str,
    pub width: f32,
    pub height: f32,
    pub head: f32,
    pub radius: f32,
    pub position: Option<(f64, f64)>,
    pub keep_bottom: bool,
    pub tray_icon: Option<&'static [u8]>,
    pub single_instance: bool,
    pub instance_env: &'static str,
}

impl Config {
    fn renderer(self) -> renderer::Config {
        renderer::Config {
            width: self.width,
            height: self.height,
            head: self.head,
            radius: self.radius,
        }
    }
    fn window_size(self, scale: f32) -> (i32, i32) {
        renderer::window_size(self.renderer(), scale)
    }
    fn top(self) -> f32 {
        self.renderer().top()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Wall {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u32,
    pub minute: u32,
    pub second: f64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Now {
    pub wall: Wall,
    pub mono: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pointer {
    Down,
    Move,
    Up,
    Leave,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    SelectAll,
    Tab,
    BackTab,
    Enter,
    Escape,
}

pub use crate::platform::{MenuItem, TrayEvent};

/// What the system did to the session, for apps that time the user's presence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SystemEvent {
    Locked,
    Unlocked,
    Suspend,
    Resume,
    /// The window is going away or the session is ending: the last call the app gets.
    Exit,
}

pub enum Op<E> {
    SetRegion(Option<f32>),
    SetTopmost(bool),
    Hide,
    Show,
    Quit,
    Effect(E),
}

pub trait App: Sized + 'static {
    type Look: Look;
    type Effect;

    fn tick(&mut self, now: Now);
    fn scene(&self, now: Now) -> Scene<Self::Look>;
    fn height(&self, now: Now) -> f32;
    fn animating(&self, now: Now) -> bool;
    /// Milliseconds from frame to frame while only slow animations run, which the shell rounds to whole vertical
    /// blanks.
    fn ambient(&self, _now: Now) -> Option<u32> {
        None
    }
    fn pointer(&mut self, kind: Pointer, x: f32, y: f32, now: Now);
    fn double_click(&mut self, _x: f32, _y: f32, _now: Now) {}
    fn is_drag_area(&self, x: f32, y: f32, now: Now) -> bool;
    fn key(&mut self, _key: Key, _now: Now) {}
    fn text(&mut self, _text: &str, _now: Now) {}
    fn caret_rect(&self, _now: Now) -> Option<Rect> {
        None
    }
    fn moved(&mut self, _left: f64, _top: f64, _now: Now) {}
    fn close(&mut self, now: Now);
    fn show(&mut self, now: Now);
    fn tray_menu(&self) -> Vec<MenuItem> {
        Vec::new()
    }
    fn tray(&mut self, _event: TrayEvent, _now: Now) {}
    fn take_ops(&mut self) -> Vec<Op<Self::Effect>>;
    fn effect(_effect: Self::Effect, _cx: &Context<Self>) {}

    /// Lock, unlock, sleep, wake and exit. `now.wall` is the wall-clock time of the event.
    fn system(&mut self, _event: SystemEvent, _now: Now) {}

    /// Once per wall-clock second, including during system move/menu loops.
    fn second(&mut self, _now: Now) {}
    /// False discards the remainder of this batch after a failed effect.
    fn continue_ops(&mut self) -> bool {
        true
    }
}

pub struct Start {
    pub measure: Box<dyn TextMeasure>,
    pub now: Now,
}

pub struct Context<A: App> {
    hwnd: HWND,
    app: std::marker::PhantomData<fn() -> A>,
}

impl<A: App> Context<A> {
    pub fn with<R>(&self, f: impl FnOnce(&mut A, Now) -> R) -> Option<R> {
        with::<A, _>(self.hwnd, |s| {
            let now = s.now();
            let result = f(&mut s.widget, now);
            s.dirty = true;
            result
        })
    }

    pub fn report_error(&self, action: &str, error: impl std::fmt::Display) {
        let Some(name) = with::<A, _>(self.hwnd, |s| s.config.name) else {
            return;
        };
        let title: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let text: Vec<u16> = format!("{action}：{error}").encode_utf16().chain(Some(0)).collect();
        // SAFETY: Both UTF-16 allocations outlive the modal dialog; no application borrow is held.
        unsafe {
            MessageBoxW(
                Some(self.hwnd),
                PCWSTR(text.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}
