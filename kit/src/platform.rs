//! File storage, JSON, auto-start, screen placement, tray icons and single instances.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE, HWND, LPARAM, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

/// The text is not a settings object.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InvalidSettings;

/// The application data directory under `%APPDATA%`.
pub fn data_dir(id: &str) -> io::Result<PathBuf> {
    std::env::var_os("APPDATA")
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(id))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "APPDATA is not set"))
}

/// Writes `<stem>.json` in `dir` through a temporary file in the same directory.
pub fn write_atomic(dir: &Path, stem: &str, text: &str) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(dir)?;
    let (temporary, mut file) = loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{stem}.{}.{}.tmp", std::process::id(), id));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()
    })();
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, dir.join(format!("{stem}.json"))));
    if result.is_err() {
        fs::remove_file(&temporary)?;
    }
    result
}

/// Reads `<stem>.json`; unreadable files return `None`, invalid contents are moved to `.json.bak`.
pub fn read<T>(dir: &Path, stem: &str, parse: impl FnOnce(&str) -> Option<T>) -> Option<T> {
    let path = dir.join(format!("{stem}.json"));
    let bytes = fs::read(&path).ok()?;
    if let Some(value) = std::str::from_utf8(&bytes).ok().and_then(parse) {
        return Some(value);
    }
    let _ = fs::rename(path, dir.join(format!("{stem}.json.bak")));
    None
}

// ---------- auto-start ----------

/// The Run-key value for this executable: the path in double quotes.
pub fn autostart_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Whether an existing Run-key value is ours, compared case-insensitively.
pub fn autostart_matches(value: Option<&str>, exe: &Path) -> bool {
    value.is_some_and(|value| value.to_lowercase() == autostart_command(exe).to_lowercase())
}

/// Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `id`, and compares it
/// with the running executable.
pub fn autostart_enabled(id: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let name: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
    let mut size = 0;
    // SAFETY: The API reports the required buffer size before writing UTF-16 into our allocation.
    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
        .is_err()
        {
            return false;
        }
        let mut value = vec![0u16; (size as usize).div_ceil(2)];
        if RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .is_err()
        {
            return false;
        }
        let len = value.iter().position(|c| *c == 0).unwrap_or(value.len());
        autostart_matches(String::from_utf16(&value[..len]).ok().as_deref(), &exe)
    }
}

/// Writes or deletes that value. Deleting a value that is not there is success.
pub fn set_autostart(id: &str, enabled: bool) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let name: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
    let mut key = HKEY::default();
    // SAFETY: The returned key is closed on every path after the registry operation.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let status = if enabled {
            let value: Vec<u8> = autostart_command(&exe)
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&value))
        } else {
            RegDeleteValueW(key, PCWSTR(name.as_ptr()))
        };
        let closed = RegCloseKey(key);
        if status != ERROR_FILE_NOT_FOUND || enabled {
            status.ok()?;
        }
        closed.ok()?;
    }
    Ok(())
}

// ---------- screen placement ----------

/// A monitor's working area, in the units the settings store positions in (DIPs at the primary
/// monitor's scale, like the WPF version).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Area {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

/// Keeps a saved position if at least half of the window's area lies inside one working area;
/// otherwise returns the bottom-right corner of `areas[primary]` with a 24-unit margin (never left of
/// or above that area). Non-finite input counts as not visible. Same rule as the C#
/// `ScreenPlacement.Ensure`. Returns `(left, top)`.
pub fn ensure_on_screen(left: f64, top: f64, width: f64, height: f64, areas: &[Area], primary: usize) -> (f64, f64) {
    let width = if width.is_finite() && width > 0.0 { width } else { 0.0 };
    let height = if height.is_finite() && height > 0.0 {
        height
    } else {
        0.0
    };
    if left.is_finite() && top.is_finite() && width > 0.0 && height > 0.0 {
        for area in areas.iter().filter(|area| valid_area(area)) {
            let overlap_x = ((left + width).min(area.left + area.width) - left.max(area.left)).max(0.0);
            let overlap_y = ((top + height).min(area.top + area.height) - top.max(area.top)).max(0.0);
            if (overlap_x / width) * (overlap_y / height) >= 0.5 {
                return (left, top);
            }
        }
    }
    let Some(area) = areas
        .get(primary)
        .filter(|area| valid_area(area))
        .or_else(|| areas.iter().find(|area| valid_area(area)))
    else {
        return (0.0, 0.0);
    };
    (
        (area.left + area.width - width - 24.0).max(area.left),
        (area.top + area.height - height - 24.0).max(area.top),
    )
}

/// The working areas of all monitors and the index of the primary one.
pub fn work_areas() -> (Vec<Area>, usize) {
    let mut monitors = Monitors {
        areas: Vec::new(),
        primary: 0,
        scale: 1.0,
    };
    // SAFETY: Enumeration is synchronous; its callback only borrows this stack value during the call.
    unsafe {
        monitors.scale = 96.0 / GetDpiForSystem().max(96) as f64;
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut monitors as *mut Monitors as isize),
        );
    }
    (monitors.areas, monitors.primary)
}

pub enum TrayEvent {
    Click,
    Command(u32),
}

pub struct MenuItem {
    pub id: u32,
    pub label: &'static str,
    pub checked: bool,
    pub separator_before: bool,
}

// ---------- tray icon ----------

/// The notification-area icon. Dropping it removes the icon.
pub struct Tray {
    // Private on purpose: ticket 08 decides the state.
    data: NOTIFYICONDATAW,
}

impl Tray {
    /// Adds the icon. Icon events arrive at `hwnd` as the window message `message`.
    pub fn new(hwnd: HWND, message: u32, png: &[u8], tooltip: &str) -> windows::core::Result<Tray> {
        // SAFETY: The PNG bytes outlive the call; the returned icon is owned by this Tray.
        let icon = unsafe { CreateIconFromResourceEx(png, true, 0x00030000, 32, 32, LR_DEFAULTCOLOR)? };
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: message,
            hIcon: icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().take(127).zip(tooltip.encode_utf16()) {
            *slot = unit;
        }
        let tray = Tray { data };
        // SAFETY: The structure and its embedded tooltip remain valid for the duration of the call.
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &tray.data).ok()?;
        }
        Ok(tray)
    }

    /// Call from the window procedure when `message` arrives. A right click blocks until the menu closes.
    pub fn on_message(&self, lparam: LPARAM, items: &[MenuItem]) -> Option<TrayEvent> {
        match lparam.0 as u32 {
            WM_LBUTTONUP => Some(TrayEvent::Click),
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                // SAFETY: The popup belongs to this call and is destroyed after selection or any error.
                unsafe {
                    let menu = CreatePopupMenu().ok()?;
                    let command = (|| -> windows::core::Result<_> {
                        for item in items {
                            if item.separator_before {
                                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                            }
                            let label: Vec<u16> = item.label.encode_utf16().chain(Some(0)).collect();
                            AppendMenuW(
                                menu,
                                MF_STRING | if item.checked { MF_CHECKED } else { MF_UNCHECKED },
                                item.id as usize,
                                PCWSTR(label.as_ptr()),
                            )?;
                        }
                        let mut point = POINT::default();
                        GetCursorPos(&mut point)?;
                        let _ = SetForegroundWindow(self.data.hWnd);
                        let selected = TrackPopupMenu(
                            menu,
                            TPM_RETURNCMD | TPM_RIGHTBUTTON,
                            point.x,
                            point.y,
                            None,
                            self.data.hWnd,
                            None,
                        )
                        .0;
                        let _ = PostMessageW(Some(self.data.hWnd), WM_NULL, WPARAM(0), LPARAM(0));
                        Ok((selected != 0).then_some(TrayEvent::Command(selected as u32)))
                    })();
                    let _ = DestroyMenu(menu);
                    command.ok().flatten()
                }
            }
            _ => None,
        }
    }
}

// ---------- single instance ----------

/// Held for the life of the process by the one running instance.
pub struct SingleInstance {
    mutex: HANDLE,
}

impl SingleInstance {
    /// `Some` for the first instance. `None` when another instance is already running: it has been asked
    /// to show its window (it receives [`show_message`]) and the caller should exit.
    pub fn acquire(id: &str, suffix: &str) -> Option<SingleInstance> {
        let message = show_message(id, suffix);
        if message == 0 {
            return None;
        }
        // SAFETY: Keep the named kernel object alive; no mutex ownership is needed to detect its existence.
        unsafe {
            let name = instance_name(id, "SingleInstance", suffix);
            let mutex = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(mutex);
                let _ = SendNotifyMessageW(HWND_BROADCAST, message, WPARAM(0), LPARAM(0));
                None
            } else {
                Some(SingleInstance { mutex })
            }
        }
    }
}

/// The registered window message a second instance broadcasts to show the window.
pub fn show_message(id: &str, suffix: &str) -> u32 {
    let name = instance_name(id, "ShowWindow", suffix);
    // SAFETY: RegisterWindowMessage returns the same process-independent ID for the same name; the
    // null-terminated buffer outlives the call.
    unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
}

/// A session-wide object name, null-terminated. Test instances pass their own suffix.
fn instance_name(id: &str, kind: &str, suffix: &str) -> Vec<u16> {
    format!("{id}.{kind}{suffix}").encode_utf16().chain(Some(0)).collect()
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: The notification icon and its non-shared HICON belong to this Tray.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data);
            let _ = DestroyIcon(self.data.hIcon);
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: This is the one handle retained from CreateMutexW.
        unsafe {
            let _ = CloseHandle(self.mutex);
        }
    }
}

fn valid_area(area: &Area) -> bool {
    area.left.is_finite()
        && area.top.is_finite()
        && area.width.is_finite()
        && area.height.is_finite()
        && area.width > 0.0
        && area.height > 0.0
        && (area.left + area.width).is_finite()
        && (area.top + area.height).is_finite()
}

struct Monitors {
    areas: Vec<Area>,
    primary: usize,
    scale: f64,
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut windows::Win32::Foundation::RECT,
    data: LPARAM,
) -> windows::core::BOOL {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: EnumDisplayMonitors supplies a live monitor and the synchronous caller's Monitors pointer.
    unsafe {
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let monitors = &mut *(data.0 as *mut Monitors);
            if info.dwFlags & MONITORINFOF_PRIMARY != 0 {
                monitors.primary = monitors.areas.len();
            }
            let r = info.rcWork;
            // Keep every origin in the legacy settings coordinate system; Shell converts view sizes
            // from the window's actual DPI before checking visibility against these areas.
            monitors.areas.push(Area {
                left: r.left as f64 * monitors.scale,
                top: r.top as f64 * monitors.scale,
                width: (r.right as f64 - r.left as f64) * monitors.scale,
                height: (r.bottom as f64 - r.top as f64) * monitors.scale,
            });
        }
    }
    true.into()
}

fn number(value: &str) -> Result<f64, InvalidSettings> {
    match value {
        "NaN" => return Ok(f64::NAN),
        "INF" => return Ok(f64::INFINITY),
        "-INF" => return Ok(f64::NEG_INFINITY),
        _ => {}
    }
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let (mantissa, exponent) = unsigned
        .split_once(['e', 'E'])
        .map_or((unsigned, None), |(a, b)| (a, Some(b)));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if let Some(exponent) = exponent
        && !digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent))
    {
        return Err(InvalidSettings);
    }
    let (integer, fraction) = mantissa.split_once('.').map_or((mantissa, None), |(a, b)| (a, Some(b)));
    if !digits(integer) || (integer.len() > 1 && integer.starts_with('0')) || fraction.is_some_and(|s| !digits(s)) {
        return Err(InvalidSettings);
    }
    value.parse().map_err(|_| InvalidSettings)
}

pub fn quote(text: &str) -> String {
    let mut output = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '/' => output.push_str("\\/"),
            c if c < ' ' => output.push_str(&format!("\\u{:04x}", c as u32)),
            c => output.push(c),
        }
    }
    output.push('"');
    output
}

pub struct Reader<'a>(pub &'a str);

impl<'a> Reader<'a> {
    pub fn number(&self) -> Result<f64, InvalidSettings> {
        number(self.0)
    }

    pub fn take(&mut self, c: char) -> bool {
        self.0 = self.0.trim_start_matches([' ', '\t', '\r', '\n']);
        if let Some(rest) = self.0.strip_prefix(c) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    pub fn require(&mut self, c: char) -> Result<(), InvalidSettings> {
        if self.take(c) { Ok(()) } else { Err(InvalidSettings) }
    }

    pub fn string(&mut self) -> Result<String, InvalidSettings> {
        self.require('"')?;
        let mut output = String::new();
        loop {
            let c = self.0.chars().next().ok_or(InvalidSettings)?;
            self.0 = &self.0[c.len_utf8()..];
            match c {
                '"' => return Ok(output),
                '\\' => {
                    let escape = self.0.chars().next().ok_or(InvalidSettings)?;
                    self.0 = &self.0[escape.len_utf8()..];
                    output.push(match escape {
                        '"' | '\\' | '/' => escape,
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'u' => {
                            let high = self.hex()?;
                            let code = if (0xd800..=0xdbff).contains(&high) {
                                self.0 = self.0.strip_prefix("\\u").ok_or(InvalidSettings)?;
                                let low = self.hex()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err(InvalidSettings);
                                }
                                0x10000 + ((high - 0xd800) << 10) + low - 0xdc00
                            } else {
                                high
                            };
                            char::from_u32(code).ok_or(InvalidSettings)?
                        }
                        _ => return Err(InvalidSettings),
                    });
                }
                c if c < ' ' => return Err(InvalidSettings),
                c => output.push(c),
            }
        }
    }

    fn hex(&mut self) -> Result<u32, InvalidSettings> {
        let text = self.0.get(..4).ok_or(InvalidSettings)?;
        if !text.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(InvalidSettings);
        }
        let value = u32::from_str_radix(text, 16).map_err(|_| InvalidSettings)?;
        self.0 = &self.0[4..];
        Ok(value)
    }

    pub fn value(&mut self, depth: usize) -> Result<&'a str, InvalidSettings> {
        // Bound unknown nested values so a corrupt file cannot exhaust the stack.
        if depth > 32 {
            return Err(InvalidSettings);
        }
        self.0 = self.0.trim_start_matches([' ', '\t', '\r', '\n']);
        let start = self.0;
        match self.0.as_bytes().first() {
            Some(b'"') => {
                self.string()?;
            }
            Some(b'[' | b'{') => {
                let object = self.take('{');
                if !object {
                    self.require('[')?;
                }
                let end = if object { '}' } else { ']' };
                if !self.take(end) {
                    loop {
                        if object {
                            self.string()?;
                            self.require(':')?;
                        }
                        self.value(depth + 1)?;
                        if self.take(end) {
                            break;
                        }
                        self.require(',')?;
                    }
                }
            }
            _ => {
                let end = self
                    .0
                    .find(|c: char| c.is_ascii_whitespace() || [',', ']', '}'].contains(&c))
                    .unwrap_or(self.0.len());
                let atom = &self.0[..end];
                if !matches!(atom, "true" | "false" | "null") {
                    number(atom)?;
                }
                self.0 = &self.0[end..];
            }
        }
        Ok(&start[..start.len() - self.0.len()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_names_include_the_application_and_suffix() {
        assert_eq!(
            instance_name("TestWidget", "SingleInstance", ".test"),
            "TestWidget.SingleInstance.test\0".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(
            instance_name("OtherWidget", "ShowWindow", ""),
            "OtherWidget.ShowWindow\0".encode_utf16().collect::<Vec<_>>()
        );
    }

    #[test]
    fn json_reader_preserves_escapes_and_rejects_malformed_values() {
        let text = "\"\\/\n\t\0相机📷";
        assert_eq!(Reader(&quote(text)).string().unwrap(), text);
        assert_eq!(Reader(r#""\uD83D\uDCF7""#).string().unwrap(), "📷");
        for text in [r#""\uD800""#, r#""\uDC00""#, r#""\uXYZ0""#, "[1,]", "01"] {
            assert!(Reader(text).value(0).is_err(), "{text}");
        }
        let nested = format!("{}0{}", "[".repeat(40), "]".repeat(40));
        assert!(Reader(&nested).value(0).is_err());
        assert!(Reader("NaN").number().unwrap().is_nan());
    }

    #[test]
    fn storage_reads_writes_and_backs_up_invalid_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/kit-platform-tests")
            .join(std::process::id().to_string());
        let parse = |text: &str| text.parse::<u32>().ok();
        assert_eq!(read(&dir, "missing", parse), None);
        write_atomic(&dir, "state", "42").unwrap();
        assert_eq!(read(&dir, "state", parse), Some(42));
        assert!(!dir.join("state.json.bak").exists());
        write_atomic(&dir, "state", "invalid").unwrap();
        assert_eq!(read(&dir, "state", parse), None);
        assert!(!dir.join("state.json").exists());
        assert_eq!(fs::read_to_string(dir.join("state.json.bak")).unwrap(), "invalid");
        fs::write(dir.join("state.json"), [0xff]).unwrap();
        assert_eq!(read(&dir, "state", parse), None);
        assert_eq!(fs::read(dir.join("state.json.bak")).unwrap(), [0xff]);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
