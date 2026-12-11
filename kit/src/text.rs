//! Text that has to fit: widths with letter spacing, and cutting a line short.

use crate::scene::{Face, TextMeasure};
use std::borrow::Cow;

/// Width of `Kind::Styled` text with this `TextStyle::spacing`: like in CSS, the space after the last letter counts.
/// One letter is taken as one `char`: combining marks and joined emoji come out too wide.
pub fn spaced_width(measure: &dyn TextMeasure, text: &str, font: Face, size: f32, weight: u16, spacing: f32) -> f32 {
    measure.width(text, font, size, weight) + spacing * text.chars().count() as f32
}

/// `text`, or as much of its start as fits in `room` DIPs together with a `…`. At least the `…` is left.
pub fn ellipsis<'a>(
    measure: &dyn TextMeasure,
    text: &'a str,
    room: f32,
    font: Face,
    size: f32,
    weight: u16,
) -> Cow<'a, str> {
    let fits = |text: &str| measure.width(text, font, size, weight) <= room;
    if fits(text) {
        return text.into();
    }
    let cut = |end: usize| format!("{}…", &text[..end]);
    let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    // the first end, 0, is always taken
    let fitting = ends.partition_point(|&end| end == 0 || fits(&cut(end)));
    cut(ends[..fitting].last().copied().unwrap_or(0)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character is as wide as the font size.
    struct Flat;
    impl TextMeasure for Flat {
        fn width(&self, text: &str, _: Face, size: f32, _: u16) -> f32 {
            size * text.chars().count() as f32
        }
    }
    const FACE: Face = Face {
        family: "",
        max_weight: 999,
        fallback: None,
    };

    #[test]
    fn text_is_cut_only_when_it_does_not_fit() {
        let cut = |text, room| ellipsis(&Flat, text, room, FACE, 10.0, 400).into_owned();
        assert_eq!(cut("中途岛", 30.0), "中途岛");
        assert_eq!(cut("中途岛号", 39.0), "中途…");
        assert_eq!(cut("中途岛号", 20.0), "中…");
        assert_eq!(cut("中途岛号", 0.0), "…");
        assert_eq!(cut("", 0.0), "");
        assert_eq!(spaced_width(&Flat, "88%", FACE, 10.0, 400, -0.5), 28.5);
    }
}
