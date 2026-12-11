#[cfg(test)]
mod recovery_tests {
    use super::*;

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
                    let desc = resources.swap.GetDesc1()?;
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
                        id: (),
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
                    let desc = resources.swap.GetDesc1()?;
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
