//! Numeric effects; pointer timings and scales follow the button prototype's variant B.

use super::{Spec, Tween};

#[derive(Clone, Debug)]
pub struct Fade(Tween);

impl Default for Fade {
    fn default() -> Self {
        Self::new()
    }
}

impl Fade {
    pub fn new() -> Self {
        Self(Tween::new(0.0))
    }
    pub fn show(&mut self, mono: f64) {
        self.0.to(1.0, Spec::new(0.15, "power2.out"), mono);
    }
    pub fn hide(&mut self, mono: f64) {
        self.0.to(0.0, Spec::new(0.15, "power2.out"), mono);
    }
    pub fn value(&self, mono: f64) -> f32 {
        self.0.value(mono)
    }
    pub fn moving(&self, mono: f64) -> bool {
        self.0.moving(mono)
    }
}

#[derive(Clone, Debug)]
pub struct Pop(Tween);

impl Default for Pop {
    fn default() -> Self {
        Self::new()
    }
}

impl Pop {
    pub fn new() -> Self {
        Self(Tween::new(1.0))
    }
    pub fn play(&mut self, mono: f64) {
        self.0.from_to(0.8, 1.0, Spec::new(0.32, "back.out(3)"), mono);
    }
    pub fn value(&self, mono: f64) -> f32 {
        self.0.value(mono)
    }
    pub fn moving(&self, mono: f64) -> bool {
        self.0.moving(mono)
    }
}

#[derive(Clone, Debug)]
pub struct Shake(Tween);

impl Default for Shake {
    fn default() -> Self {
        Self::new()
    }
}

impl Shake {
    pub fn new() -> Self {
        Self(Tween::new(0.0))
    }
    pub fn play(&mut self, mono: f64) {
        // GSAP's default duration is 0.5 s; split it into five diminishing swings.
        self.0.from_to(0.0, 2.5, Spec::new(0.1, "power1.out"), mono);
        for x in [-1.0, 0.5, -0.25, 0.0] {
            self.0.then(x, Spec::new(0.1, "power1.out"));
        }
    }
    pub fn value(&self, mono: f64) -> f32 {
        self.0.value(mono)
    }
    pub fn moving(&self, mono: f64) -> bool {
        self.0.moving(mono)
    }
}

#[derive(Clone, Debug)]
pub struct Pulse(Tween);

impl Default for Pulse {
    fn default() -> Self {
        Self::new()
    }
}

impl Pulse {
    pub fn new() -> Self {
        Self(Tween::new(1.0))
    }
    pub fn start(&mut self, mono: f64) {
        // GSAP's default duration/ease; 1.05 is a small decorative scale excursion.
        self.0
            .from_to(1.0, 1.05, Spec::new(0.5, "power1.out").repeat(-1, true), mono);
    }
    pub fn stop(&mut self, mono: f64) {
        self.0.set(1.0, mono);
    }
    pub fn value(&self, mono: f64) -> f32 {
        self.0.value(mono)
    }
    pub fn moving(&self, mono: f64) -> bool {
        self.0.moving(mono)
    }
}

#[derive(Clone, Debug)]
pub struct Press {
    scale: Tween,
    shade: Tween,
    hover: bool,
    down: bool,
}

impl Default for Press {
    fn default() -> Self {
        Self::new()
    }
}

impl Press {
    pub fn new() -> Self {
        Self {
            scale: Tween::new(1.0),
            shade: Tween::new(0.0),
            hover: false,
            down: false,
        }
    }
    pub fn hover(&mut self, hover: bool, mono: f64) {
        if self.hover == hover {
            return;
        }
        self.hover = hover;
        if !hover && self.down {
            self.down(false, mono);
        } else {
            self.settle(
                0.15,
                if hover { "back.out(2)" } else { "power2.out" },
                "power2.out",
                mono,
            );
        }
    }
    pub fn down(&mut self, down: bool, mono: f64) {
        if self.down == down {
            return;
        }
        self.down = down;
        if down {
            self.settle(0.1, "power3.out", "power3.out", mono);
        } else {
            self.settle(0.45, "elastic.out(1, 0.45)", "power2.out", mono);
        }
    }
    fn settle(&mut self, duration: f64, ease: &str, paint: &str, mono: f64) {
        self.scale
            .to(if self.down { 0.92 } else { 1.0 }, Spec::new(duration, ease), mono);
        self.shade.to(
            if self.down {
                0.13
            } else if self.hover {
                0.08
            } else {
                0.0
            },
            Spec::new(duration, paint),
            mono,
        );
    }
    pub fn scale(&self, mono: f64) -> f32 {
        self.scale.value(mono)
    }
    /// Share of black to blend over the button's background.
    pub fn shade(&self, mono: f64) -> f32 {
        self.shade.value(mono)
    }
    pub fn moving(&self, mono: f64) -> bool {
        self.scale.moving(mono) || self.shade.moving(mono)
    }
}
