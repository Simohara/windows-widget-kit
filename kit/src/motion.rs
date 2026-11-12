//! Motion in the spec: GSAP-compatible eases and a timeline you sample at a given time.
//! Sampling is pure arithmetic; time always comes from the caller.

mod tween;
pub use tween::{Spec, Tween, stagger};
pub mod fx;

/// An ease curve: progress in `[0, 1]` → eased ratio. Matches gsap 3.15.1 to within 1e-9.
#[derive(Clone, Copy, Debug)]
pub struct Ease {
    curve: Curve,
    direction: Direction,
}

#[derive(Clone, Copy, Debug)]
enum Curve {
    Power(i32),
    Sine,
    Expo,
    Circ,
    Back(f64),
    Elastic { amplitude: f64, frequency: f64, phase: f64 },
    Bounce,
}

#[derive(Clone, Copy, Debug)]
enum Direction {
    In,
    Out,
    InOut,
}

/// The name is not a GSAP ease this crate knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InvalidEase;

/// Parses a GSAP ease name, case-insensitive, surrounding whitespace ignored.
///
/// Grammar and families are those of the retired C# version's `Ease.Parse`:
/// `family[.in|.out|.inOut][(numbers)]`, a bare family means `.out`; families `none`, `power0`–`power4`,
/// `linear`, `quad`, `cubic`, `quart`, `quint`, `strong`, `sine`, `expo`, `circ`, `back`, `elastic`, `bounce`;
/// parameters only for `back(overshoot)` and `elastic(amplitude, period)`.
/// Anything the C# version throws on is `Err(InvalidEase)` here.
pub fn parse_ease(name: &str) -> Result<Ease, InvalidEase> {
    let name = name.trim().to_ascii_lowercase();
    let (name, config) = match name.split_once('(') {
        Some((name, config)) => (name, Some(config.strip_suffix(')').ok_or(InvalidEase)?)),
        None => (name.as_str(), None),
    };
    let (family, direction) = name.split_once('.').unwrap_or((name, "out"));
    let direction = match direction {
        "in" => Direction::In,
        "out" => Direction::Out,
        "inout" => Direction::InOut,
        _ => return Err(InvalidEase),
    };
    let mut parameters = [0.0; 2];
    let mut count = 0;
    if let Some(config) = config {
        let limit = match family {
            "back" => 1,
            "elastic" => 2,
            _ => return Err(InvalidEase),
        };
        for number in config.split(',') {
            if count == limit {
                return Err(InvalidEase);
            }
            let number: f64 = number.trim().parse().map_err(|_| InvalidEase)?;
            if !number.is_finite() {
                return Err(InvalidEase);
            }
            parameters[count] = number;
            count += 1;
        }
    }
    let curve = match family {
        "none" | "linear" | "power0" => Curve::Power(1),
        "quad" | "power1" => Curve::Power(2),
        "cubic" | "power2" => Curve::Power(3),
        "quart" | "power3" => Curve::Power(4),
        "quint" | "strong" | "power4" => Curve::Power(5),
        "sine" => Curve::Sine,
        "expo" => Curve::Expo,
        "circ" => Curve::Circ,
        "back" => Curve::Back(if count == 0 { 1.70158 } else { parameters[0] }),
        "elastic" => {
            let amplitude = if count == 0 { 1.0 } else { parameters[0] };
            let period = if parameters[1] == 0.0 {
                if matches!(direction, Direction::InOut) {
                    0.45
                } else {
                    0.3
                }
            } else {
                parameters[1]
            };
            let period = period / if amplitude < 1.0 { amplitude } else { 1.0 };
            let amplitude = amplitude.max(1.0);
            Curve::Elastic {
                amplitude,
                frequency: std::f64::consts::TAU / period,
                phase: period / std::f64::consts::TAU * (1.0 / amplitude).asin(),
            }
        }
        "bounce" => Curve::Bounce,
        _ => return Err(InvalidEase),
    };
    Ok(Ease { curve, direction })
}

impl Ease {
    /// Eased ratio at `progress`. `at(0.0) == 0.0` and `at(1.0) == 1.0` exactly for every ease.
    pub fn at(&self, progress: f64) -> f64 {
        if progress == 0.0 || progress == 1.0 {
            return progress;
        }
        if matches!(self.curve, Curve::Power(1)) {
            return progress;
        }
        match self.direction {
            Direction::Out => self.curve.out(progress),
            Direction::In => 1.0 - self.curve.out(1.0 - progress),
            Direction::InOut if progress < 0.5 => (1.0 - self.curve.out(1.0 - progress * 2.0)) / 2.0,
            Direction::InOut => 0.5 + self.curve.out((progress - 0.5) * 2.0) / 2.0,
        }
    }
}

impl Curve {
    fn out(self, p: f64) -> f64 {
        match self {
            Curve::Power(power) => 1.0 - (1.0 - p).powi(power),
            Curve::Sine => ((1.0 - p) * std::f64::consts::FRAC_PI_2).cos(),
            Curve::Expo => {
                let p = 1.0 - p;
                1.0 - (2.0_f64.powf(10.0 * (p - 1.0)) * p + p.powi(6) * (1.0 - p))
            }
            Curve::Circ => (1.0 - (1.0 - p).powi(2)).sqrt(),
            Curve::Back(overshoot) => {
                if p == 0.0 {
                    return 0.0;
                }
                let p = p - 1.0;
                p * p * ((overshoot + 1.0) * p + overshoot) + 1.0
            }
            Curve::Elastic {
                amplitude,
                frequency,
                phase,
            } => {
                if p == 1.0 {
                    return 1.0;
                }
                amplitude * 2.0_f64.powf(-10.0 * p) * ((p - phase) * frequency).sin() + 1.0
            }
            Curve::Bounce => {
                if p < 1.0 / 2.75 {
                    7.5625 * p * p
                } else if p < 2.0 / 2.75 {
                    7.5625 * (p - 1.5 / 2.75).powi(2) + 0.75
                } else if p < 2.5 / 2.75 {
                    7.5625 * (p - 2.25 / 2.75).powi(2) + 0.9375
                } else {
                    7.5625 * (p - 2.625 / 2.75).powi(2) + 0.984375
                }
            }
        }
    }
}

/// A set of tweens and markers on one time axis (seconds from the timeline's start).
///
/// `K` names what is animated, usually a small enum. The timeline is immutable once built and holds
/// no playback position: the caller keeps its own start time and asks for values at `t`.
#[derive(Clone, Debug)]
pub struct Timeline<K> {
    tweens: Vec<TimelineTween<K>>,
    markers: Vec<(f64, K)>,
    duration: f64,
}

#[derive(Clone, Debug)]
struct TimelineTween<K> {
    key: K,
    from: f64,
    to: f64,
    start: f64,
    duration: f64,
    ease: Ease,
}

fn valid_time(time: f64) -> f64 {
    if time.is_finite() { time.max(0.0) } else { 0.0 }
}

impl<K: Copy + PartialEq> Timeline<K> {
    pub fn new() -> Timeline<K> {
        Timeline {
            tweens: Vec::new(),
            markers: Vec::new(),
            duration: 0.0,
        }
    }

    /// Adds a tween of `key` from `from` to `to` lasting `duration` seconds.
    /// `at`: start position in seconds; `None` appends at the current end ([`Timeline::duration`]).
    /// Negative or non-finite `duration` or `at` are treated as 0.
    pub fn tween(self, key: K, from: f64, to: f64, duration: f64, ease: Ease, at: Option<f64>) -> Timeline<K> {
        let mut timeline = self;
        let start = at.map(valid_time).unwrap_or(timeline.duration);
        let duration = valid_time(duration);
        let index = timeline.tweens.partition_point(|tween| tween.start <= start);
        timeline.tweens.insert(
            index,
            TimelineTween {
                key,
                from,
                to,
                start,
                duration,
                ease,
            },
        );
        timeline.duration = timeline.duration.max(start + duration);
        timeline
    }

    /// Adds a marker (GSAP `call`) named `key`. `at` as in [`Timeline::tween`].
    pub fn call(self, key: K, at: Option<f64>) -> Timeline<K> {
        let mut timeline = self;
        let start = at.map(valid_time).unwrap_or(timeline.duration);
        let index = timeline.markers.partition_point(|(position, _)| *position <= start);
        timeline.markers.insert(index, (start, key));
        timeline.duration = timeline.duration.max(start);
        timeline
    }

    /// Latest end of any tween or marker.
    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Value of `key` at time `t`. `None` if no tween has that key.
    /// Before the key's first tween starts: that tween's `from`. At or after a tween's end: exactly its
    /// `to`. When several tweens share a key, the one that started most recently at `t` wins.
    pub fn value(&self, key: K, t: f64) -> Option<f64> {
        let mut matching = self.tweens.iter().filter(|tween| tween.key == key);
        let mut active = matching.next()?;
        for tween in matching {
            if tween.start > t {
                break;
            }
            active = tween;
        }
        if t < active.start {
            return Some(active.from);
        }
        let end = active.start + active.duration;
        // Match C#'s endpoint tolerance for sums such as 0.1 + 0.2.
        if t >= end || (t.is_finite() && end.is_finite() && end - t <= t.abs().max(end.abs()) * 1e-12) {
            return Some(active.to);
        }
        Some(active.from + (active.to - active.from) * active.ease.at((t - active.start) / active.duration))
    }

    /// Markers whose position `p` satisfies `after < p <= until`, in position order.
    /// Calling this with consecutive intervals fires each marker exactly once; pass
    /// `f64::NEG_INFINITY` as the first `after` so a marker at 0 is included.
    pub fn calls(&self, after: f64, until: f64) -> Vec<K> {
        self.markers
            .iter()
            .filter(|(position, _)| after < *position && *position <= until)
            .map(|(_, key)| *key)
            .collect()
    }

    /// True once `t >= duration()`.
    pub fn is_done(&self, t: f64) -> bool {
        t >= self.duration
    }
}

impl<K: Copy + PartialEq> Default for Timeline<K> {
    fn default() -> Timeline<K> {
        Timeline::new()
    }
}
