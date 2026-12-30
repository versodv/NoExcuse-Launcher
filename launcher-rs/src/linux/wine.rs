//! Runs the shader tools that the mod packages ship as Windows programs.
//!
//! The launcher never installs Wine or Proton. It uses what is already on the system, inside a
//! throwaway prefix, so neither `~/.wine` nor any game prefix is touched.

use super::games::heroic_config_dirs;
use crate::core::scanner::get_steam_libraries;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

pub struct Wine {
    bin: PathBuf,
    prefix: PathBuf,
    overrides: &'static str,
}

// No Mono/Gecko install prompts and no menu entries for a throwaway prefix.
const OVERRIDES: &str = "mscoree,mshtml=;winemenubuilder.exe=d";
// Proton's OpenXR and OpenVR bridges wait for Steam, which is not involved here.
const D3D12_OVERRIDES: &str = "mscoree,mshtml=;winemenubuilder.exe=d;\
     d3d12,d3d12core,dxgi=n;wineopenxr,vrclient_x64=d";

/// Folders that hold one Proton build per subfolder: Steam's own, those from distribution
/// packages, and Heroic's.
fn proton_dirs() -> Vec<PathBuf> {
    let steam = get_steam_libraries()
        .into_iter()
        .flat_map(|lib| [lib.join("compatibilitytools.d"), lib.join("steamapps/common")]);
    let packages = ["/usr/share", "/usr/local/share"]
        .map(|d| Path::new(d).join("steam/compatibilitytools.d"));
    let heroic = heroic_config_dirs().into_iter().map(|d| d.join("tools/proton"));
    steam.chain(packages).chain(heroic).collect()
}

/// `files` directory of every Proton build in `dirs`, most recently updated first.
fn proton_builds_in(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut builds: Vec<_> = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|rd| rd.flatten())
        .flat_map(|e| [e.path().join("files"), e.path().join("dist")])
        .filter_map(|p| Some((std::fs::metadata(p.join("bin/wine")).ok()?.modified().ok()?, p)))
        .collect();
    builds.sort();
    builds.into_iter().rev().map(|(_, p)| p).collect()
}

/// `wine` from `PATH`.
pub fn find_system_wine() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join("wine"))
        .find(|p| p.is_file())
}

/// `wine` from `PATH`, else the most recently updated Proton build.
pub fn find_wine() -> Option<PathBuf> {
    find_system_wine().or_else(|| Some(proton_builds_in(&proton_dirs()).first()?.join("bin/wine")))
}

/// Whether AMD's FSR 4.1.2 library can identify the GPU under this Proton build.
///
/// The library asks the driver for the ASIC family through `KMTQAITYPE_UMDRIVERPRIVATE` and
/// silently falls back to FSR 3.1 without an answer. GE-Proton and Proton-CachyOS implement
/// the query; upstream Wine and Valve's Proton builds do not.
fn reports_amd_gpu_family(files: &Path) -> bool {
    const MARKER: &[u8] = b"UMDRIVERPRIVATE";
    std::fs::read(files.join("lib/wine/x86_64-unix/win32u.so"))
        .is_ok_and(|so| so.windows(MARKER.len()).any(|w| w == MARKER))
}

/// The Proton build to run D3D12 programs with that need AMD's GPU data.
pub fn find_amd_proton() -> Result<PathBuf, String> {
    find_amd_proton_in(&proton_dirs())
}

fn find_amd_proton_in(dirs: &[PathBuf]) -> Result<PathBuf, String> {
    proton_builds_in(dirs)
        .into_iter()
        .find(|files| files.join(VKD3D_DIR).join("d3d12core.dll").is_file() && reports_amd_gpu_family(files))
        .ok_or_else(|| {
            "NoExcuse-SR needs GE-Proton or Proton-CachyOS, and no current version of either was \
             found. With other Wine and Proton versions, AMD's FSR 4.1.2 library cannot identify \
             the GPU and falls back to FSR 3.1. Install one of them, select it for the game, then \
             try again."
                .to_string()
        })
}

/// How long the server waits for the next program. It also ends a server whose launcher crashed.
const SERVER_LINGER_SECS: u32 = 60;

const VKD3D_DIR: &str = "lib/wine/vkd3d-proton/x86_64-windows";
const DXVK_DIR: &str = "lib/wine/dxvk/x86_64-windows";

impl Wine {
    /// For console programs that do not use the GPU.
    pub async fn start() -> Result<Self, String> {
        let bin = find_wine().ok_or(
            "Building the shader cache needs Wine or Proton, and neither was found. \
             Install Wine from your distribution, or any Proton version from Steam, then try again.",
        )?;
        Self::boot(bin, OVERRIDES).await
    }

    /// For programs that run AMD's FSR 4.1.2 library on a D3D12 device.
    pub async fn start_d3d12() -> Result<Self, String> {
        let files = find_amd_proton()?;
        let wine = Self::boot(files.join("bin/wine"), D3D12_OVERRIDES).await?;
        let system32 = wine.prefix.join("drive_c/windows/system32");
        for dll in [
            files.join(VKD3D_DIR).join("d3d12.dll"),
            files.join(VKD3D_DIR).join("d3d12core.dll"),
            files.join(DXVK_DIR).join("dxgi.dll"),
        ] {
            let to = system32.join(dll.file_name().unwrap_or_default());
            // Wine may have linked its own copy here; never write through a link.
            let _ = std::fs::remove_file(&to);
            std::fs::copy(&dll, &to).map_err(|e| format!("Failed to copy {}: {e}", dll.display()))?;
        }
        Ok(wine)
    }

    async fn boot(bin: PathBuf, overrides: &'static str) -> Result<Self, String> {
        let prefix = scratch_dir("wine")?;
        let wine = Wine { bin, prefix, overrides };
        // One server has to live from `wineboot` until the last tool. `wineboot` records the
        // GPUs in registry keys that are lost with the server. A program that starts Vulkan
        // first would then enumerate them itself, and Proton 11 deadlocks doing that from
        // within its own Vulkan initialization.
        wine.server(&format!("-p{SERVER_LINGER_SECS}"));
        let status = wine
            .command(Path::new("wineboot"))
            .arg("-i")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .map_err(|e| format!("Failed to start {}: {e}", wine.bin.display()))?;
        if !status.success() {
            return Err(format!("{} could not create a prefix ({status})", wine.bin.display()));
        }
        Ok(wine)
    }

    fn server(&self, flag: &str) {
        let server = self.bin.with_file_name("wineserver");
        let server = if server.is_file() { server } else { "wineserver".into() };
        let _ = std::process::Command::new(server)
            .arg(flag)
            .env("WINEPREFIX", &self.prefix)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    pub fn description(&self) -> String {
        self.bin.display().to_string()
    }

    /// A command that runs `exe`, which is a host path or the name of a Wine builtin.
    pub fn command(&self, exe: &Path) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.arg(exe)
            .env("WINEPREFIX", &self.prefix)
            .env("WINEDEBUG", "-all")
            .env("WINEDLLOVERRIDES", self.overrides)
            .env("DXVK_LOG_LEVEL", "none")
            .env("VKD3D_DEBUG", "none")
            .env("VKD3D_SHADER_CACHE_PATH", "0")
            // These are console programs; without a display Wine cannot open windows either.
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        cmd
    }
}

impl Drop for Wine {
    fn drop(&mut self) {
        self.server("-k");
        self.server("-w");
        let _ = std::fs::remove_dir_all(&self.prefix);
    }
}

/// Host path as an argument for a Windows program. Wine maps `Z:` to `/`.
pub fn win_arg(path: &Path) -> OsString {
    format!("Z:{}", path.to_string_lossy().replace('/', "\\")).into()
}

/// Removes the `<name>-<pid>` directories of launchers that were killed during a build.
fn remove_stale(base: &Path) {
    for entry in std::fs::read_dir(base).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let pid = name.to_str().and_then(|n| n.rsplit_once('-')?.1.parse::<u32>().ok());
        if pid.is_some_and(|pid| !Path::new(&format!("/proc/{pid}")).exists()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// New empty directory under `~/.cache`. `/tmp` is often a small tmpfs, and a Wine prefix
/// alone takes several hundred megabytes.
pub fn scratch_dir(name: &str) -> Result<PathBuf, String> {
    let base = dirs::cache_dir()
        .ok_or("Could not resolve the cache directory")?
        .join("noexcuse-launcher");
    remove_stale(&base);
    let dir = base.join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_leftovers_of_dead_launchers_are_removed() {
        let dir = std::env::temp_dir().join(format!("noexcuse_stale_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let running = format!("wine-{}", std::process::id());
        // Above the kernel's limit, so no process can have it.
        for name in ["sr-shaders-4194305", &running, "other"] {
            fs::create_dir_all(dir.join(name).join("sub")).unwrap();
        }
        remove_stale(&dir);
        assert!(!dir.join("sr-shaders-4194305").exists());
        assert!(dir.join(&running).exists() && dir.join("other").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sr_uses_only_proton_builds_that_report_the_gpu_family() {
        let dir = std::env::temp_dir().join(format!("noexcuse_proton_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let build = |name: &str, win32u: &str| {
            let files = dir.join(name).join("files");
            for (path, content) in [
                ("bin/wine".to_string(), ""),
                (format!("{VKD3D_DIR}/d3d12core.dll"), ""),
                ("lib/wine/x86_64-unix/win32u.so".to_string(), win32u),
            ] {
                let p = files.join(path);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, content).unwrap();
            }
            files
        };
        let dirs = [dir.join("missing"), dir.clone()];

        let valve = build("Proton - Experimental", "\0KMTQAITYPE\0");
        assert!(find_amd_proton_in(&dirs).is_err());
        assert_eq!(proton_builds_in(&dirs), [valve]);

        let ge = build("GE-Proton", "\0KMTQAITYPE_UMDRIVERPRIVATE\0");
        assert_eq!(find_amd_proton_in(&dirs), Ok(ge));
        fs::remove_dir_all(&dir).unwrap();
    }
}
