//! Finds game libraries and Wine/Proton prefixes on Linux.

use crate::core::scanner::{extract_vdf_values, is_excluded_path, join_ci};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const STEAM_FLATPAK: &str = ".var/app/com.valvesoftware.Steam";
const HEROIC_FLATPAK: &str = ".var/app/com.heroicgameslauncher.hgl/config/heroic";

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

/// Resolves symlinks and drops duplicates, keeping the first occurrence of each directory.
fn canonical_unique(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter_map(|p| fs::canonicalize(p).ok())
        .filter(|p| p.is_dir() && !is_excluded_path(p) && seen.insert(p.clone()))
        .collect()
}

/// Steam installations: native package, Flatpak and Snap.
pub fn steam_roots() -> Vec<PathBuf> {
    steam_roots_in(&home())
}

fn steam_roots_in(home: &Path) -> Vec<PathBuf> {
    let flatpak = home.join(STEAM_FLATPAK);
    canonical_unique([
        home.join(".steam/steam"),
        home.join(".steam/root"),
        home.join(".local/share/Steam"),
        flatpak.join(".local/share/Steam"),
        flatpak.join("data/Steam"),
        home.join("snap/steam/common/.local/share/Steam"),
    ])
}

/// Directories that play the role of a Windows drive: the home folder, mounted disks, and the
/// `drive_c` of every Wine prefix. Only well-known library folders below them are scanned.
pub fn scan_volumes() -> Vec<PathBuf> {
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let drives = wine_prefixes().into_iter().map(|p| p.join("drive_c"));
    canonical_unique([home()].into_iter().chain(disk_mounts(&mounts)).chain(drives))
}

fn disk_mounts(mounts: &str) -> Vec<PathBuf> {
    const SYSTEM: &[&str] = &["/boot", "/efi", "/etc", "/nix", "/snap", "/usr", "/var", "/run/host"];
    mounts
        .lines()
        .filter_map(|l| {
            let mut f = l.split(' ');
            Some((f.next()?, f.next()?, f.next()?))
        })
        .filter(|(dev, dir, fs)| {
            dev.starts_with("/dev/")
                && *dir != "/"
                && !matches!(*fs, "squashfs" | "iso9660" | "devpts")
                && !SYSTEM.iter().any(|s| Path::new(dir).starts_with(s))
        })
        // The kernel escapes blanks and backslashes in mount points as octal.
        .map(|(_, dir, _)| {
            PathBuf::from(
                dir.replace("\\040", " ")
                    .replace("\\011", "\t")
                    .replace("\\012", "\n")
                    .replace("\\134", "\\"),
            )
        })
        .collect()
}

/// A directory with `drive_c` is a Wine prefix. Proton nests it one level down in `pfx`.
fn as_prefix(dir: &Path) -> Option<PathBuf> {
    [dir.join("pfx"), dir.to_path_buf()]
        .into_iter()
        .find(|p| p.join("drive_c").is_dir())
}

pub fn wine_prefixes() -> Vec<PathBuf> {
    wine_prefixes_in(&home())
}

fn wine_prefixes_in(home: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![home.join(".wine")];
    for parent in [
        home.join("Games"),
        home.join("Games/umu"),
        home.join("Games/Heroic/Prefixes"),
        home.join("Games/Heroic/Prefixes/default"),
        home.join(".local/share/bottles/bottles"),
        home.join(".var/app/com.usebottles.bottles/data/bottles/bottles"),
    ] {
        candidates.extend(subdirs(&parent));
    }
    for root in steam_roots_in(home) {
        candidates.extend(subdirs(&root.join("steamapps/compatdata")));
    }
    candidates.extend(lutris_games_in(home).into_iter().filter_map(|g| g.prefix));
    canonical_unique(candidates.iter().filter_map(|c| as_prefix(c)))
}

/// True for folders that sit next to games in a library but are not games themselves.
/// Scanning a whole prefix as one game would hide the games installed inside it.
pub fn is_not_a_game_dir(dir: &Path) -> bool {
    let name = dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    name.starts_with("Proton")
        || name.starts_with("SteamLinuxRuntime")
        || matches!(name, "umu" | "Heroic")
        || as_prefix(dir).is_some()
        || dir.join("steamapps").is_dir()
}

/// Translates a path stored by a Windows program (`C:\Games\X`) to the host file system,
/// using the prefix's drive letters and ignoring case like Windows does.
pub fn windows_path_to_host(prefix: &Path, win: &str) -> Option<PathBuf> {
    let (letter, rest) = win.split_once(':')?;
    if letter.len() != 1 || !letter.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    let drive = prefix
        .join("dosdevices")
        .join(format!("{}:", letter.to_ascii_lowercase()));
    let mut cur = match fs::canonicalize(&drive) {
        Ok(p) => p,
        Err(_) if letter.eq_ignore_ascii_case("c") => prefix.join("drive_c"),
        Err(_) if letter.eq_ignore_ascii_case("z") => PathBuf::from("/"),
        Err(_) => return None,
    };
    for part in rest.split(['\\', '/']).filter(|p| !p.is_empty()) {
        if part == ".." {
            return None;
        }
        cur = join_ci(&cur, part);
    }
    cur.exists().then_some(cur)
}

/// `ProgramData` folders of all prefixes, for launchers that keep their install database there.
pub fn program_data_dirs() -> Vec<(PathBuf, PathBuf)> {
    wine_prefixes()
        .into_iter()
        .map(|p| (p.clone(), p.join("drive_c/ProgramData")))
        .filter(|(_, d)| d.is_dir())
        .collect()
}

pub fn heroic_config_dirs() -> Vec<PathBuf> {
    canonical_unique([
        dirs::config_dir().unwrap_or_default().join("heroic"),
        home().join(HEROIC_FLATPAK),
    ])
}

#[derive(Debug, PartialEq)]
struct LutrisGame {
    name: String,
    exe: Option<PathBuf>,
    prefix: Option<PathBuf>,
}

fn lutris_games_in(home: &Path) -> Vec<LutrisGame> {
    let mut out = Vec::new();
    for dir in [
        ".config/lutris/games",
        ".local/share/lutris/games",
        ".var/app/net.lutris.Lutris/config/lutris/games",
        ".var/app/net.lutris.Lutris/data/lutris/games",
    ] {
        let Ok(rd) = fs::read_dir(home.join(dir)) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "yml") {
                if let Ok(txt) = fs::read_to_string(&p) {
                    out.extend(parse_lutris_yml(&txt));
                }
            }
        }
    }
    out
}

/// Reads `name`, `game.exe` and `game.prefix` from a Lutris config. Lutris writes plain
/// block-style YAML and folds long values onto more deeply indented lines.
fn parse_lutris_yml(text: &str) -> Option<LutrisGame> {
    let mut section = "";
    let mut values: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        let body = line.trim();
        if body.is_empty() || body.starts_with('#') {
            continue;
        }
        let pair = body
            .split_once(':')
            .filter(|(k, v)| !k.contains(' ') && (v.is_empty() || v.starts_with(' ')));
        match (indent, pair) {
            (0, Some((k, v))) => {
                section = k;
                values.push((k.to_string(), v.trim().to_string()));
            }
            (2, Some((k, v))) => values.push((format!("{section}.{k}"), v.trim().to_string())),
            (4.., None) => {
                if let Some((_, last)) = values.last_mut().filter(|(_, v)| !v.is_empty()) {
                    last.push(' ');
                    last.push_str(body);
                }
            }
            _ => {}
        }
    }
    let get = |key: &str| {
        values
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim_matches(['"', '\'']).to_string())
            .filter(|v| !v.is_empty())
    };
    let prefix = get("game.prefix").map(PathBuf::from);
    // Lutris also allows an executable path relative to the prefix.
    let exe = get("game.exe").map(|e| match &prefix {
        Some(p) if !e.starts_with('/') => p.join(e),
        _ => PathBuf::from(e),
    });
    Some(LutrisGame {
        name: get("name")?,
        exe,
        prefix,
    })
}

/// Games installed through Lutris as (title, game folder).
pub fn discover_lutris_games() -> Vec<(String, PathBuf)> {
    lutris_games_in(&home())
        .into_iter()
        .filter_map(|g| Some((g.name, game_root_of_exe(&g.exe?)?)))
        .collect()
}

/// `Game/Binaries/Win64/game.exe` belongs to the folder `Game`, not to `Win64`.
fn game_root_of_exe(exe: &Path) -> Option<PathBuf> {
    let mut dir = exe.parent()?;
    if !dir.is_dir() {
        return None;
    }
    while let (Some(name), Some(parent)) = (dir.file_name().and_then(|s| s.to_str()), dir.parent()) {
        let l = name.to_ascii_lowercase();
        if !matches!(l.as_str(), "win64" | "binaries" | "bin" | "x64" | "x86_64" | "retail") {
            break;
        }
        dir = parent;
    }
    Some(dir.to_path_buf())
}

/// Epic Games Launcher installs inside Wine prefixes as (title, game folder).
pub fn discover_epic_games() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for (prefix, data) in program_data_dirs() {
        let Ok(rd) = fs::read_dir(data.join("Epic/EpicGamesLauncher/Data/Manifests")) else {
            continue;
        };
        for e in rd.flatten() {
            let Some(manifest) = read_json(&e.path()) else {
                continue;
            };
            let text = |k: &str| manifest.get(k).and_then(Value::as_str).unwrap_or("");
            if let Some(dir) = windows_path_to_host(&prefix, text("InstallLocation")) {
                if !text("DisplayName").is_empty() {
                    out.push((text("DisplayName").to_string(), dir));
                }
            }
        }
    }
    out
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// The Wine prefix used by the game that owns `dir`, which can be any folder inside the game.
/// `None` if the game has not been started yet or its launcher is unknown.
pub fn prefix_for_dir(dir: &Path) -> Option<PathBuf> {
    // Installed inside a prefix.
    if let Some(drive_c) = dir.ancestors().find(|a| a.file_name().is_some_and(|n| n == "drive_c")) {
        return drive_c.parent().map(Path::to_path_buf);
    }
    if let Some((steamapps, app_id)) = steam_app_for_dir(dir) {
        // Steam keeps the prefix in the same library as the game; older installs kept it in
        // the main library.
        return [steamapps]
            .into_iter()
            .chain(steam_roots().into_iter().map(|r| r.join("steamapps")))
            .find_map(|s| as_prefix(&s.join("compatdata").join(&app_id)));
    }
    dir.ancestors()
        .find_map(heroic_app_for_dir)
        .and_then(|app| heroic_prefix(&app))
        .or_else(|| {
            lutris_games_in(&home())
                .into_iter()
                .find(|g| g.exe.as_ref().and_then(|e| game_root_of_exe(e)).is_some_and(|r| dir.starts_with(r)))
                .and_then(|g| as_prefix(&g.prefix?))
        })
}

/// The `steamapps` folder and app id for a folder below `steamapps/common`.
fn steam_app_for_dir(dir: &Path) -> Option<(PathBuf, String)> {
    let steamapps = dir.ancestors().find(|a| a.file_name().is_some_and(|n| n == "steamapps"))?;
    let mut below = dir.strip_prefix(steamapps.join("common")).ok()?.components();
    let install_dir = below.next()?.as_os_str().to_str()?;
    let manifests = fs::read_dir(steamapps).ok()?.flatten().map(|e| e.path());
    manifests
        .filter(|p| p.extension().is_some_and(|x| x == "acf"))
        .filter_map(|p| fs::read_to_string(p).ok())
        .find(|acf| extract_vdf_values(acf, "installdir").iter().any(|d| d == install_dir))
        .and_then(|acf| extract_vdf_values(&acf, "appid").into_iter().next())
        .map(|id| (steamapps.to_path_buf(), id))
}

/// A game managed by Heroic: its config folder, store runner and app name.
pub struct HeroicApp {
    config_dir: PathBuf,
    pub runner: &'static str,
    pub app_name: String,
}

pub fn heroic_app_for_dir(dir: &Path) -> Option<HeroicApp> {
    heroic_config_dirs().into_iter().find_map(|cfg| {
        [
            ("legendary", "legendaryConfig/legendary/installed.json"),
            ("gog", "gog_store/installed.json"),
            ("nile", "nile_config/nile/installed.json"),
        ]
        .into_iter()
        .find_map(|(runner, file)| {
            let app_name = heroic_app_name(&read_json(&cfg.join(file))?, dir)?;
            Some(HeroicApp {
                config_dir: cfg.clone(),
                runner,
                app_name,
            })
        })
    })
}

/// Legendary stores a map keyed by app name, GOG `{ installed: [..] }`, Amazon a plain list.
fn heroic_app_name(installed: &Value, dir: &Path) -> Option<String> {
    let entries: Vec<&Value> = match installed.get("installed").unwrap_or(installed) {
        Value::Array(a) => a.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ => return None,
    };
    entries.into_iter().find_map(|e| {
        let text = |keys: &[&str]| keys.iter().find_map(|k| e.get(*k)?.as_str());
        if Path::new(text(&["install_path", "path"])?) != dir {
            return None;
        }
        text(&["app_name", "appName", "id"]).map(str::to_string)
    })
}

fn heroic_prefix(app: &HeroicApp) -> Option<PathBuf> {
    let own = app
        .config_dir
        .join("GamesConfig")
        .join(format!("{}.json", app.app_name));
    let from_game = read_json(&own).and_then(|j| {
        let p = j.get(&app.app_name)?.get("winePrefix")?.as_str()?;
        as_prefix(Path::new(p))
    });
    from_game.or_else(|| {
        let j = read_json(&app.config_dir.join("config.json"))?;
        as_prefix(Path::new(j.get("defaultSettings")?.get("winePrefix")?.as_str()?))
    })
}

/// `%LOCALAPPDATA%` inside a prefix. Proton always uses the user `steamuser`.
pub fn local_app_data(prefix: &Path) -> Option<PathBuf> {
    let users = prefix.join("drive_c/users");
    let login = std::env::var("USER").unwrap_or_default();
    ["steamuser", login.as_str()]
        .iter()
        .filter(|u| !u.is_empty())
        .map(|u| users.join(u))
        .find(|p| p.is_dir())
        .map(|p| p.join("AppData/Local"))
}

/// Lets the in-game overlay share its theme with the launcher. It looks for the launcher's sync
/// file under `%LOCALAPPDATA%`, which is inside the prefix, so a link there leads to the real one.
pub fn share_theme_sync(game_dir: &Path, sync_file: &Path) {
    if let Some(local) = prefix_for_dir(game_dir).and_then(|p| local_app_data(&p)) {
        let _ = link_theme_sync(&local.join("NoExcuseLauncher"), sync_file);
    }
}

fn link_theme_sync(dir: &Path, sync_file: &Path) -> std::io::Result<()> {
    let link = dir.join("theme_sync.ini");
    if fs::read_link(&link).is_ok_and(|to| to == sync_file) {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    if link.symlink_metadata().is_ok() {
        fs::remove_file(&link)?;
    }
    std::os::unix::fs::symlink(sync_file, &link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_sync_file_is_shared_with_the_prefix() {
        let tmp = TempDir::new("theme");
        let host = tmp.0.join("theme_sync.ini");
        fs::write(&host, "launcher").unwrap();
        let dir = tmp.dir("prefix/AppData/Local/NoExcuseLauncher");
        fs::write(dir.join("theme_sync.ini"), "left by an earlier overlay").unwrap();
        for _ in 0..2 {
            link_theme_sync(&dir, &host).unwrap();
            assert_eq!(fs::read_to_string(dir.join("theme_sync.ini")).unwrap(), "launcher");
        }
        fs::write(dir.join("theme_sync.ini"), "overlay").unwrap();
        assert_eq!(fs::read_to_string(&host).unwrap(), "overlay");
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("noexcuse_games_{}_{name}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(fs::canonicalize(p).unwrap())
        }
        fn dir(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            fs::create_dir_all(&p).unwrap();
            p
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn steam_symlinks_resolve_to_one_root() {
        let h = TempDir::new("steam");
        let real = h.dir(".local/share/Steam");
        h.dir(".steam");
        std::os::unix::fs::symlink(&real, h.0.join(".steam/steam")).unwrap();
        std::os::unix::fs::symlink(&real, h.0.join(".steam/root")).unwrap();
        let flatpak = h.dir(".var/app/com.valvesoftware.Steam/.local/share/Steam");
        assert_eq!(steam_roots_in(&h.0), vec![real, flatpak]);
    }

    #[test]
    fn mounts_skip_system_volumes_and_decode_spaces() {
        let mounts = "/dev/nvme0n1p2 / ext4 rw 0 0\n\
                      /dev/nvme0n1p1 /boot/efi vfat rw 0 0\n\
                      devpts /dev/pts devpts rw 0 0\n\
                      /dev/loop3 /snap/core/1 squashfs ro 0 0\n\
                      /dev/sdb1 /run/media/me/My\\040Games ext4 rw 0 0\n\
                      /dev/mmcblk0p1 /run/media/mmcblk0p1 ext4 rw 0 0\n";
        assert_eq!(
            disk_mounts(mounts),
            vec![
                PathBuf::from("/run/media/me/My Games"),
                PathBuf::from("/run/media/mmcblk0p1"),
            ]
        );
    }

    #[test]
    fn finds_prefixes_of_every_launcher_once() {
        let h = TempDir::new("prefixes");
        let wine = h.dir(".wine/drive_c");
        let proton = h.dir(".local/share/Steam/steamapps/compatdata/123/pfx/drive_c");
        let heroic = h.dir("Games/Heroic/Prefixes/default/Some Game/pfx/drive_c");
        let lutris = h.dir("elsewhere/battlenet/drive_c");
        // umu and Lutris create `pfx -> .`
        std::os::unix::fs::symlink(".", h.0.join("elsewhere/battlenet/pfx")).unwrap();
        fs::write(
            h.dir(".config/lutris/games").join("b.yml"),
            format!("game:\n  prefix: {}\nname: B\n", h.0.join("elsewhere/battlenet").display()),
        )
        .unwrap();
        let found: HashSet<_> = wine_prefixes_in(&h.0).into_iter().collect();
        let expected: HashSet<_> = [wine, proton, heroic, lutris]
            .iter()
            .map(|d| d.parent().unwrap().to_path_buf())
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn library_scan_skips_prefixes_and_runtimes() {
        let h = TempDir::new("skip");
        h.dir("battlenet/drive_c");
        for (name, skip) in [
            ("battlenet", true),
            ("Proton - Experimental", true),
            ("SteamLinuxRuntime_sniper", true),
            ("Cyberpunk 2077", false),
        ] {
            assert_eq!(is_not_a_game_dir(&h.dir(name)), skip, "{name}");
        }
    }

    #[test]
    fn windows_paths_map_through_the_prefix_ignoring_case() {
        let h = TempDir::new("winpath");
        let game = h.dir("pfx/drive_c/Program Files/Epic Games/Alan Wake 2");
        let other = h.dir("disk/Games/X");
        let pfx = h.0.join("pfx");
        h.dir("pfx/dosdevices");
        std::os::unix::fs::symlink(h.0.join("disk"), pfx.join("dosdevices/d:")).unwrap();
        assert_eq!(
            windows_path_to_host(&pfx, "C:\\program files\\Epic Games\\alan wake 2"),
            Some(game)
        );
        assert_eq!(windows_path_to_host(&pfx, "D:/Games/X"), Some(other));
        assert_eq!(windows_path_to_host(&pfx, "C:\\missing"), None);
        assert_eq!(windows_path_to_host(&pfx, "C:\\Program Files\\..\\.."), None);
        assert_eq!(windows_path_to_host(&pfx, ""), None);
    }

    #[test]
    fn lutris_yaml_with_folded_and_relative_paths() {
        let folded = "game:\n  arch: win64\n  args: --in-process-gpu\n  \
                      exe: /g/drive_c/Program Files (x86)/Battle.net/Battle.net\n    Launcher.exe\n  \
                      prefix: /g\ngame_slug: battlenet\nname: Blizzard Battle.net\nscript:\n  \
                      game:\n    exe: wrong.exe\n    prefix: $GAMEDIR\n";
        assert_eq!(
            parse_lutris_yml(folded),
            Some(LutrisGame {
                name: "Blizzard Battle.net".into(),
                exe: Some("/g/drive_c/Program Files (x86)/Battle.net/Battle.net Launcher.exe".into()),
                prefix: Some("/g".into()),
            })
        );
        let relative = parse_lutris_yml("game:\n  exe: drive_c/a.exe\n  prefix: /p\nname: 'A'\n").unwrap();
        assert_eq!(relative.exe, Some("/p/drive_c/a.exe".into()));
        assert_eq!(relative.name, "A");
    }

    #[test]
    fn steam_prefix_is_found_from_any_folder_of_the_game() {
        let h = TempDir::new("steamprefix");
        let bin = h.dir("lib/steamapps/common/My Game/Binaries/Win64");
        let pfx = h.dir("lib/steamapps/compatdata/42/pfx");
        fs::write(
            h.0.join("lib/steamapps/appmanifest_42.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"42\"\n\t\"installdir\"\t\t\"My Game\"\n}\n",
        )
        .unwrap();
        assert_eq!(prefix_for_dir(&bin), None, "not started yet");
        let users = h.dir("lib/steamapps/compatdata/42/pfx/drive_c/users/steamuser");
        assert_eq!(prefix_for_dir(&bin), Some(pfx.clone()));
        assert_eq!(local_app_data(&pfx), Some(users.join("AppData/Local")));
        assert_eq!(prefix_for_dir(&h.dir("lib/steamapps/common/Leftover")), None);
    }

    #[test]
    fn heroic_app_lookup_handles_each_store_format() {
        let dir = Path::new("/g/Game");
        let epic = serde_json::json!({"Pelican": {"app_name": "Pelican", "install_path": "/g/Game"}});
        let gog = serde_json::json!({"installed": [
            {"appName": "1", "install_path": "/g/Other"},
            {"appName": "2", "install_path": "/g/Game"}
        ]});
        let amazon = serde_json::json!([{"id": "amzn1.x", "path": "/g/Game"}]);
        assert_eq!(heroic_app_name(&epic, dir).as_deref(), Some("Pelican"));
        assert_eq!(heroic_app_name(&gog, dir).as_deref(), Some("2"));
        assert_eq!(heroic_app_name(&amazon, dir).as_deref(), Some("amzn1.x"));
        assert_eq!(heroic_app_name(&epic, Path::new("/g")), None);
    }
}
