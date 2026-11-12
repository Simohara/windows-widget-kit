/// Creates one window and runs until it is destroyed.
pub fn run<A: App>(config: Config, make: impl FnOnce(Start) -> A) -> Result<()> {
    let suffix = std::env::var(config.instance_env).unwrap_or_default();
    let _single_instance = if config.single_instance {
        let Some(instance) = SingleInstance::acquire(config.id, &suffix) else {
            return Ok(());
        };
        Some(instance)
    } else {
        None
    };
    let class: Vec<u16> = config.id.encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = config.name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: Setup uses local terminated strings and a matching generic window procedure.
    let hwnd = unsafe {
        if let Err(error) = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            && !AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
            .as_bool()
        {
            return Err(error);
        }
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc::<A>),
            hInstance: instance.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        // Created empty: the renderer reads the scale before the first visible frame.
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?
    };
    let slot = Box::new(RefCell::new(None));
    let result = run_window(hwnd, config, &suffix, &slot, make);
    // SAFETY: Stop exposing the borrowed allocation before COM cleanup can re-enter wndproc.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    }
    let shell = slot.borrow_mut().take();
    drop(shell);
    // SAFETY: Release only our window, on setup/render errors as well as normal WM_QUIT.
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
    result
}

fn run_window<A: App>(
    hwnd: HWND,
    config: Config,
    suffix: &str,
    slot: &RefCell<Option<Shell<A>>>,
    make: impl FnOnce(Start) -> A,
) -> Result<()> {
    let started = Instant::now();
    let (areas, primary) = platform::work_areas();
    let (left, mut top) = config.position.unwrap_or_else(|| {
        platform::ensure_on_screen(
            f64::NAN,
            f64::NAN,
            config.width.into(),
            config.height.into(),
            &areas,
            primary,
        )
    });
    // SAFETY: System-DPI query and placement of our still-hidden window; neither holds a state borrow.
    unsafe {
        let per_unit = GetDpiForSystem() as f64 / 96.0;
        let (w, h) = config.window_size(per_unit as f32);
        SetWindowPos(
            hwnd,
            None,
            (left * per_unit - MARGIN as f64 * per_unit).round() as i32,
            (top * per_unit - config.top() as f64 * per_unit).round() as i32,
            w,
            h,
            SWP_NOACTIVATE,
        )?;
        let scale = GetDpiForWindow(hwnd).max(96) as f64 / 96.0;
        if config.keep_bottom {
            top += config.height as f64 * (1.0 - scale / per_unit);
        }
        let (w, h) = config.window_size(scale as f32);
        SetWindowPos(
            hwnd,
            None,
            (left * per_unit - MARGIN as f64 * scale).round() as i32,
            (top * per_unit - config.top() as f64 * scale).round() as i32,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )?;
    }
    let renderer = Renderer::<A::Look>::new(hwnd, config.renderer())?;
    let widget = make(Start {
        measure: renderer.measure(),
        now: now(started),
    });
    let tray = config
        .tray_icon
        .map(|png| Tray::new(hwnd, WM_TRAY, png, config.name).map(Rc::new))
        .transpose()?;
    let shell = Shell {
        config,
        hwnd,
        started,
        widget,
        renderer,
        shown: None,
        dirty: true,
        tray,
        show_message: platform::show_message(config.id, suffix),
        tracking: false,
        high_surrogate: None,
        region: None,
        refresh_text: true,
        trim_at: Some(1.0),
        device_retry: false,
        held: false,
        blanks: 0,
        locked: false,
    };
    slot.replace(Some(shell));
    // SAFETY: The run-owned Box keeps this allocation stable until the slot is cleared on exit.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, slot as *const RefCell<Option<Shell<A>>> as isize);
    }
    // SAFETY: registers our own window for lock and unlock messages; the system drops it with the window.
    unsafe {
        let _ = WTSRegisterSessionNotification(hwnd, 0); // NOTIFY_FOR_THIS_SESSION
    }
    // The window starts without a region: clip the room above the content before the widget's own operations run.
    run_ops::<A>(hwnd, vec![Op::SetRegion(None)]);
    ensure_visible::<A>(hwnd)?;
    on_message::<A>(hwnd, WM_EXITSIZEMOVE, WPARAM(0), LPARAM(0));
    run_ops::<A>(hwnd, with::<A, _>(hwnd, |s| s.widget.take_ops()).unwrap_or_default());
    // SAFETY: Shows our own fully configured window.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    run_ops::<A>(hwnd, with::<A, _>(hwnd, |s| s.frame()).transpose()?.unwrap_or_default());
    arm_second_timer(hwnd);

    let mut msg = MSG::default();
    loop {
        // SAFETY: Standard message pump with a live local msg.
        unsafe {
            if with::<A, _>(hwnd, |s| !s.dirty && !s.animating()).unwrap_or(true) {
                match GetMessageW(&mut msg, None, 0, 0).0 {
                    0 => return Ok(()),
                    -1 => return Err(Error::from_thread()),
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if with::<A, _>(hwnd, |s| s.rest()).unwrap_or(false) {
            continue;
        }
        run_ops::<A>(hwnd, with::<A, _>(hwnd, |s| s.frame()).transpose()?.unwrap_or_default());
    }
}
