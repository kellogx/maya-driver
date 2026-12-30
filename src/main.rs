#![windows_subsystem = "windows"]

mod mouse;
mod server;
mod updater;

use mouse::MayaXDriver;
use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use std::env;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Window, WindowBuilder},
};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use wry::WebViewBuilder;

#[cfg(windows)]
use tao::platform::windows::WindowExtWindows;

pub enum UserEvent {
    Menu(MenuEvent),
    ShowWindow,
    SyncAutostart(bool),
    BatteryUpdate { pct: u8, charging: bool, wired: bool },
    StatusDisconnected,
    QuitForUpdate,
}

const RUN_REG_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0";
const RUN_REG_VALUE: &str = "MayaDriver\0";

pub fn app_data_dir() -> std::path::PathBuf {
    std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("MayaDriver")
}

pub fn skins_dir() -> std::path::PathBuf {
    app_data_dir().join("skins")
}

pub fn is_autostart_enabled() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        };
        let subkey: Vec<u16> = RUN_REG_SUBKEY.encode_utf16().collect();
        let val_name: Vec<u16> = RUN_REG_VALUE.encode_utf16().collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut data_len: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut data_len,
        );
        RegCloseKey(hkey);
        status == 0 && data_len > 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_WRITE, REG_SZ,
        };
        let subkey: Vec<u16> = RUN_REG_SUBKEY.encode_utf16().collect();
        let val_name: Vec<u16> = RUN_REG_VALUE.encode_utf16().collect();
        let mut hkey: HKEY = std::ptr::null_mut();
        let open_res = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey);
        if open_res != 0 {
            return Err(format!("Failed to open Run registry key (code {open_res})"));
        }

        let res = if enabled {
            let exe_path = std::env::current_exe()
                .map_err(|e| format!("Failed to resolve current executable: {e}"))?
                .to_string_lossy()
                .into_owned();
            let cmd = format!("\"{}\" --tray\0", exe_path);
            let cmd_utf16: Vec<u16> = cmd.encode_utf16().collect();
            let byte_len = (cmd_utf16.len() * 2) as u32;
            let set_res = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                cmd_utf16.as_ptr() as *const u8,
                byte_len,
            );
            if set_res == 0 {
                Ok(())
            } else {
                Err(format!("Failed to set registry value (code {set_res})"))
            }
        } else {
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            Ok(())
        };

        RegCloseKey(hkey);
        res
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Ok(())
    }
}

/// Automatically promotes the tray icon in Windows 11 (`IsPromoted = 1` under
/// `HKCU\Control Panel\NotifyIconSettings\<id>`) so it appears directly next to
/// the taskbar clock instead of being hidden inside the `^` overflow flyout.
fn promote_win11_tray_icon() {
    #[cfg(windows)]
    std::thread::spawn(|| {
        // Give Explorer ~250ms to register the new NotifyIconSettings subkey on first launch
        std::thread::sleep(Duration::from_millis(250));
        unsafe {
            use windows_sys::Win32::System::Registry::{
                RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
                HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, KEY_READ, KEY_SET_VALUE, REG_DWORD,
            };
            let parent_path: Vec<u16> = "Control Panel\\NotifyIconSettings\0".encode_utf16().collect();
            let mut parent_key: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                parent_path.as_ptr(),
                0,
                KEY_ENUMERATE_SUB_KEYS | KEY_READ,
                &mut parent_key,
            ) != 0
            {
                return;
            }

            let exe_val_name: Vec<u16> = "ExecutablePath\0".encode_utf16().collect();
            let promoted_val_name: Vec<u16> = "IsPromoted\0".encode_utf16().collect();
            let mut idx = 0u32;
            loop {
                let mut name_buf = [0u16; 128];
                let mut name_len = name_buf.len() as u32;
                let res = RegEnumKeyExW(
                    parent_key,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if res != 0 {
                    break;
                }
                idx += 1;

                let mut subkey: HKEY = std::ptr::null_mut();
                if RegOpenKeyExW(
                    parent_key,
                    name_buf.as_ptr(),
                    0,
                    KEY_READ | KEY_SET_VALUE,
                    &mut subkey,
                ) == 0
                {
                    let mut val_buf = [0u16; 512];
                    let mut byte_len = (val_buf.len() * 2) as u32;
                    if RegQueryValueExW(
                        subkey,
                        exe_val_name.as_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        val_buf.as_mut_ptr() as *mut u8,
                        &mut byte_len,
                    ) == 0
                    {
                        let char_len = (byte_len as usize / 2).saturating_sub(1);
                        let path_str = String::from_utf16_lossy(&val_buf[..char_len]).to_lowercase();
                        if path_str.contains("maya_driver") || path_str.contains("maya_x_hub") {
                            let one: u32 = 1;
                            let _ = RegSetValueExW(
                                subkey,
                                promoted_val_name.as_ptr(),
                                0,
                                REG_DWORD,
                                &one as *const u32 as *const u8,
                                std::mem::size_of::<u32>() as u32,
                            );
                        }
                    }
                    RegCloseKey(subkey);
                }
            }
            RegCloseKey(parent_key);
        }
    });
}

fn show_and_focus_window(window: &Window, is_window_visible: &AtomicBool) {
    is_window_visible.store(true, Ordering::Relaxed);
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();

    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, SetForegroundWindow, SetWindowPos, ShowWindow,
            HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW,
        };
        let hwnd = window.hwnd() as *mut std::ffi::c_void;
        ShowWindow(hwnd, SW_RESTORE);
        ShowWindow(hwnd, SW_SHOW);
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
    }
}

fn attach_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn log_debug(msg: &str) {
    use std::io::Write;
    let path = app_data_dir().join("debug.log");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {}", chrono_lite(), msg);
    }
}

fn chrono_lite() -> String {
    use std::time::SystemTime;
    let dur = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    format!("{}.{:03}", dur.as_secs(), dur.subsec_millis())
}

fn print_help() {
    println!(
        r#"Maya Driver v{} (Unofficial Native Windows 11 Utility)

USAGE:
    maya_driver [COMMAND] [ARGS]

COMMANDS:
    gui, run               Launch native Windows 11 GUI & System Tray app (Default)
    --tray, --minimized    Launch directly minimized in the Windows 11 System Tray
    status                 Print current hardware telemetry & settings
    battery [--json]       Display current battery percentage & charging status
    check-update [--json]  Check GitHub Releases for a newer version
    autostart <on|off>     Enable or disable Start with Windows 11
    set-dpi <1-5>          Switch active DPI stage (1-based index)
    set-polling <hz>       Set polling rate (125, 250, 500, 1000, 2000, 4000, 8000)
    set-debounce <ms>      Set button debounce time (0 to 20 ms)
    set-lod <0.7|1.0|2.0>  Set Lift-Off Distance in mm
    set-sleep <seconds>    Set sleep inactivity timer
    set-motion-sync <on|off>
    set-angle-snap <on|off>
    set-ripple <on|off>
    help                   Show this help message
"#,
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    updater::cleanup_old_binary();
    log_debug(&format!(
        "=== maya_driver v{} main() entered | exe={:?} | args={:?} | cwd={:?} ===",
        env!("CARGO_PKG_VERSION"),
        std::env::current_exe().ok(),
        std::env::args().collect::<Vec<_>>(),
        std::env::current_dir().ok()
    ));
    if let Err(e) = run_app() {
        log_debug(&format!("Fatal error in run_app: {e}"));
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
            let title: Vec<u16> = "Maya Driver Error\0".encode_utf16().collect();
            let msg: Vec<u16> = format!("Maya Driver failed to start:\n\n{}\0", e).encode_utf16().collect();
            MessageBoxW(std::ptr::null_mut(), msg.as_ptr(), title.as_ptr(), MB_ICONERROR | MB_OK);
        }
    }
}

fn run_app() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();

    // Check if recognized CLI command is requested
    let is_cli = args.len() > 1 && matches!(
        args[1].as_str(),
        "status"
            | "battery"
            | "check-update"
            | "autostart"
            | "set-dpi"
            | "set-polling"
            | "set-debounce"
            | "set-lod"
            | "set-sleep"
            | "set-motion-sync"
            | "set-angle-snap"
            | "set-ripple"
            | "help"
            | "-h"
            | "--help"
    );

    if is_cli {
        attach_console();
        let cmd = args[1].as_str();
        match cmd {
            "help" | "-h" | "--help" => {
                print_help();
            }
            "status" => {
                let mut driver = MayaXDriver::new()?;
                match driver.read_status() {
                    Ok(s) => {
                        println!("========================================================");
                        println!("            MAYA DRIVER - HARDWARE STATUS               ");
                        println!("========================================================");
                        println!(" Hub App Version:     {}", s.app_version);
                        println!(" Device Model:        {}", s.device_name);
                        println!(" USB Hardware ID:     {}", s.usb_vid_pid);
                        println!(" Mouse MCU Firmware:  {}", s.mouse_fw_version);
                        println!(" Receiver Firmware:   {}", s.dongle_fw_version);
                        println!(" Active Profile:      Profile {}", s.profile_id);
                        println!(
                            " Battery Level:       {}% {}",
                            s.battery_pct,
                            if s.is_charging {
                                "(⚡ Charging)"
                            } else {
                                "(🔋 Wireless)"
                            }
                        );
                        println!(" Polling Rate:        {} Hz", s.polling_rate_hz);
                        println!(" Active DPI Stage:    Stage {}", s.active_dpi_stage + 1);
                        println!(" Debounce Time:       {} ms", s.debounce_ms);
                        println!(" Sleep Timer:         {}s ({} min)", s.sleep_sec, s.sleep_sec / 60);
                        println!(" Lift-Off Dist (LOD): {:.1} mm", s.lod_mm);
                        println!(
                            " Motion Sync:         {}",
                            if s.motion_sync { "Enabled" } else { "Disabled" }
                        );
                        println!(
                            " Angle Snapping:      {}",
                            if s.angle_snap { "Enabled" } else { "Disabled" }
                        );
                        println!(
                            " Ripple Control:      {}",
                            if s.ripple_control { "Enabled" } else { "Disabled" }
                        );
                        println!("--------------------------------------------------------");
                        println!(" DPI Stages Configured:");
                        for stage in &s.dpi_stages {
                            let is_active = stage.stage - 1 == s.active_dpi_stage as usize;
                            println!(
                                "   Stage {}: {:5} DPI (X: {:5}, Y: {:5}){}",
                                stage.stage,
                                stage.x,
                                stage.x,
                                stage.y,
                                if is_active { " <== ACTIVE" } else { "" }
                            );
                        }
                        println!("========================================================");
                    }
                    Err(e) => eprintln!("Error reading status: {e}"),
                }
            }
            "battery" => {
                let mut driver = MayaXDriver::new()?;
                match driver.read_status() {
                    Ok(s) => {
                        if args.len() > 2 && args[2] == "--json" {
                            println!(
                                r#"{{"battery":{},"charging":{},"device":"{}"}}"#,
                                s.battery_pct, s.is_charging, s.device_name
                            );
                        } else {
                            println!(
                                "Battery: {}% {}",
                                s.battery_pct,
                                if s.is_charging {
                                    "(Charging)"
                                } else {
                                    "(Discharging)"
                                }
                            );
                        }
                    }
                    Err(e) => eprintln!("Error: {e}"),
                }
            }
            "check-update" => {
                let res = updater::check_for_update();
                if args.len() > 2 && args[2] == "--json" {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("Maya Driver {}", res.current_version);
                    println!("Repository: {}", res.repo);
                    println!("Status:     {}", res.status);
                    if let Some(latest) = &res.latest_version {
                        println!("Latest:     {}", latest);
                    }
                    println!("Message:    {}", res.message);
                }
            }
            "set-dpi" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-dpi <1-5>");
                    return Ok(());
                }
                let stage: u8 = args[2].parse().expect("Stage must be an integer (1-5)");
                if !(1..=5).contains(&stage) {
                    eprintln!("Stage must be between 1 and 5");
                    return Ok(());
                }
                let mut driver = MayaXDriver::new()?;
                driver.set_active_dpi(stage - 1)?;
                println!("✓ Successfully set active DPI to Stage {}", stage);
            }
            "set-polling" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-polling <125|250|500|1000|2000|4000|8000>");
                    return Ok(());
                }
                let hz: u16 = args[2].parse().expect("Invalid polling rate number");
                let mut driver = MayaXDriver::new()?;
                driver.set_polling_rate(hz)?;
                println!("✓ Successfully set polling rate to {} Hz", hz);
            }
            "set-debounce" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-debounce <0-20>");
                    return Ok(());
                }
                let ms: u8 = args[2].parse().expect("Debounce must be 0-20 ms");
                let mut driver = MayaXDriver::new()?;
                driver.set_debounce(ms)?;
                println!("✓ Successfully set debounce time to {} ms", ms);
            }
            "set-lod" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-lod <0.7|1.0|2.0>");
                    return Ok(());
                }
                let lod: f32 = args[2].parse().expect("LOD must be 0.7, 1.0, or 2.0");
                let mut driver = MayaXDriver::new()?;
                driver.set_lod(lod)?;
                println!("✓ Successfully set LOD to {:.1} mm", lod);
            }
            "set-sleep" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-sleep <seconds>");
                    return Ok(());
                }
                let sec: u16 = args[2].parse().expect("Seconds must be a number");
                let mut driver = MayaXDriver::new()?;
                driver.set_sleep_sec(sec)?;
                println!("✓ Successfully set sleep timer to {} seconds", sec);
            }
            "set-motion-sync" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-motion-sync <on|off>");
                    return Ok(());
                }
                let enabled = parse_bool(&args[2]);
                let mut driver = MayaXDriver::new()?;
                driver.set_motion_sync(enabled)?;
                println!("✓ Motion Sync: {}", if enabled { "ON" } else { "OFF" });
            }
            "set-angle-snap" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-angle-snap <on|off>");
                    return Ok(());
                }
                let enabled = parse_bool(&args[2]);
                let mut driver = MayaXDriver::new()?;
                driver.set_angle_snap(enabled)?;
                println!("✓ Angle Snapping: {}", if enabled { "ON" } else { "OFF" });
            }
            "set-ripple" => {
                if args.len() < 3 {
                    eprintln!("Usage: maya_driver set-ripple <on|off>");
                    return Ok(());
                }
                let enabled = parse_bool(&args[2]);
                let mut driver = MayaXDriver::new()?;
                driver.set_ripple_control(enabled)?;
                println!("✓ Ripple Control: {}", if enabled { "ON" } else { "OFF" });
            }
            "autostart" => {
                if args.len() < 3 || args[2] == "status" {
                    println!(
                        "Start with Windows 11: {}",
                        if is_autostart_enabled() { "ENABLED" } else { "DISABLED" }
                    );
                    return Ok(());
                }
                let enabled = parse_bool(&args[2]);
                set_autostart_enabled(enabled)?;
                println!(
                    "✓ Start with Windows 11: {}",
                    if enabled { "ENABLED" } else { "DISABLED" }
                );
            }
            _ => {}
        }
        return Ok(());
    }

    let start_in_tray = args.iter().any(|a| a == "--tray" || a == "--minimized");
    if args.iter().any(|a| a == "--update-wait") {
        log_debug("Started with --update-wait; waiting 500ms for previous instance to exit.");
        std::thread::sleep(Duration::from_millis(500));
    }

    // Single Instance Check: Bring existing window to front (even if hidden in tray), otherwise proceed
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::CreateMutexW;
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW, BringWindowToTop,
        };

        let mutex_name: Vec<u16> = "Local\\Maya_Driver_SingleInstance\0".encode_utf16().collect();
        let _mutex = CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr());
        if GetLastError() == 183 { // ERROR_ALREADY_EXISTS
            log_debug("Existing mutex found. Waking existing instance from tray/background...");
            // Notify running server to restore window via its EventLoop
            if let Ok(mut stream) = std::net::TcpStream::connect_timeout(
                &"127.0.0.1:4848".parse().unwrap(),
                Duration::from_millis(150),
            ) {
                use std::io::Write;
                let _ = stream.write_all(b"POST /api/show HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }

            let win_title: Vec<u16> = "Maya Driver\0".encode_utf16().collect();
            let existing_hwnd = FindWindowW(std::ptr::null(), win_title.as_ptr());
            if !existing_hwnd.is_null() {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
                };
                ShowWindow(existing_hwnd, SW_RESTORE);
                ShowWindow(existing_hwnd, SW_SHOW);
                SetWindowPos(existing_hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                SetWindowPos(existing_hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                BringWindowToTop(existing_hwnd);
                SetForegroundWindow(existing_hwnd);
                log_debug("Successfully brought existing window to front. Exiting duplicate process.");
                return Ok(());
            } else {
                log_debug("Existing mutex was held but no window was found. Proceeding to launch new instance.");
            }
        }
    }

    // Default mode: Launch Native Windows 11 Desktop GUI Window
    log_debug(&format!("Starting Maya Driver GUI mode (start_in_tray={start_in_tray})..."));
    let raw_driver = MayaXDriver::new()?;
    let shared_cache = raw_driver.shared_cache();
    let driver = Arc::new(Mutex::new(raw_driver));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy_server = event_loop.create_proxy();

    let port = server::start_server_background(driver.clone(), shared_cache, proxy_server)?;
    let server_url = format!("http://127.0.0.1:{}", port);
    log_debug(&format!("Server bound on {server_url}. Initializing Window & Tray..."));

    // Load custom application icons (192x192 for Window, crisp 32x32 Lanczos3 for System Tray)
    let png_bytes = include_bytes!("web/icon-192.png");
    let dyn_img = image::load_from_memory(png_bytes)?;
    let img = dyn_img.to_rgba8();
    let (w, h) = img.dimensions();
    let window_icon = tao::window::Icon::from_rgba(img.into_raw(), w, h).ok();

    let tray_rgba = dyn_img
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let tray_icon_img = tray_icon::Icon::from_rgba(tray_rgba.into_raw(), 32, 32)?;

    let window = WindowBuilder::new()
        .with_title("Maya Driver")
        .with_inner_size(LogicalSize::new(1040.0, 650.0))
        .with_min_inner_size(LogicalSize::new(880.0, 560.0))
        .with_window_icon(window_icon)
        .with_visible(!start_in_tray)
        .with_theme(Some(tao::window::Theme::Dark))
        .build(&event_loop)?;

    // Center window on primary monitor so it never spawns off-screen
    if let Some(monitor) = window.primary_monitor().or_else(|| window.current_monitor()) {
        let mon_size = monitor.size();
        let mon_pos = monitor.position();
        let win_size = window.outer_size();
        let x = mon_pos.x + ((mon_size.width as i32 - win_size.width as i32) / 2).max(0);
        let y = mon_pos.y + ((mon_size.height as i32 - win_size.height as i32) / 2).max(0);
        window.set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
        log_debug(&format!("Centered window on monitor at physical position ({x}, {y})"));
    }

    // Build Windows 11 System Tray Menu
    let tray_menu = Menu::new();
    let open_item = MenuItem::new("Open Maya Driver", true, None);
    let battery_item = MenuItem::new("Battery: Checking...", false, None);
    let autostart_item = CheckMenuItem::new("Start with Windows 11", true, is_autostart_enabled(), None);
    let quit_item = MenuItem::new("Quit Maya Driver", true, None);

    let open_id = open_item.id().clone();
    let autostart_id = autostart_item.id().clone();
    let quit_id = quit_item.id().clone();

    tray_menu.append(&open_item)?;
    tray_menu.append(&battery_item)?;
    tray_menu.append(&PredefinedMenuItem::separator())?;
    tray_menu.append(&autostart_item)?;
    tray_menu.append(&PredefinedMenuItem::separator())?;
    tray_menu.append(&quit_item)?;

    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_menu_on_left_click(false)
        .with_tooltip("Maya Driver")
        .with_icon(tray_icon_img)
        .build()?;

    promote_win11_tray_icon();

    // Route Menu & Tray Icon Click events to Tao event loop
    let proxy_menu = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |event| {
        let _ = proxy_menu.send_event(UserEvent::Menu(event));
    }));

    let proxy_tray = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |event| match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => {
            let _ = proxy_tray.send_event(UserEvent::ShowWindow);
        }
        _ => {}
    }));

    // Setup dedicated LocalAppData cache directory for WebView2
    let data_dir = app_data_dir().join("webview");
    std::fs::create_dir_all(&data_dir).ok();
    std::fs::create_dir_all(skins_dir()).ok();

    log_debug(&format!("Using WebView2 data directory: {:?}", data_dir));
    let mut web_context = wry::WebContext::new(Some(data_dir));

    let _webview = match WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(&server_url)
        .with_devtools(true)
        .with_background_color((10, 13, 18, 255))
        .build(&window) {
            Ok(wv) => {
                log_debug(&format!("WebView2 created successfully connected to {server_url}!"));
                wv
            },
            Err(e) => {
                log_debug(&format!("WebView2 creation failed: {:?}", e));
                return Err(Box::new(e));
            }
        };

    let is_window_visible = Arc::new(AtomicBool::new(!start_in_tray));
    if !start_in_tray {
        show_and_focus_window(&window, &is_window_visible);
        log_debug("Window shown, centered, brought to top, and focused!");
    } else {
        log_debug("Started minimized in System Tray (--tray).");
    }

    // Background thread for proactive telemetry with adaptive sleep interval
    let proxy_bg = event_loop.create_proxy();
    let driver_bg = driver.clone();
    let visible_bg = is_window_visible.clone();
    std::thread::spawn(move || {
        // Initial full read to warm up hardware cache immediately
        {
            let mut g = match driver_bg.lock() {
                Ok(guard) => guard,
                Err(p) => p.into_inner(),
            };
            match g.read_full_status() {
                Ok(s) => {
                    let _ = proxy_bg.send_event(UserEvent::BatteryUpdate {
                        pct: s.battery_pct,
                        charging: s.is_charging,
                        wired: s.is_wired,
                    });
                }
                Err(_) => {
                    let _ = proxy_bg.send_event(UserEvent::StatusDisconnected);
                }
            }
        }

        loop {
            // Adaptive sleep: 1.5s when window is visible, 8s when minimized in tray
            let target_ticks = if visible_bg.load(Ordering::Relaxed) { 3 } else { 16 };
            for _ in 0..target_ticks {
                std::thread::sleep(Duration::from_millis(500));
                if visible_bg.load(Ordering::Relaxed) && target_ticks == 16 {
                    // Window was just restored from tray; wake immediately!
                    break;
                }
            }

            let res = {
                let mut g = match driver_bg.lock() {
                    Ok(guard) => guard,
                    Err(p) => p.into_inner(),
                };
                g.poll_battery_and_stage()
            };
            match res {
                Ok(s) => {
                    let _ = proxy_bg.send_event(UserEvent::BatteryUpdate {
                        pct: s.battery_pct,
                        charging: s.is_charging,
                        wired: s.is_wired,
                    });
                }
                Err(_) => {
                    let _ = proxy_bg.send_event(UserEvent::StatusDisconnected);
                }
            }
        }
    });

    event_loop.run(move |event, _, control_flow| {
        let _ = &_webview; // Crucial: Keeps WebView2 alive during the event loop
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(user_event) => match user_event {
                UserEvent::ShowWindow => {
                    log_debug("Restoring and focusing window from tray/background.");
                    show_and_focus_window(&window, &is_window_visible);
                }
                UserEvent::SyncAutostart(enabled) => {
                    autostart_item.set_checked(enabled);
                }
                UserEvent::Menu(menu_event) => {
                    if menu_event.id == open_id {
                        log_debug("User selected Open Control Hub from tray menu.");
                        show_and_focus_window(&window, &is_window_visible);
                    } else if menu_event.id == autostart_id {
                        let new_state = autostart_item.is_checked();
                        if let Err(e) = set_autostart_enabled(new_state) {
                            log_debug(&format!("Failed to toggle autostart from tray: {e}"));
                            autostart_item.set_checked(!new_state);
                        } else {
                            log_debug(&format!("Toggled Start with Windows from tray: {new_state}"));
                        }
                    } else if menu_event.id == quit_id {
                        log_debug("User selected Quit Hub Completely from tray menu.");
                        *control_flow = ControlFlow::Exit;
                    }
                }
                UserEvent::BatteryUpdate { pct, charging, wired } => {
                    let state = match (wired, charging) {
                        (true, true) => "🔌 USB-C • ⚡ Charging",
                        (true, false) => "🔌 USB-C Wired",
                        (false, true) => "⚡ Charging",
                        (false, false) => "📡 8K Wireless",
                    };
                    let _ = battery_item.set_text(format!("Battery: {}% ({})", pct, state));
                    let _ = tray_icon.set_tooltip(Some(format!("Maya Driver - {}% ({})", pct, state)));
                }
                UserEvent::StatusDisconnected => {
                    let _ = battery_item.set_text("Status: ⚠️ Mouse Disconnected");
                    let _ = tray_icon.set_tooltip(Some("Maya Driver (Disconnected)"));
                }
                UserEvent::QuitForUpdate => {
                    log_debug("Exiting cleanly to hand off to updated Maya Driver executable.");
                    *control_flow = ControlFlow::Exit;
                }
            },
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                log_debug("User clicked [X] window close. Minimizing to System Tray.");
                is_window_visible.store(false, Ordering::Relaxed);
                window.set_visible(false);
            }
            _ => {}
        }
    });
}

fn parse_bool(s: &str) -> bool {
    matches!(s.to_lowercase().as_str(), "on" | "true" | "1" | "yes" | "enable")
}
