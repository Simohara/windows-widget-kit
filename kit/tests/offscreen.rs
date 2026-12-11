//! What a scene looks like, read from its pixels; no window is made.
use kit::offscreen::{Pixels, pixels, png};
use kit::scene::{Align, Color, Face, Item, Kind, Look, Rect, Scene};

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
