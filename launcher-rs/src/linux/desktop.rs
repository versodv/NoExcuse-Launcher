//! Desktop integration: opening files and links, autostart, tray icon, single instance.

use crate::tray::{decode_app_icon_rgba, TrayCommand};
use ksni::blocking::TrayMethods;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// Wayland app id, X11 class, and base name of the `.desktop` file and icon.
pub const APP_ID: &str = "noexcuse-launcher";

const ICON_PNG: &[u8] = include_bytes!("../../../assets/noexcuse.png");

/// Opens a link, file or folder with the program the desktop has set for it.
pub fn open(target: impl AsRef<std::ffi::OsStr>) -> Result<(), String> {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(target);
    spawn_detached(cmd)
}

/// Starts a program and reaps it in the background, so it does not stay around as a zombie.
pub fn spawn_detached(mut cmd: Command) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start {}: {e}", cmd.get_program().to_string_lossy()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

// ── AppImage ───────────────────────────────────────────────────────────────────

/// The AppImage that this program runs from. Programs started by another AppImage inherit its
/// variables, so they only count if this program is inside the mounted image.
fn appimage() -> Option<PathBuf> {
    let mounted = std::env::var_os("APPDIR")?;
    let exe = std::env::current_exe().ok()?;
    exe.starts_with(mounted).then(|| std::env::var_os("APPIMAGE").map(PathBuf::from))?
}

pub fn can_self_update() -> bool {
    appimage().is_some()
}

/// Replaces the running AppImage with `new` and starts it once this process has ended.
pub fn install_update(new: &Path) -> Result<(), String> {
    let current = appimage().ok_or("Only the AppImage can update itself")?;
    replace_appimage(new, &current)?;
    // Before that, the new process would only ask this one to show its window.
    let mut cmd = Command::new("sh");
    cmd.args(["-c", r#"while kill -0 "$0" 2>/dev/null; do sleep 0.2; done; exec "$1""#])
        .arg(std::process::id().to_string())
        .arg(&current);
    spawn_detached(cmd)
}

fn replace_appimage(new: &Path, current: &Path) -> Result<(), String> {
    let mut header = [0u8; 11];
    let is_appimage = fs::File::open(new).and_then(|mut f| f.read_exact(&mut header)).is_ok()
        && header.starts_with(b"\x7fELF")
        && header.ends_with(b"AI\x02");
    if !is_appimage {
        return Err(format!("{} is not an AppImage", new.display()));
    }
    // A rename within one folder never leaves a half-written file behind.
    let part = current.with_extension("part");
    let result = fs::copy(new, &part)
        .and_then(|_| fs::set_permissions(&part, fs::Permissions::from_mode(0o755)))
        .and_then(|()| fs::rename(&part, current));
    result.map_err(|e| {
        let _ = fs::remove_file(&part);
        format!("Failed to replace {}: {e}", current.display())
    })
}

/// Adds the AppImage to the application menu, as the setup does on Windows.
pub fn register_appimage() {
    let (Some(app), Some(data)) = (appimage(), dirs::data_dir()) else {
        return;
    };
    let entry = data.join("applications").join(format!("{APP_ID}.desktop"));
    let icon = data.join("icons/hicolor/256x256/apps").join(format!("{APP_ID}.png"));
    if claim_entry(&entry, &app) {
        write_with_dirs(&entry, desktop_entry(&app).as_bytes());
        write_with_dirs(&icon, ICON_PNG);
    }
    if let Some(autostart) = autostart_file().filter(|_| autostart_enabled()) {
        if claim_entry(&autostart, &app) {
            write_with_dirs(&autostart, desktop_entry(&app).as_bytes());
        }
    }
}

/// Whether `entry` should be written for `app`: it is missing, or its program was moved or
/// deleted. Entries of other installs and entries that are up to date stay as they are.
fn claim_entry(entry: &Path, app: &Path) -> bool {
    let Ok(text) = fs::read_to_string(entry) else {
        return true;
    };
    let program = text.lines().find_map(|l| l.strip_prefix("TryExec="));
    program.is_some_and(|p| Path::new(p) != app && !Path::new(p).is_file())
}

fn write_with_dirs(file: &Path, content: &[u8]) -> bool {
    file.parent().is_some_and(|d| fs::create_dir_all(d).is_ok()) && fs::write(file, content).is_ok()
}

/// Desktops hide entries whose `TryExec` program does not exist, so deleting the launcher
/// leaves no dead entry in the menu.
fn desktop_entry(program: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=NoExcuse Launcher\n\
         Comment=Install, update and configure NoExcuse-FG and NoExcuse-SR\n\
         TryExec={}\n\
         Exec={}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=Game;\n\
         StartupWMClass={APP_ID}\n",
        program.display(),
        quote_exec(program)
    )
}

// ── Autostart ──────────────────────────────────────────────────────────────────

fn autostart_file() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("autostart").join(format!("{APP_ID}.desktop")))
}

pub fn autostart_enabled() -> bool {
    autostart_file()
        .and_then(|p| fs::read_to_string(p).ok())
        .is_some_and(|entry| is_active_entry(&entry))
}

/// Desktops switch an entry off with one of these keys instead of deleting the file.
fn is_active_entry(entry: &str) -> bool {
    !entry.lines().any(|l| {
        let l = l.replace(' ', "");
        l.eq_ignore_ascii_case("Hidden=true") || l.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

pub fn set_autostart(enable: bool) -> bool {
    let Some(file) = autostart_file() else {
        return false;
    };
    if !enable {
        return match fs::remove_file(&file) {
            Ok(()) => true,
            Err(e) => e.kind() == ErrorKind::NotFound,
        };
    }
    let Some(program) = appimage().or_else(|| std::env::current_exe().ok()) else {
        return false;
    };
    write_with_dirs(&file, desktop_entry(&program).as_bytes())
}

/// Quotes a program path for the `Exec` key of a desktop entry.
fn quote_exec(exe: &Path) -> String {
    let mut out = String::from("\"");
    for c in exe.to_string_lossy().chars() {
        match c {
            // Escaped once for the quoted argument and once for the string value.
            '\\' => out.push_str("\\\\\\\\"),
            '"' | '`' | '$' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Distribution, kernel and session, for the support bundle.
pub fn os_description() -> String {
    let name = fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| {
            let line = s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?;
            Some(line.trim_matches('"').to_string())
        })
        .unwrap_or_else(|| "Linux".into());
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let env = |k: &str| std::env::var(k).unwrap_or_else(|_| "?".into());
    format!(
        "{name}, kernel {}, {} ({})",
        kernel.trim(),
        env("XDG_CURRENT_DESKTOP"),
        env("XDG_SESSION_TYPE")
    )
}

// ── Single instance ────────────────────────────────────────────────────────────

static LISTENER: Mutex<Option<UnixListener>> = Mutex::new(None);

fn socket_path() -> Option<PathBuf> {
    Some(dirs::runtime_dir().or_else(dirs::cache_dir)?.join(format!("{APP_ID}.sock")))
}

/// Returns `false` if another instance is running, after asking it to show its window.
pub fn claim_single_instance() -> bool {
    let Some(path) = socket_path() else {
        return true;
    };
    match claim_socket(&path) {
        Claim::First(listener) => {
            if let Ok(mut slot) = LISTENER.lock() {
                *slot = listener;
            }
            true
        }
        Claim::AlreadyRunning => false,
    }
}

enum Claim {
    First(Option<UnixListener>),
    AlreadyRunning,
}

fn claim_socket(path: &Path) -> Claim {
    if let Ok(mut other) = UnixStream::connect(path) {
        let _ = other.write_all(b"open");
        return Claim::AlreadyRunning;
    }
    // Nobody answers, so a file here was left behind by a process that crashed.
    let _ = fs::remove_file(path);
    Claim::First(UnixListener::bind(path).ok())
}

// ── Tray ───────────────────────────────────────────────────────────────────────

static TRAY_AVAILABLE: AtomicBool = AtomicBool::new(false);

/// Whether a tray icon is shown. GNOME has no tray without an extension, and closing the
/// window there must not leave a process behind that cannot be reached any more.
pub fn tray_available() -> bool {
    TRAY_AVAILABLE.load(Ordering::Relaxed)
}

struct Tray(UnboundedSender<TrayCommand>);

impl Tray {
    fn item(label: &str, cmd: TrayCommand) -> ksni::MenuItem<Self> {
        ksni::menu::StandardItem {
            label: label.into(),
            activate: Box::new(move |tray: &mut Self, _| {
                let _ = tray.0.send(cmd);
            }),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        APP_ID.into()
    }
    fn title(&self) -> String {
        "NoExcuse Launcher".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let Some((mut data, w, h)) = decode_app_icon_rgba() else {
            return Vec::new();
        };
        for px in data.chunks_exact_mut(4) {
            px.rotate_right(1); // RGBA to ARGB
        }
        vec![ksni::Icon { width: w as i32, height: h as i32, data }]
    }
    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        let _ = self.0.send(TrayCommand::Open);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            Self::item("NoExcuse Launcher'ı Aç / Open", TrayCommand::Open),
            Self::item("Güncellemeleri Kontrol Et / Check Updates", TrayCommand::CheckUpdates),
            ksni::MenuItem::Separator,
            Self::item("Çıkış / Exit", TrayCommand::Exit),
        ]
    }
    fn tray_available(&self) {
        TRAY_AVAILABLE.store(true, Ordering::Relaxed);
    }
    fn tray_unavailable(&self, _reason: ksni::Error) -> bool {
        TRAY_AVAILABLE.store(false, Ordering::Relaxed);
        true // keep waiting; the panel may only be restarting
    }
}

/// Shows the tray icon and listens for further launches. Yields what the user asks for.
pub fn spawn_tray_thread() -> UnboundedReceiver<TrayCommand> {
    let (tx, rx) = unbounded_channel();

    if let Some(listener) = LISTENER.lock().ok().and_then(|mut slot| slot.take()) {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for mut other in listener.incoming().flatten() {
                let mut msg = [0u8; 4];
                if other.read_exact(&mut msg).is_ok() && tx.send(TrayCommand::Open).is_err() {
                    break;
                }
            }
        });
    }

    std::thread::spawn(move || {
        // Success is not reported through `tray_available`, only recovery is.
        TRAY_AVAILABLE.store(true, Ordering::Relaxed);
        // At login the launcher can start before the panel that hosts the tray.
        match Tray(tx).assume_sni_available(true).spawn() {
            Ok(_handle) => loop {
                std::thread::park();
            },
            Err(_) => TRAY_AVAILABLE.store(false, Ordering::Relaxed),
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_entry_is_claimed_only_from_programs_that_are_gone() {
        let dir = std::env::temp_dir().join(format!("noexcuse_entry_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (entry, app, other) = (dir.join("x.desktop"), dir.join("New.AppImage"), dir.join("Old.AppImage"));

        assert!(claim_entry(&entry, &app));
        fs::write(&other, b"").unwrap();
        fs::write(&entry, desktop_entry(&other)).unwrap();
        assert!(!claim_entry(&entry, &app));
        fs::remove_file(&other).unwrap();
        assert!(claim_entry(&entry, &app));
        fs::write(&entry, desktop_entry(&app)).unwrap();
        assert!(!claim_entry(&entry, &app));
        fs::write(&entry, "[Desktop Entry]\nExec=something\n").unwrap();
        assert!(!claim_entry(&entry, &app));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn update_replaces_the_appimage_only_with_another_one() {
        let dir = std::env::temp_dir().join(format!("noexcuse_update_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (new, current) = (dir.join("download"), dir.join("Launcher.AppImage"));
        fs::write(&current, b"old").unwrap();

        fs::write(&new, b"MZ this is a Windows program").unwrap();
        assert!(replace_appimage(&new, &current).is_err());
        assert_eq!(fs::read(&current).unwrap(), b"old");

        fs::write(&new, b"\x7fELF\x02\x01\x01\x00AI\x02 new").unwrap();
        replace_appimage(&new, &current).unwrap();
        assert_eq!(fs::read(&current).unwrap(), fs::read(&new).unwrap());
        assert_eq!(fs::metadata(&current).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exec_paths_are_quoted() {
        assert_eq!(quote_exec(Path::new("/opt/No Excuse/run")), "\"/opt/No Excuse/run\"");
        assert_eq!(quote_exec(Path::new("/a%b$c")), "\"/a%%b\\\\$c\"");
    }

    #[test]
    fn disabled_autostart_entries_count_as_off() {
        assert!(is_active_entry("[Desktop Entry]\nExec=x\n"));
        assert!(!is_active_entry("[Desktop Entry]\nExec=x\nHidden=true\n"));
        assert!(!is_active_entry("X-GNOME-Autostart-enabled = false\n"));
    }

    #[test]
    fn second_instance_reaches_the_first_and_stale_sockets_are_replaced() {
        let path = std::env::temp_dir().join(format!("noexcuse_instance_{}.sock", std::process::id()));
        let _ = fs::remove_file(&path);
        let Claim::First(Some(first)) = claim_socket(&path) else {
            panic!("first instance must get the socket");
        };
        assert!(matches!(claim_socket(&path), Claim::AlreadyRunning));
        let mut msg = [0u8; 4];
        first.accept().unwrap().0.read_exact(&mut msg).unwrap();
        assert_eq!(&msg, b"open");

        drop(first); // the file stays, as after a crash
        assert!(path.exists());
        assert!(matches!(claim_socket(&path), Claim::First(Some(_))));
        fs::remove_file(&path).unwrap();
    }
}
