//! Where a scrolled view stands. Plain numbers in DIPs, no drawing: draw the content `offset()` higher inside a
//! `PushClip`, and the bar's thumb where `thumb` says.

use crate::scene::Rect;

/// One notch of the mouse wheel, as browsers move on Windows.
const NOTCH: f32 = 100.0;
/// After this many seconds 63% of the way is done: a notch settles in about 0.2 s.
const EASE: f64 = 0.04;
const MIN_THUMB: f32 = 24.0;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Scroll {
    at: f32,
    to: f32,
    view: f32,
    content: f32,
    ticked: Option<f64>,
}

impl Scroll {
    /// Sets the height that is seen and the height there is, and keeps the offset inside. Call it on every layout.
    pub fn fit(&mut self, view: f32, content: f32) {
        (self.view, self.content) = (view, content);
        self.at = self.at.clamp(0.0, self.max());
        self.to = self.to.clamp(0.0, self.max());
    }

    /// The offset at the very bottom; 0 when everything fits.
    pub fn max(&self) -> f32 {
        (self.content - self.view).max(0.0)
    }

    pub fn offset(&self) -> f32 {
        self.at
    }

    /// True until the offset has arrived: keep asking for frames and calling `tick`.
    pub fn moving(&self) -> bool {
        self.at != self.to
    }

    /// Wheel notches, positive away from the user (up). False at the end of the way: the view around it may scroll.
    pub fn wheel(&mut self, notches: f32) -> bool {
        let to = (self.to - notches * NOTCH).clamp(0.0, self.max());
        let moves = to != self.to;
        if !self.moving() {
            self.ticked = None; // whatever passed since the last movement is no part of this one
        }
        self.to = to;
        moves
    }

    /// Goes there at once.
    pub fn jump(&mut self, offset: f32) {
        self.to = offset.clamp(0.0, self.max());
        self.at = self.to;
    }

    /// Eases towards the target. `now` is in seconds, from any clock.
    pub fn tick(&mut self, now: f64) {
        let Some(before) = self.ticked.replace(now).filter(|_| self.moving()) else {
            return; // the first frame of a movement only starts the clock
        };
        self.at += (self.to - self.at) * (1.0 - (-(now - before).max(0.0) / EASE).exp()) as f32;
        if (self.to - self.at).abs() < 0.3 {
            self.at = self.to;
        }
    }

    /// The bar's thumb in `track`; `None` when everything fits.
    pub fn thumb(&self, track: Rect) -> Option<Rect> {
        (self.max() > 0.0).then(|| {
            let h = (track.h * self.view / self.content).max(MIN_THUMB).min(track.h);
            let y = track.y + (track.h - h) * self.at / self.max();
            Rect::new(track.x, y, track.w, h)
        })
    }

    /// The thumb was dragged so that its top is at `y`.
    pub fn drag(&mut self, track: Rect, y: f32) {
        if let Some(thumb) = self.thumb(track)
            && track.h > thumb.h
        {
            self.jump((y - track.y) / (track.h - thumb.h) * self.max());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_eases_to_its_target_and_stops_at_the_ends() {
        let mut s = Scroll::default();
        s.fit(100.0, 250.0);
        assert!(!s.wheel(1.0) && !s.moving(), "already at the top");
        assert!(s.wheel(-1.0) && s.wheel(-1.0) && !s.wheel(-1.0));
        assert_eq!(s.offset(), 0.0);
        let mut last = 0.0;
        let mut frames = 0;
        while s.moving() {
            s.tick(5.0 + frames as f64 / 60.0);
            assert!(s.offset() >= last);
            (last, frames) = (s.offset(), frames + 1);
        }
        assert_eq!(s.offset(), 150.0);
        assert!((10..30).contains(&frames), "{frames}");

        // a pause between two movements is not part of the second one, ticked through or not
        s.tick(50.0);
        s.wheel(1.0);
        s.tick(100.0);
        assert_eq!(s.offset(), 150.0);

        // less content: the offset follows at once
        s.fit(100.0, 120.0);
        assert!(s.offset() == 20.0 && !s.moving());
        s.fit(100.0, 80.0);
        assert!(s.offset() == 0.0 && s.thumb(Rect::new(0.0, 0.0, 10.0, 100.0)).is_none());
    }

    #[test]
    fn the_thumb_and_the_offset_agree() {
        let track = Rect::new(90.0, 10.0, 10.0, 100.0);
        let mut s = Scroll::default();
        s.fit(100.0, 200.0);
        assert_eq!(s.thumb(track), Some(Rect::new(90.0, 10.0, 10.0, 50.0)));
        s.drag(track, 35.0);
        assert_eq!((s.offset(), s.moving()), (50.0, false));
        assert_eq!(s.thumb(track), Some(Rect::new(90.0, 35.0, 10.0, 50.0)));
        s.drag(track, 500.0);
        assert_eq!(s.offset(), 100.0);

        s.fit(100.0, 10_000.0);
        assert_eq!(s.thumb(track).map(|t| t.h), Some(MIN_THUMB));
        // a track shorter than that: the thumb fills it and cannot be dragged
        let short = Rect::new(0.0, 0.0, 10.0, 20.0);
        s.drag(short, 5.0);
        assert_eq!((s.thumb(short).map(|t| t.h), s.offset()), (Some(20.0), 100.0));
    }
}
