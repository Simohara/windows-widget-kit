#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Face;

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

    #[derive(Default)]
    struct TestApp {
        effects: Vec<&'static str>,
        ops: Vec<Op<&'static str>>,
        stop: bool,
        seconds: usize,
        text: String,
        select_all: usize,
    }
    impl App for TestApp {
        type Look = Plain;
        type Effect = &'static str;
        fn tick(&mut self, _: Now) {}
        fn scene(&self, _: Now) -> Scene<Plain> {
            Scene {
                height: 200.0,
                items: Vec::new(),
            }
        }
        fn height(&self, _: Now) -> f32 {
            200.0
        }
        fn animating(&self, _: Now) -> bool {
            false
        }
        fn pointer(&mut self, _: Pointer, _: f32, _: f32, _: Now) {}
        fn is_drag_area(&self, _: f32, _: f32, _: Now) -> bool {
            false
        }
        fn close(&mut self, _: Now) {}
        fn show(&mut self, _: Now) {}
        fn second(&mut self, _: Now) {
            self.seconds += 1;
        }
        fn text(&mut self, text: &str, _: Now) {
            self.text.push_str(text);
        }
        fn key(&mut self, key: Key, _: Now) {
            self.select_all += usize::from(key == Key::SelectAll);
        }
        fn continue_ops(&mut self) -> bool {
            !std::mem::take(&mut self.stop)
        }
        fn take_ops(&mut self) -> Vec<Op<Self::Effect>> {
            std::mem::take(&mut self.ops)
        }
        fn effect(effect: Self::Effect, cx: &Context<Self>) {
            cx.with(|app, _| {
                app.effects.push(effect);
                if effect == "queue" {
                    app.ops.push(Op::Effect("followup"));
                }
            });
            if effect == "fail" {
                // A modal dialog may run another batch before the failed effect returns.
                run_ops::<Self>(cx.hwnd, vec![Op::Effect("nested")]);
                cx.with(|app, _| app.stop = true);
            }
        }
    }

    fn with_app(check: impl FnOnce(HWND)) -> Result<()> {
        // SAFETY: A test-owned zero-size STATIC window, with its borrowed state cleared before cleanup.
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
                let config = Config {
                    name: "Test",
                    id: "TestWidget",
                    width: 240.0,
                    height: 200.0,
                    head: 0.0,
                    radius: 6.0,
                    position: None,
                    keep_bottom: false,
                    tray_icon: None,
                    single_instance: false,
                    instance_env: "TEST_INSTANCE",
                };
                let renderer = Renderer::new(hwnd, config.renderer())?;
                let slot = RefCell::new(Some(Shell {
                    config,
                    hwnd,
                    started: Instant::now(),
                    widget: TestApp::default(),
                    renderer,
                    shown: None,
                    dirty: false,
                    tray: None,
                    show_message: 0,
                    tracking: false,
                    high_surrogate: None,
                    region: None,
                    refresh_text: false,
                    trim_at: None,
                    device_retry: false,
                    held: false,
                    blanks: 0,
                    locked: false,
                }));
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    &slot as *const RefCell<Option<Shell<TestApp>>> as isize,
                );
                check(hwnd);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                assert!(with::<TestApp, _>(hwnd, |_| ()).is_none());
                Ok(())
            })();
            DestroyWindow(hwnd)?;
            result
        }
    }

    #[test]
    fn state_borrow_rejects_reentrant_access() -> Result<()> {
        with_app(|hwnd| {
            assert!(
                with::<TestApp, _>(hwnd, |_| {
                    assert!(with::<TestApp, _>(hwnd, |_| ()).is_none());
                    assert!(on_message::<TestApp>(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)).is_none());
                })
                .is_some()
            );
            assert!(with::<TestApp, _>(hwnd, |_| ()).is_some());
        })
    }

    #[test]
    fn effects_drain_followups_and_failure_discards_the_stale_batch() -> Result<()> {
        with_app(|hwnd| {
            run_ops::<TestApp>(hwnd, vec![Op::Effect("queue"), Op::Effect("tail")]);
            run_ops::<TestApp>(hwnd, vec![Op::Effect("fail"), Op::Effect("stale")]);
            run_ops::<TestApp>(hwnd, vec![Op::Effect("next")]);
            with::<TestApp, _>(hwnd, |s| {
                assert_eq!(
                    s.widget.effects,
                    ["queue", "followup", "tail", "fail", "nested", "next"]
                )
            });
        })
    }

    #[test]
    fn an_ambient_interval_counts_blanks_of_the_current_refresh_rate() {
        for (hz, blanks) in [(60.0, 2), (120.0, 4), (144.0, 5), (75.0, 2), (30.0, 1), (10.0, 1)] {
            assert_eq!(blanks_per_frame(33, Duration::from_secs_f64(1.0 / hz)), blanks, "{hz} Hz");
        }
    }

    #[test]
    fn a_locked_session_shows_nothing_until_it_unlocks() -> Result<()> {
        with_app(|hwnd| {
            on_message::<TestApp>(hwnd, WM_WTSSESSION_CHANGE, WPARAM(WTS_SESSION_LOCK), LPARAM(0));
            with::<TestApp, _>(hwnd, |s| assert!(s.locked && !s.showing()));
            on_message::<TestApp>(hwnd, WM_WTSSESSION_CHANGE, WPARAM(WTS_SESSION_UNLOCK), LPARAM(0));
            with::<TestApp, _>(hwnd, |s| assert!(!s.locked && s.dirty, "the unlock asks for a frame"));
        })
    }

    #[test]
    fn second_timer_and_utf16_input_reach_the_application() -> Result<()> {
        with_app(|hwnd| {
            assert!(on_message::<TestApp>(hwnd, WM_TIMER, WPARAM(SECOND_TIMER), LPARAM(0)).is_some());
            for unit in [0xd83d, 0xdcf7, 0x01] {
                assert!(on_message::<TestApp>(hwnd, WM_CHAR, WPARAM(unit), LPARAM(0)).is_some());
            }
            with::<TestApp, _>(hwnd, |s| {
                assert_eq!(s.widget.seconds, 1);
                assert_eq!(s.widget.text, "📷");
                assert_eq!(s.widget.select_all, 1);
            });
        })
    }
}
