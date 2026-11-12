use super::{Curve, Direction, Ease, parse_ease, valid_time};

#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub duration: f64,
    pub ease: Ease,
    pub delay: f64,
    pub repeat: i32,
    pub yoyo: bool,
}

impl Spec {
    /// Unknown ease names use linear interpolation.
    pub fn new(duration: f64, ease: &str) -> Spec {
        Spec {
            duration: valid_time(duration),
            ease: parse_ease(ease).unwrap_or(Ease {
                curve: Curve::Power(1),
                direction: Direction::Out,
            }),
            delay: 0.0,
            repeat: 0,
            yoyo: false,
        }
    }

    pub fn delay(mut self, d: f64) -> Spec {
        self.delay = valid_time(d);
        self
    }

    pub fn repeat(mut self, n: i32, yoyo: bool) -> Spec {
        self.repeat = n.max(-1);
        self.yoyo = yoyo;
        self
    }
}

#[derive(Clone, Debug)]
struct Step {
    at: f64,
    to: f32,
    spec: Spec,
}

impl Step {
    fn end(&self) -> f64 {
        if self.spec.repeat == -1 {
            f64::INFINITY
        } else {
            self.at + self.spec.duration * (f64::from(self.spec.repeat) + 1.0)
        }
    }

    fn final_value(&self, from: f32) -> f32 {
        if self.spec.yoyo && self.spec.repeat > 0 && self.spec.repeat % 2 == 1 {
            from
        } else {
            self.to
        }
    }
}

/// One animated number. Sampling is a pure read; time comes from the caller.
#[derive(Clone, Debug)]
pub struct Tween {
    from: f32,
    start: f64,
    steps: Vec<Step>,
}

impl Tween {
    pub fn new(value: f32) -> Tween {
        Tween {
            from: value,
            start: f64::NEG_INFINITY,
            steps: Vec::new(),
        }
    }

    pub fn value(&self, mono: f64) -> f32 {
        let mut from = self.from;
        for step in &self.steps {
            if reached(mono, step.end(), self.start) {
                from = step.final_value(from);
                continue;
            }
            if !reached(mono, step.at, self.start) {
                break;
            }
            if step.spec.duration == 0.0 {
                return step.to;
            }
            let elapsed = (mono - step.at).max(0.0);
            let cycles = elapsed / step.spec.duration;
            // At a cycle boundary GSAP still shows the previous cycle's endpoint.
            let cycle = (cycles.ceil() - 1.0).max(0.0);
            let mut progress = (cycles - cycle).clamp(0.0, 1.0);
            if step.spec.yoyo && cycle % 2.0 == 1.0 {
                progress = 1.0 - progress;
            }
            let e = step.spec.ease.at(progress) as f32;
            return from * (1.0 - e) + step.to * e;
        }
        from
    }

    pub fn moving(&self, mono: f64) -> bool {
        self.end() == f64::INFINITY || !reached(mono, self.end(), self.start)
    }

    pub fn end(&self) -> f64 {
        self.steps.last().map_or(self.start, Step::end)
    }

    pub fn set(&mut self, value: f32, mono: f64) {
        self.from = value;
        self.start = mono;
        self.steps.clear();
    }

    /// Starts from the sampled value and discards all queued steps.
    pub fn to(&mut self, to: f32, spec: Spec, mono: f64) {
        self.from_to(self.value(mono), to, spec, mono);
    }

    pub fn from_to(&mut self, from: f32, to: f32, spec: Spec, mono: f64) {
        self.set(from, mono);
        self.then(to, spec);
    }

    pub fn then(&mut self, to: f32, mut spec: Spec) {
        // Public fields can bypass the builders, just as Timeline accepts raw durations.
        spec.duration = valid_time(spec.duration);
        spec.delay = valid_time(spec.delay);
        spec.repeat = spec.repeat.max(-1);
        let end = self.end();
        let at = if end == f64::NEG_INFINITY { 0.0 } else { end } + spec.delay;
        self.steps.push(Step { at, to, spec });
    }
}

fn reached(mono: f64, at: f64, origin: f64) -> bool {
    let (elapsed, offset) = (mono - origin, at - origin);
    mono >= at
        || (elapsed.is_finite() && offset.is_finite() && offset - elapsed <= elapsed.abs().max(offset.abs()) * 1e-12)
}

/// The delay of an item in a GSAP stagger with a fixed interval.
pub fn stagger(index: usize, each: f64) -> f64 {
    index as f64 * valid_time(each)
}
