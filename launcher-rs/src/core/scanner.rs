use crate::core::ini_editor::{load_game_configs, FgConfig, SrConfig};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DllDirCandidate {
    pub path: String,
    pub layout: String,
    pub has_real_exe: bool,
    pub kind_rank: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(Default))]
pub struct GameEntry {
    pub id: String,
    pub name: String,
    pub source: String,
    pub root_dir: String,
    pub dll_dir: String,
    pub exe_path: String,
    pub steam_app_id: String,
    pub layout: String, // "modular", "monolithic", "loader", "optiscaler", "optiscaler_v09", "dlssg_only", "manual_unready", "none"
    pub has_fg_dll: bool,
    pub has_sr_dll: bool,
    pub has_mono_dll: bool,
    pub has_loader_dll: bool,
    #[serde(default)]
    pub has_dlssg_dll: bool,
    #[serde(default)]
    pub has_upscaler_input: bool,
    #[serde(default)]
    pub upscaler_inputs: Vec<String>,
    pub has_fg_backup: bool,
    pub has_sr_backup: bool,
    pub has_mono_backup: bool,
    pub fg_installed: bool,
    pub sr_installed: bool,
    pub sr_is_monolithic: bool,
    pub fg_is_monolithic: bool,
    pub fg_proxy_dll: String,
    pub fg_version: String,
    pub sr_version: String,
    pub stock_fg_ver: String,
    pub stock_sr_ver: String,
    pub sr_abi_version: i32,
    pub fg_supports_abi_v1: bool,
    pub abi_status: String,
    #[serde(default)]
    pub has_optiscaler: bool,
    /// "v10_ready", "v10_uninstalled", "legacy_v09", or "none"
    #[serde(default)]
    pub optiscaler_status: String,
    /// Detected OptiScaler host proxy filename (e.g. "dxgi.dll", "winmm.dll", "OptiScaler.dll")
    #[serde(default)]
    pub optiscaler_proxy_dll: String,
    /// True when OptiScaler v10 was bootstrapped & managed by NoExcuse Launcher
    #[serde(default)]
    pub optiscaler_managed: bool,
    #[serde(default)]
    pub opti_fg_installed: bool,
    #[serde(default)]
    pub opti_fg_version: String,
    #[serde(default)]
    pub opti_sr_installed: bool,
    #[serde(default)]
    pub opti_sr_version: String,
    #[serde(default)]
    pub candidate_dll_dirs: Vec<DllDirCandidate>,
    #[serde(default)]
    pub dll_dir_ambiguous: bool,
    #[serde(default)]
    pub is_manual: bool,
    pub cover_path: Option<PathBuf>,
    pub hero_path: Option<PathBuf>,
    pub fg_config: FgConfig,
    pub sr_config: SrConfig,
    pub anti_cheat_detected: bool,
    pub anti_cheat_vendors: Vec<String>,
    pub anti_cheat_matches: Vec<String>,
    #[serde(default)]
    pub mod_integrity_issues: Vec<String>,
}

impl GameEntry {
    /// Returns true if this game's target directory is unambiguous (or explicitly confirmed by the user)
    /// AND its detected layout supports safe one-click installation for the chosen mode.
    pub fn is_target_confirmed(&self, confirmed_dll_dir: Option<&str>) -> bool {
        if !self.dll_dir_ambiguous {
            return true;
        }
        match confirmed_dll_dir {
            Some(c) if !c.trim().is_empty() => normalize_slashes(c).eq_ignore_ascii_case(&self.dll_dir),
            _ => false,
        }
    }

    pub fn can_auto_install(&self, opti_mode: bool, confirmed_dll_dir: Option<&str>) -> bool {
        if !self.is_target_confirmed(confirmed_dll_dir) {
            return false;
        }
        if opti_mode {
            self.has_optiscaler && self.optiscaler_status == "v10_ready"
        } else {
            matches!(self.layout.as_str(), "modular" | "monolithic" | "loader")
        }
    }

    /// Directory where OptiScaler v10 host proxy (`dxgi.dll` / `winmm.dll` / ...) and `OptiScaler/`
    /// should live: prefers the real game `.exe` directory (`exe_dir`), falling back to `dll_dir`.
    pub fn optiscaler_target_dir(&self) -> PathBuf {
        if !self.exe_path.trim().is_empty() {
            let exe = Path::new(&self.exe_path);
            if let Some(parent) = exe.parent() {
                if !is_excluded_path(parent) && parent.is_dir() {
                    return parent.to_path_buf();
                }
            }
        }
        PathBuf::from(&self.dll_dir)
    }

    /// Active OptiScaler directory for an already-installed OptiScaler instance (prefers `dll_dir`
    /// if `OptiScaler/` lives there, otherwise `optiscaler_target_dir()`).
    pub fn optiscaler_active_dir(&self) -> PathBuf {
        let d = PathBuf::from(&self.dll_dir);
        if !is_excluded_path(&d) && d.join("OptiScaler").is_dir() {
            return d;
        }
        self.optiscaler_target_dir()
    }

    /// True when the game has NO native FSR 3.1+ (modular/monolithic/loader) and NO OptiScaler yet,
    /// its target folder is confirmed, and it has a supported upscaler or FG input (DLSS, DLSS-G,
    /// XeSS, FSR 2/3) that OptiScaler v10 can hook cleanly.
    pub fn can_bootstrap_optiscaler(&self, confirmed_dll_dir: Option<&str>) -> bool {
        if self.has_optiscaler || self.optiscaler_status != "none" {
            return false;
        }
        if matches!(self.layout.as_str(), "modular" | "monolithic" | "loader") {
            return false;
        }
        if !self.is_target_confirmed(confirmed_dll_dir) {
            return false;
        }
        self.has_upscaler_input || self.has_dlssg_dll
    }

    /// True when the game already supports native FSR 3.1+ (Standalone) and has no OptiScaler yet,
    /// allowing an optional "+ OptiScaler v10" button on the right for users who prefer OptiScaler.
    pub fn can_optional_optiscaler(&self, confirmed_dll_dir: Option<&str>) -> bool {
        if self.has_optiscaler || self.optiscaler_status != "none" {
            return false;
        }
        if !matches!(self.layout.as_str(), "modular" | "monolithic" | "loader") {
            return false;
        }
        self.is_target_confirmed(confirmed_dll_dir)
    }

    /// Preferred `[FrameGen] FGInput` value for OptiScaler v10:
    /// - `"dlssg"` when the game ships DLSS-G / Streamline (best hudless + in-game toggle support)
    /// - `"fsrfg"` when the game has native FSR 3.1 FG without DLSS-G
    /// - `"upscaler"` when only an upscaler input (DLSS/XeSS/FSR2) is present
    pub fn preferred_optiscaler_fg_input(&self) -> &'static str {
        if self.has_dlssg_dll || self.upscaler_inputs.iter().any(|x| x == "DLSS-G") {
            "dlssg"
        } else if self.has_fg_dll || self.has_mono_dll || self.has_loader_dll {
            "fsrfg"
        } else {
            "upscaler"
        }
    }
}

pub fn classify_upscaler_dll(lower_name: &str) -> Option<&'static str> {
    match lower_name {
        "nvngx_dlss.dll" | "nvngx_dlssd.dll" => Some("DLSS"),
        "nvngx_dlssg.dll" | "sl.dlss_g.dll" => Some("DLSS-G"),
        "libxess.dll" | "libxess_dx11.dll" => Some("XeSS"),
        "amd_fidelityfx_vk.dll" => Some("FSR"),
        _ if lower_name.ends_with(".dll") && lower_name.starts_with("ffx_fsr2") => Some("FSR 2"),
        _ if lower_name.ends_with(".dll") && lower_name.starts_with("ffx_fsr3") => Some("FSR 3"),
        _ => None,
    }
}

fn detect_upscaler_inputs_in_dir(dir: &Path, out: &mut Vec<String>) {
    if is_excluded_path(dir) || !dir.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let nm = e
            .file_name()
            .to_string_lossy()
            .to_ascii_lowercase();
        if let Some(tag) = classify_upscaler_dll(&nm) {
            if !out.iter().any(|x| x == tag) {
                out.push(tag.to_string());
            }
        }
    }
}

/// Strict path exclusion guard: never traverse user backup/document folders.
pub fn is_excluded_path(path: &Path) -> bool {
    for comp in path.components() {
        if let Component::Normal(os) = comp {
            let s = os.to_string_lossy().to_ascii_lowercase();
            // Splitting on `\` keeps Windows-style paths (e.g. from an imported profile) guarded
            // on Linux, where `Path` does not treat a backslash as a separator.
            if s.split('\\').any(|part| {
                matches!(part, "yedek" | "belgeler" | "$recycle.bin" | "system volume information")
            }) {
                return true;
            }
        }
    }
    false
}

fn normalize_windows_path(s: &str) -> String {
    let mut out = s.replace('/', "\\");
    while out.len() > 3 && out.ends_with('\\') {
        out.pop();
    }
    out
}

/// Canonical text form of a native path, used as the key for games and folders.
#[cfg(windows)]
pub fn normalize_slashes(s: &str) -> String {
    normalize_windows_path(s)
}

/// Canonical text form of a native path, used as the key for games and folders.
/// A backslash is an ordinary filename character here, so only trailing slashes go.
#[cfg(not(windows))]
pub fn normalize_slashes(s: &str) -> String {
    match s.trim_end_matches('/') {
        "" if !s.is_empty() => "/".to_string(),
        trimmed => trimmed.to_string(),
    }
}

/// `dir.join(name)`, but on Linux it returns the existing entry whose name matches
/// ignoring ASCII case. Windows games ship `AMD_FidelityFX_DX12.dll` as often as the
/// lowercase spelling, and Wine treats both as the same file.
pub fn join_ci(dir: &Path, name: &str) -> PathBuf {
    let exact = dir.join(name);
    #[cfg(not(windows))]
    if !exact.exists() {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                    return e.path();
                }
            }
        }
    }
    exact
}

pub fn fnv1a64_hex(input: &str) -> String {
    let mut hash: u64 = 14695981039346656037;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    format!("{hash:016x}")
}

pub fn compare_semver(a: &str, b: &str) -> i32 {
    fn split_parts(s: &str) -> (Vec<u32>, Option<&str>) {
        let cleaned = s.trim().trim_start_matches(['v', 'V']);
        let no_build = cleaned.split('+').next().unwrap_or(cleaned);
        let (core, pre) = match no_build.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p)),
            Some((c, _)) => (c, None),
            None => (no_build, None),
        };
        let nums = core
            .split('.')
            .filter_map(|part| {
                let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse::<u32>().ok()
            })
            .collect();
        (nums, pre)
    }

    let (va, pre_a) = split_parts(a);
    let (vb, pre_b) = split_parts(b);
    let len = va.len().max(vb.len()).max(4);
    for i in 0..len {
        let na = *va.get(i).unwrap_or(&0);
        let nb = *vb.get(i).unwrap_or(&0);
        if na != nb {
            return if na > nb { 1 } else { -1 };
        }
    }

    match (pre_a, pre_b) {
        (None, None) => 0,
        (None, Some(_)) => 1,  // stable > pre-release
        (Some(_), None) => -1, // pre-release < stable
        (Some(pa), Some(pb)) => {
            let ida: Vec<&str> = pa.split('.').collect();
            let idb: Vec<&str> = pb.split('.').collect();
            for (xa, xb) in ida.iter().zip(idb.iter()) {
                let a_num = !xa.is_empty() && xa.bytes().all(|c| c.is_ascii_digit());
                let b_num = !xb.is_empty() && xb.bytes().all(|c| c.is_ascii_digit());
                let ord = match (a_num, b_num) {
                    (true, true) => {
                        match (xa.parse::<u128>(), xb.parse::<u128>()) {
                            (Ok(na), Ok(nb)) => na.cmp(&nb),
                            _ => xa.cmp(xb),
                        }
                    }
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    (false, false) => xa.cmp(xb),
                };
                if ord != std::cmp::Ordering::Equal {
                    return if ord == std::cmp::Ordering::Greater {
                        1
                    } else {
                        -1
                    };
                }
            }
            match ida.len().cmp(&idb.len()) {
                std::cmp::Ordering::Greater => 1,
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
            }
        }
    }
}

fn is_noisy_subdir(leaf: &str) -> bool {
    let l = leaf.to_ascii_lowercase();
    const SKIP: &[&str] = &[
        "movies", "video", "videos", "audio", "sound", "sounds", "music", "localization",
        "locales", "crashreporter", "crashreport", "redengineerrorreporter", "shadercache",
        "shaders", "temp", "tmp", "logs", "screenshots", "save", "saves", "redist",
        "_commonredist", "directx", "vcredist", "dotnet", "mods", "archive", "paks",
        "textures", "meshes", "r6", "red4ext", "bonus", "soundtrack",
        "artbook", "support", "installers", "__installer", "backup", "backups", "original",
        "originals", "noexcuse", "node_modules", ".git", "build", "yedek", "belgeler",
    ];
    if SKIP.contains(&l.as_str()) {
        return true;
    }
    l.starts_with("_disabled")
        || l.starts_with("disabled_")
        || l.starts_with("disabled-")
        || l.starts_with("_original")
        || l.contains("_disabled_")
}

pub fn clean_title_for_search(raw: &str) -> String {
    let mut s = raw.replace(['_', '.'], " ");
    const NOISE: &[&str] = &[
        "Benchmark Tool",
        "Benchmark",
        "Definitive Edition",
        "Game of the Year Edition",
        "Complete Edition",
        "Enhanced Edition",
        "Director's Cut",
        "Deluxe Edition",
        "Remastered",
        "Digital Deluxe",
        "GOTY",
        "x64",
        "dx12",
        "bin64",
    ];
    for n in NOISE {
        let sl = s.to_ascii_lowercase();
        let nl = n.to_ascii_lowercase();
        if let Some(pos) = sl.find(&nl) {
            s.replace_range(pos..pos + nl.len(), "");
        }
    }
    if !s.contains(' ') && s.len() > 5 {
        let chars: Vec<char> = s.chars().collect();
        let mut spaced = String::with_capacity(s.len() + 8);
        for i in 0..chars.len() {
            if i > 0 && chars[i].is_uppercase() && chars[i - 1].is_lowercase() {
                spaced.push(' ');
            }
            if i > 0 && chars[i].is_ascii_digit() && !chars[i - 1].is_ascii_digit() {
                spaced.push(' ');
            }
            spaced.push(chars[i]);
        }
        s = spaced;
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Default)]
pub struct PeVersionInfo {
    pub product_name: String,
    pub product_version: String,
    pub file_version: String,
    pub file_description: String,
    pub original_filename: String,
}

#[cfg(windows)]
pub fn read_pe_version(path: &Path) -> PeVersionInfo {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut handle = 0u32;
        let sz = GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle);
        if sz == 0 {
            return PeVersionInfo::default();
        }
        let mut buf = vec![0u8; sz as usize];
        if GetFileVersionInfoW(wide.as_ptr(), 0, sz, buf.as_mut_ptr() as *mut _) == 0 {
            return PeVersionInfo::default();
        }

        let trans_q: Vec<u16> = "\\VarFileInfo\\Translation\0".encode_utf16().collect();
        let mut lp: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let mut lang_cp = "040904B0".to_string();
        if VerQueryValueW(buf.as_ptr() as *const _, trans_q.as_ptr(), &mut lp, &mut len) != 0
            && !lp.is_null()
            && len >= 4
        {
            let pair = std::slice::from_raw_parts(lp as *const u16, 2);
            lang_cp = format!("{:04X}{:04X}", pair[0], pair[1]);
        }

        let query_str = |field: &str| -> String {
            for lcp in [lang_cp.as_str(), "040904B0", "040904E4", "000004B0"] {
                let q: Vec<u16> = format!("\\StringFileInfo\\{lcp}\\{field}\0")
                    .encode_utf16()
                    .collect();
                let mut p: *mut std::ffi::c_void = std::ptr::null_mut();
                let mut l = 0u32;
                if VerQueryValueW(buf.as_ptr() as *const _, q.as_ptr(), &mut p, &mut l) != 0
                    && !p.is_null()
                    && l > 0
                {
                    let slice = std::slice::from_raw_parts(p as *const u16, l as usize);
                    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                    let s = String::from_utf16_lossy(&slice[..end]).trim().to_string();
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
            String::new()
        };

        PeVersionInfo {
            product_name: query_str("ProductName"),
            product_version: query_str("ProductVersion"),
            file_version: query_str("FileVersion"),
            file_description: query_str("FileDescription"),
            original_filename: query_str("OriginalFilename"),
        }
    }
}

#[cfg(not(windows))]
pub fn read_pe_version(path: &Path) -> PeVersionInfo {
    crate::core::pe::PeFile::open(path)
        .and_then(|mut pe| pe.version_info())
        .unwrap_or_default()
}

pub fn is_noexcuse_fg_pe(vi: &PeVersionInfo) -> bool {
    let pn = vi.product_name.to_ascii_lowercase();
    let fd = vi.file_description.to_ascii_lowercase();
    pn.contains("noexcuse-fg")
        || (pn.contains("noexcuse") && !pn.contains("noexcuse-sr"))
        || fd.contains("ml frame generation")
}

pub fn is_noexcuse_sr_pe(vi: &PeVersionInfo) -> bool {
    let pn = vi.product_name.to_ascii_lowercase();
    let fd = vi.file_description.to_ascii_lowercase();
    pn.contains("noexcuse-sr") || fd.contains("noexcuse-sr")
}

pub fn is_optiscaler_pe(vi: &PeVersionInfo) -> bool {
    let of = vi.original_filename.to_ascii_lowercase();
    let pn = vi.product_name.to_ascii_lowercase();
    let fd = vi.file_description.to_ascii_lowercase();
    of.contains("optiscaler") || pn.contains("optiscaler") || fd.contains("optiscaler")
}

fn detect_optiscaler_in_dir(dll_dir: &Path) -> (bool, String, String) {
    let exists = |p: &Path| !is_excluded_path(p) && p.is_file();
    let opti_dir = join_ci(dll_dir, "OptiScaler");
    let opti_custom_dir = join_ci(&opti_dir, "custom");
    let has_opti_dir = !is_excluded_path(&opti_dir) && opti_dir.is_dir();
    let has_opti_custom = !is_excluded_path(&opti_custom_dir) && opti_custom_dir.is_dir();
    let has_opti_ini = exists(&join_ci(dll_dir, "OptiScaler.ini"));
    let has_unrenamed_dll = exists(&join_ci(dll_dir, "OptiScaler.dll"));

    let mut proxy_dll = String::new();
    for cand in [
        "dxgi.dll",
        "winmm.dll",
        "version.dll",
        "dbghelp.dll",
        "d3d12.dll",
        "wininet.dll",
        "winhttp.dll",
        "OptiScaler.asi",
    ] {
        let cp = join_ci(dll_dir, cand);
        if exists(&cp) {
            if cand.eq_ignore_ascii_case("OptiScaler.asi") {
                proxy_dll = cand.to_string();
                break;
            }
            let vi = read_pe_version(&cp);
            if is_optiscaler_pe(&vi) {
                proxy_dll = cand.to_string();
                break;
            }
        }
    }

    if has_opti_custom || (has_opti_dir && (has_opti_ini || !proxy_dll.is_empty() || has_unrenamed_dll)) {
        if !proxy_dll.is_empty() {
            (true, "v10_ready".to_string(), proxy_dll)
        } else if has_unrenamed_dll {
            (true, "v10_uninstalled".to_string(), "OptiScaler.dll".to_string())
        } else {
            // OptiScaler v10 directory exists (e.g. custom folder or Wine/ASI loader)
            (true, "v10_ready".to_string(), String::new())
        }
    } else if has_opti_ini && (!proxy_dll.is_empty() || has_unrenamed_dll) {
        let host = if !proxy_dll.is_empty() {
            proxy_dll
        } else {
            "OptiScaler.dll".to_string()
        };
        (false, "legacy_v09".to_string(), host)
    } else {
        (false, "none".to_string(), String::new())
    }
}

fn pe_export_names(path: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    let Ok(data) = fs::read(path) else {
        return names;
    };
    if data.len() < 0x100 || &data[0..2] != b"MZ" {
        return names;
    }
    let read_u16 = |off: usize| -> Option<u16> {
        Some(u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?))
    };
    let read_u32 = |off: usize| -> Option<u32> {
        Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
    };

    let Some(pe_off) = read_u32(0x3C).map(|v| v as usize) else {
        return names;
    };
    if data.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return names;
    }
    let Some(num_sections) = read_u16(pe_off + 6).map(|v| v as usize) else {
        return names;
    };
    let Some(opt_size) = read_u16(pe_off + 20).map(|v| v as usize) else {
        return names;
    };
    let opt_off = pe_off + 24;
    let Some(magic) = read_u16(opt_off) else {
        return names;
    };
    let export_dir_off = match magic {
        0x20B => opt_off + 112,
        0x10B => opt_off + 96,
        _ => return names,
    };
    let Some(exp_rva) = read_u32(export_dir_off) else {
        return names;
    };
    if exp_rva == 0 {
        return names;
    }

    let sec_table = opt_off + opt_size;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let s = sec_table + i * 40;
        if let (Some(vsize), Some(vaddr), Some(rsize), Some(rptr)) = (
            read_u32(s + 8),
            read_u32(s + 12),
            read_u32(s + 16),
            read_u32(s + 20),
        ) {
            sections.push((vaddr, vsize.max(rsize), rptr));
        }
    }
    let rva_to_off = |rva: u32| -> Option<usize> {
        for &(va, sz, rp) in &sections {
            if rva >= va && rva < va.saturating_add(sz) {
                return Some((rp + (rva - va)) as usize);
            }
        }
        None
    };

    let Some(exp_off) = rva_to_off(exp_rva) else {
        return names;
    };
    let Some(num_names) = read_u32(exp_off + 24) else {
        return names;
    };
    let Some(names_rva) = read_u32(exp_off + 32) else {
        return names;
    };
    let Some(names_off) = rva_to_off(names_rva) else {
        return names;
    };

    for i in 0..num_names.min(4096) as usize {
        if let Some(nrva) = read_u32(names_off + i * 4) {
            if let Some(noff) = rva_to_off(nrva) {
                if let Some(slice) = data.get(noff..) {
                    if let Some(end) = slice.iter().position(|&b| b == 0) {
                        if let Ok(s) = std::str::from_utf8(&slice[..end.min(128)]) {
                            names.insert(s.to_string());
                        }
                    }
                }
            }
        }
    }
    names
}

fn find_best_game_exe(root_dir: &Path, dll_dir: &Path) -> String {
    let is_junk = |nm: &str, allow_launcher: bool| -> bool {
        if nm == "gamelaunchhelper.exe" {
            return false;
        }
        for pat in [
            "unins",
            "crash",
            "report",
            "setup",
            "helper",
            "redist",
            "dxweb",
            "transpiler",
            "unitycrash",
            "vcredist",
            "updater",
            "cefprocess",
            "easyanticheat",
            "beservice",
        ] {
            if nm.contains(pat) {
                return true;
            }
        }
        !allow_launcher && nm.contains("launcher")
    };

    let pick_from_dir = |dir: &Path, allow_launcher: bool| -> Option<PathBuf> {
        if is_excluded_path(dir) || !dir.is_dir() {
            return None;
        }
        let vodka_gui = dir.join("vodka-launcher.exe");
        if vodka_gui.is_file() {
            return Some(vodka_gui);
        }
        let mut best: Option<(u64, PathBuf)> = None;
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext != "exe" {
                    continue;
                }
                let nm = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if is_junk(&nm, allow_launcher) {
                    continue;
                }
                let sz = e.metadata().map(|m| m.len()).unwrap_or(0);
                let score = sz + if nm.contains("shipping") { 1u64 << 40 } else { 0 };
                if best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true) {
                    best = Some((score, p));
                }
            }
        }
        best.map(|(_, p)| p)
    };

    let mut search_root = root_dir.to_path_buf();
    if search_root
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("fsr"))
        .unwrap_or(false)
    {
        if let Some(parent) = search_root.parent() {
            search_root = parent.to_path_buf();
        }
    }
    if !is_excluded_path(&search_root) {
        let vodka_gui = search_root.join("vodka-launcher.exe");
        if vodka_gui.is_file() {
            return vodka_gui.to_string_lossy().to_string();
        }
    }

    if let Some(p) = pick_from_dir(dll_dir, false) {
        return p.to_string_lossy().to_string();
    }
    if dll_dir != search_root {
        if let Some(p) = pick_from_dir(&search_root, false) {
            return p.to_string_lossy().to_string();
        }
    }

    if !is_excluded_path(&search_root) && search_root.is_dir() {
        let mut q = VecDeque::from([(search_root.clone(), 0usize)]);
        let mut visited = 0usize;
        let mut best: Option<(u64, PathBuf)> = None;
        while let Some((cur, depth)) = q.pop_front() {
            if visited >= 900 || is_excluded_path(&cur) {
                continue;
            }
            visited += 1;
            if let Ok(rd) = fs::read_dir(&cur) {
                for e in rd.flatten() {
                    let ft = match e.file_type() {
                        Ok(t) => t,
                        Err(_) => continue,
                    };
                    if ft.is_symlink() {
                        continue;
                    }
                    let p = e.path();
                    if ft.is_dir() {
                        if depth < 4 {
                            let leaf = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                            if !is_noisy_subdir(leaf) {
                                q.push_back((p, depth + 1));
                            }
                        }
                    } else if ft.is_file() {
                        let ext = p
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if ext != "exe" {
                            continue;
                        }
                        let nm = p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if is_junk(&nm, false) {
                            continue;
                        }
                        let sz = e.metadata().map(|m| m.len()).unwrap_or(0);
                        let score = sz + if nm.contains("shipping") { 1u64 << 40 } else { 0 };
                        if best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true) {
                            best = Some((score, p));
                        }
                    }
                }
            }
        }
        if let Some((_, p)) = best {
            return p.to_string_lossy().to_string();
        }
    }

    if let Some(p) = pick_from_dir(&search_root, true) {
        return p.to_string_lossy().to_string();
    }
    if let Some(p) = pick_from_dir(dll_dir, true) {
        return p.to_string_lossy().to_string();
    }
    String::new()
}

fn scan_anticheat(root_dir: &Path, dll_dir: &Path) -> (bool, Vec<String>, Vec<String>) {
    let mut vendors = Vec::new();
    let mut vendor_seen = HashSet::new();
    let mut matches = Vec::new();
    let mut match_seen = HashSet::new();

    let mut add_match = |vendor: &str, full: &Path| {
        if vendor_seen.insert(vendor.to_string()) {
            vendors.push(vendor.to_string());
        }
        if matches.len() >= 10 {
            return;
        }
        let rel = full
            .strip_prefix(root_dir)
            .map(|r| normalize_slashes(&r.to_string_lossy()))
            .unwrap_or_else(|_| normalize_slashes(&full.to_string_lossy()));
        let key = rel.to_ascii_lowercase();
        if match_seen.insert(key) {
            matches.push(rel);
        }
    };

    let mut scan_bfs = |base: &Path, max_depth: usize| {
        if is_excluded_path(base) || !base.is_dir() {
            return;
        }
        let mut q = VecDeque::from([(base.to_path_buf(), 0usize)]);
        let mut visited_dirs = HashSet::new();
        visited_dirs.insert(normalize_slashes(&base.to_string_lossy()).to_ascii_lowercase());
        let mut count = 0usize;

        while let Some((cur, depth)) = q.pop_front() {
            if count >= 2000 || is_excluded_path(&cur) {
                continue;
            }
            count += 1;
            let Ok(rd) = fs::read_dir(&cur) else {
                continue;
            };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let full = e.path();
                let nm = full
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();

                if ft.is_dir() {
                    if nm == "easyanticheat" || nm == "easyanticheat_eos" {
                        add_match("Easy Anti-Cheat", &full);
                    } else if nm == "battleye" {
                        add_match("BattlEye", &full);
                    } else if nm == "gameguard" {
                        add_match("GameGuard", &full);
                    }
                    if depth < max_depth && !is_noisy_subdir(&nm) {
                        let k = normalize_slashes(&full.to_string_lossy()).to_ascii_lowercase();
                        if visited_dirs.insert(k) {
                            q.push_back((full, depth + 1));
                        }
                    }
                } else if ft.is_file() {
                    if nm == "start_protected_game.exe"
                        || (nm.starts_with("easyanticheat")
                            && (nm.ends_with(".exe") || nm.ends_with(".dll") || nm.ends_with(".sys")))
                    {
                        add_match("Easy Anti-Cheat", &full);
                    } else if (nm.starts_with("beservice") && nm.ends_with(".exe"))
                        || (nm.starts_with("beclient") && nm.ends_with(".dll"))
                        || nm == "bedaisy.sys"
                    {
                        add_match("BattlEye", &full);
                    } else if (nm.starts_with("vgk")
                        && (nm.ends_with(".sys") || nm.ends_with(".exe") || nm.ends_with(".dll")))
                        || nm == "vgc.exe"
                        || nm == "vgtray.exe"
                    {
                        add_match("Riot Vanguard", &full);
                    } else if nm.starts_with("eaanticheat")
                        && (nm.ends_with(".exe") || nm.ends_with(".dll"))
                    {
                        add_match("EA Anticheat", &full);
                    } else if nm == "randgrid.sys" || nm.starts_with("atvi-randgrid") {
                        add_match("RICOCHET", &full);
                    } else if nm.starts_with("gamemon") && nm.ends_with(".des") {
                        add_match("GameGuard", &full);
                    } else if nm == "x3.xem" {
                        add_match("XIGNCODE3", &full);
                    } else if nm.starts_with("denuvo-anti-cheat") {
                        add_match("Denuvo Anti-Cheat", &full);
                    } else if nm == "ace-base.sys"
                        || (nm.starts_with("sguard")
                            && (nm.ends_with(".exe") || nm.ends_with(".dll") || nm.ends_with(".sys")))
                    {
                        add_match("ACE", &full);
                    }
                }
            }
        }
    };

    scan_bfs(root_dir, 4);
    if !dll_dir.starts_with(root_dir) {
        scan_bfs(dll_dir, 1);
    }

    let detected = !matches.is_empty();
    (detected, vendors, matches)
}

fn is_real_game_exe_name(nm: &str) -> bool {
    if !nm.ends_with(".exe") {
        return false;
    }
    if nm == "gamelaunchhelper.exe" {
        return true;
    }
    for pat in [
        "unins",
        "crash",
        "report",
        "setup",
        "helper",
        "redist",
        "dxweb",
        "transpiler",
        "unitycrash",
        "vcredist",
        "updater",
        "cefprocess",
        "easyanticheat",
        "beservice",
    ] {
        if nm.contains(pat) {
            return false;
        }
    }
    true
}

fn is_priority_binary_subdir(leaf: &str) -> bool {
    let l = leaf.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "binaries"
            | "win64"
            | "bin"
            | "x64"
            | "x86_64"
            | "content"
            | "engine"
            | "plugins"
            | "thirdparty"
            | "retail"
            | "pc"
            | "game"
    )
}

fn is_system_junction_name(leaf: &str) -> bool {
    let l = leaf.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "windows"
            | "programdata"
            | "appdata"
            | "users"
            | "program files"
            | "program files (x86)"
            | "system32"
            | "syswow64"
    )
}

/// Safely resolves a directory entry (including NTFS junctions/symlinks) while enforcing
/// strict excluded-path checks and canonical-path cycle protection.
fn resolve_safe_subdir(
    path: &Path,
    is_symlink: bool,
    visited_canonical: &mut HashSet<String>,
) -> Option<PathBuf> {
    if is_excluded_path(path) {
        return None;
    }
    if is_symlink {
        let leaf = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if is_system_junction_name(leaf) {
            return None;
        }
        let Ok(canon) = fs::canonicalize(path) else {
            return None;
        };
        if is_excluded_path(&canon) || !canon.is_dir() {
            return None;
        }
        let key = normalize_slashes(&canon.to_string_lossy()).to_ascii_lowercase();
        if !visited_canonical.insert(key) {
            return None;
        }
        Some(path.to_path_buf())
    } else {
        let key = normalize_slashes(&path.to_string_lossy()).to_ascii_lowercase();
        if !visited_canonical.insert(key) {
            return None;
        }
        Some(path.to_path_buf())
    }
}

/// Scans a game directory up to `max_depth` (prioritizing known binary/UE5 plugin subdirs)
/// and returns all candidate DLL/OptiScaler/DLSSG directories sorted best-first, plus whether
/// the top match is ambiguous (multiple conflicting installable directories).
pub fn find_dll_candidates_recursive(
    root: &Path,
    max_depth: usize,
) -> (Vec<DllDirCandidate>, bool) {
    if is_excluded_path(root) || !root.is_dir() {
        return (Vec::new(), false);
    }
    if let Ok(canon) = fs::canonicalize(root) {
        if is_excluded_path(&canon) {
            return (Vec::new(), false);
        }
    }

    let mut q = VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut visited_canonical = HashSet::new();
    visited_canonical.insert(normalize_slashes(&root.to_string_lossy()).to_ascii_lowercase());
    if let Ok(canon) = fs::canonicalize(root) {
        visited_canonical.insert(normalize_slashes(&canon.to_string_lossy()).to_ascii_lowercase());
    }

    let mut scored: Vec<((u8, u8, usize), DllDirCandidate)> = Vec::new();
    let mut visited = 0usize;
    const MAX_VISITED: usize = 6000;

    while let Some((cur, depth)) = q.pop_front() {
        if visited >= MAX_VISITED || is_excluded_path(&cur) {
            continue;
        }
        visited += 1;
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };

        let (
            mut has_fg,
            mut has_sr,
            mut has_mono,
            mut has_loader,
            mut has_dlssg,
            mut has_upscaler,
            mut has_opti_ini,
            mut has_opti_dll,
            mut has_opti_dir,
            mut has_opti_custom,
            mut has_real_exe,
        ) = (false, false, false, false, false, false, false, false, false, false, false);

        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else {
                continue;
            };
            let p = e.path();
            let nm = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            if ft.is_file() {
                match nm.as_str() {
                    "amd_fidelityfx_framegeneration_dx12.dll" => has_fg = true,
                    "amd_fidelityfx_upscaler_dx12.dll" => has_sr = true,
                    "amd_fidelityfx_dx12.dll" => has_mono = true,
                    "amd_fidelityfx_loader_dx12.dll" => has_loader = true,
                    "nvngx_dlssg.dll" | "sl.dlss_g.dll" => {
                        has_dlssg = true;
                        has_upscaler = true;
                    }
                    "optiscaler.ini" => has_opti_ini = true,
                    "optiscaler.dll" | "optiscaler.asi" => has_opti_dll = true,
                    _ => {
                        if !has_upscaler && classify_upscaler_dll(&nm).is_some() {
                            has_upscaler = true;
                        }
                        if !has_real_exe && is_real_game_exe_name(&nm) {
                            has_real_exe = true;
                        }
                    }
                }
            } else if ft.is_dir() || (ft.is_symlink() && p.is_dir()) {
                if nm == "optiscaler" {
                    has_opti_dir = true;
                    let cdir = p.join("custom");
                    if !is_excluded_path(&cdir) && cdir.is_dir() {
                        has_opti_custom = true;
                    }
                } else if depth < max_depth && !is_noisy_subdir(&nm) {
                    if let Some(next_dir) =
                        resolve_safe_subdir(&p, ft.is_symlink(), &mut visited_canonical)
                    {
                        if is_priority_binary_subdir(&nm) {
                            q.push_front((next_dir, depth + 1));
                        } else {
                            q.push_back((next_dir, depth + 1));
                        }
                    }
                }
            }
        }

        let has_opti_v10 = has_opti_custom || (has_opti_dir && (has_opti_ini || has_opti_dll));
        let has_opti_v09 = !has_opti_v10
            && has_opti_ini
            && (has_opti_dll || {
                let (_, st, _) = detect_optiscaler_in_dir(&cur);
                st == "legacy_v09"
            });

        let (kind_rank, layout): (u8, &str) = if has_fg || has_sr {
            (5, "modular")
        } else if has_mono {
            (4, "monolithic")
        } else if has_loader {
            (3, "loader")
        } else if has_opti_v10 {
            (2, "optiscaler")
        } else if has_opti_v09 {
            (1, "optiscaler_v09")
        } else if has_dlssg {
            (1, "dlssg_only")
        } else if has_upscaler {
            (1, "upscaler_input")
        } else {
            (0, "none")
        };

        if kind_rank > 0 {
            let exe_rank: u8 = if has_real_exe { 1 } else { 0 };
            let depth_inv = max_depth.saturating_sub(depth);
            let score = (exe_rank, kind_rank, depth_inv);
            scored.push((
                score,
                DllDirCandidate {
                    path: normalize_slashes(&cur.to_string_lossy()),
                    layout: layout.to_string(),
                    has_real_exe,
                    kind_rank,
                },
            ));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));

    let candidates: Vec<DllDirCandidate> = scored.into_iter().map(|(_, c)| c).collect();

    // Determine ambiguity across installable candidates (kind_rank >= 2: FSR 3.1+ or OptiScaler v10).
    // A single installable candidate, or a single candidate sitting directly next to a real game .exe,
    // is considered unambiguous. Multiple competing installable directories at the same exe tier
    // (or multiple non-exe plugin directories) are flagged ambiguous so the user confirms before installing.
    let installable: Vec<&DllDirCandidate> =
        candidates.iter().filter(|c| c.kind_rank >= 2).collect();
    let ambiguous = if installable.len() <= 1 {
        false
    } else {
        let exe_installable_count = installable.iter().filter(|c| c.has_real_exe).count();
        if exe_installable_count == 1 {
            false
        } else {
            true
        }
    };

    (candidates, ambiguous)
}

#[cfg(test)]
fn find_ffx_dll_dir_recursive(root: &Path, max_depth: usize) -> Option<PathBuf> {
    let (cands, _) = find_dll_candidates_recursive(root, max_depth);
    cands.into_iter().next().map(|c| PathBuf::from(c.path))
}

pub fn inspect_game(
    id: String,
    name: String,
    source: String,
    root_dir: &Path,
    dll_dir: &Path,
    steam_app_id: String,
    covers_dir: &Path,
    steam_libs: &[PathBuf],
    candidate_dll_dirs: Vec<DllDirCandidate>,
    dll_dir_ambiguous: bool,
    is_manual: bool,
) -> GameEntry {
    let p_fg = join_ci(dll_dir, "amd_fidelityfx_framegeneration_dx12.dll");
    let p_fg_old = join_ci(dll_dir, "amd_fidelityfx_framegeneration_dx12.dll.old");
    let p_fg_orig = join_ci(dll_dir, "amd_fidelityfx_framegeneration_dx12_orig.dll");
    let p_fg_bak = join_ci(dll_dir, "amd_fidelityfx_framegeneration_dx12.dll.bak");
    let p_sr = join_ci(dll_dir, "amd_fidelityfx_upscaler_dx12.dll");
    let p_sr_old = join_ci(dll_dir, "amd_fidelityfx_upscaler_dx12.dll.old");
    let p_sr_orig = join_ci(dll_dir, "amd_fidelityfx_upscaler_dx12_orig.dll");
    let p_sr_bak = join_ci(dll_dir, "amd_fidelityfx_upscaler_dx12.dll.bak");
    let p_mo = join_ci(dll_dir, "amd_fidelityfx_dx12.dll");
    let p_mo_old = join_ci(dll_dir, "amd_fidelityfx_dx12.dll.old");
    let p_mo_orig = join_ci(dll_dir, "amd_fidelityfx_dx12_orig.dll");
    let p_mo_bak = join_ci(dll_dir, "amd_fidelityfx_dx12.dll.bak");
    let p_ld = join_ci(dll_dir, "amd_fidelityfx_loader_dx12.dll");
    let p_dlssg_1 = join_ci(dll_dir, "nvngx_dlssg.dll");
    let p_dlssg_2 = join_ci(dll_dir, "sl.dlss_g.dll");

    let exists = |p: &Path| !is_excluded_path(p) && p.is_file();

    let has_fg_dll = exists(&p_fg);
    let has_sr_dll = exists(&p_sr);
    let has_mono_dll = exists(&p_mo);
    let has_loader_dll = exists(&p_ld);
    let has_dlssg_dll = exists(&p_dlssg_1) || exists(&p_dlssg_2);
    let has_fg_backup = exists(&p_fg_old) || exists(&p_fg_orig) || exists(&p_fg_bak);
    let has_sr_backup = exists(&p_sr_old) || exists(&p_sr_orig) || exists(&p_sr_bak);
    let has_mono_backup = exists(&p_mo_old) || exists(&p_mo_orig) || exists(&p_mo_bak);

    let exe_path = find_best_game_exe(root_dir, dll_dir);
    let exe_dir = if !exe_path.is_empty() {
        Path::new(&exe_path)
            .parent()
            .filter(|p| !is_excluded_path(p) && p.is_dir())
            .map(|p| p.to_path_buf())
    } else {
        None
    };

    let (mut has_optiscaler, mut optiscaler_status, mut optiscaler_proxy_dll) =
        detect_optiscaler_in_dir(dll_dir);
    let mut opti_base_dir = dll_dir.to_path_buf();
    if optiscaler_status == "none" {
        if let Some(ref ed) = exe_dir {
            if !normalize_slashes(&ed.to_string_lossy())
                .eq_ignore_ascii_case(&normalize_slashes(&dll_dir.to_string_lossy()))
            {
                let (ho, os, op) = detect_optiscaler_in_dir(ed);
                if os != "none" {
                    has_optiscaler = ho;
                    optiscaler_status = os;
                    optiscaler_proxy_dll = op;
                    opti_base_dir = ed.clone();
                }
            }
        }
    }
    let opti_dir = join_ci(&opti_base_dir, "OptiScaler");
    let opti_custom_dir = join_ci(&opti_dir, "custom");
    let optiscaler_managed = has_optiscaler
        && exists(&opti_dir.join(".noexcuse_optiscaler_manifest.json"));

    let mut upscaler_inputs = Vec::new();
    detect_upscaler_inputs_in_dir(dll_dir, &mut upscaler_inputs);
    if let Some(ref ed) = exe_dir {
        if !normalize_slashes(&ed.to_string_lossy())
            .eq_ignore_ascii_case(&normalize_slashes(&dll_dir.to_string_lossy()))
        {
            detect_upscaler_inputs_in_dir(ed, &mut upscaler_inputs);
        }
    }
    if has_fg_dll || has_sr_dll || has_mono_dll || has_loader_dll {
        if !upscaler_inputs.iter().any(|x| x == "FSR 3.1") {
            upscaler_inputs.push("FSR 3.1".to_string());
        }
    }
    let has_upscaler_input = !upscaler_inputs.is_empty();

    let layout = if has_fg_dll || has_sr_dll {
        "modular"
    } else if has_mono_dll {
        "monolithic"
    } else if has_loader_dll {
        "loader"
    } else if has_optiscaler {
        "optiscaler"
    } else if optiscaler_status == "legacy_v09" {
        "optiscaler_v09"
    } else if has_dlssg_dll {
        "dlssg_only"
    } else if has_upscaler_input {
        "upscaler_input"
    } else if is_manual {
        "manual_unready"
    } else {
        "none"
    }
    .to_string();

    let is_noexcuse_fg = is_noexcuse_fg_pe;
    let is_noexcuse_sr = is_noexcuse_sr_pe;

    let mut fg_installed = false;
    let mut sr_installed = false;
    let mut sr_is_monolithic = false;
    let mut fg_is_monolithic = false;
    let mut fg_proxy_dll = String::new();
    let mut fg_version = String::new();
    let mut sr_version = String::new();
    let mut stock_fg_ver = String::new();
    let mut stock_sr_ver = String::new();

    if has_fg_dll {
        let vi = read_pe_version(&p_fg);
        if is_noexcuse_fg(&vi) {
            fg_installed = true;
            fg_version = vi.product_version;
        } else {
            stock_fg_ver = if !vi.file_version.is_empty() {
                vi.file_version
            } else {
                vi.product_version
            };
        }
    }
    if has_sr_dll {
        let vi = read_pe_version(&p_sr);
        if is_noexcuse_sr(&vi) {
            sr_installed = true;
            sr_version = vi.product_version;
        } else {
            stock_sr_ver = if !vi.file_version.is_empty() {
                vi.file_version
            } else {
                vi.product_version
            };
        }
    }
    if has_mono_dll {
        let vi = read_pe_version(&p_mo);
        if is_noexcuse_sr(&vi) {
            sr_installed = true;
            sr_is_monolithic = true;
            sr_version = vi.product_version;
        } else if is_noexcuse_fg(&vi) {
            fg_installed = true;
            fg_is_monolithic = true;
            fg_version = vi.product_version;
        }
    }
    if !fg_installed {
        for zn in ["version.dll", "dxgi.dll", "d3d12.dll"] {
            let zp = join_ci(dll_dir, zn);
            if exists(&zp) {
                let vi = read_pe_version(&zp);
                if is_noexcuse_fg(&vi) {
                    fg_installed = true;
                    fg_is_monolithic = true;
                    fg_proxy_dll = zn.to_string();
                    fg_version = vi.product_version;
                    break;
                }
            }
        }
    }

    if has_fg_backup && stock_fg_ver.is_empty() {
        let bp = if exists(&p_fg_old) {
            &p_fg_old
        } else if exists(&p_fg_orig) {
            &p_fg_orig
        } else {
            &p_fg_bak
        };
        let vi = read_pe_version(bp);
        stock_fg_ver = if !vi.file_version.is_empty() {
            vi.file_version
        } else {
            vi.product_version
        };
    }
    if has_sr_backup && stock_sr_ver.is_empty() {
        let bp = if exists(&p_sr_old) {
            &p_sr_old
        } else if exists(&p_sr_orig) {
            &p_sr_orig
        } else {
            &p_sr_bak
        };
        let vi = read_pe_version(bp);
        stock_sr_ver = if !vi.file_version.is_empty() {
            vi.file_version
        } else {
            vi.product_version
        };
    }

    let mut opti_fg_installed = false;
    let mut opti_fg_version = String::new();
    let mut opti_sr_installed = false;
    let mut opti_sr_version = String::new();
    if has_optiscaler {
        for sub in ["ffx_fg", "dlssg"] {
            let p = opti_custom_dir
                .join("NoExcuse-FG")
                .join(sub)
                .join("amd_fidelityfx_framegeneration_dx12.dll");
            if exists(&p) {
                let vi = read_pe_version(&p);
                if is_noexcuse_fg(&vi) {
                    opti_fg_installed = true;
                    opti_fg_version = vi.product_version;
                    break;
                }
            }
        }
        let p_osr = opti_custom_dir
            .join("NoExcuse-SR")
            .join("ffx")
            .join("amd_fidelityfx_upscaler_dx12.dll");
        if exists(&p_osr) {
            let vi = read_pe_version(&p_osr);
            if is_noexcuse_sr(&vi) {
                opti_sr_installed = true;
                opti_sr_version = vi.product_version;
            }
        }
    }

    let mut sr_abi_version = -1;
    if sr_installed {
        let sr_path = if sr_is_monolithic { &p_mo } else { &p_sr };
        let exps = pe_export_names(sr_path);
        if exps.contains("NoExcuseSR_MenuGetCount")
            && exps.contains("NoExcuseSR_MenuGetRow")
            && exps.contains("NoExcuseSR_MenuAction")
        {
            sr_abi_version = 1;
        } else if exps.contains("NoExcuseSR_GetMode") || exps.contains("NoExcuseSR_GetSharpness") {
            sr_abi_version = 0;
        }
    }
    let fg_supports_abi_v1 =
        fg_installed && !fg_version.is_empty() && compare_semver(&fg_version, "1.5.7.7") >= 0;
    let abi_status = if fg_installed && sr_installed {
        if fg_supports_abi_v1 && sr_abi_version >= 1 {
            "abi_v1"
        } else if fg_supports_abi_v1 {
            "legacy_sr"
        } else if sr_abi_version >= 1 {
            "legacy_fg"
        } else {
            "legacy_both"
        }
    } else if sr_installed && sr_abi_version >= 1 {
        "sr_v1_standalone"
    } else if fg_installed && fg_supports_abi_v1 {
        "fg_v1_ready"
    } else {
        "none"
    }
    .to_string();

    let (anti_cheat_detected, anti_cheat_vendors, anti_cheat_matches) =
        scan_anticheat(root_dir, dll_dir);
    let (fg_config, sr_config) = load_game_configs(dll_dir);

    let (cover_path, hero_path) =
        resolve_local_cover_art(&id, &steam_app_id, covers_dir, steam_libs);

    let mut mod_integrity_issues = Vec::new();
    if has_fg_backup && !fg_installed {
        mod_integrity_issues.push(
            "NoExcuse-FG backup found, but active FG DLL is stock or missing (e.g. after game verify)."
                .to_string(),
        );
    }
    if has_sr_backup && !sr_installed {
        mod_integrity_issues.push(
            "NoExcuse-SR backup found, but active SR DLL is stock or missing (e.g. after game verify)."
                .to_string(),
        );
    }
    if has_mono_backup && !fg_installed && !sr_installed {
        mod_integrity_issues.push(
            "Monolithic FSR backup found, but NoExcuse DLL is missing or overwritten.".to_string(),
        );
    }
    if (opti_fg_installed || opti_sr_installed) && optiscaler_status != "v10_ready" {
        mod_integrity_issues.push(
            "OptiScaler plugin files exist, but OptiScaler host proxy is incomplete or missing."
                .to_string(),
        );
    }

    GameEntry {
        id,
        name,
        source,
        root_dir: normalize_slashes(&root_dir.to_string_lossy()),
        dll_dir: normalize_slashes(&dll_dir.to_string_lossy()),
        exe_path,
        steam_app_id,
        layout,
        has_fg_dll,
        has_sr_dll,
        has_mono_dll,
        has_loader_dll,
        has_dlssg_dll,
        has_upscaler_input,
        upscaler_inputs,
        has_fg_backup,
        has_sr_backup,
        has_mono_backup,
        fg_installed,
        sr_installed,
        sr_is_monolithic,
        fg_is_monolithic,
        fg_proxy_dll,
        fg_version,
        sr_version,
        stock_fg_ver,
        stock_sr_ver,
        sr_abi_version,
        fg_supports_abi_v1,
        abi_status,
        has_optiscaler,
        optiscaler_status,
        optiscaler_proxy_dll,
        optiscaler_managed,
        opti_fg_installed,
        opti_fg_version,
        opti_sr_installed,
        opti_sr_version,
        candidate_dll_dirs,
        dll_dir_ambiguous,
        is_manual,
        cover_path,
        hero_path,
        fg_config,
        sr_config,
        anti_cheat_detected,
        anti_cheat_vendors,
        anti_cheat_matches,
        mod_integrity_issues,
    }
}

pub fn find_local_cover_path(covers_dir: &Path, id: &str, is_hero: bool) -> Option<PathBuf> {
    let custom_prefix = if is_hero {
        format!("custom_hero_{id}")
    } else {
        format!("custom_{id}")
    };
    for ext in ["jpg", "png", "webp", "jpeg"] {
        let p = covers_dir.join(format!("{custom_prefix}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    let prefix = if is_hero {
        format!("hero_{id}")
    } else {
        format!("cover_{id}")
    };
    for ext in ["jpg", "png", "webp", "jpeg"] {
        let p = covers_dir.join(format!("{prefix}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn resolve_local_cover_art(
    id: &str,
    steam_app_id: &str,
    covers_dir: &Path,
    steam_libs: &[PathBuf],
) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut cover = find_local_cover_path(covers_dir, id, false);
    let mut hero = find_local_cover_path(covers_dir, id, true);
    if cover.is_some() {
        return (cover, hero);
    }

    if !steam_app_id.is_empty() {
        for lib in steam_libs {
            let lc = lib.join("appcache").join("librarycache");
            let cands = [
                lc.join(format!("{steam_app_id}_library_600x900.jpg")),
                lc.join(steam_app_id).join("library_600x900.jpg"),
                lc.join(steam_app_id).join("library_600x900_2x.jpg"),
                lc.join(format!("{steam_app_id}_header.jpg")),
                lc.join(steam_app_id).join("header.jpg"),
            ];
            for c in cands {
                if c.is_file() {
                    let dst = covers_dir.join(format!("cover_{id}.jpg"));
                    let _ = fs::create_dir_all(covers_dir);
                    if fs::copy(&c, &dst).is_ok() {
                        cover = Some(dst);
                    } else {
                        cover = Some(c);
                    }
                    break;
                }
            }
            if hero.is_none() {
                let hcands = [
                    lc.join(format!("{steam_app_id}_library_hero.jpg")),
                    lc.join(steam_app_id).join("library_hero.jpg"),
                    lc.join(format!("{steam_app_id}_header.jpg")),
                ];
                for hc in hcands {
                    if hc.is_file() {
                        let dst = covers_dir.join(format!("hero_{id}.jpg"));
                        let _ = fs::create_dir_all(covers_dir);
                        if fs::copy(&hc, &dst).is_ok() {
                            hero = Some(dst);
                        } else {
                            hero = Some(hc);
                        }
                        break;
                    }
                }
            }
            if cover.is_some() {
                break;
            }
        }
    }

    if cover.is_none() && hero.is_some() {
        cover = hero.clone();
    }
    (cover, hero)
}

/// Returns `(drive_root, is_fixed)` for all fixed and removable drives (e.g. external USB SSDs).
/// Removable drives are only scanned for known game library folders (never raw root).
#[cfg(windows)]
fn get_scannable_drives() -> Vec<(PathBuf, bool)> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDriveStringsW};
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    let mut buf = [0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32 - 1, buf.as_mut_ptr()) } as usize;
    let mut drives = Vec::new();
    let mut off = 0;
    while off < len && buf[off] != 0 {
        let end = buf[off..len].iter().position(|&c| c == 0).unwrap_or(0) + off;
        let s = String::from_utf16_lossy(&buf[off..end]);
        let wide_z: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let dtype = unsafe { GetDriveTypeW(wide_z.as_ptr()) };
        if dtype == DRIVE_FIXED {
            drives.push((PathBuf::from(&s), true));
        } else if dtype == DRIVE_REMOVABLE {
            drives.push((PathBuf::from(&s), false));
        }
        off = end + 1;
    }
    drives
}

/// Linux has no drive letters; see [`crate::linux::games::scan_volumes`]. Reported as removable
/// so that only known library folders are scanned, never the root of the home directory.
#[cfg(not(windows))]
fn get_scannable_drives() -> Vec<(PathBuf, bool)> {
    crate::linux::games::scan_volumes()
        .into_iter()
        .map(|p| (p, false))
        .collect()
}

#[cfg(windows)]
fn read_reg_string(
    hkey_root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ,
    };

    let sub_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(hkey_root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut sz = (buf.len() * 2) as u32;
        let rc = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut sz,
        );
        RegCloseKey(hkey);
        if rc == ERROR_SUCCESS && sz >= 2 {
            let n = (sz as usize / 2).min(buf.len());
            let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
            let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

pub fn extract_vdf_values(text: &str, key: &str) -> Vec<String> {
    let mut results = Vec::new();
    let key_pat = format!("\"{}\"", key.to_ascii_lowercase());
    for line in text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(&key_pat) {
            let rest = &trimmed[pos + key_pat.len()..];
            if let Some(q1) = rest.find('"') {
                let after = &rest[q1 + 1..];
                if let Some(q2) = after.find('"') {
                    let raw = &after[..q2];
                    results.push(raw.replace("\\\\", "\\"));
                }
            }
        }
    }
    results
}

pub fn get_steam_libraries() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let mut cand_seen = HashSet::new();
    let mut add_cand = |p: PathBuf| {
        if is_excluded_path(&p) {
            return;
        }
        let norm = normalize_slashes(&p.to_string_lossy());
        let k = norm.to_ascii_lowercase();
        if !k.is_empty() && cand_seen.insert(k) {
            candidates.push(PathBuf::from(norm));
        }
    };

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        for rk in [
            "SOFTWARE\\WOW6432Node\\Valve\\Steam",
            "SOFTWARE\\Valve\\Steam",
        ] {
            if let Some(p) = read_reg_string(HKEY_LOCAL_MACHINE, rk, "InstallPath") {
                add_cand(PathBuf::from(p));
            }
        }
        if let Some(p) = read_reg_string(HKEY_CURRENT_USER, "SOFTWARE\\Valve\\Steam", "SteamPath") {
            add_cand(PathBuf::from(p));
        }
    }

    #[cfg(not(windows))]
    for root in crate::linux::games::steam_roots() {
        add_cand(root);
    }

    for (drive, _) in get_scannable_drives() {
        add_cand(drive.join("Program Files (x86)").join("Steam"));
        add_cand(drive.join("Program Files").join("Steam"));
        add_cand(drive.join("Steam"));
        add_cand(drive.join("SteamLibrary"));
    }

    let mut libs = Vec::new();
    let mut seen = HashSet::new();
    let mut add_lib = |p: PathBuf| {
        if is_excluded_path(&p) {
            return;
        }
        if !p.join("steamapps").is_dir() {
            return;
        }
        // Steam's own folders are symlinked (~/.steam/steam, ~/.steam/root), so the same library
        // is reachable under several names.
        #[cfg(not(windows))]
        let p = fs::canonicalize(&p).unwrap_or(p);
        let norm = normalize_slashes(&p.to_string_lossy());
        let k = norm.to_ascii_lowercase();
        if seen.insert(k) {
            libs.push(PathBuf::from(norm));
        }
    };

    for cand in candidates {
        add_lib(cand.clone());
        for sub in ["steamapps", "config"] {
            if let Ok(vdf) = fs::read_to_string(cand.join(sub).join("libraryfolders.vdf")) {
                for p in extract_vdf_values(&vdf, "path") {
                    add_lib(PathBuf::from(p));
                }
            }
        }
    }
    libs
}

/// Determines whether a user-added folder is itself a single game directory
/// (e.g. `D:\Games\Cyberpunk 2077` or `...\bin\x64`) rather than a multi-game
/// library root (e.g. `D:\MyGames` containing 15 game subdirectories).
pub fn is_single_game_dir(dir: &Path) -> bool {
    if is_excluded_path(dir) || !dir.is_dir() {
        return false;
    }
    // 1. Direct marker at depth 0 (DLL, OptiScaler, or real game .exe) -> definitely a single game dir
    if let Ok(rd) = fs::read_dir(dir) {
        let mut immediate_subdirs: Vec<(String, PathBuf)> = Vec::new();
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else {
                continue;
            };
            let p = e.path();
            let nm = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ft.is_file() {
                if matches!(
                    nm.as_str(),
                    "amd_fidelityfx_framegeneration_dx12.dll"
                        | "amd_fidelityfx_upscaler_dx12.dll"
                        | "amd_fidelityfx_dx12.dll"
                        | "amd_fidelityfx_loader_dx12.dll"
                        | "nvngx_dlssg.dll"
                        | "sl.dlss_g.dll"
                        | "optiscaler.ini"
                        | "optiscaler.dll"
                        | "optiscaler.asi"
                ) || is_real_game_exe_name(&nm)
                {
                    return true;
                }
            } else if ft.is_dir() || (ft.is_symlink() && p.is_dir()) {
                if nm == "optiscaler" {
                    return true;
                }
                if !is_excluded_path(&p) && !is_noisy_subdir(&nm) {
                    immediate_subdirs.push((nm, p));
                }
            }
        }

        // 2. Inspect immediate subdirectories: if >= 2 separate subdirs contain game DLLs,
        //    this is a library root folder (e.g. D:\MyGames), NOT a single game!
        let mut subdirs_with_hits = 0usize;
        let mut single_hit_name = String::new();
        for (nm, subp) in &immediate_subdirs {
            let (cands, _) = find_dll_candidates_recursive(subp, 7);
            if !cands.is_empty() {
                subdirs_with_hits += 1;
                if subdirs_with_hits == 1 {
                    single_hit_name = nm.clone();
                } else {
                    return false;
                }
            }
        }
        if subdirs_with_hits == 1 {
            // If the sole matching child is a known game engine/binary subfolder (e.g. `bin`,
            // `Binaries`, `Content`, `Engine`, `x64`), treat `dir` itself as the single game root.
            // Otherwise (e.g. `D:\MyGames\Cyberpunk 2077`), treat `dir` as a library container so
            // the game gets the proper name "Cyberpunk 2077" instead of "MyGames"!
            return is_priority_binary_subdir(&single_hit_name);
        }
    }
    false
}

/// Counts how many games are discovered inside a newly added custom folder (used for immediate UI feedback).
pub fn count_games_in_custom_folder(folder: &Path) -> usize {
    if is_excluded_path(folder) || !folder.is_dir() {
        return 0;
    }
    if is_single_game_dir(folder) {
        let (cands, _) = find_dll_candidates_recursive(folder, 8);
        return usize::from(!cands.is_empty());
    }
    let mut count = 0usize;
    let mut visited_canon = HashSet::new();
    if let Ok(rd) = fs::read_dir(folder) {
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else {
                continue;
            };
            let p = e.path();
            if !(ft.is_dir() || (ft.is_symlink() && p.is_dir())) {
                continue;
            }
            let leaf = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if is_noisy_subdir(leaf) {
                continue;
            }
            let Some(safe_p) = resolve_safe_subdir(&p, ft.is_symlink(), &mut visited_canon) else {
                continue;
            };
            let (cands, _) = find_dll_candidates_recursive(&safe_p, 8);
            if !cands.is_empty() {
                count += 1;
            }
        }
    }
    count
}

/// `resolve` turns a path from Battle.net's database into one that exists on this machine.
fn discover_battlenet_games(
    program_data: &Path,
    resolve: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let db = program_data.join("Battle.net").join("Agent").join("product.db");
    let Ok(bytes) = fs::read(&db) else {
        return found;
    };
    let mut seen = HashSet::new();
    // Extract printable ASCII/UTF-8 runs that look like Windows drive paths (`X:/...` or `X:\...`)
    let mut i = 0usize;
    while i + 4 < bytes.len() {
        let b0 = bytes[i];
        let b1 = bytes[i + 1];
        let b2 = bytes[i + 2];
        if b0.is_ascii_alphabetic() && b1 == b':' && (b2 == b'/' || b2 == b'\\') {
            let start = i;
            let mut end = i + 3;
            while end < bytes.len() && end - start < 260 {
                let c = bytes[end];
                if c < 0x20 || c == 0x7F || matches!(c, b'"' | b'*' | b'<' | b'>' | b'?' | b'|') {
                    break;
                }
                end += 1;
            }
            if let Ok(raw) = std::str::from_utf8(&bytes[start..end]) {
                let norm = normalize_windows_path(raw.trim());
                let lower = norm.to_ascii_lowercase();
                if !lower.contains("battle.net")
                    && !lower.contains("\\agent")
                    && seen.insert(lower)
                {
                    let Some(p) = resolve(&norm) else {
                        i = end;
                        continue;
                    };
                    if !is_excluded_path(&p) && p.is_dir() {
                        let leaf = p
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Battle.net Game");
                        let pretty = clean_title_for_search(leaf);
                        let title = if pretty.is_empty() {
                            leaf.to_string()
                        } else {
                            pretty
                        };
                        found.push((title, p));
                    }
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    found
}

fn discover_heroic_games() -> Vec<(String, PathBuf)> {
    #[cfg(windows)]
    let config_dirs = dirs::config_dir().map(|d| d.join("heroic"));
    #[cfg(not(windows))]
    let config_dirs = crate::linux::games::heroic_config_dirs();
    config_dirs
        .into_iter()
        .flat_map(|d| discover_heroic_games_in(&d))
        .collect()
}

fn discover_heroic_games_in(heroic: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    if !heroic.is_dir() {
        return found;
    }

    // Legendary (Epic via Heroic): map of app_name -> { install_path, title }
    let leg = heroic
        .join("legendaryConfig")
        .join("legendary")
        .join("installed.json");
    if let Ok(raw) = fs::read_to_string(&leg) {
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&raw) {
            for (_, v) in map {
                if let Some(p) = v.get("install_path").and_then(|x| x.as_str()) {
                    let pb = PathBuf::from(p);
                    if !is_excluded_path(&pb) && pb.is_dir() {
                        let title = v
                            .get("title")
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| {
                                pb.file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("Heroic Game")
                                    .to_string()
                            });
                        found.push((title, pb));
                    }
                }
            }
        }
    }

    // GOG & Nile (Amazon via Heroic): { installed: [ { install_path, appName, title? } ] }
    for store in [
        heroic.join("gog_store"),
        heroic.join("nile_config").join("nile"),
    ] {
        if let Ok(raw) = fs::read_to_string(store.join("installed.json")) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                let arr = val
                    .get("installed")
                    .and_then(|x| x.as_array())
                    .or_else(|| val.as_array());
                if let Some(items) = arr {
                    for item in items {
                        let Some(p) = item
                            .get("install_path")
                            .or_else(|| item.get("path"))
                            .and_then(|x| x.as_str())
                        else {
                            continue;
                        };
                        let pb = PathBuf::from(p);
                        if is_excluded_path(&pb) || !pb.is_dir() {
                            continue;
                        }
                        let title = item
                            .get("title")
                            .and_then(|x| x.as_str())
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| {
                                let leaf = pb
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("Heroic Game");
                                let pretty = clean_title_for_search(leaf);
                                if pretty.is_empty() {
                                    leaf.to_string()
                                } else {
                                    pretty
                                }
                            });
                        found.push((title, pb));
                    }
                }
            }
        }
    }
    found
}

fn discover_playnite_games() -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let Some(roaming) = dirs::config_dir() else {
        return found;
    };
    let games_dir = roaming.join("Playnite").join("library").join("games");
    let Ok(rd) = fs::read_dir(&games_dir) else {
        return found;
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("json"))
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        if val.get("IsInstalled").and_then(|v| v.as_bool()) != Some(true) {
            continue;
        }
        let Some(dir) = val
            .get("InstallDirectory")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            continue;
        };
        let pb = PathBuf::from(dir);
        if is_excluded_path(&pb) || !pb.is_dir() {
            continue;
        }
        let name = val
            .get("Name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                pb.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Playnite Game")
                    .to_string()
            });
        found.push((name, pb));
    }
    found
}

pub fn scan_all_games(
    custom_folders: &[String],
    manual_games: &[String],
    confirmed_dll_dirs: &HashMap<String, String>,
    covers_dir: &Path,
) -> Vec<GameEntry> {
    let mut out = Vec::new();
    let mut seen_roots = HashSet::new();
    let mut seen_dll_dirs = HashSet::new();
    let steam_libs = get_steam_libraries();

    let mut try_add_game = |name: String,
                            source: &str,
                            root: &Path,
                            steam_app_id: String,
                            is_manual: bool| {
        if is_excluded_path(root) || !root.is_dir() {
            return;
        }
        if let Ok(canon) = fs::canonicalize(root) {
            if is_excluded_path(&canon) {
                return;
            }
        }
        let root_norm = normalize_slashes(&root.to_string_lossy());
        let root_key = root_norm.to_ascii_lowercase();
        if seen_roots.contains(&root_key) {
            return;
        }

        let id = fnv1a64_hex(&root_key);
        let (candidates, ambiguous) = find_dll_candidates_recursive(root, 8);

        let dll_dir: PathBuf = if let Some(confirmed) = confirmed_dll_dirs.get(&id) {
            let cp = PathBuf::from(confirmed);
            if !is_excluded_path(&cp) && cp.is_dir() {
                cp
            } else if let Some(first) = candidates.first() {
                PathBuf::from(&first.path)
            } else if is_manual {
                root.to_path_buf()
            } else {
                return;
            }
        } else if let Some(first) = candidates.first() {
            PathBuf::from(&first.path)
        } else if is_manual {
            root.to_path_buf()
        } else {
            return;
        };

        let dll_key = normalize_slashes(&dll_dir.to_string_lossy()).to_ascii_lowercase();
        if !is_manual && seen_dll_dirs.contains(&dll_key) {
            return;
        }
        seen_roots.insert(root_key.clone());
        seen_dll_dirs.insert(dll_key);

        let entry = inspect_game(
            id,
            name,
            source.to_string(),
            root,
            &dll_dir,
            steam_app_id,
            covers_dir,
            &steam_libs,
            candidates,
            ambiguous,
            is_manual,
        );
        out.push(entry);
    };

    // 1. Steam appmanifest_*.acf
    for lib in &steam_libs {
        let steamapps = lib.join("steamapps");
        if let Ok(rd) = fs::read_dir(&steamapps) {
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let fn_l = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !fn_l.starts_with("appmanifest_") || !fn_l.ends_with(".acf") {
                    continue;
                }
                let Ok(acf) = fs::read_to_string(&p) else {
                    continue;
                };
                let app_id = extract_vdf_values(&acf, "appid")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let g_name = extract_vdf_values(&acf, "name")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let i_dir = extract_vdf_values(&acf, "installdir")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                if app_id.is_empty() || g_name.is_empty() || i_dir.is_empty() {
                    continue;
                }
                let gl = g_name.to_ascii_lowercase();
                if gl.contains("steamworks")
                    || gl.contains("proton")
                    || gl.contains("redistributable")
                {
                    continue;
                }
                let root = steamapps.join("common").join(i_dir);
                try_add_game(g_name, "Steam", &root, app_id, false);
            }
        }
    }

    // 2. Epic Games manifests (use %PROGRAMDATA% with C:\ProgramData fallback)
    let program_data = std::env::var("PROGRAMDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("C:\\ProgramData"));
    let epic_dir = program_data
        .join("Epic")
        .join("EpicGamesLauncher")
        .join("Data")
        .join("Manifests");
    if let Ok(rd) = fs::read_dir(&epic_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("item"))
                .unwrap_or(false)
            {
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                        let dname = val
                            .get("DisplayName")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let iloc = val
                            .get("InstallLocation")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if !dname.is_empty() && !iloc.is_empty() {
                            try_add_game(
                                dname.to_string(),
                                "Epic",
                                Path::new(iloc),
                                String::new(),
                                false,
                            );
                        }
                    }
                }
            }
        }
    }

    // 2b. Epic Games Launcher v2 (installations.jsonl)
    if let Some(local_app) = dirs::data_local_dir() {
        let egl2_jsonl = local_app
            .join("com.epicgames.eglv2")
            .join("installations.jsonl");
        if let Ok(raw) = fs::read_to_string(&egl2_jsonl) {
            let mut active: HashMap<String, String> = HashMap::new();
            for line in raw.lines() {
                let t = line.trim();
                if !t.starts_with('{') {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(t) {
                    let Some(inst_id) = val.get("installationId").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if val.get("deleted").and_then(|v| v.as_bool()) == Some(true) {
                        active.remove(inst_id);
                    } else if let Some(dir) = val.get("dir").and_then(|v| v.as_str()) {
                        active.insert(inst_id.to_string(), dir.to_string());
                    }
                }
            }
            for dir in active.into_values() {
                let p = PathBuf::from(&dir);
                let leaf = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Epic Game");
                let title = clean_title_for_search(leaf);
                try_add_game(
                    if title.is_empty() {
                        leaf.to_string()
                    } else {
                        title
                    },
                    "Epic",
                    &p,
                    String::new(),
                    false,
                );
            }
        }
    }

    // 3. GOG / Ubisoft / EA / Rockstar Registry
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::ERROR_SUCCESS;
        use windows_sys::Win32::System::Registry::{
            RegCloseKey, RegEnumKeyW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
        };
        let mut enum_reg_games = |root_keys: &[&str],
                                  name_val: Option<&str>,
                                  path_val: &str,
                                  source: &str| {
            for root_key in root_keys {
                let rk_w: Vec<u16> = root_key.encode_utf16().chain(std::iter::once(0)).collect();
                unsafe {
                    let mut h_root: HKEY = std::ptr::null_mut();
                    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, rk_w.as_ptr(), 0, KEY_READ, &mut h_root)
                        == ERROR_SUCCESS
                    {
                        let mut idx = 0u32;
                        let mut sub = [0u16; 256];
                        while RegEnumKeyW(h_root, idx, sub.as_mut_ptr(), sub.len() as u32)
                            == ERROR_SUCCESS
                        {
                            idx += 1;
                            let end = sub.iter().position(|&c| c == 0).unwrap_or(sub.len());
                            let sub_str = String::from_utf16_lossy(&sub[..end]);
                            let full_sub = format!("{root_key}\\{sub_str}");
                            if let Some(pth) = read_reg_string(HKEY_LOCAL_MACHINE, &full_sub, path_val)
                            {
                                let p = PathBuf::from(&pth);
                                let nm = name_val
                                    .and_then(|nv| read_reg_string(HKEY_LOCAL_MACHINE, &full_sub, nv))
                                    .unwrap_or_else(|| {
                                        let leaf = p
                                            .file_name()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or(&sub_str);
                                        let pretty = clean_title_for_search(leaf);
                                        if pretty.is_empty() {
                                            leaf.to_string()
                                        } else {
                                            pretty
                                        }
                                    });
                                try_add_game(nm, source, &p, String::new(), false);
                            }
                        }
                        RegCloseKey(h_root);
                    }
                }
            }
        };

        enum_reg_games(
            &[
                "SOFTWARE\\WOW6432Node\\GOG.com\\Games",
                "SOFTWARE\\GOG.com\\Games",
            ],
            Some("gameName"),
            "path",
            "GOG",
        );
        enum_reg_games(
            &[
                "SOFTWARE\\WOW6432Node\\Ubisoft\\Launcher\\Installs",
                "SOFTWARE\\Ubisoft\\Launcher\\Installs",
            ],
            None,
            "InstallDir",
            "Ubisoft",
        );
        enum_reg_games(
            &[
                "SOFTWARE\\EA Games",
                "SOFTWARE\\WOW6432Node\\EA Games",
                "SOFTWARE\\Electronic Arts\\EA Games",
                "SOFTWARE\\WOW6432Node\\Electronic Arts\\EA Games",
            ],
            None,
            "Install Dir",
            "EA",
        );
        enum_reg_games(
            &[
                "SOFTWARE\\WOW6432Node\\Rockstar Games",
                "SOFTWARE\\Rockstar Games",
            ],
            None,
            "InstallFolder",
            "Rockstar",
        );
    }

    // 3b. Battle.net, Heroic Games Launcher, and Playnite installed libraries
    for (title, path) in discover_battlenet_games(&program_data, |p| Some(PathBuf::from(p))) {
        try_add_game(title, "Battle.net", &path, String::new(), false);
    }
    // The same launchers running inside Wine prefixes, plus Lutris.
    #[cfg(not(windows))]
    {
        use crate::linux::games;
        for (title, path) in games::discover_epic_games() {
            try_add_game(title, "Epic", &path, String::new(), false);
        }
        for (prefix, data) in games::program_data_dirs() {
            for (title, path) in
                discover_battlenet_games(&data, |p| games::windows_path_to_host(&prefix, p))
            {
                try_add_game(title, "Battle.net", &path, String::new(), false);
            }
        }
        for (title, path) in games::discover_lutris_games() {
            try_add_game(title, "Lutris", &path, String::new(), false);
        }
    }
    for (title, path) in discover_heroic_games() {
        try_add_game(title, "Heroic", &path, String::new(), false);
    }
    for (title, path) in discover_playnite_games() {
        try_add_game(title, "Playnite", &path, String::new(), false);
    }

    // 4. Common game roots across fixed & removable drives + %LOCALAPPDATA% runtimes
    let mut scan_roots: Vec<(PathBuf, &'static str)> = Vec::new();
    for lib in &steam_libs {
        scan_roots.push((lib.join("steamapps").join("common"), "Steam"));
    }
    if let Ok(up) = std::env::var("USERPROFILE") {
        let up_p = PathBuf::from(up);
        scan_roots.push((up_p.join("Epic Games"), "Epic"));
        scan_roots.push((up_p.join("Amazon Games").join("Library"), "Amazon"));
    }
    if let Some(local_app) = dirs::data_local_dir() {
        try_add_game(
            "VODKA".into(),
            "Local",
            &local_app.join("VODKA"),
            String::new(),
            false,
        );
        try_add_game(
            "LARP".into(),
            "Local",
            &local_app.join("LARP"),
            String::new(),
            false,
        );
    }

    let sys_drive = std::env::var("SystemDrive")
        .ok()
        .and_then(|s| s.chars().next())
        .unwrap_or('C')
        .to_ascii_uppercase();

    for (drive, is_fixed) in get_scannable_drives() {
        // Parse Xbox .GamingRoot if present on this drive (custom Xbox Game Pass install root)
        let gr_file = drive.join(".GamingRoot");
        if let Ok(bytes) = fs::read(&gr_file) {
            if bytes.len() > 8 {
                let u16s: Vec<u16> = bytes[8..]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let rel = String::from_utf16_lossy(&u16s)
                    .trim_matches(|c: char| c == '\0' || c == ' ' || c == '\\' || c == '/')
                    .to_string();
                if !rel.is_empty() {
                    #[cfg(not(windows))]
                    let rel = rel.replace('\\', "/"); // NTFS drive shared with Windows
                    let xbox_root = drive.join(rel);
                    if !is_excluded_path(&xbox_root) && xbox_root.is_dir() {
                        scan_roots.push((xbox_root, "Xbox"));
                    }
                }
            }
        }
        scan_roots.push((drive.join("Games"), "Local"));
        scan_roots.push((drive.join("Oyunlar"), "Local"));
        scan_roots.push((drive.join("PC Games"), "Local"));
        scan_roots.push((drive.join("XboxGames"), "Xbox"));
        scan_roots.push((drive.join("Epic Games"), "Epic"));
        scan_roots.push((drive.join("GOG Games"), "GOG"));
        scan_roots.push((drive.join("EA Games"), "EA"));
        scan_roots.push((drive.join("Program Files").join("EA Games"), "EA"));
        // On Windows these are found through launcher manifests and the registry.
        #[cfg(not(windows))]
        {
            scan_roots.push((drive.join("Program Files/Epic Games"), "Epic"));
            scan_roots.push((drive.join("Program Files (x86)/GOG Galaxy/Games"), "GOG"));
            scan_roots.push((drive.join("Program Files/Rockstar Games"), "Rockstar"));
        }
        scan_roots.push((drive.join("Battle.net"), "Battle.net"));
        scan_roots.push((drive.join("Program Files (x86)").join("Battle.net"), "Battle.net"));
        scan_roots.push((drive.join("Amazon Games").join("Library"), "Amazon"));
        scan_roots.push((drive.join("Ubisoft"), "Ubisoft"));
        scan_roots.push((
            drive.join("Program Files (x86)").join("Ubisoft").join("Ubisoft Game Launcher").join("games"),
            "Ubisoft",
        ));
        scan_roots.push((drive.join("Program Files (x86)").join("DODI-Repacks"), "Local"));
        scan_roots.push((drive.join("DODI-Repacks"), "Local"));
        scan_roots.push((drive.join("Program Files (x86)").join("FitGirl Repacks"), "Local"));
        scan_roots.push((drive.join("FitGirl Repacks"), "Local"));

        let d_letter = drive
            .to_string_lossy()
            .chars()
            .next()
            .unwrap_or('C')
            .to_ascii_uppercase();
        if is_fixed && d_letter != sys_drive {
            scan_roots.push((drive.clone(), "Local"));
        } else if is_fixed && d_letter == sys_drive {
            try_add_game(
                "VODKA".into(),
                "Local",
                &drive.join("VODKA"),
                String::new(),
                false,
            );
        }
    }

    let mut visited_root_canon = HashSet::new();
    for (sr_path, src) in scan_roots {
        if is_excluded_path(&sr_path) || !sr_path.is_dir() {
            continue;
        }
        let s_raw = sr_path.to_string_lossy();
        let is_drive_root = s_raw.len() == 3 && s_raw.as_bytes()[1] == b':';
        let Ok(rd) = fs::read_dir(&sr_path) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else {
                continue;
            };
            let p = e.path();
            if !(ft.is_dir() || (ft.is_symlink() && p.is_dir())) {
                continue;
            }
            if is_excluded_path(&p) {
                continue;
            }
            let leaf = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let ll = leaf.to_ascii_lowercase();
            if is_drive_root {
                const ROOT_SKIP: &[&str] = &[
                    "yedek", "belgeler", "$recycle.bin", "system volume information",
                    "steamlibrary", "program files", "program files (x86)", "programdata",
                    "windows", "users", "recovery", "perflogs", "msocache", "games",
                    "xboxgames", "epic games", "gog games", "ea games", "battle.net",
                    "amazon games", "ubisoft", "downloads", "desktop",
                    "videos", "music", "pictures", "documents", "onedrive", "temp", "tmp",
                ];
                if ROOT_SKIP.contains(&ll.as_str())
                    || ll.starts_with("optiscaler")
                    || ll.starts_with("dlss")
                    || ll.starts_with("fsr")
                    || ll.starts_with("noexcuse")
                    || ll.starts_with("backup")
                {
                    continue;
                }
            }
            if is_noisy_subdir(leaf) {
                continue;
            }
            #[cfg(not(windows))]
            if crate::linux::games::is_not_a_game_dir(&p) {
                continue;
            }
            let Some(safe_p) = resolve_safe_subdir(&p, ft.is_symlink(), &mut visited_root_canon)
            else {
                continue;
            };
            let pretty = clean_title_for_search(leaf);
            let title = if pretty.is_empty() {
                leaf.to_string()
            } else {
                pretty
            };
            try_add_game(title, src, &safe_p, String::new(), false);
        }
    }

    // 5. User custom folders (properly distinguishes a single game dir vs a multi-game library root!)
    for cf in custom_folders {
        let cfp = PathBuf::from(cf);
        if is_excluded_path(&cfp) || !cfp.is_dir() {
            continue;
        }
        if is_single_game_dir(&cfp) {
            let leaf = cfp
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Custom Game");
            try_add_game(leaf.to_string(), "Custom", &cfp, String::new(), false);
        } else if let Ok(rd) = fs::read_dir(&cfp) {
            let mut visited_cf_canon = HashSet::new();
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else {
                    continue;
                };
                let p = e.path();
                if !(ft.is_dir() || (ft.is_symlink() && p.is_dir())) {
                    continue;
                }
                let leaf = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if is_excluded_path(&p) || is_noisy_subdir(leaf) {
                    continue;
                }
                let Some(safe_p) =
                    resolve_safe_subdir(&p, ft.is_symlink(), &mut visited_cf_canon)
                else {
                    continue;
                };
                try_add_game(leaf.to_string(), "Custom", &safe_p, String::new(), false);
            }
        }
    }

    // 6. User manual games (always listed even if no compatible DLL is found yet; install stays locked)
    for mg in manual_games {
        let mgp = PathBuf::from(mg);
        if is_excluded_path(&mgp) || !mgp.is_dir() {
            continue;
        }
        let leaf = mgp
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Manual Game");
        let pretty = clean_title_for_search(leaf);
        let title = if pretty.is_empty() {
            leaf.to_string()
        } else {
            pretty
        };
        try_add_game(title, "Manual", &mgp, String::new(), true);
    }

    out.sort_by(|a, b| {
        let am = a.fg_installed || a.sr_installed || a.opti_fg_installed || a.opti_sr_installed;
        let bm = b.fg_installed || b.sr_installed || b.opti_fg_installed || b.opti_sr_installed;
        bm.cmp(&am)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    out
}

pub async fn fetch_online_cover_if_missing(
    client: &reqwest::Client,
    game_id: &str,
    game_name: &str,
    existing_steam_id: &str,
    covers_dir: &Path,
) -> Option<(Option<PathBuf>, Option<PathBuf>)> {
    if find_local_cover_path(covers_dir, game_id, false).is_some() {
        return None;
    }

    let mut app_id = existing_steam_id.to_string();
    if app_id.is_empty() {
        let term = clean_title_for_search(game_name);
        if term.is_empty() {
            return None;
        }
        let resp = client
            .get("https://store.steampowered.com/api/storesearch/")
            .query(&[("term", term.as_str()), ("l", "english"), ("cc", "US")])
            .send()
            .await
            .ok()?;
        let val: serde_json::Value = resp.json().await.ok()?;
        let id_num = val
            .get("items")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|item| item.get("id"))
            .and_then(|id| id.as_u64())?;
        app_id = id_num.to_string();
    }

    let _ = fs::create_dir_all(covers_dir);
    let mut cover_out = None;
    let cover_urls = [
        format!("https://shared.cloudflare.steamstatic.com/store_item_assets/steam/apps/{app_id}/library_600x900_2x.jpg"),
        format!("https://shared.cloudflare.steamstatic.com/store_item_assets/steam/apps/{app_id}/library_600x900.jpg"),
        format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app_id}/library_600x900.jpg"),
        format!("https://shared.cloudflare.steamstatic.com/store_item_assets/steam/apps/{app_id}/header.jpg"),
    ];
    let dst_cover = covers_dir.join(format!("cover_{game_id}.jpg"));
    for u in cover_urls {
        if let Ok(r) = client.get(&u).send().await {
            if r.status().is_success() {
                if let Ok(bytes) = r.bytes().await {
                    if bytes.len() > 4096 && fs::write(&dst_cover, &bytes).is_ok() {
                        cover_out = Some(dst_cover.clone());
                        break;
                    }
                }
            }
        }
    }

    let mut hero_out = None;
    let hero_urls = [
        format!("https://shared.cloudflare.steamstatic.com/store_item_assets/steam/apps/{app_id}/library_hero.jpg"),
        format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app_id}/library_hero.jpg"),
    ];
    let dst_hero = covers_dir.join(format!("hero_{game_id}.jpg"));
    for u in hero_urls {
        if let Ok(r) = client.get(&u).send().await {
            if r.status().is_success() {
                if let Ok(bytes) = r.bytes().await {
                    if bytes.len() > 4096 && fs::write(&dst_hero, &bytes).is_ok() {
                        hero_out = Some(dst_hero.clone());
                        break;
                    }
                }
            }
        }
    }

    if cover_out.is_none() {
        if let Some(ref h) = hero_out {
            let _ = fs::copy(h, &dst_cover);
            cover_out = Some(dst_cover);
        }
    }

    if cover_out.is_some() || hero_out.is_some() {
        Some((cover_out, hero_out))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_stable_beats_prerelease() {
        assert_eq!(compare_semver("v2.0.0", "2.0.0-alpha.1"), 1);
        assert_eq!(compare_semver("2.0.0-alpha.1", "v2.0.0"), -1);
        assert_eq!(compare_semver("v1.5.9.5", "1.5.9.5-preview.3"), 1);
        assert_eq!(compare_semver("1.5.9.5-preview.3", "v1.5.9.5"), -1);
    }

    #[test]
    fn semver_prerelease_ordering() {
        assert_eq!(compare_semver("v2.0.0-alpha.2", "v2.0.0-alpha.1"), 1);
        assert_eq!(compare_semver("v2.0.0-alpha.10", "v2.0.0-alpha.2"), 1);
        assert_eq!(compare_semver("v2.0.0-beta.1", "v2.0.0-alpha.9"), 1);
        assert_eq!(compare_semver("v2.0.0-1", "v2.0.0-alpha"), -1);
        assert_eq!(compare_semver("v2.0.0-alpha", "v2.0.0-alpha.1"), -1);
        assert_eq!(compare_semver("v2.0.0-alpha.1", "2.0.0-alpha.1"), 0);
    }

    #[test]
    fn semver_core_and_build_metadata() {
        assert_eq!(compare_semver("v2.0.1-alpha.1", "v2.0.0"), 1);
        assert_eq!(compare_semver("1.5.9.5", "1.5.9.4"), 1);
        assert_eq!(compare_semver("1.5.9.0", "1.5.9"), 0);
        assert_eq!(compare_semver("v2.0.0+build.42", "2.0.0"), 0);
    }

    #[test]
    fn scanner_finds_xbox_content_and_prefers_dir_with_real_exe() {
        let tmp = std::env::temp_dir().join(format!("noexcuse_scan_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        // 1. Xbox Game Pass layout: <Game>\Content\Game.exe + amd_fidelityfx_dx12.dll
        let xbox_game = tmp.join("XboxGame");
        let xbox_content = xbox_game.join("Content");
        fs::create_dir_all(&xbox_content).unwrap();
        fs::write(xbox_content.join("Game.exe"), b"MZ").unwrap();
        fs::write(xbox_content.join("amd_fidelityfx_dx12.dll"), b"MZ").unwrap();
        assert_eq!(
            find_ffx_dll_dir_recursive(&xbox_game, 5).as_deref(),
            Some(xbox_content.as_path())
        );

        // 2. Multi-DLL scoring: root has Game.exe + monolithic DLL; nested subfolder has stray modular DLL without exe
        let sp2 = tmp.join("SpiderMan2");
        let stray_sub = sp2.join("SomePlugin").join("bin");
        fs::create_dir_all(&stray_sub).unwrap();
        fs::write(sp2.join("Spider-Man2.exe"), b"MZ").unwrap();
        fs::write(sp2.join("amd_fidelityfx_dx12.dll"), b"MZ").unwrap();
        fs::write(stray_sub.join("amd_fidelityfx_framegeneration_dx12.dll"), b"MZ").unwrap();
        assert_eq!(
            find_ffx_dll_dir_recursive(&sp2, 5).as_deref(),
            Some(sp2.as_path())
        );

        // 3. OptiScaler custom folder without OptiScaler.ini is still discoverable
        let opti_only = tmp.join("OptiOnlyGame");
        fs::create_dir_all(opti_only.join("OptiScaler").join("custom")).unwrap();
        fs::write(opti_only.join("OptiScaler.dll"), b"MZ").unwrap();
        assert_eq!(
            find_ffx_dll_dir_recursive(&opti_only, 5).as_deref(),
            Some(opti_only.as_path())
        );
        let (has_opti, status, proxy) = detect_optiscaler_in_dir(&opti_only);
        assert!(has_opti);
        assert_eq!(status, "v10_uninstalled");
        assert_eq!(proxy, "OptiScaler.dll");

        // 4. Legacy OptiScaler v0.9.x (OptiScaler.ini + OptiScaler.dll, no OptiScaler/ subdir)
        let v09 = tmp.join("LegacyOpti09");
        fs::create_dir_all(&v09).unwrap();
        fs::write(v09.join("OptiScaler.ini"), b"[Upscalers]\n").unwrap();
        fs::write(v09.join("OptiScaler.dll"), b"MZ").unwrap();
        let (has_opti_09, status_09, proxy_09) = detect_optiscaler_in_dir(&v09);
        assert!(!has_opti_09);
        assert_eq!(status_09, "legacy_v09");
        assert_eq!(proxy_09, "OptiScaler.dll");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn custom_folder_distinguishes_multi_game_library_from_single_game() {
        let tmp = std::env::temp_dir().join(format!("noexcuse_cf_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        // Multi-game library folder containing 2 distinct games
        let lib = tmp.join("MyGames");
        let g1 = lib.join("Cyberpunk2077").join("bin").join("x64");
        let g2 = lib.join("AlanWake2");
        fs::create_dir_all(&g1).unwrap();
        fs::create_dir_all(&g2).unwrap();
        fs::write(g1.join("Cyberpunk2077.exe"), b"MZ").unwrap();
        fs::write(g1.join("amd_fidelityfx_framegeneration_dx12.dll"), b"MZ").unwrap();
        fs::write(g2.join("AlanWake2.exe"), b"MZ").unwrap();
        fs::write(g2.join("amd_fidelityfx_dx12.dll"), b"MZ").unwrap();

        assert!(!is_single_game_dir(&lib));
        assert!(is_single_game_dir(&lib.join("Cyberpunk2077")));
        assert!(is_single_game_dir(&g2));
        assert_eq!(count_games_in_custom_folder(&lib), 2);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deep_ue5_path_and_ambiguity_detection_and_dlssg_lock() {
        let tmp = std::env::temp_dir().join(format!("noexcuse_deep_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        // 1. Deep UE5 Xbox Game Pass path (depth 7)
        let ue5_game = tmp.join("UE5Game");
        let deep_dll = ue5_game
            .join("Content")
            .join("Engine")
            .join("Plugins")
            .join("Marketplace")
            .join("FSR3")
            .join("Binaries")
            .join("ThirdParty")
            .join("Win64");
        fs::create_dir_all(&deep_dll).unwrap();
        fs::write(deep_dll.join("amd_fidelityfx_framegeneration_dx12.dll"), b"MZ").unwrap();
        let (cands, ambig) = find_dll_candidates_recursive(&ue5_game, 8);
        assert_eq!(cands.len(), 1);
        assert!(!ambig);
        assert_eq!(PathBuf::from(&cands[0].path), deep_dll);

        // 2. Ambiguous game: two separate directories both have real game .exe + FSR 3.1 DLL
        let ambig_game = tmp.join("AmbigGame");
        let d1 = ambig_game.join("bin").join("dx12");
        let d2 = ambig_game.join("bin").join("shipping");
        fs::create_dir_all(&d1).unwrap();
        fs::create_dir_all(&d2).unwrap();
        fs::write(d1.join("GameDX12.exe"), b"MZ").unwrap();
        fs::write(d1.join("amd_fidelityfx_dx12.dll"), b"MZ").unwrap();
        fs::write(d2.join("GameShipping.exe"), b"MZ").unwrap();
        fs::write(d2.join("amd_fidelityfx_dx12.dll"), b"MZ").unwrap();
        let (cands2, ambig2) = find_dll_candidates_recursive(&ambig_game, 8);
        assert_eq!(cands2.len(), 2);
        assert!(ambig2);

        // Inspect ambiguous entry -> auto-install must stay LOCKED until confirmedDllDir matches
        let entry = inspect_game(
            "id1".into(),
            "AmbigGame".into(),
            "Custom".into(),
            &ambig_game,
            &d1,
            String::new(),
            &tmp,
            &[],
            cands2,
            ambig2,
            false,
        );
        assert!(!entry.can_auto_install(false, None));
        assert!(entry.can_auto_install(false, Some(&d1.to_string_lossy())));

        // 3. DLSSG-only game is discovered, but auto-install is LOCKED
        let dlssg_game = tmp.join("DlssgOnly");
        fs::create_dir_all(&dlssg_game).unwrap();
        fs::write(dlssg_game.join("Game.exe"), b"MZ").unwrap();
        fs::write(dlssg_game.join("nvngx_dlssg.dll"), b"MZ").unwrap();
        let (dcands, dambig) = find_dll_candidates_recursive(&dlssg_game, 8);
        assert_eq!(dcands.len(), 1);
        assert_eq!(dcands[0].layout, "dlssg_only");
        assert!(!dambig);
        let dentry = inspect_game(
            "id2".into(),
            "DlssgOnly".into(),
            "Steam".into(),
            &dlssg_game,
            &dlssg_game,
            String::new(),
            &tmp,
            &[],
            dcands,
            dambig,
            false,
        );
        assert_eq!(dentry.layout, "dlssg_only");
        assert!(!dentry.can_auto_install(false, None));
        assert!(!dentry.can_auto_install(true, None));

        // 4. Legacy OptiScaler v0.9 is now discovered, but auto-install stays LOCKED
        let v09_game = tmp.join("Opti09");
        fs::create_dir_all(&v09_game).unwrap();
        fs::write(v09_game.join("Game.exe"), b"MZ").unwrap();
        fs::write(v09_game.join("OptiScaler.ini"), b"[Upscalers]\n").unwrap();
        fs::write(v09_game.join("OptiScaler.dll"), b"MZ").unwrap();
        let (vcands, _) = find_dll_candidates_recursive(&v09_game, 8);
        assert_eq!(vcands.len(), 1);
        assert_eq!(vcands[0].layout, "optiscaler_v09");

        // 5. Upscaler-input game (DLSS / XeSS / FSR2/3) is eligible for OptiScaler v10 bootstrap;
        //    a manual game with NO upscaler/FG inputs is NOT eligible.
        let dlss_game = tmp.join("DlssGame");
        fs::create_dir_all(&dlss_game).unwrap();
        fs::write(dlss_game.join("Game.exe"), b"MZ").unwrap();
        fs::write(dlss_game.join("nvngx_dlss.dll"), b"MZ").unwrap();
        fs::write(dlss_game.join("libxess.dll"), b"MZ").unwrap();
        let (ucands, uambig) = find_dll_candidates_recursive(&dlss_game, 8);
        assert_eq!(ucands.len(), 1);
        assert_eq!(ucands[0].layout, "upscaler_input");
        let uentry = inspect_game(
            "id3".into(),
            "DlssGame".into(),
            "Steam".into(),
            &dlss_game,
            &dlss_game,
            String::new(),
            &tmp,
            &[],
            ucands,
            uambig,
            false,
        );
        assert!(uentry.has_upscaler_input);
        assert!(uentry.upscaler_inputs.contains(&"DLSS".to_string()));
        assert!(uentry.upscaler_inputs.contains(&"XeSS".to_string()));
        assert!(uentry.can_bootstrap_optiscaler(None));

        // Native FSR 3.1 game (e.g. loader/modular/monolithic) uses direct Standalone install, NOT OptiScaler bootstrap
        assert!(!entry.can_bootstrap_optiscaler(Some(&d1.to_string_lossy())));

        let plain_game = tmp.join("PlainGame");
        fs::create_dir_all(&plain_game).unwrap();
        fs::write(plain_game.join("Game.exe"), b"MZ").unwrap();
        let pentry = inspect_game(
            "id4".into(),
            "PlainGame".into(),
            "Manual".into(),
            &plain_game,
            &plain_game,
            String::new(),
            &tmp,
            &[],
            Vec::new(),
            false,
            true,
        );
        assert!(!pentry.has_upscaler_input);
        assert!(!pentry.can_bootstrap_optiscaler(None));

        let _ = fs::remove_dir_all(&tmp);
    }
}
