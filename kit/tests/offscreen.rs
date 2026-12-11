//! What a scene looks like, read from its pixels; no window is made.
use kit::offscreen::{Pixels, pixels, png};
use kit::scene::{Align, Color, Face, Item, Kind, Look, Rect, Scene, TextStyle};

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

const BLACK: Color = Color::hex(0, 1.0);

fn scene(kinds: Vec<Kind<Plain>>) -> Scene<Plain> {
    let items = kinds.into_iter().map(|kind| Item { id: (), kind }).collect();
    Scene { height: 40.0, items }
}

fn white() -> Kind<Plain> {
    Kind::Fill {
        rect: Rect::new(0.0, 0.0, 100.0, 40.0),
        radius: 0.0,
        color: Color::hex(0xffffff, 1.0),
    }
}

/// The kinds on white, at one pixel per DIP, with grayscale text.
fn drawn(mut kinds: Vec<Kind<Plain>>) -> windows::core::Result<Pixels> {
    kinds.insert(0, white());
    pixels(&scene(kinds), 100.0, 1.0, false)
}

#[test]
fn a_scene_becomes_pixels_and_a_png() {
    let half = Kind::Fill {
        rect: Rect::new(10.0, 10.0, 20.0, 20.0),
        radius: 0.0,
        color: Color::hex(0xff0000, 0.5),
    };
    let image = pixels(&scene(vec![half.clone()]), 100.0, 1.5, true).unwrap();
    assert_eq!((image.width, image.height), (150, 60));
    assert_eq!(image.at(5, 5), [0, 0, 0, 0]);
    let [r, g, b, a] = image.at(30, 30);
    assert!(r >= 254 && (g, b) == (0, 0) && a.abs_diff(128) <= 1, "straight alpha");

    let file = png(&scene(vec![half]), 100.0, 1.5, true).unwrap();
    assert!(file.starts_with(b"\x89PNG\r\n\x1a\n") && file.ends_with(b"IEND\xaeB`\x82"));
    assert_eq!(file[16..24], [0, 0, 0, 150, 0, 0, 0, 60]);
}

#[test]
fn grayscale_text_has_no_colour_fringes() {
    let text = Kind::Text {
        text: "胜率 88%".into(),
        x: 5.0,
        y: 5.0,
        align: Align::Left,
        font: (),
        size: 16.0,
        weight: 400,
        line_height: 24.0,
        color: BLACK,
    };
    let image = drawn(vec![text]).unwrap();
    assert!(
        image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2])
    );
    assert!(
        image.rgba.as_chunks::<4>().0.iter().any(|p| p[0] < 64),
        "the text is there"
    );
}

#[test]
fn a_line_has_flat_ends_round_joins_and_dashes() {
    let line = |points: &[(f32, f32)], dash| Kind::Line {
        points: points.to_vec(),
        width: 10.0,
        color: BLACK,
        dash,
    };
    let dark = |image: &Pixels, x, y| image.at(x, y)[0] < 10;
    let light = |image: &Pixels, x, y| image.at(x, y)[0] > 245;

    let corner = drawn(vec![line(&[(20.0, 10.0), (60.0, 10.0), (60.0, 35.0)], None)]).unwrap();
    assert!(dark(&corner, 20, 10) && light(&corner, 19, 10), "flat where it starts");
    assert!(dark(&corner, 40, 5) && dark(&corner, 40, 14) && light(&corner, 40, 4) && light(&corner, 40, 15));
    assert!(
        dark(&corner, 62, 8) && light(&corner, 64, 5),
        "round outside the corner"
    );

    let dashed = drawn(vec![line(&[(0.0, 20.0), (100.0, 20.0)], Some((6.0, 4.0)))]).unwrap();
    for x in 0..100 {
        assert!(
            if x % 10 < 6 {
                dark(&dashed, x, 20)
            } else {
                light(&dashed, x, 20)
            },
            "{x}"
        );
    }

    // what cannot be drawn is left out, and a pattern of nothing is a solid line
    let odd = [
        line(&[], None),
        line(&[(5.0, 5.0)], None),
        line(&[(0.0, 20.0), (100.0, 20.0)], Some((0.0, 0.0))),
    ];
    let solid = drawn(odd.to_vec()).unwrap();
    assert!(light(&solid, 5, 5) && (0..100).all(|x| dark(&solid, x, 20)));
}

#[test]
fn styled_text_is_spaced_underlined_and_struck_through() {
    let word = |style| {
        let kind = Kind::Styled {
            text: "ooo".into(),
            x: 5.0,
            y: 5.0,
            align: Align::Left,
            font: (),
            size: 20.0,
            weight: 400,
            line_height: 30.0,
            color: BLACK,
            style,
        };
        drawn(vec![kind]).unwrap()
    };
    let right = |image: &Pixels| {
        let dark = |&x: &u32| (0..40).any(|y| image.at(x, y)[0] < 128);
        (0..100).rev().find(dark).unwrap()
    };
    // rows that are dark without a gap from the first letter to the last
    let rules = |image: &Pixels| {
        let end = right(image);
        let unbroken = |&y: &u32| (8..end).all(|x| image.at(x, y)[0] < 160);
        (0..40).filter(unbroken).collect::<Vec<_>>()
    };
    let plain = word(TextStyle::default());
    assert_eq!(rules(&plain), []);

    let spaced = word(TextStyle {
        spacing: 6.0,
        ..Default::default()
    });
    assert_eq!(right(&spaced), right(&plain) + 12);

    let under = rules(&word(TextStyle {
        underline: true,
        ..Default::default()
    }));
    let strike = rules(&word(TextStyle {
        strike: true,
        ..Default::default()
    }));
    assert!(!under.is_empty() && !strike.is_empty(), "{strike:?} {under:?}");
    assert!(strike.iter().max() < under.iter().min(), "{strike:?} {under:?}");
}
