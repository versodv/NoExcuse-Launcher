//! Starting games, and the launch options the mods need under Wine and Proton.

use super::desktop::{open, spawn_detached};
use super::games::{heroic_app_for_dir, prefix_for_dir};
use super::wine::find_system_wine;
use crate::core::scanner::GameEntry;
use crate::gpu::GpuInfo;
use std::path::Path;
use std::process::Command;

/// Lets vkd3d-proton run AMD's FP8 shaders on RDNA 3, which is what the FG core uses.
const RDNA3_FP8: &str = "DXIL_SPIRV_CONFIG=wmma_rdna3_workaround";

/// Environment variables that the installed mods need in this game, as `NAME=value`.
pub fn required_env(g: &GameEntry, gpu: &GpuInfo) -> Vec<String> {
    let mut env = Vec::new();
    // Wine prefers its own version of these system DLLs over a file in the game folder.
    let mut proxies: Vec<String> = Vec::new();
    for dll in [
        Some(&g.fg_proxy_dll).filter(|_| g.fg_installed),
        Some(&g.optiscaler_proxy_dll).filter(|_| g.opti_fg_installed || g.opti_sr_installed),
    ]
    .into_iter()
    .flatten()
    {
        let name = dll.to_ascii_lowercase();
        let Some(stem) = name.strip_suffix(".dll") else {
            continue;
        };
        // Still the name it ships with: the user has not set it up as a proxy yet.
        if stem != "optiscaler" && !proxies.iter().any(|p| p == stem) {
            proxies.push(stem.to_string());
        }
    }
    if !proxies.is_empty() {
        env.push(format!("WINEDLLOVERRIDES=\"{}=n,b\"", proxies.join(",")));
    }
    if (g.fg_installed || g.opti_fg_installed) && gpu.is_rdna3() {
        env.push(RDNA3_FP8.into());
    }
    env
}

/// Whether the launch options keep SR from working. With FP8 available, AMD's FSR 4.1.2 library
/// uses its RDNA 4 shaders, and SR only replaces the INT8 ones. Under OptiScaler both work.
pub fn fp8_disables_sr(g: &GameEntry, gpu: &GpuInfo) -> bool {
    g.sr_installed && required_env(g, gpu).iter().any(|e| e == RDNA3_FP8)
}

/// `required_env` in the form the game's launcher expects.
pub fn launch_options(g: &GameEntry, gpu: &GpuInfo) -> Option<String> {
    let env = required_env(g, gpu);
    if env.is_empty() {
        return None;
    }
    Some(if is_steam_game(g) {
        format!("{} %command%", env.join(" "))
    } else {
        env.join("\n")
    })
}

fn is_steam_game(g: &GameEntry) -> bool {
    g.source.eq_ignore_ascii_case("Steam")
        && !g.steam_app_id.is_empty()
        && g.steam_app_id.chars().all(|c| c.is_ascii_digit())
}

/// Starts a game through the launcher that owns it, which knows its Proton version, prefix and
/// launch options. Only plain Wine prefixes are run directly.
pub fn launch(g: &GameEntry, custom_exe: Option<&str>, args: &[String]) -> Result<(), String> {
    let dir = Path::new(&g.dll_dir);
    if custom_exe.is_none() {
        if is_steam_game(g) {
            return open(steam_uri(&g.steam_app_id, args));
        }
        if let Some(app) = dir.ancestors().find_map(heroic_app_for_dir) {
            return open(heroic_uri(app.runner, &app.app_name, args));
        }
    }

    let exe = Path::new(custom_exe.unwrap_or(&g.exe_path));
    if !exe.is_file() {
        return Err("No executable configured for this game.".into());
    }
    let prefix = prefix_for_dir(exe.parent().unwrap_or(dir)).or_else(|| prefix_for_dir(dir));
    match (prefix, find_system_wine()) {
        // Opening a Proton prefix with another Wine version would convert it.
        (Some(prefix), Some(wine)) if !is_proton_prefix(&prefix) => {
            let mut cmd = Command::new(wine);
            cmd.arg(exe).args(args).env("WINEPREFIX", prefix);
            if let Some(parent) = exe.parent() {
                cmd.current_dir(parent);
            }
            spawn_detached(cmd)
        }
        _ => Err("Start this game from the program that manages it, such as Lutris or Bottles. \
                  The launcher can start Steam games, Heroic games, and games in a plain Wine prefix."
            .into()),
    }
}

fn is_proton_prefix(prefix: &Path) -> bool {
    [Some(prefix), prefix.parent()]
        .into_iter()
        .flatten()
        .any(|d| d.join("tracked_files").exists())
}

fn steam_uri(app_id: &str, args: &[String]) -> String {
    if args.is_empty() {
        format!("steam://rungameid/{app_id}")
    } else {
        format!("steam://run/{app_id}//{}/", percent_encode(&args.join(" ")))
    }
}

fn heroic_uri(runner: &str, app_name: &str, args: &[String]) -> String {
    let mut uri = format!(
        "heroic://launch?appName={}&runner={runner}",
        percent_encode(app_name)
    );
    for arg in args {
        uri.push_str("&arg=");
        uri.push_str(&percent_encode(arg));
    }
    uri
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(device_id: u32) -> GpuInfo {
        GpuInfo {
            vendor_id: 0x1002,
            device_id,
            ..GpuInfo::default()
        }
    }

    fn steam_game() -> GameEntry {
        GameEntry {
            source: "Steam".into(),
            steam_app_id: "1601580".into(),
            ..GameEntry::default()
        }
    }

    #[test]
    fn launch_options_cover_only_what_is_installed() {
        let (rdna3, rdna2) = (gpu(0x747E), gpu(0x73BF));
        let mut g = steam_game();
        assert_eq!(launch_options(&g, &rdna3), None);

        g.fg_installed = true;
        assert_eq!(
            launch_options(&g, &rdna3).as_deref(),
            Some("DXIL_SPIRV_CONFIG=wmma_rdna3_workaround %command%")
        );
        assert_eq!(launch_options(&g, &rdna2), None);

        g.fg_proxy_dll = "winmm.dll".into();
        g.opti_sr_installed = true;
        g.optiscaler_proxy_dll = "OptiScaler.dll".into();
        assert_eq!(
            launch_options(&g, &rdna2).as_deref(),
            Some("WINEDLLOVERRIDES=\"winmm=n,b\" %command%")
        );
        g.optiscaler_proxy_dll = "dxgi.dll".into();
        g.source = "Epic".into();
        assert_eq!(
            launch_options(&g, &rdna3).as_deref(),
            Some("WINEDLLOVERRIDES=\"winmm,dxgi=n,b\"\nDXIL_SPIRV_CONFIG=wmma_rdna3_workaround")
        );
    }

    #[test]
    fn fp8_conflicts_only_with_standalone_sr() {
        let mut g = steam_game();
        g.sr_installed = true;
        assert!(!fp8_disables_sr(&g, &gpu(0x747E)));
        g.fg_installed = true;
        assert!(fp8_disables_sr(&g, &gpu(0x747E)));
        assert!(!fp8_disables_sr(&g, &gpu(0x73BF)));
        g.sr_installed = false;
        g.opti_sr_installed = true;
        assert!(!fp8_disables_sr(&g, &gpu(0x747E)));
    }

    #[test]
    fn launch_links() {
        assert_eq!(steam_uri("570", &[]), "steam://rungameid/570");
        assert_eq!(
            steam_uri("570", &["-novid".into(), "+map x".into()]),
            "steam://run/570//-novid%20%2Bmap%20x/"
        );
        assert_eq!(
            heroic_uri("legendary", "Quail", &["-dx12".into()]),
            "heroic://launch?appName=Quail&runner=legendary&arg=-dx12"
        );
    }
}
