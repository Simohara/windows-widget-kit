use kit::scene::{Color, Face, Item, Kind, Look, Rect, Scene};

#[derive(Clone, PartialEq, Debug)]
struct Plain;

impl Look for Plain {
    type Id = &'static str;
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

#[test]
fn scene_uses_the_applications_names_and_finds_its_first_rect() {
    let rect = Rect::new(2.0, 3.0, 20.0, 10.0);
    let scene = Scene::<Plain> {
        height: 60.0,
        items: vec![
            Item {
                id: "button",
                kind: Kind::PushClip { rect, radius: 0.0 },
            },
            Item {
                id: "button",
                kind: Kind::Fill {
                    rect,
                    radius: 0.0,
                    color: Color::hex(0, 1.0),
                },
            },
            Item {
                id: "other",
                kind: Kind::PopClip,
            },
        ],
    };
    assert_eq!(scene.find("button").count(), 2);
    assert_eq!(scene.rect("button"), Some(rect));
    assert_eq!(scene.rect("other"), None);
    assert_eq!(scene.rect("missing"), None);
    assert!(!Plain::floats("button"));
}

#[test]
fn ordinary_icons_use_round_unfilled_strokes() {
    let style = Plain::icon_style(());
    assert_eq!(style.view_box, (16.0, 16.0));
    assert_eq!(style.stroke, 1.5);
    assert!(!style.filled);
    assert!(!style.miter);
}
