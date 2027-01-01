#[cfg(test)]
mod recovery_tests {
    use super::*;
    use crate::scene::Item;

    #[test]
    fn short_shadow_slices_never_flip_and_tall_views_keep_the_original_mapping() {
        assert_eq!(
            shadow_slices(100.0, 268.0, 1.0),
            [
                (0.0, 128.0, 36.0, 164.0),
                (128.0, 129.0, 164.0, 204.0),
                (128.0, 256.0, 204.0, 332.0),
            ]
        );
        let short = shadow_slices(40.0, 160.0, 1.5);
        assert_eq!(short[0], (0.0, 124.0, -24.0, 100.0));
        assert_eq!(short[2], (132.0, 256.0, 100.0, 224.0));
        assert!(short.iter().all(|&(a, b, c, d)| b > a && d >= c));
    }
    #[derive(Clone, PartialEq, Debug)]
    struct Plain;
    impl Look for Plain {
        type Id = u8;
        type Font = ();
        type Icon = ();
        type Image = ();
        fn floats(id: u8) -> bool {
            id == FLOATING
        }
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
    const FLOATING: u8 = 255;
    const CONFIG: Config = Config {
        width: 240.0,
        height: 200.0,
        head: 12.0,
        radius: 6.0,
    };

    #[test]
    fn floating_items_are_drawn_without_the_shadow_too() -> Result<()> {
        let scene = Scene::<Plain> {
            height: 200.0,
            items: vec![Item {
                id: FLOATING,
                kind: Kind::Fill {
                    rect: Rect::new(10.0, -10.0, 20.0, 8.0),
                    radius: 0.0,
                    color: Color::hex(0xff0000, 1.0),
                },
            }],
        };
        for shadow in [true, false] {
            let fonts = Fonts::new(&[])?;
            let mut r = DeviceResources::<Plain>::build(None, fonts, CONFIG, false, window_size(CONFIG, 1.0), 1.0)?;
            if !shadow {
                r.shadow = None; // what Wine's refused command lists leave
            }
            r.render(&scene)?;
            let (w, _, pixels) = r.read()?;
            let at = ((CONFIG.top() as u32 - 6) * w + MARGIN as u32 + 20) as usize * 4;
            assert_eq!(pixels[at..at + 4], [0, 0, 255, 255], "shadow {shadow}");
        }
        Ok(())
    }

    #[test]
    fn hardware_is_default_and_failed_setup_retries_only_once_on_warp() {
        assert!(hardware_acceleration());
        let mut tried = Vec::new();
        let result = with_driver(true, |driver| {
            tried.push(driver);
            if driver == D3D_DRIVER_TYPE_HARDWARE {
                Err(Error::from(E_FAIL))
            } else {
                Ok(42)
            }
        });
        assert_eq!(result.ok(), Some(42));
        assert_eq!(tried, [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP]);
        tried.clear();
        let failed: Result<()> = with_driver(false, |driver| {
            tried.push(driver);
            Err(Error::from(E_INVALIDARG))
        });
        assert_eq!(tried, [D3D_DRIVER_TYPE_WARP]);
        assert_eq!(failed.err().map(|e| e.code()), Some(E_INVALIDARG));
    }

    #[test]
    fn live_switch_recreates_the_window_device_but_keeps_the_scale() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::*;
        // SAFETY: this test owns the hidden window and drops the renderer before destroying it.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                220,
                140,
                None,
                None,
                None,
                None,
            )?;
            let result = (|| -> Result<()> {
                let mut r = Renderer::<Plain>::plain(hwnd)?;
                assert!(r.prepare(hwnd, false)?);
                let available = r.is_hardware_accelerated();
                println!("default hardware = {available}");
                r.set_ui_scale(1.1);
                r.set_translucent(true);
                for enable in [false, true] {
                    set_hardware_acceleration(enable);
                    assert!(!r.prepare(hwnd, false)?);
                    assert!(r.prepare(hwnd, false)?);
                    assert_eq!(r.is_hardware_accelerated(), enable && available);
                    assert_eq!(r.ui_scale(), 1.1);
                    assert!(r.render(&Scene {
                        height: 120.,
                        items: Vec::new()
                    })?);
                    set_hardware_acceleration(enable);
                    assert!(r.prepare(hwnd, false)?);
                    r.lose_device();
                    assert!(r.prepare(hwnd, false)?);
                    assert_eq!(r.is_hardware_accelerated(), enable && available);
                }
                Ok(())
            })();
            set_hardware_acceleration(true);
            DestroyWindow(hwnd)?;
            result
        }
    }

    /// The font is a system one read from its file: what counts is that a family is found only once its file is added,
    /// in fonts made before that too, and that a window then draws again.
    #[test]
    fn a_font_added_while_running_is_found_and_has_the_window_draw_again() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::*;
        assert!(add_font_file(Path::new("no-such-font.ttf")).is_err());
        let fonts = Fonts::new(&[])?;
        let own = |family: &HSTRING| fonts.collection(PCWSTR(family.as_ptr())).map(|c| c != fonts.system);
        let family = HSTRING::from("Consolas");
        assert!(!own(&family)?);
        // SAFETY: this test owns the hidden window and drops the renderer before destroying it.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                220,
                140,
                None,
                None,
                None,
                None,
            )?;
            let result = (|| -> Result<()> {
                let mut r = Renderer::<Plain>::plain(hwnd)?;
                assert!(r.prepare(hwnd, false)?);
                add_font_file(Path::new(r"C:\Windows\Fonts\consola.ttf"))?;
                assert!(own(&family)?);
                assert!(!own(&HSTRING::from("Microsoft YaHei UI"))?);
                assert!(!r.prepare(hwnd, false)?);
                assert!(r.prepare(hwnd, false)?);
                Ok(())
            })();
            DestroyWindow(hwnd)?;
            result
        }
    }

    #[test]
    fn rebuilds_resources_after_each_device_loss_and_resizes_the_backbuffer() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::*;
        // SAFETY: a hidden test-owned window, destroyed after all rendering resources are released.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )?;
            let result = (|| -> Result<()> {
                let mut renderer = Renderer::<Plain>::new(hwnd, CONFIG)?;
                for code in [
                    D2DERR_RECREATE_TARGET,
                    DXGI_ERROR_DEVICE_REMOVED,
                    DXGI_ERROR_DEVICE_RESET,
                ] {
                    assert!(!renderer.check_device(Err(Error::from(code)))?);
                    assert!(renderer.resources.is_none());
                    assert!(renderer.prepare(hwnd, true)?);
                    let resources = renderer.resources.as_mut().ok_or(Error::from(E_POINTER))?;
                    resources.scale = 0.5; // force the actual ResizeBuffers/SetDpi path
                    assert!(renderer.prepare(hwnd, true)?);
                    let resources = renderer.resources.as_ref().ok_or(Error::from(E_POINTER))?;
                    let desc = resources
                        .screen
                        .as_ref()
                        .ok_or(Error::from(E_POINTER))?
                        .swap
                        .GetDesc1()?;
                    let (w, h) = window_size(CONFIG, renderer.scale());
                    assert_eq!((desc.Width, desc.Height), (w as u32, h as u32));
                }
                Ok(())
            })();
            DestroyWindow(hwnd)?;
            result
        }
    }

    #[test]
    fn without_composition_what_shows_the_desktop_is_layered_and_the_rest_is_not() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::*;
        // SAFETY: hidden test-owned windows, destroyed after the renderers are released.
        unsafe {
            WINE.set(true);
            let result = (|| -> Result<()> {
                for plain in [true, false] {
                    let hwnd = CreateWindowExW(
                        WS_EX_NOREDIRECTIONBITMAP,
                        w!("STATIC"),
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        220,
                        140,
                        None,
                        None,
                        None,
                        None,
                    )?;
                    let layered = || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0;
                    let scene = Scene {
                        height: 120.0,
                        items: Vec::new(),
                    };
                    let mut r = if plain {
                        Renderer::<Plain>::plain(hwnd)?
                    } else {
                        Renderer::<Plain>::new(hwnd, CONFIG)?
                    };
                    // a plain window is opaque until told otherwise; one with a shadow never is
                    assert_eq!(r.layered(), !plain);
                    assert!(r.prepare(hwnd, true)? && r.render(&scene)?);
                    assert_eq!(layered(), !plain);

                    r.set_translucent(true);
                    for (width, height) in [(220, 140), (260, 90)] {
                        SetWindowPos(hwnd, None, 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)?;
                        assert!(r.prepare(hwnd, false)?);
                        r.wait_frame();
                        assert!(r.render(&scene)?);
                        assert!(r.layered() && layered());
                        let resources = r.resources.as_ref().ok_or(Error::from(E_POINTER))?;
                        let (w, h, _) = resources.read()?;
                        let wanted = pixel_size(hwnd, CONFIG, plain, r.scale());
                        assert_eq!((w as i32, h as i32), wanted);
                    }
                    // one bitmap for every frame, not two in turn: what moved leaves nothing behind
                    let moved = |x: f32| Scene {
                        height: 120.0,
                        // a window with a shadow has an opaque ground over it
                        items: [
                            (Rect::new(0.0, 0.0, 240.0, 120.0), if plain { 0.5 } else { 1.0 }),
                            (Rect::new(x, 20.0, 30.0, 30.0), 0.5),
                        ]
                        .into_iter()
                        .zip(0..)
                        .map(|((rect, alpha), id)| Item {
                            id,
                            kind: Kind::Fill {
                                rect,
                                radius: 0.0,
                                color: Color::hex(0xff0000 >> (id * 8), alpha),
                            },
                        })
                        .collect(),
                    };
                    for x in [10.0, 50.0, 90.0, 130.0] {
                        assert!(r.render(&moved(x))?);
                    }
                    let resources = r.resources.as_mut().ok_or(Error::from(E_POINTER))?;
                    assert!(resources.damage(&moved(10.0)).is_some()); // so those frames were drawn in part
                    let partial = resources.read()?;
                    resources.buffers = [None, None];
                    resources.render(&moved(130.0))?;
                    assert!(partial == resources.read()?);
                    // the style gone, as when the mouse is let back in: the next frame is there all the same
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, WS_EX_NOREDIRECTIONBITMAP.0 as isize);
                    assert!(r.render(&scene)? && layered());

                    r.set_translucent(false);
                    assert!(r.prepare(hwnd, false)? && r.render(&scene)?);
                    assert_eq!((r.layered(), layered()), (!plain, !plain));
                    drop(r);
                    DestroyWindow(hwnd)?;
                }
                Ok(())
            })();
            WINE.set(false);
            result
        }
    }

    /// On white: the second kind drawn over the first, only where they differ, and drawn alone.
    fn changed(kinds: [Kind<Plain>; 2]) -> Result<[Vec<u8>; 2]> {
        let [before, after] = kinds.map(|kind| {
            let ground = Kind::Fill {
                rect: Rect::new(0.0, 0.0, 100.0, 40.0),
                radius: 0.0,
                color: Color::hex(0xffffff, 1.0),
            };
            let items = [ground, kind].into_iter().zip(0..).map(|(kind, id)| Item { id, kind });
            Scene {
                height: 40.0,
                items: items.collect(),
            }
        });
        let fonts = Fonts::new(&[])?;
        let mut r = DeviceResources::<Plain>::build(None, fonts, CONFIG, true, (150, 60), 1.5)?;
        r.set_translucent(true);
        r.render(&before)?;
        r.render(&before)?;
        let regions = r.damage(&after).ok_or(Error::from(E_POINTER))?;
        assert!(regions.iter().all(|r| r.right < 100.0), "a partial redraw");
        assert_eq!(regions.len(), 1);
        r.render(&after)?;
        Ok([r.read()?.2, draw_offscreen(&after, 100.0, 1.5, false)?.2])
    }

    #[test]
    fn a_changed_line_is_redrawn_in_place() -> Result<()> {
        let line = |y, dash| Kind::Line {
            points: vec![(10.0, 20.0), (30.0, y), (80.0, 12.0)],
            width: 2.5,
            color: Color::hex(0x11603f, 1.0),
            dash,
        };
        let [partial, full] = changed([line(5.0, None), line(30.0, Some((4.0, 4.0)))])?;
        assert!(partial == full);
        Ok(())
    }

    #[test]
    fn changed_styled_text_is_redrawn_in_place() -> Result<()> {
        let text = |spacing, strike| Kind::Styled {
            text: "Yamato".into(),
            x: 10.0,
            y: 8.0,
            align: Align::Left,
            font: (),
            size: 14.0,
            weight: 400,
            line_height: 20.0,
            color: Color::hex(0, 1.0),
            style: TextStyle {
                spacing,
                underline: false,
                strike,
            },
        };
        let [partial, full] = changed([text(4.0, true), text(0.0, false)])?;
        assert!(partial == full);
        Ok(())
    }

    #[test]
    fn a_plain_renderer_takes_the_size_of_its_window() -> Result<()> {
        use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
        use windows::Win32::UI::WindowsAndMessaging::*;
        // SAFETY: a hidden test-owned window, destroyed after all rendering resources are released.
        unsafe {
            // another test may set it at any moment: pixel sizes change with it
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let (class, ex) = (w!("STATIC"), WS_EX_NOREDIRECTIONBITMAP);
            let hwnd = CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, 300, 200, None, None, None, None)?;
            let result = (|| -> Result<()> {
                let mut renderer = Renderer::<Plain>::plain(hwnd)?;
                for (w, h) in [(300, 200), (300, 420), (120, 80)] {
                    SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOACTIVATE)?;
                    assert!(renderer.prepare(hwnd, false)?);
                    let height = h as f32 / renderer.scale();
                    let edge = crate::scene::Item {
                        id: 0,
                        kind: Kind::Fill {
                            rect: Rect::new(0.0, height - 1.0, 10.0, 1.0),
                            radius: 0.0,
                            color: Color::hex(0xffffff, 1.0),
                        },
                    };
                    for items in [vec![], vec![edge.clone()], vec![], vec![edge]] {
                        renderer.wait_frame();
                        assert!(renderer.render(&Scene { height, items })?);
                    }
                    let resources = renderer.resources.as_ref().ok_or(Error::from(E_POINTER))?;
                    let screen = resources.screen.as_ref().ok_or(Error::from(E_POINTER))?;
                    let desc = screen.swap.GetDesc1()?;
                    assert_eq!((desc.Width as i32, desc.Height as i32), (w, h));
                    assert_eq!(resources.config.height, height);
                }
                // with DirectComposition a translucent window keeps its swap chain and its styles
                renderer.set_translucent(true);
                assert!(renderer.resources.as_ref().is_some_and(|r| !r.bare()));
                assert!(!renderer.layered());
                assert_eq!(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0, 0);
                Ok(())
            })();
            DestroyWindow(hwnd)?;
            result
        }
    }

    #[test]
    fn recover_only_device_errors() {
        for code in [
            D2DERR_RECREATE_TARGET,
            DXGI_ERROR_DEVICE_REMOVED,
            DXGI_ERROR_DEVICE_RESET,
            DXGI_ERROR_DEVICE_HUNG,
            DXGI_ERROR_DRIVER_INTERNAL_ERROR,
        ] {
            assert!(device_lost(&Error::from(code)));
        }
        assert!(!device_lost(&Error::from(E_INVALIDARG)));
    }
    #[test]
    fn fallback_ranges_cover_unicode_and_merge_adjacent_characters() {
        let ranges = fallback_ranges(|c| matches!(c, 'a' | 'b' | 'z' | '📷'));
        let pairs: Vec<_> = ranges.iter().map(|r| (r.first, r.last)).collect();
        assert_eq!(
            pairs,
            [
                ('a' as u32, 'b' as u32),
                ('z' as u32, 'z' as u32),
                ('📷' as u32, '📷' as u32)
            ]
        );
    }

    #[test]
    fn font_cache_holds_past_128_and_trim_keeps_hot_entries() -> Result<()> {
        let fonts = Fonts::new(&[])?;
        let face = Plain::face(());
        for i in 0..300 {
            let s = format!("row-{i}");
            assert!(fonts.layout(&s, face, 14.0, 400, TextStyle::default())?.is_some());
        }
        assert_eq!(fonts.layouts.borrow().count, 300);
        // Touch row-299 again and verify it survives trim_to(TRIM_LAYOUTS)
        assert!(fonts.layout("row-299", face, 14.0, 400, TextStyle::default())?.is_some());
        fonts.layouts.borrow_mut().trim_to(TRIM_LAYOUTS);
        assert!(fonts.layouts.borrow().count <= TRIM_LAYOUTS + 1);
        let hash = LayoutCache::hash_key("row-299", Fonts::key(face), 14.0, 400, TextStyle::default());
        assert!(fonts.layouts.borrow_mut().get(hash, "row-299", Fonts::key(face), 14.0, 400, TextStyle::default()).is_some());
        Ok(())
    }

    #[test]
    fn push_group_transforms_and_fades_and_restores_state() -> Result<()> {
        let grouped = Scene::<Plain> {
            height: 40.0,
            items: vec![
                Item {
                    id: 0,
                    kind: Kind::Fill {
                        rect: Rect::new(0.0, 0.0, 80.0, 40.0),
                        radius: 0.0,
                        color: Color::hex(0xffffff, 1.0),
                    },
                },
                Item {
                    id: 1,
                    kind: Kind::PushGroup {
                        dx: 20.0,
                        dy: 0.0,
                        scale: 1.0,
                        origin: (0.0, 0.0),
                        opacity: 0.5,
                    },
                },
                Item {
                    id: 2,
                    kind: Kind::Fill {
                        rect: Rect::new(10.0, 10.0, 10.0, 10.0),
                        radius: 0.0,
                        color: Color::hex(0x000000, 1.0),
                    },
                },
                Item {
                    id: 3,
                    kind: Kind::PopGroup,
                },
                // After PopGroup, transform and opacity must be restored: (5, 10) is solid black.
                Item {
                    id: 4,
                    kind: Kind::Fill {
                        rect: Rect::new(5.0, 10.0, 4.0, 10.0),
                        radius: 0.0,
                        color: Color::hex(0x000000, 1.0),
                    },
                },
            ],
        };
        let (w, _h, pixels) = draw_offscreen(&grouped, 80.0, 1.0, false)?;
        let px = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * w + x) * 4) as usize;
            [pixels[idx], pixels[idx + 1], pixels[idx + 2], pixels[idx + 3]]
        };
        // Unshifted original rect (12, 15) should stay white
        assert_eq!(px(12, 15), [255, 255, 255, 255]);
        // Shifted rect (35, 15) should be ~50% gray (0.5 opacity over white)
        let gray = px(35, 15);
        assert!((110..=145).contains(&gray[0]), "expected ~50% gray, got {gray:?}");
        // Post-PopGroup rect (7, 15) should be solid black
        assert_eq!(px(7, 15), [0, 0, 0, 255]);
        Ok(())
    }

    #[test]
    fn damage_short_circuits_above_64_and_merges_single_pass() -> Result<()> {
        let make = |n: u8, color: Color| Scene::<Plain> {
            height: 200.0,
            items: (0..n)
                .map(|i| Item {
                    id: i,
                    kind: Kind::Fill {
                        rect: Rect::new(10.0, 10.0 + f32::from(i) * 2.0, 20.0, 1.0),
                        radius: 0.0,
                        color,
                    },
                })
                .collect(),
        };
        let fonts = Fonts::new(&[])?;
        let mut r = DeviceResources::<Plain>::build(None, fonts, CONFIG, true, (240, 200), 1.0)?;
        let s1 = make(70, Color::hex(0xffffff, 1.0));
        let s2 = make(70, Color::hex(0x000000, 1.0));
        r.render(&s1)?;
        r.render(&s1)?;
        assert!(r.damage(&s2).is_none(), ">64 changed items must short-circuit to full draw");

        let s3 = make(4, Color::hex(0xffffff, 1.0));
        let mut s4 = s3.clone();
        s4.items[1].kind = Kind::Fill {
            rect: Rect::new(10.0, 12.0, 20.0, 1.0),
            radius: 0.0,
            color: Color::hex(0x000000, 1.0),
        };
        r.render(&s3)?;
        r.render(&s3)?;
        let regions = r.damage(&s4).expect("<=64 changed items should compute dirty rect");
        assert_eq!(regions.len(), 1);
        Ok(())
    }

    #[test]
    fn push_group_forces_full_redraw_across_three_frames() -> Result<()> {
        let grouped = |fill: Color| Scene::<Plain> {
            height: 40.0,
            items: vec![
                Item {
                    id: 0,
                    kind: Kind::Fill {
                        rect: Rect::new(0.0, 0.0, 100.0, 40.0),
                        radius: 0.0,
                        color: Color::hex(0xffffff, 1.0),
                    },
                },
                Item {
                    id: 1,
                    kind: Kind::PushGroup {
                        dx: 30.0,
                        dy: 0.0,
                        scale: 1.0,
                        origin: (0.0, 0.0),
                        opacity: 1.0,
                    },
                },
                Item {
                    id: 2,
                    kind: Kind::Fill {
                        rect: Rect::new(10.0, 10.0, 10.0, 10.0),
                        radius: 0.0,
                        color: fill,
                    },
                },
                Item {
                    id: 3,
                    kind: Kind::PopGroup,
                },
            ],
        };
        let fonts = Fonts::new(&[])?;
        let mut r = DeviceResources::<Plain>::build(None, fonts, CONFIG, true, (100, 40), 1.0)?;
        let s1 = grouped(Color::hex(0xcc2222, 1.0));
        let s2 = grouped(Color::hex(0x2244cc, 1.0));
        r.render(&s1)?;
        r.render(&s1)?;
        assert!(
            r.damage(&s2).is_none(),
            "same PushGroup across 3 frames must force full redraw"
        );
        assert!(
            r.damage(&s1).is_none(),
            "PushGroup present across all 3 frames must force full redraw"
        );
        r.render(&s2)?;
        assert_eq!(r.read()?.2, draw_offscreen(&s2, 100.0, 1.0, false)?.2);

        let plain = Scene::<Plain> {
            height: 40.0,
            items: vec![s1.items[0].clone()],
        };
        assert!(
            r.damage(&plain).is_none(),
            "PushGroup in previous buffers must force full redraw"
        );
        Ok(())
    }

    #[test]
    fn without_composition_a_rounded_clip_cuts_to_its_rectangle() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let fill = |rect, color| Kind::Fill {
            rect,
            radius: 0.0,
            color: Color::hex(color, 1.0),
        };
        let kinds = [
            fill(Rect::new(0.0, 0.0, 200.0, 120.0), 0xffffff),
            Kind::PushClip {
                rect: Rect::new(20.0, 20.0, 100.0, 60.0),
                radius: 10.0,
            },
            fill(Rect::new(0.0, 0.0, 200.0, 120.0), 0xff0000),
            Kind::PopClip,
            fill(Rect::new(150.0, 90.0, 20.0, 20.0), 0x00ff00),
        ];
        let scene = Scene::<Plain> {
            height: 120.0,
            items: kinds.into_iter().zip(0..).map(|(kind, id)| Item { id, kind }).collect(),
        };
        // BGRA inside it, in its corner, past its edges, and after it
        let seen = |(width, _, rows): (u32, u32, Vec<u8>), scale: f32| {
            [(70.0, 50.0), (21.0, 21.0), (10.0, 50.0), (70.0, 90.0), (160.0, 100.0)].map(|(x, y)| {
                let at = ((y * scale) as usize * width as usize + (x * scale) as usize) * 4;
                [rows[at], rows[at + 1], rows[at + 2]]
            })
        };
        let (white, red, green) = ([255, 255, 255], [0, 0, 255], [0, 255, 0]);
        assert_eq!(seen(draw_offscreen(&scene, 200.0, 1.0, false)?, 1.0), [red, white, white, white, green]);
        // SAFETY: a hidden test-owned window, destroyed after the renderer is released.
        unsafe {
            let (class, ex) = (w!("STATIC"), WS_EX_NOREDIRECTIONBITMAP);
            let hwnd = CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, 600, 400, None, None, None, None)?;
            WINE.set(true);
            let drawn = (|| -> Result<_> {
                let mut r = Renderer::<Plain>::plain(hwnd)?;
                r.set_translucent(true);
                assert!(r.prepare(hwnd, true)? && r.render(&scene)?);
                let scale = r.scale();
                Ok(seen(r.resources.as_ref().ok_or(Error::from(E_POINTER))?.read()?, scale))
            })();
            WINE.set(false);
            DestroyWindow(hwnd)?;
            assert_eq!(drawn?, [red, red, white, white, green]);
        }
        Ok(())
    }

    #[test]
    fn arcs_as_curves_run_where_the_arcs_do() -> Result<()> {
        // SAFETY: read-only queries of geometries of our own.
        unsafe {
            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let measure = |data: &str, curves: bool| -> Result<_> {
                let path = path_geometry(&d2d, data, curves)?;
                let b = path.GetBounds(None)?;
                Ok(([b.left, b.top, b.right, b.bottom, path.ComputeLength(None, 0.001)?], path.GetSegmentCount()?))
            };
            for data in [
                "M4 12A8 8 0 0 1 20 12",                  // half a circle
                "M4 12A8 8 0 0 0 20 12",                  // the other half
                "M20.8 14A9 9 0 1 1 10 3.2",              // the large arc
                "M10.4 2.6A5.5 5.5 0 0 0 2.6 2.6",        // the small one, backwards
                "M4 12a8 4 30 1 0 12 -4a8 4 30 0 1 4 8", // a turned ellipse, by relative points
                "M4 12A2 1 0 0 0 20 12",                  // radii too short to reach
                "M4 12A0 3 0 0 1 20 12",                  // no radius: a straight line
            ] {
                let ((arcs, _), (curves, segments)) = (measure(data, false)?, measure(data, true)?);
                let off = arcs.iter().zip(curves).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                assert!(off < 0.02, "{data}: {arcs:?} {curves:?}");
                assert!(segments > 1 || data.contains("A0"), "{data}: still an arc");
            }
            // it goes nowhere: nothing to draw, and no broken numbers
            assert!(path_geometry(&d2d, "M4 12A8 8 0 0 1 4 12L9 9", true)?.ComputeLength(None, 0.001)?.is_finite());
        }
        Ok(())
    }

    #[test]
    fn without_the_systems_font_fallback_no_line_turns_into_boxes() -> Result<()> {
        #[derive(Clone, PartialEq, Debug)]
        struct Missing;
        impl Look for Missing {
            type Id = u8;
            type Font = ();
            type Icon = ();
            type Image = ();
            fn font_files() -> &'static [&'static [u8]] {
                &[]
            }
            fn face(_: ()) -> Face {
                Face {
                    family: "Bahnschrift",
                    max_weight: 700,
                    fallback: Some((|c| c >= '\u{2e80}', "No Such Font")),
                }
            }
            fn icon(_: ()) -> &'static str {
                ""
            }
            fn image(_: ()) -> &'static [u8] {
                &[]
            }
        }
        let draw = |text: &str| {
            let text = Kind::Text {
                text: text.into(),
                x: 4.0,
                y: 20.0,
                align: Align::Left,
                font: (),
                size: 17.0,
                weight: 400,
                line_height: 0.0,
                color: Color::hex(0xffffff, 1.0),
            };
            let items = vec![Item { id: 0, kind: text }];
            draw_offscreen(&Scene::<Missing> { height: 40.0, items }, 100.0, 1.0, false)
        };
        WINE.set(true);
        let drawn = ["\u{2192}", "\u{2190}", "\u{4e2d}", "\u{6587}"].map(draw);
        WINE.set(false);
        let [right, left, zhong, wen] = drawn;
        // boxes would all look alike: neither what the face's own range leaves out nor what its font lacks is one
        assert!(right? != left?);
        assert!(zhong? != wen?);
        Ok(())
    }

    #[test]
    fn variable_font_weight_interpolates_continuously() -> Result<()> {
        #[derive(Clone, PartialEq, Debug)]
        struct VarFace;
        impl Look for VarFace {
            type Id = u8;
            type Font = ();
            type Icon = ();
            type Image = ();
            fn font_files() -> &'static [&'static [u8]] {
                &[]
            }
            fn face(_: ()) -> Face {
                Face {
                    family: "Bahnschrift",
                    max_weight: 900,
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
        let weights = [400u16, 475, 550, 625, 700];
        let mut prev_buf: Option<Vec<u8>> = None;
        let mut prev_ink: Option<u64> = None;
        for w in weights {
            let scene = Scene::<VarFace> {
                height: 40.0,
                items: vec![
                    Item {
                        id: 0,
                        kind: Kind::Fill {
                            rect: Rect::new(0.0, 0.0, 180.0, 40.0),
                            radius: 0.0,
                            color: Color::hex(0xffffff, 1.0),
                        },
                    },
                    Item {
                        id: 1,
                        kind: Kind::Text {
                            text: "13.4w 71.9%".into(),
                            x: 10.0,
                            y: 20.0,
                            align: Align::Left,
                            font: (),
                            size: 17.0,
                            weight: w,
                            line_height: 0.0,
                            color: Color::hex(0x000000, 1.0),
                        },
                    },
                ],
            };
            let (_, _, buf) = draw_offscreen(&scene, 180.0, 1.0, false)?;
            // Total darkness across RGB channels measures glyph ink coverage.
            let ink: u64 = buf
                .as_chunks::<4>()
                .0
                .iter()
                .map(|px| u64::from(255 - px[0]))
                .sum();
            if let Some(pb) = prev_buf.as_ref() {
                assert_ne!(&buf, pb, "weight {w} must differ from previous weight");
            }
            if let Some(pi) = prev_ink {
                assert!(
                    ink > pi,
                    "weight {w} ink ({ink}) must exceed previous weight ink ({pi})"
                );
            }
            prev_buf = Some(buf);
            prev_ink = Some(ink);
        }
        Ok(())
    }

    /// 600 must stay bold in the characters a second font draws, and where the face itself has only fixed weights.
    #[test]
    fn a_font_with_fixed_weights_still_has_its_bold() -> Result<()> {
        #[derive(Clone, PartialEq, Debug)]
        struct Fixed;
        impl Look for Fixed {
            type Id = u8;
            type Font = &'static str;
            type Icon = ();
            type Image = ();
            fn font_files() -> &'static [&'static [u8]] {
                &[]
            }
            fn face(family: &'static str) -> Face {
                Face {
                    family,
                    max_weight: 700,
                    fallback: Some((|c| c >= '\u{2e80}', "Microsoft YaHei UI")),
                }
            }
            fn icon(_: ()) -> &'static str {
                ""
            }
            fn image(_: ()) -> &'static [u8] {
                &[]
            }
        }
        let ink = |family: &'static str, weight: u16| -> Result<u64> {
            let items = vec![
                Item {
                    id: 0,
                    kind: Kind::Fill {
                        rect: Rect::new(0.0, 0.0, 80.0, 40.0),
                        radius: 0.0,
                        color: Color::hex(0xffffff, 1.0),
                    },
                },
                Item {
                    id: 1,
                    kind: Kind::Text {
                        text: "\u{65b0}\u{5e74}".into(),
                        x: 4.0,
                        y: 30.0,
                        align: Align::Left,
                        font: family,
                        size: 24.0,
                        weight,
                        line_height: 0.0,
                        color: Color::hex(0x000000, 1.0),
                    },
                },
            ];
            let (_, _, buf) = draw_offscreen(&Scene::<Fixed> { height: 40.0, items }, 80.0, 1.0, false)?;
            Ok(buf.as_chunks::<4>().0.iter().map(|px| u64::from(255 - px[0])).sum())
        };
        for family in ["Bahnschrift", "Microsoft YaHei UI"] {
            let (regular, bold) = (ink(family, 400)?, ink(family, 600)?);
            assert!(bold * 10 > regular * 11, "{family}: bold draws {bold}, regular {regular}");
        }
        Ok(())
    }
}
