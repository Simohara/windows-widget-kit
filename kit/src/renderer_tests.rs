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
    const CONFIG: Config = Config {
        width: 240.0,
        height: 200.0,
        head: 12.0,
        radius: 6.0,
    };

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
}
