#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod core;
mod gpu;
mod i18n;
mod icons;
#[cfg(not(windows))]
mod linux;
mod theme;
mod tray;
mod ui;
mod widgets;

use app::LauncherApp;
use config::AppSettings;
use iced::{window, Size};

#[cfg(windows)]
fn ensure_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name: Vec<u16> = "Local\\NoExcuseLauncher_Rust_SingleInstance\0"
        .encode_utf16()
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        GetLastError() != ERROR_ALREADY_EXISTS
    }
}

#[cfg(not(windows))]
use linux::desktop::claim_single_instance as ensure_single_instance;

#[cfg(windows)]
fn focus_existing_instance() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowW, SetForegroundWindow, ShowWindow, ASFW_ANY,
        SW_RESTORE, SW_SHOW,
    };

    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);

        // Preferred path: signal the running instance so it restores the window
        // through iced/winit (`window::change_mode(Mode::Windowed)`). Calling
        // Win32 `ShowWindow(SW_SHOW)` directly leaves winit's internal
        // `WindowFlags::VISIBLE` flag as `false`, which causes the next
        // `set_maximized` / `toggle_maximize` call to immediately hide the window.
        let ev_name: Vec<u16> = tray::SHOW_WINDOW_EVENT_NAME.encode_utf16().collect();
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
        if !ev.is_null() {
            let _ = SetEvent(ev);
            let _ = CloseHandle(ev);
            return;
        }

        // Fallback if an older instance without the named event is running.
        let titles = [
            format!("NoExcuse Launcher v{}\0", env!("CARGO_PKG_VERSION")),
            "NoExcuse Launcher\0".to_string(),
        ];
        for title in &titles {
            let wide: Vec<u16> = title.encode_utf16().collect();
            let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_SHOW);
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
                break;
            }
        }
    }
}

/// `ensure_single_instance` has already asked the running instance to show its window.
#[cfg(not(windows))]
fn focus_existing_instance() {}

fn window_settings(saved: &AppSettings) -> window::Settings {
    let (init_w, init_h) = saved.window_bounds.initial_size();
    window::Settings {
        size: Size::new(init_w, init_h),
        min_size: Some(Size::new(920.0, 620.0)),
        icon: tray::decode_app_icon_rgba()
            .and_then(|(rgba, w, h)| window::icon::from_rgba(rgba, w, h).ok()),
        // The launcher draws its own frame on Windows only; see `app::OWN_FRAME`.
        decorations: !app::OWN_FRAME,
        exit_on_close_request: false,
        #[cfg(target_os = "linux")]
        platform_specific: window::settings::PlatformSpecific {
            application_id: linux::desktop::APP_ID.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
fn has_linux_gpu_device() -> bool {
    std::fs::read_dir("/dev/dri")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with("renderD") || s.starts_with("card")
        })
        || std::path::Path::new("/dev/nvidia0").exists()
}

pub fn main() -> iced::Result {
    // Prefer hardware GPU over LowPower/WARP software fallback. On desktop Windows
    // systems with virtual display adapters (e.g., Sunshine/Apollo/SudoMaker),
    // iced_wgpu's default PowerPreference::LowPower can fall back to Microsoft WARP
    // (d3d10warp.dll), causing severe UI/animation stutter at 1440p/4K.
    if std::env::var_os("WGPU_POWER_PREFERENCE").is_none() {
        std::env::set_var("WGPU_POWER_PREFERENCE", "high");
    }

    // wgpu-core 0.19 panics inside `instance_create_surface` (`hal_surface.unwrap()`) on
    // Linux systems without a Vulkan or EGL/GLES GPU backend (e.g. Xvfb, headless containers,
    // or sandboxed CI runners), preventing iced from reaching its built-in `tiny-skia` CPU
    // fallback. When no GPU device node is present, select `tiny-skia` directly.
    #[cfg(target_os = "linux")]
    if std::env::var_os("ICED_BACKEND").is_none() && !has_linux_gpu_device() {
        std::env::set_var("ICED_BACKEND", "tiny-skia");
    }

    if !ensure_single_instance() {
        focus_existing_instance();
        return Ok(());
    }

    run()
}

#[cfg(windows)]
fn run() -> iced::Result {
    let saved = AppSettings::load(&config::AppPaths::resolve().settings_path);
    iced::application(LauncherApp::title, LauncherApp::update, LauncherApp::view)
        .subscription(LauncherApp::subscription)
        .theme(LauncherApp::theme)
        .window(window_settings(&saved))
        .run_with(LauncherApp::boot)
}

#[cfg(not(windows))]
fn view(app: &LauncherApp, _: window::Id) -> iced::Element<'_, app::Message> {
    app.view()
}

/// Wayland has no way to hide a window, so going to the tray closes it. A daemon keeps running
/// without windows and can open a new one later.
#[cfg(not(windows))]
fn run() -> iced::Result {
    iced::daemon(
        |app: &LauncherApp, _| app.title(),
        LauncherApp::update,
        view,
    )
    .subscription(LauncherApp::subscription)
    .theme(|app: &LauncherApp, _| app.theme())
    .run_with(|| {
        linux::desktop::register_appimage();
        let (mut app, boot) = LauncherApp::boot();
        let open = app.show_window();
        (app, iced::Task::batch([open, boot]))
    })
}
