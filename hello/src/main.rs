#![windows_subsystem = "windows"]

use kit::motion::fx::{Fade, Pop, Press, Pulse, Shake};
use kit::platform::{self, Reader};
use kit::scene::{Align, Color, Face, Item, Kind, Look, Rect, Scene};
use kit::shell::{self, App, Config, Context, MenuItem, Now, Op, Pointer, TrayEvent};

const BUTTON: Rect = Rect::new(72.0, 82.0, 96.0, 26.0);
const CLOSE: Rect = Rect::new(208.0, 2.0, 24.0, 26.0);
const LABELS: [&str; 5] = ["弹出", "抖动", "脉冲", "停止", "淡隐"];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Id {
    Background,
    Title,
    Time,
    Button,
    Close,
}
#[derive(Clone, PartialEq, Debug)]
struct Style;
impl Look for Style {
    type Id = Id;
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

#[derive(Default)]
struct Clock {
    time: String,
    step: usize,
    pressed: Option<Id>,
    show_at: Option<f64>,
    fade: Fade,
    pop: Pop,
    shake: Shake,
    pulse: Pulse,
    press: Press,
    ops: Vec<Op<(f64, f64)>>,
}
impl Clock {
    fn new(now: Now) -> Self {
        let mut app = Self::default();
        app.fade.show(now.mono - 1.0);
        app.tick(now);
        app
    }
    fn play(&mut self, mono: f64) {
        match self.step {
            0 => self.pop.play(mono),
            1 => self.shake.play(mono),
            2 => self.pulse.start(mono),
            3 => self.pulse.stop(mono),
            _ => {
                self.fade.hide(mono);
                self.show_at = Some(mono + 0.15);
            }
        }
        self.step = (self.step + 1) % LABELS.len();
    }
}
fn text(id: Id, value: &str, x: f32, y: f32, size: f32, color: Color) -> Item<Style> {
    Item {
        id,
        kind: Kind::Text {
            text: value.into(),
            x,
            y,
            align: Align::Center,
            font: (),
            size,
            weight: 400,
            line_height: size * 1.25,
            color,
        },
    }
}
fn fill(id: Id, rect: Rect, color: Color) -> Item<Style> {
    Item {
        id,
        kind: Kind::Fill {
            rect,
            radius: 0.0,
            color,
        },
    }
}

impl App for Clock {
    type Look = Style;
    type Effect = (f64, f64);
    fn tick(&mut self, now: Now) {
        self.time = format!(
            "{:02}:{:02}:{:02}",
            now.wall.hour, now.wall.minute, now.wall.second as u32
        );
        if let Some(at) = self.show_at
            && now.mono >= at
        {
            self.fade.show(at);
            self.show_at = None;
        }
    }
    fn scene(&self, now: Now) -> Scene<Style> {
        let scale = self.pop.value(now.mono) * self.pulse.value(now.mono);
        let size = 32.0 * scale;
        let button = self.press.scale(now.mono);
        let ink = Color::hex(0x1e1e1e, 1.0);
        let shade = (30.0 * (1.0 - self.press.shade(now.mono))) as u8;
        let x = 120.0 + self.shake.value(now.mono);
        let y = 34.0 + (32.0 - size) / 2.0;
        let alpha = Color {
            a: self.fade.value(now.mono),
            ..ink
        };
        let time = text(Id::Time, &self.time, x, y, size, alpha);
        let (w, h) = (BUTTON.w * button, BUTTON.h * button);
        let rect = Rect::new(120.0 - w / 2.0, 95.0 - h / 2.0, w, h);
        let plate = fill(Id::Button, rect, Color::rgba(shade, shade, shade, 1.0));
        let size = 13.0 * button;
        let y = 86.0 + (13.0 - size) / 2.0;
        let white = Color::hex(0xffffff, 1.0);
        let label = text(Id::Button, LABELS[self.step], 120.0, y, size, white);
        let frame = Rect::new(0.0, 0.0, 240.0, 120.0);
        let paper = Color::hex(0xfafaf8, 1.0);
        Scene {
            height: 120.0,
            items: vec![
                fill(Id::Background, frame, paper),
                text(Id::Title, "Hello", 35.0, 8.0, 12.0, ink),
                text(Id::Close, "×", 220.0, 3.0, 18.0, ink),
                time,
                plate,
                label,
            ],
        }
    }
    fn height(&self, _: Now) -> f32 {
        120.0
    }
    fn animating(&self, now: Now) -> bool {
        self.pop.moving(now.mono)
            || self.shake.moving(now.mono)
            || self.pulse.moving(now.mono)
            || self.fade.moving(now.mono)
            || self.press.moving(now.mono)
            || self.show_at.is_some()
    }
    fn pointer(&mut self, kind: Pointer, x: f32, y: f32, now: Now) {
        let hit = if kind == Pointer::Leave {
            None
        } else if BUTTON.contains(x, y) {
            Some(Id::Button)
        } else if CLOSE.contains(x, y) {
            Some(Id::Close)
        } else {
            None
        };
        self.press.hover(hit == Some(Id::Button), now.mono);
        match kind {
            Pointer::Down => {
                self.pressed = hit;
                self.press.down(hit == Some(Id::Button), now.mono);
            }
            Pointer::Up => {
                self.press.down(false, now.mono);
                if self.pressed.take().is_some_and(|id| Some(id) == hit) {
                    if hit == Some(Id::Button) {
                        self.play(now.mono);
                    } else {
                        self.close(now);
                    }
                }
            }
            Pointer::Leave => self.pressed = None,
            _ => {}
        }
    }
    fn is_drag_area(&self, x: f32, y: f32, _: Now) -> bool {
        (0.0..32.0).contains(&y) && !CLOSE.contains(x, y)
    }
    fn close(&mut self, _: Now) {
        self.ops.push(Op::Hide);
    }
    fn show(&mut self, _: Now) {
        self.ops.push(Op::Show);
    }
    fn moved(&mut self, left: f64, top: f64, _: Now) {
        self.ops.push(Op::Effect((left, top)));
    }
    fn tray_menu(&self) -> Vec<MenuItem> {
        vec![
            MenuItem {
                id: 1,
                label: "显示",
                checked: false,
                separator_before: false,
            },
            MenuItem {
                id: 2,
                label: "退出",
                checked: false,
                separator_before: true,
            },
        ]
    }
    fn tray(&mut self, event: TrayEvent, now: Now) {
        match event {
            TrayEvent::Click | TrayEvent::Command(1) => self.show(now),
            TrayEvent::Command(2) => self.ops.push(Op::Quit),
            _ => {}
        }
    }
    fn take_ops(&mut self) -> Vec<Op<Self::Effect>> {
        std::mem::take(&mut self.ops)
    }
    fn effect((left, top): Self::Effect, cx: &Context<Self>) {
        if let Err(error) = platform::data_dir("KitHello")
            .and_then(|dir| platform::write_atomic(&dir, "settings", &format!("[{left},{top}]")))
        {
            cx.report_error("无法保存位置", error);
        }
    }
}

fn position(json: &str) -> Option<(f64, f64)> {
    let mut r = Reader(json);
    r.require('[').ok()?;
    let left: f64 = r.value(0).ok()?.parse().ok()?;
    r.require(',').ok()?;
    let top: f64 = r.value(0).ok()?.parse().ok()?;
    r.require(']').ok()?;
    (r.0.trim().is_empty() && left.is_finite() && top.is_finite()).then_some((left, top))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let position = platform::data_dir("KitHello")
        .ok()
        .and_then(|dir| platform::read(&dir, "settings", position));
    let config = Config {
        name: "Hello",
        id: "KitHello",
        width: 240.0,
        height: 120.0,
        head: 0.0,
        radius: 8.0,
        position,
        keep_bottom: false,
        tray_icon: Some(include_bytes!("../assets/icon.png")),
        single_instance: true,
        instance_env: "HELLO_INSTANCE",
    };
    shell::run(config, |start| Clock::new(start.now))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn button_animates_the_time_and_returns_to_rest() {
        let mut now = Now {
            wall: shell::Wall {
                year: 2026,
                month: 11,
                day: 11,
                hour: 9,
                minute: 30,
                second: 0.0,
            },
            mono: 0.0,
        };
        let mut app = Clock::new(now);
        let initial = app.scene(now);
        app.pointer(Pointer::Down, 120.0, 95.0, now);
        app.pointer(Pointer::Up, 120.0, 95.0, now);
        now.mono = 0.1;
        assert_ne!(app.scene(now).find(Id::Time).next(), initial.find(Id::Time).next());
        now.mono = 1.0;
        assert_eq!(app.scene(now).find(Id::Time).next(), initial.find(Id::Time).next());
        assert!(!app.animating(now));
        assert_eq!(position("[12.5,-8]"), Some((12.5, -8.0)));
        for json in ["[]", "[NaN,0]", "[0,1] junk", "[0,1,2]"] {
            assert!(position(json).is_none());
        }
        {
            use kit::motion::{Spec, Timeline, Tween, parse_ease, stagger};
            let mut tween = Tween::new(0.0);
            tween.to(1.0, Spec::new(0.15, "power2.out"), 0.0);
            assert_eq!(tween.value(0.15), 1.0);
            tween.from_to(0.0, 1.0, Spec::new(0.1, "none").delay(0.05).repeat(1, true), 0.0);
            tween.then(2.0, Spec::new(0.1, "none"));
            assert_eq!(tween.value(0.35), 2.0);
            assert_eq!(stagger(2, 0.05), 0.1);
            let timeline = Timeline::new()
                .tween("x", 0.0, 2.5, 0.1, parse_ease("power1.out").unwrap(), None)
                .call("done", None);
            assert_eq!(timeline.calls(f64::NEG_INFINITY, 0.1), vec!["done"]);
        }
    }
}
