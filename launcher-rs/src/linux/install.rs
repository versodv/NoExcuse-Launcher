//! Native replacement for the packages' `install_game.ps1`.
//!
//! The file layout in the game folder matches what the scripts produce on Windows, with one
//! difference: the scripts keep the FSR core DLL and shader packs in `%LOCALAPPDATA%`, which
//! under Proton is a separate folder for every game. The mods also look next to their own DLL,
//! so that is where the launcher puts them. A manifest records which files it added.

use super::games;
use super::shaders::{self, FG_PACKS, SR_PACK};
use super::wine::find_amd_proton;
use crate::core::pe::PeFile;
use crate::core::scanner::{
    is_noexcuse_fg_pe, is_noexcuse_sr_pe, join_ci, read_pe_version, PeVersionInfo,
};
use crate::core::updater::{
    build_http_client, ensure_official_sdk_cores, is_official_fsr402_core, is_official_fsr412_core,
    uninstall_standalone_direct, JobUpdate,
};
use crate::gpu::{detect_gpu_info, GpuInfo};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc::UnboundedSender;

type Tx = UnboundedSender<JobUpdate>;

const FG_DLL: &str = "amd_fidelityfx_framegeneration_dx12.dll";
const SR_DLL: &str = "amd_fidelityfx_upscaler_dx12.dll";
const MONO_DLL: &str = "amd_fidelityfx_dx12.dll";
const LOADER_DLL: &str = "amd_fidelityfx_loader_dx12.dll";
const FG_CORE: &str = "fsr402_core.dll";
/// Name under which the SR mod looks for the FSR 4.1.2 core next to itself.
const SR_CORE: &str = "amd_fidelityfx_upscaler_dx12_orig.dll";
const FG_INI: &str = "rdna3_mlfg.ini";
const MANIFEST: &str = ".noexcuse_linux.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mod {
    Fg,
    Sr,
}

impl Mod {
    fn dll(self) -> &'static str {
        match self {
            Mod::Fg => FG_DLL,
            Mod::Sr => SR_DLL,
        }
    }

    fn from_package(pkg_dir: &Path) -> Option<Self> {
        [Mod::Fg, Mod::Sr].into_iter().find(|m| pkg_dir.join(m.dll()).is_file())
    }

    fn is_own_dll(self, path: &Path) -> bool {
        let is_own: fn(&PeVersionInfo) -> bool = match self {
            Mod::Fg => is_noexcuse_fg_pe,
            Mod::Sr => is_noexcuse_sr_pe,
        };
        path.is_file() && is_own(&read_pe_version(path))
    }
}

fn log(tx: &Tx, line: impl Into<String>) {
    let _ = tx.send(JobUpdate::Log(line.into()));
}

fn io_err<'a>(action: &'a str, path: &'a Path) -> impl FnOnce(std::io::Error) -> String + 'a {
    move |e| format!("Failed to {action} {}: {e}", path.display())
}

/// Runs an install or uninstall for whichever mod `pkg_dir` contains.
pub async fn run(
    pkg_dir: &Path,
    game_dir: &Path,
    uninstall: bool,
    legacy_monolithic: bool,
    tx: &Tx,
) -> Result<(), String> {
    let kind = Mod::from_package(pkg_dir)
        .ok_or_else(|| format!("No NoExcuse DLL found in {}", pkg_dir.display()))?;
    if uninstall {
        return uninstall_standalone_direct(game_dir, kind == Mod::Fg, kind == Mod::Sr, tx).await;
    }

    let layout = Layout::detect(game_dir, kind)?;
    // Only the single-DLL layout makes the SR mod ignore a core placed next to it.
    let prefix_cache = if kind == Mod::Sr && layout == Layout::Monolithic {
        let cache = games::prefix_for_dir(game_dir)
            .and_then(|p| games::local_app_data(&p))
            .ok_or(
                "This game needs its Proton prefix for NoExcuse-SR. Start the game once so that \
                 Proton creates the prefix, close it, then install again.",
            )?
            .join("FSR412_RDNA3_Opt");
        Some(cache)
    } else {
        None
    };

    let gpu = detect_gpu_info();
    let assets = prepare_assets(kind, pkg_dir, game_dir, &gpu, tx).await?;
    match kind {
        Mod::Fg => place_fg(pkg_dir, game_dir, layout, legacy_monolithic, tx)?,
        Mod::Sr => place_sr(pkg_dir, game_dir, layout, tx)?,
    }
    match prefix_cache {
        Some(cache) => {
            fs::create_dir_all(&cache).map_err(io_err("create", &cache))?;
            for (src, name) in &assets {
                let name = if *name == SR_CORE { "fsr412_core.dll" } else { name };
                let dst = cache.join(name);
                fs::copy(src, &dst).map_err(io_err("write", &dst))?;
            }
            log(tx, format!("[OK] FSR 4.1.2 core and shader cache -> {}", cache.display()));
        }
        None => deploy(kind, game_dir, &assets, tx)?,
    }
    log(tx, "[OK] Install finished. Press HOME in-game to open the menu.");
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Modular,
    Monolithic,
    Loader,
}

impl Layout {
    fn detect(dir: &Path, kind: Mod) -> Result<Self, String> {
        let has = |name: &str| join_ci(dir, name).is_file();
        let dll = join_ci(dir, kind.dll());
        // Our FG DLL beside a single-DLL game, with nothing backed up, was added by mistake.
        let misplaced = kind == Mod::Fg
            && has(MONO_DLL)
            && !has(&format!("{FG_DLL}.old"))
            && kind.is_own_dll(&dll);
        if dll.is_file() && !misplaced {
            Ok(Layout::Modular)
        } else if has(MONO_DLL) {
            Ok(Layout::Monolithic)
        } else if has(LOADER_DLL) {
            Ok(Layout::Loader)
        } else if has("ffx_fsr3_x64.dll") {
            Err("This game uses the old FSR 3.0 SDK, which the mod cannot replace directly. \
                 Install it through OptiScaler instead."
                .into())
        } else {
            Err(format!("No FSR 3.1+ DirectX 12 DLL found in {}", dir.display()))
        }
    }
}

/// The FSR core and shader packs a mod needs, as (cached file, name next to the mod's DLL).
type Assets = Vec<(PathBuf, &'static str)>;

/// Downloads or builds what is missing from the shared caches. Touches no game files.
async fn prepare_assets(
    kind: Mod,
    pkg_dir: &Path,
    game_dir: &Path,
    gpu: &GpuInfo,
    tx: &Tx,
) -> Result<Assets, String> {
    if kind == Mod::Sr && !gpu.is_rdna4 {
        if let Err(e) = find_amd_proton() {
            if !shaders::can_build_sr_natively(gpu, pkg_dir) {
                return Err(e); // before a 242 MB download that would be for nothing
            }
            log(
                tx,
                "[WARN] NoExcuse-SR only works in games that run with GE-Proton or Proton-CachyOS, \
                 and neither was found. With other versions the game stays on FSR 3.1.",
            );
        }
    }
    let client = build_http_client();
    let data = dirs::data_local_dir().ok_or("Could not resolve the user data directory")?;
    let (cache, core_name, is_core): (_, _, fn(&Path) -> bool) = match kind {
        Mod::Fg => (data.join("RDNA3-MLFG"), FG_CORE, is_official_fsr402_core),
        Mod::Sr => (data.join("FSR412_RDNA3_Opt"), "fsr412_core.dll", is_official_fsr412_core),
    };
    let core = cache.join(core_name);
    if !is_core(&core) {
        // Newer games already ship the right version; that saves a 242 MB download.
        let dll = kind.dll();
        let shipped = [dll.to_string(), format!("{dll}.old"), dll.replace(".dll", "_orig.dll")]
            .iter()
            .map(|n| join_ci(game_dir, n))
            .find(|p| is_core(p));
        if let Some(shipped) = shipped {
            fs::create_dir_all(&cache).map_err(io_err("create", &cache))?;
            fs::copy(&shipped, &core).map_err(io_err("write", &core))?;
        } else {
            ensure_official_sdk_cores(&client, kind == Mod::Fg, kind == Mod::Sr, tx).await?;
        }
    }

    let mut assets: Assets = vec![(
        core.clone(),
        if kind == Mod::Fg { FG_CORE } else { SR_CORE },
    )];
    if gpu.is_rdna4 {
        return Ok(assets); // runs AMD's own shaders
    }
    match kind {
        Mod::Fg => match shaders::ensure_fg_packs(&client, pkg_dir, &core, &cache, tx).await {
            Ok(()) => assets.extend(FG_PACKS.map(|p| (cache.join(p), p))),
            // RDNA 3 can run AMD's FP8 shaders through vkd3d-proton with a launch option, so the
            // packs are only a fallback there. Older GPUs cannot do without them.
            Err(e) if gpu.is_rdna3() => log(
                tx,
                format!(
                    "[WARN] No fallback shader packs were built. Set the launch options shown in \
                     the game's panel, or frame generation stays on FSR 3.1. Reason: {e}"
                ),
            ),
            Err(e) => return Err(e),
        },
        Mod::Sr => {
            shaders::ensure_sr_pack(&client, pkg_dir, &core, gpu, &cache, tx).await?;
            assets.push((cache.join(SR_PACK), SR_PACK));
        }
    }
    Ok(assets)
}

/// Prepares the core and packs for an OptiScaler plugin and puts them next to each plugin DLL.
#[cfg_attr(test, allow(dead_code))] // Tests stop short of the downloads.
pub async fn deploy_plugin_assets(
    kind: Mod,
    pkg_dir: &Path,
    plugin_dirs: &[&Path],
    tx: &Tx,
) -> Result<(), String> {
    let Some(first) = plugin_dirs.first() else {
        return Ok(());
    };
    let assets = prepare_assets(kind, pkg_dir, first, &detect_gpu_info(), tx).await?;
    for dir in plugin_dirs {
        deploy(kind, dir, &assets, tx)?;
    }
    Ok(())
}

/// Files the launcher added per mod, so that uninstall removes exactly those.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest(BTreeMap<String, Vec<String>>);

impl Manifest {
    fn load(dir: &Path) -> Self {
        fs::read_to_string(dir.join(MANIFEST))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let path = dir.join(MANIFEST);
        if self.0.values().all(Vec::is_empty) {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_err("remove", &path)(e)),
                _ => Ok(()),
            };
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, json).map_err(io_err("write", &path))
    }

    fn files(&mut self, kind: Mod) -> &mut Vec<String> {
        let key = if kind == Mod::Fg { "fg" } else { "sr" };
        self.0.entry(key.to_string()).or_default()
    }
}

fn deploy(kind: Mod, dir: &Path, assets: &Assets, tx: &Tx) -> Result<(), String> {
    let mut manifest = Manifest::load(dir);
    for (src, name) in assets {
        let dst = dir.join(name);
        let ours = manifest.files(kind).iter().any(|f| f == name);
        if *name == SR_CORE && dst.is_file() && !ours {
            // A stock DLL saved under this name by an old installer version. Keep it as the
            // backup, which is what uninstall restores from.
            let old = join_ci(dir, &format!("{SR_DLL}.old"));
            if old.is_file() {
                fs::remove_file(&dst).map_err(io_err("remove", &dst))?;
            } else {
                fs::rename(&dst, &old).map_err(io_err("rename", &dst))?;
            }
        }
        // Recorded before the copy: a half-written file must still be removed later.
        if !ours {
            manifest.files(kind).push(name.to_string());
            manifest.save(dir)?;
        }
        fs::copy(src, &dst).map_err(io_err("write", &dst))?;
        log(tx, format!("  Added {name}"));
    }
    Ok(())
}

/// Removes the cores and shader packs that [`deploy`] added.
pub fn remove_deployed(dir: &Path, fg: bool, sr: bool, tx: &Tx) -> Result<(), String> {
    if !dir.join(MANIFEST).is_file() {
        return Ok(());
    }
    let mut manifest = Manifest::load(dir);
    for (kind, wanted) in [(Mod::Fg, fg), (Mod::Sr, sr)] {
        if !wanted {
            continue;
        }
        for name in std::mem::take(manifest.files(kind)) {
            // The manifest sits in a game folder, so do not trust it with arbitrary paths.
            let known = [FG_CORE, SR_CORE, SR_PACK].contains(&name.as_str())
                || FG_PACKS.contains(&name.as_str());
            let path = dir.join(&name);
            if known && path.is_file() {
                fs::remove_file(&path).map_err(io_err("remove", &path))?;
                log(tx, format!("[REMOVED] {name}"));
            }
        }
    }
    manifest.save(dir)
}

/// Renames `path` to `backup` unless a backup already exists.
fn back_up(path: &Path, backup: &Path, tx: &Tx) -> Result<(), String> {
    if backup.exists() {
        return Ok(());
    }
    fs::rename(path, backup).map_err(io_err("back up", path))?;
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    log(tx, format!("  Backed up {} -> {}", name(path), name(backup)));
    Ok(())
}

fn copy_dll(src: &Path, dst: &Path, tx: &Tx) -> Result<(), String> {
    fs::copy(src, dst).map_err(io_err("write", dst))?;
    log(tx, format!("[OK] Installed {}", dst.display()));
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    s.into()
}

fn place_fg(pkg_dir: &Path, dir: &Path, layout: Layout, legacy: bool, tx: &Tx) -> Result<(), String> {
    let src = pkg_dir.join(FG_DLL);
    let fg = join_ci(dir, FG_DLL);
    match layout {
        Layout::Modular => {
            if !Mod::Fg.is_own_dll(&fg) {
                back_up(&fg, &with_suffix(&fg, ".old"), tx)?;
            }
            copy_dll(&src, &fg, tx)?;
        }
        Layout::Loader => copy_dll(&src, &fg, tx)?,
        Layout::Monolithic => {
            let mono = join_ci(dir, MONO_DLL);
            if Mod::Fg.is_own_dll(&mono) {
                // Early releases replaced this DLL. Put the original back and hook in through
                // a system DLL instead, so the game keeps its own upscaler.
                let original = [with_suffix(&mono, ".old"), join_ci(dir, "amd_fidelityfx_dx12_orig.dll")]
                    .into_iter()
                    .find(|p| p.is_file());
                if let Some(original) = original {
                    fs::rename(&original, &mono).map_err(io_err("restore", &mono))?;
                }
            }
            if legacy || Mod::Fg.is_own_dll(&mono) {
                if !Mod::Fg.is_own_dll(&mono) {
                    back_up(&mono, &with_suffix(&mono, ".old"), tx)?;
                }
                copy_dll(&src, &mono, tx)?;
            } else {
                let (name, occupied) = choose_proxy(dir);
                let proxy = join_ci(dir, name);
                if occupied {
                    // Our DLL loads `<name>_orig.dll` itself, so the other mod keeps working.
                    back_up(&proxy, &join_ci(dir, &name.replace(".dll", "_orig.dll")), tx)?;
                }
                copy_dll(&src, &proxy, tx)?;
            }
        }
    }
    install_fg_ini(&pkg_dir.join(FG_INI), &join_ci(dir, FG_INI), tx)
}

/// Picks the system DLL name to install FG under, and whether another mod already uses it.
/// The game must actually load that DLL, so names it imports come first.
fn choose_proxy(dir: &Path) -> (&'static str, bool) {
    const NAMES: [&str; 3] = ["version.dll", "dxgi.dll", "d3d12.dll"];
    let taken = |name: &str| join_ci(dir, name).is_file();

    if let Some(ours) = NAMES.into_iter().find(|n| Mod::Fg.is_own_dll(&join_ci(dir, n))) {
        return (ours, false);
    }
    let by_exe = main_exe(dir).map(|exe| imports(&exe)).unwrap_or_default();
    if let Some(n) = NAMES.into_iter().find(|n| by_exe.contains(*n) && !taken(n)) {
        return (n, false);
    }
    // Packed executables hide their imports, but the game's own DLLs still show them.
    let by_dll = sibling_imports(dir);
    if let Some(n) = NAMES.into_iter().find(|n| by_dll.contains(*n) && !taken(n)) {
        return (n, false);
    }
    if let Some(n) = NAMES.into_iter().find(|n| by_exe.contains(*n) || by_dll.contains(*n)) {
        return (n, true);
    }
    // Every DirectX 12 game loads these two at run time.
    match ["dxgi.dll", "d3d12.dll", "version.dll"].into_iter().find(|n| !taken(n)) {
        Some(n) => (n, false),
        None => ("dxgi.dll", true),
    }
}

fn imports(path: &Path) -> HashSet<String> {
    PeFile::open(path).map(|mut pe| pe.imported_dlls()).unwrap_or_default()
}

fn files_with_extension(dir: &Path, ext: &str) -> Vec<(String, PathBuf)> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = rd
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_ascii_lowercase(), e.path()))
        .filter(|(name, path)| name.ends_with(ext) && path.is_file())
        .collect();
    files.sort();
    files
}

/// The largest executable that is not a launcher, installer or crash reporter.
fn main_exe(dir: &Path) -> Option<PathBuf> {
    const NOISE: &[&str] = &[
        "crashreport", "unins", "setup", "prereq", "redist", "launcher", "updater", "eac",
        "battleye", "helper", "cef",
    ];
    let exes = files_with_extension(dir, ".exe");
    let size = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let largest = |keep: &dyn Fn(&str) -> bool| {
        exes.iter()
            .filter(|(name, _)| keep(name))
            .max_by_key(|(_, p)| size(p))
            .map(|(_, p)| p.clone())
    };
    largest(&|n| !NOISE.iter().any(|x| n.contains(x))).or_else(|| largest(&|_| true))
}

fn sibling_imports(dir: &Path) -> HashSet<String> {
    const SKIP: &[&str] = &[
        "amd_fidelityfx", "version", "dxgi", "d3d12", "easyanticheat", "beclient", "beservice",
        "vgk", "vgc", "fsr402_core",
    ];
    files_with_extension(dir, ".dll")
        .into_iter()
        .filter(|(name, _)| !SKIP.iter().any(|s| name.starts_with(s)))
        .take(40)
        .flat_map(|(_, p)| imports(&p))
        .collect()
}

fn place_sr(pkg_dir: &Path, dir: &Path, layout: Layout, tx: &Tx) -> Result<(), String> {
    let src = pkg_dir.join(SR_DLL);
    let sr = join_ci(dir, SR_DLL);
    match layout {
        Layout::Modular => {
            let old = with_suffix(&sr, ".old");
            if Mod::Sr.is_own_dll(&old) {
                // A backup of our own DLL would make the mod load itself.
                fs::remove_file(&old).map_err(io_err("remove", &old))?;
            }
            if !Mod::Sr.is_own_dll(&sr) {
                back_up(&sr, &old, tx)?;
            }
            copy_dll(&src, &sr, tx)
        }
        Layout::Loader => copy_dll(&src, &sr, tx),
        Layout::Monolithic => {
            let mono = join_ci(dir, MONO_DLL);
            let old = with_suffix(&mono, ".old");
            if Mod::Fg.is_own_dll(&mono) {
                if !old.is_file() {
                    return Err(format!(
                        "{MONO_DLL} was replaced by an old NoExcuse-FG version and its original \
                         is gone. Verify the game files first, then install again."
                    ));
                }
            } else if !Mod::Sr.is_own_dll(&mono) {
                back_up(&mono, &old, tx)?;
            }
            copy_dll(&src, &mono, tx)
        }
    }
}

fn install_fg_ini(template: &Path, dst: &Path, tx: &Tx) -> Result<(), String> {
    let Ok(template_text) = fs::read(template) else {
        return Ok(());
    };
    let template_text = String::from_utf8_lossy(&template_text);
    let current = fs::read(dst).ok();
    let merged = match &current {
        Some(c) => match merge_ini(&template_text, &String::from_utf8_lossy(c)) {
            Some(m) => m,
            None => return Ok(()),
        },
        None => template_text.into_owned(),
    };
    if current.is_some() {
        let bak = with_suffix(dst, ".bak");
        fs::copy(dst, &bak).map_err(io_err("write", &bak))?;
        log(tx, format!("  Updated {FG_INI} (previous version kept as {FG_INI}.bak)"));
    }
    fs::write(dst, merged).map_err(io_err("write", dst))
}

fn ini_pair(line: &str) -> Option<(&str, &str)> {
    let t = line.trim();
    if t.starts_with([';', '#', '[']) {
        return None;
    }
    let (k, v) = t.split_once('=')?;
    Some((k.trim(), v.trim())).filter(|(k, _)| !k.is_empty())
}

/// Carries settings from `current` over to a newer `template`. Returns `None` when `current`
/// is up to date. After a schema change only personal preferences survive, because old engine
/// settings can break the new version.
fn merge_ini(template: &str, current: &str) -> Option<String> {
    const PERSONAL: &[&str] = &[
        "menukey", "fpscounterkey", "fpscounter", "overlaytheme", "manualvrrhz", "dfgtargetfps",
    ];
    let map = |text: &str| -> BTreeMap<String, String> {
        text.trim_start_matches('\u{feff}')
            .lines()
            .filter_map(ini_pair)
            .map(|(k, v)| (k.to_ascii_lowercase(), v.to_string()))
            .collect()
    };
    let (new, old) = (map(template), map(current));
    let version = |m: &BTreeMap<String, String>| -> u32 {
        m.get("configversion").and_then(|v| v.parse().ok()).unwrap_or(0)
    };
    let schema_changed = version(&old) < version(&new);
    if !schema_changed && new.keys().all(|k| old.contains_key(k)) {
        return None;
    }
    let keep = |key: &str, value: &str| -> bool {
        if value.is_empty() || key == "configversion" {
            return false;
        }
        // Version 158 changed the default theme; "fluent" before that was not a choice.
        let old_default_theme =
            key == "overlaytheme" && version(&old) < 158 && matches!(value.to_ascii_lowercase().as_str(), "fluent" | "1");
        !schema_changed || (PERSONAL.contains(&key) && !old_default_theme)
    };
    let mut out = String::new();
    for line in template.trim_start_matches('\u{feff}').lines() {
        let kept = ini_pair(line).and_then(|(k, _)| {
            let low = k.to_ascii_lowercase();
            old.get(&low).filter(|v| keep(&low, v)).map(|v| format!("{k}={v}"))
        });
        out.push_str(kept.as_deref().unwrap_or(line));
        out.push_str("\r\n");
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::pe::testing::fake_pe;
    use tokio::sync::mpsc::unbounded_channel;

    struct Game(PathBuf);

    impl Game {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("noexcuse_install_{}_{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("game")).unwrap();
            fs::create_dir_all(dir.join("pkg")).unwrap();
            let g = Game(dir);
            fs::write(g.pkg().join(FG_DLL), own("NoExcuse-FG")).unwrap();
            fs::write(g.pkg().join(SR_DLL), own("NoExcuse-SR")).unwrap();
            fs::write(g.pkg().join(FG_INI), "[Settings]\r\nConfigVersion=160\r\nMenuKey=Home\r\n").unwrap();
            fs::write(g.pkg().join("core"), b"CORE").unwrap();
            fs::write(g.pkg().join("pack"), b"PACK").unwrap();
            g
        }
        fn pkg(&self) -> PathBuf {
            self.0.join("pkg")
        }
        fn dir(&self) -> PathBuf {
            self.0.join("game")
        }
        fn add(&self, name: &str, data: &[u8]) {
            fs::write(self.dir().join(name), data).unwrap();
        }
        fn read(&self, name: &str) -> Vec<u8> {
            fs::read(self.dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
        }
        /// Everything in the game folder, to prove that uninstall restores it exactly.
        fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
            fs::read_dir(self.dir())
                .unwrap()
                .flatten()
                .map(|e| (e.file_name().into_string().unwrap(), fs::read(e.path()).unwrap()))
                .collect()
        }
        fn install(&self, kind: Mod, legacy: bool) -> Result<(), String> {
            let (tx, _rx) = unbounded_channel();
            let layout = Layout::detect(&self.dir(), kind)?;
            let core = self.pkg().join("core");
            let pack = self.pkg().join("pack");
            match kind {
                Mod::Fg => {
                    place_fg(&self.pkg(), &self.dir(), layout, legacy, &tx)?;
                    deploy(kind, &self.dir(), &vec![(core, FG_CORE), (pack, FG_PACKS[0])], &tx)
                }
                Mod::Sr => {
                    place_sr(&self.pkg(), &self.dir(), layout, &tx)?;
                    if layout != Layout::Monolithic {
                        deploy(kind, &self.dir(), &vec![(core, SR_CORE), (pack, SR_PACK)], &tx)?;
                    }
                    Ok(())
                }
            }
        }
        async fn uninstall(&self, kind: Mod) {
            let (tx, _rx) = unbounded_channel();
            uninstall_standalone_direct(&self.dir(), kind == Mod::Fg, kind == Mod::Sr, &tx)
                .await
                .unwrap();
        }
    }

    impl Drop for Game {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn own(product: &str) -> Vec<u8> {
        fake_pe(&[("ProductName", product), ("ProductVersion", "9.9.9")], &[], 0)
    }
    fn stock(version: &str) -> Vec<u8> {
        fake_pe(&[("ProductName", "AMD FidelityFX"), ("FileVersion", version)], &[], 0)
    }
    fn exe(imports: &[&str]) -> Vec<u8> {
        fake_pe(&[], imports, 0)
    }

    /// Uninstall keeps the config, as it does on Windows.
    fn without_ini(mut files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
        files.remove(FG_INI);
        files
    }

    #[tokio::test]
    async fn modular_game_round_trip_with_both_mods() {
        let g = Game::new("modular");
        // Mixed case, as many games ship it.
        g.add("AMD_FidelityFX_FrameGeneration_DX12.dll", &stock("4.0.1.2740"));
        g.add(SR_DLL, &stock("4.1.1.2740"));
        let before = g.snapshot();

        g.install(Mod::Fg, false).unwrap();
        g.install(Mod::Sr, false).unwrap();
        assert_eq!(g.read("AMD_FidelityFX_FrameGeneration_DX12.dll"), own("NoExcuse-FG"));
        assert_eq!(g.read("AMD_FidelityFX_FrameGeneration_DX12.dll.old"), stock("4.0.1.2740"));
        assert!(!g.dir().join(FG_DLL).exists(), "must not add a second spelling");
        assert_eq!(g.read(SR_DLL), own("NoExcuse-SR"));
        assert_eq!(g.read(SR_CORE), b"CORE");
        assert_eq!(g.read(FG_CORE), b"CORE");

        // Installing again must not back up our own DLL.
        g.install(Mod::Fg, false).unwrap();
        g.install(Mod::Sr, false).unwrap();
        assert_eq!(g.read(&format!("{SR_DLL}.old")), stock("4.1.1.2740"));

        // Removing one mod leaves the other complete.
        g.uninstall(Mod::Sr).await;
        assert_eq!(g.read(SR_DLL), stock("4.1.1.2740"));
        assert!(!g.dir().join(SR_CORE).exists());
        assert_eq!(g.read(FG_CORE), b"CORE");
        g.uninstall(Mod::Fg).await;
        assert_eq!(without_ini(g.snapshot()), before);
    }

    #[tokio::test]
    async fn loader_game_round_trip_leaves_nothing_behind() {
        let g = Game::new("loader");
        g.add(LOADER_DLL, &stock("1.0"));
        let before = g.snapshot();
        g.install(Mod::Fg, false).unwrap();
        g.install(Mod::Sr, false).unwrap();
        assert_eq!(g.read(SR_CORE), b"CORE");
        g.uninstall(Mod::Fg).await;
        g.uninstall(Mod::Sr).await;
        assert_eq!(without_ini(g.snapshot()), before);
    }

    #[tokio::test]
    async fn monolithic_game_keeps_its_fsr_dll_and_uses_an_imported_proxy() {
        let g = Game::new("mono");
        g.add(MONO_DLL, &stock("3.1"));
        g.add("Game.exe", &exe(&["KERNEL32.dll", "dxgi.dll"]));
        let before = g.snapshot();
        g.install(Mod::Fg, false).unwrap();
        assert_eq!(g.read("dxgi.dll"), own("NoExcuse-FG"));
        assert_eq!(g.read(MONO_DLL), stock("3.1"));

        // SR replaces the FSR DLL, and FG keeps using its proxy.
        g.install(Mod::Sr, false).unwrap();
        g.install(Mod::Fg, false).unwrap();
        assert_eq!(g.read(MONO_DLL), own("NoExcuse-SR"));
        assert_eq!(g.read(&format!("{MONO_DLL}.old")), stock("3.1"));

        g.uninstall(Mod::Fg).await;
        g.uninstall(Mod::Sr).await;
        assert_eq!(without_ini(g.snapshot()), before);
    }

    #[tokio::test]
    async fn occupied_proxy_is_chain_loaded_and_restored() {
        let g = Game::new("chain");
        g.add(MONO_DLL, &stock("3.1"));
        g.add("Game.exe", &exe(&["dxgi.dll"]));
        g.add("DXGI.dll", b"MZ reshade");
        let before = g.snapshot();
        g.install(Mod::Fg, false).unwrap();
        assert_eq!(g.read("DXGI.dll"), own("NoExcuse-FG"));
        assert_eq!(g.read("dxgi_orig.dll"), b"MZ reshade");
        g.uninstall(Mod::Fg).await;
        assert_eq!(without_ini(g.snapshot()), before);
    }

    #[test]
    fn proxy_choice_order() {
        let g = Game::new("proxy");
        g.add("Game.exe", &exe(&["version.dll", "dxgi.dll"]));
        g.add("GameLauncher.exe", &fake_pe(&[], &["d3d12.dll"], 1 << 20));
        assert_eq!(choose_proxy(&g.dir()), ("version.dll", false));
        g.add("version.dll", b"other mod");
        assert_eq!(choose_proxy(&g.dir()), ("dxgi.dll", false));
        // Packed executable: use what the game's DLLs import.
        g.add("Game.exe", &exe(&[]));
        g.add("engine.dll", &exe(&["d3d12.dll"]));
        assert_eq!(choose_proxy(&g.dir()), ("d3d12.dll", false));
        // Nothing to go by.
        fs::remove_file(g.dir().join("engine.dll")).unwrap();
        assert_eq!(choose_proxy(&g.dir()), ("dxgi.dll", false));
        // An existing install keeps its name.
        g.add("d3d12.dll", &own("NoExcuse-FG"));
        assert_eq!(choose_proxy(&g.dir()), ("d3d12.dll", false));
    }

    #[tokio::test]
    async fn legacy_monolithic_mode_and_migration_away_from_it() {
        let g = Game::new("legacy");
        g.add(MONO_DLL, &stock("3.1"));
        let before = g.snapshot();
        g.install(Mod::Fg, true).unwrap();
        assert_eq!(g.read(MONO_DLL), own("NoExcuse-FG"));
        // A normal install afterwards restores the game's DLL first.
        g.install(Mod::Fg, false).unwrap();
        assert_eq!(g.read(MONO_DLL), stock("3.1"));
        assert_eq!(g.read("dxgi.dll"), own("NoExcuse-FG"));
        g.uninstall(Mod::Fg).await;
        assert_eq!(without_ini(g.snapshot()), before);
    }

    #[test]
    fn unsupported_folders_are_rejected_before_any_change() {
        let g = Game::new("unsupported");
        assert!(g.install(Mod::Fg, false).unwrap_err().contains("No FSR 3.1+"));
        g.add("ffx_fsr3_x64.dll", b"MZ");
        assert!(g.install(Mod::Sr, false).unwrap_err().contains("OptiScaler"));
        assert_eq!(g.snapshot().len(), 1);
        // SR over an old FG wrapper whose original is lost
        g.add(MONO_DLL, &own("NoExcuse-FG"));
        assert!(g.install(Mod::Sr, false).unwrap_err().contains("Verify the game files"));
        assert_eq!(g.read(MONO_DLL), own("NoExcuse-FG"));
    }

    #[tokio::test]
    async fn stock_dll_saved_as_orig_becomes_the_backup() {
        let g = Game::new("orig");
        g.add(SR_DLL, &own("NoExcuse-SR"));
        g.add(SR_CORE, &stock("4.1.1.2740"));
        g.install(Mod::Sr, false).unwrap();
        assert_eq!(g.read(SR_CORE), b"CORE");
        g.uninstall(Mod::Sr).await;
        assert_eq!(g.read(SR_DLL), stock("4.1.1.2740"));
        assert!(!g.dir().join(SR_CORE).exists());
    }

    #[test]
    fn manifest_cannot_remove_foreign_files() {
        let g = Game::new("manifest");
        g.add("save.dat", b"x");
        fs::write(g.0.join("outside"), b"x").unwrap();
        g.add(MANIFEST, br#"{"fg": ["save.dat", "../outside", "fsr402_core.dll"]}"#);
        g.add(FG_CORE, b"CORE");
        let (tx, _rx) = unbounded_channel();
        remove_deployed(&g.dir(), true, true, &tx).unwrap();
        assert!(g.0.join("outside").exists());
        assert_eq!(g.snapshot().into_keys().collect::<Vec<_>>(), ["save.dat"]);
    }

    #[test]
    fn ini_merge_rules() {
        let template = "; NoExcuse\r\n[Settings]\r\nConfigVersion=160\r\nFrameGenMode=AUTO\r\nMenuKey=Home\r\nOverlayTheme=vice\r\nNewKey=1\r\n";
        // Older schema: personal preferences only, and the old default theme is dropped.
        let old = "[Settings]\nConfigVersion=157\nFrameGenMode=4\nMenuKey=F1\nOverlayTheme=Fluent\n";
        let m = merge_ini(template, old).unwrap();
        assert!(m.contains("ConfigVersion=160\r\n") && m.contains("FrameGenMode=AUTO\r\n"));
        assert!(m.contains("MenuKey=F1\r\n") && m.contains("OverlayTheme=vice\r\n"));
        assert!(m.starts_with("; NoExcuse\r\n"));
        // From 158 on, "fluent" was the user's choice.
        assert!(merge_ini(template, &old.replace("157", "159")).unwrap().contains("OverlayTheme=Fluent\r\n"));
        // Same schema with a missing key: every setting is kept.
        let same = "[Settings]\nConfigVersion=160\nFrameGenMode=4\nMenuKey=F1\nOverlayTheme=ocean\n";
        let m = merge_ini(template, same).unwrap();
        assert!(m.contains("FrameGenMode=4\r\n") && m.contains("NewKey=1\r\n"));
        // Nothing to do.
        assert_eq!(merge_ini(template, &format!("{same}NewKey=0\n")), None);
    }
}
