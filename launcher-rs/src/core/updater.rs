use crate::core::ini_editor::{
    ps_single_quote, read_ini_value, run_elevated_powershell, write_ini_values,
};
use crate::core::scanner::{
    compare_semver, is_excluded_path, is_noexcuse_fg_pe, is_noexcuse_sr_pe, is_optiscaler_pe,
    join_ci, read_pe_version,
};
use iced::futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

pub const FG_REPO: &str = "versodv/noexcuse-fg";
pub const SR_REPO: &str = "versodv/noexcuse-sr";
pub const LAUNCHER_REPO: &str = "versodv/noexcuse-launcher";
pub const OPTISCALER_REPO: &str = "optiscaler/OptiScaler";
pub const OPTISCALER_NIGHTLY_REPO: &str = "optiscaler/OptiScaler-nightly";
pub const OPTISCALER_PROXY_CANDIDATES: &[&str] =
    &["dxgi.dll", "winmm.dll", "version.dll", "dbghelp.dll"];

fn optiscaler_manifest_path(target_dir: &Path) -> PathBuf {
    target_dir
        .join("OptiScaler")
        .join(".noexcuse_optiscaler_manifest.json")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseInfo {
    pub component: String,
    pub repo: String,
    pub latest_tag: String,
    pub title: String,
    pub published_at: String,
    pub body: String,
    pub zip_name: String,
    pub zip_url: String,
    pub zip_size: u64,
    pub setup_name: String,
    pub setup_url: String,
    pub setup_size: u64,
    pub sums_url: String,
    pub expected_sha256: String,
    pub cached_path: Option<PathBuf>,
    pub is_cached: bool,
    #[serde(default)]
    pub is_prerelease: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum JobUpdate {
    Started { title: String },
    Progress { progress: f32, title: Option<String> },
    Log(String),
    Finished { ok: bool, summary: String },
    SelfUpdateReady(PathBuf),
}

pub fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(format!("NoExcuseLauncher/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub fn resolve_package_script_dir(tag_dir: &Path) -> Option<PathBuf> {
    if is_excluded_path(tag_dir) || !tag_dir.is_dir() {
        return None;
    }
    if tag_dir.join("install_game.ps1").is_file() {
        return Some(tag_dir.to_path_buf());
    }
    if let Ok(rd) = fs::read_dir(tag_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && p.join("install_game.ps1").is_file() {
                return Some(p);
            }
        }
    }
    None
}

pub fn find_best_cached_package(pkg_root: &Path, comp: &str) -> Option<(String, PathBuf)> {
    let comp_dir = pkg_root.join(comp);
    let rd = fs::read_dir(&comp_dir).ok()?;
    let mut best: Option<(String, PathBuf)> = None;
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let tag = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if let Some(resolved) = resolve_package_script_dir(&p) {
            let replace = best
                .as_ref()
                .map(|(bt, _)| compare_semver(&tag, bt) > 0)
                .unwrap_or(true);
            if replace {
                best = Some((tag, resolved));
            }
        }
    }
    best
}

pub fn cached_release_info(comp: &str, repo: &str, pkg_root: &Path) -> ReleaseInfo {
    let mut ri = ReleaseInfo {
        component: comp.to_string(),
        repo: repo.to_string(),
        ..Default::default()
    };
    if let Some((tag, path)) = find_best_cached_package(pkg_root, comp) {
        ri.latest_tag = tag;
        ri.cached_path = Some(path);
        ri.is_cached = true;
    }
    ri
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedReleaseEntry {
    #[serde(default)]
    etag: String,
    release: ReleaseInfo,
}

fn release_cache_path(pkg_root: &Path, comp: &str, include_prereleases: bool) -> PathBuf {
    if include_prereleases {
        pkg_root.join(format!(".release_cache_{comp}_pre.json"))
    } else {
        pkg_root.join(format!(".release_cache_{comp}.json"))
    }
}

fn load_release_cache(
    pkg_root: &Path,
    comp: &str,
    include_prereleases: bool,
) -> Option<CachedReleaseEntry> {
    let raw = fs::read_to_string(release_cache_path(pkg_root, comp, include_prereleases)).ok()?;
    let mut entry: CachedReleaseEntry = serde_json::from_str(&raw).ok()?;
    entry.release.title = repair_mojibake(&entry.release.title);
    entry.release.body = repair_mojibake(&entry.release.body);
    Some(entry)
}

/// Repairs UTF-8 text that was mis-decoded as Windows-1252 / Latin-1 and re-encoded as UTF-8
/// (e.g., `â€”` -> `—`, `â€“` -> `–`, `Ã—` -> `×`, `â†’` -> `→`, `â€¢` -> `•`).
pub fn repair_mojibake(input: &str) -> String {
    if !input.contains('Ã') && !input.contains('â') && !input.contains('Â') && !input.contains('Î') {
        return input.to_string();
    }
    fn char_to_cp1252(c: char) -> Option<u8> {
        let u = c as u32;
        if u <= 0xFF {
            return Some(u as u8);
        }
        match c {
            '\u{20AC}' => Some(0x80), // €
            '\u{201A}' => Some(0x82), // ‚
            '\u{0192}' => Some(0x83), // ƒ
            '\u{201E}' => Some(0x84), // „
            '\u{2026}' => Some(0x85), // …
            '\u{2020}' => Some(0x86), // †
            '\u{2021}' => Some(0x87), // ‡
            '\u{02C6}' => Some(0x88), // ˆ
            '\u{2030}' => Some(0x89), // ‰
            '\u{0160}' => Some(0x8A), // Š
            '\u{2039}' => Some(0x8B), // ‹
            '\u{0152}' => Some(0x8C), // Œ
            '\u{017D}' => Some(0x8E), // Ž
            '\u{2018}' => Some(0x91), // ‘
            '\u{2019}' => Some(0x92), // ’
            '\u{201C}' => Some(0x93), // “
            '\u{201D}' => Some(0x94), // ”
            '\u{2022}' => Some(0x95), // •
            '\u{2013}' => Some(0x96), // –
            '\u{2014}' => Some(0x97), // —
            '\u{02DC}' => Some(0x98), // ˜
            '\u{2122}' => Some(0x99), // ™
            '\u{0161}' => Some(0x9A), // š
            '\u{203A}' => Some(0x9B), // ›
            '\u{0153}' => Some(0x9C), // œ
            '\u{017E}' => Some(0x9E), // ž
            '\u{0178}' => Some(0x9F), // Ÿ
            _ => None,
        }
    }

    // Attempt full-string CP1252 -> UTF-8 recovery first (cleanest when entire doc was mis-encoded).
    let mut bytes = Vec::with_capacity(input.len());
    let mut all_cp1252 = true;
    for c in input.chars() {
        if let Some(b) = char_to_cp1252(c) {
            bytes.push(b);
        } else {
            all_cp1252 = false;
            break;
        }
    }
    if all_cp1252 {
        if let Ok(decoded) = String::from_utf8(bytes) {
            if decoded.len() < input.len() {
                return decoded;
            }
        }
    }

    // Fallback: targeted replacements for mixed strings (e.g. valid UTF-8 alongside mojibake runs).
    let mut out = input.to_string();
    for (bad, good) in [
        ("â€”", "—"),
        ("â€“", "–"),
        ("â€\"", "—"),
        ("Ã—", "×"),
        ("â†’", "→"),
        ("â€¢", "•"),
        ("â€™", "’"),
        ("â€˜", "‘"),
        ("â€œ", "“"),
        ("â€\u{9d}", "”"),
        ("â€¦", "…"),
        ("âˆ’", "−"),
        ("Î”", "Δ"),
        ("Â·", "·"),
        ("Â ", " "),
    ] {
        if out.contains(bad) {
            out = out.replace(bad, good);
        }
    }
    out
}

fn notes_i18n_cache_path(pkg_root: &Path, comp: &str, tag: &str, lang_code: &str) -> PathBuf {
    let safe_tag: String = tag
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect();
    pkg_root.join(format!(".notes_i18n_{comp}_{safe_tag}_{lang_code}.txt"))
}

fn split_md_prefix(line: &str) -> (&str, &str) {
    for p in ["### ", "## ", "# ", "> ", "- ", "* ", "• "] {
        if let Some(rest) = line.strip_prefix(p) {
            return (p, rest);
        }
    }
    ("", line)
}

async fn translate_chunk_mymemory(
    client: &reqwest::Client,
    text: &str,
    tl: &str,
) -> Option<String> {
    let pair = format!("en|{tl}");
    let resp = client
        .get("https://api.mymemory.translated.net/get")
        .query(&[("q", text), ("langpair", &pair)])
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let j: serde_json::Value = resp.json().await.ok()?;
    let status = j.get("responseStatus").and_then(|v| v.as_u64()).unwrap_or(200);
    if status != 200 {
        return None;
    }
    let translated = j
        .get("responseData")
        .and_then(|d| d.get("translatedText"))
        .and_then(|v| v.as_str())?
        .trim()
        .to_string();
    if translated.is_empty() || translated.contains("MYMEMORY WARNING") {
        return None;
    }
    Some(translated)
}

async fn translate_chunk_gtx(
    client: &reqwest::Client,
    text: &str,
    tl: &str,
) -> Option<String> {
    let resp = client
        .get("https://translate.googleapis.com/translate_a/single")
        .header("User-Agent", "Mozilla/5.0")
        .query(&[("client", "gtx"), ("sl", "en"), ("tl", tl), ("dt", "t"), ("q", text)])
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let j: serde_json::Value = resp.json().await.ok()?;
    let arr = j.get(0)?.as_array()?;
    let mut out = String::new();
    for seg in arr {
        if let Some(part) = seg.get(0).and_then(|v| v.as_str()) {
            out.push_str(part);
        }
    }
    if out.trim().is_empty() { None } else { Some(out) }
}

pub fn load_cached_translated_notes(
    pkg_root: &Path,
    comp: &str,
    tag: &str,
    lang: crate::config::Language,
) -> Option<String> {
    if lang == crate::config::Language::En || tag.is_empty() {
        return None;
    }
    let cache_path = notes_i18n_cache_path(pkg_root, comp, tag, lang.translate_code());
    let cached = fs::read_to_string(&cache_path).ok()?;
    if cached.trim().is_empty() {
        None
    } else {
        Some(repair_mojibake(&cached))
    }
}

/// Translates the visible portion of GitHub Release Notes (up to 28 displayable lines) into the
/// target UI language by batching lines into <=430-byte chunks (5x fewer API requests & 5x faster),
/// preserving Markdown prefixes (`# `, `## `, `### `, `- `, `> `) and caching cleanly on disk.
pub async fn translate_release_notes(
    client: &reqwest::Client,
    comp: &str,
    tag: &str,
    body: &str,
    lang: crate::config::Language,
    pkg_root: &Path,
) -> Option<String> {
    if lang == crate::config::Language::En || tag.is_empty() || body.trim().is_empty() {
        return None;
    }
    if let Some(cached) = load_cached_translated_notes(pkg_root, comp, tag, lang) {
        return Some(cached);
    }
    let tl = lang.translate_code();
    let cache_path = notes_i18n_cache_path(pkg_root, comp, tag, tl);

    let clean = repair_mojibake(body);
    let mut lines: Vec<(&str, String)> = Vec::new();
    let mut in_code_fence = false;
    for raw in clean.lines() {
        if lines.len() >= 28 {
            break;
        }
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence || trimmed.is_empty() || trimmed == "---" || trimmed == "***" {
            continue;
        }
        if trimmed.starts_with('|') && trimmed.contains("---") {
            continue;
        }
        if matches!(
            trimmed,
            "> [!NOTE]" | "> [!IMPORTANT]" | "> [!CAUTION]" | "> [!WARNING]" | "> [!TIP]"
        ) {
            continue;
        }
        let (prefix, rest) = split_md_prefix(trimmed);
        let mut stripped = String::with_capacity(rest.len());
        let mut rem = rest;
        while let Some(ob) = rem.find('[') {
            let before = &rem[..ob];
            let is_img = before.ends_with('!');
            if is_img {
                stripped.push_str(&before[..before.len() - 1]);
            } else {
                stripped.push_str(before);
            }
            let after_ob = &rem[ob + 1..];
            if let Some(cb) = after_ob.find("](") {
                let label = &after_ob[..cb];
                let after_lp = &after_ob[cb + 2..];
                if let Some(cp) = after_lp.find(')') {
                    if !is_img {
                        stripped.push_str(label);
                    }
                    rem = &after_lp[cp + 1..];
                    continue;
                }
            }
            stripped.push('[');
            rem = after_ob;
        }
        stripped.push_str(rem);
        let stripped = stripped.replace("**", "").replace('`', "");
        if !stripped.trim().is_empty() {
            lines.push((prefix, stripped));
        }
    }
    if lines.is_empty() {
        return None;
    }

    // Group lines into <= 430-byte batches joined by "\n" (compatible with both GTX and MyMemory)
    let mut batches: Vec<Vec<usize>> = Vec::new();
    let mut cur_batch: Vec<usize> = Vec::new();
    let mut cur_bytes = 0usize;
    for (idx, (_, content)) in lines.iter().enumerate() {
        let add = content.len() + if cur_batch.is_empty() { 0 } else { 1 };
        if !cur_batch.is_empty() && cur_bytes + add > 430 {
            batches.push(std::mem::take(&mut cur_batch));
            cur_bytes = 0;
        }
        cur_batch.push(idx);
        cur_bytes += content.len() + 1;
    }
    if !cur_batch.is_empty() {
        batches.push(cur_batch);
    }

    let mut translated_lines: Vec<String> = lines.iter().map(|(_, c)| c.clone()).collect();
    let total_batches = batches.len();
    let mut ok_batches = 0usize;

    for batch in batches {
        let joined: String = batch
            .iter()
            .map(|&i| lines[i].1.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let tr = match translate_chunk_gtx(client, &joined, tl).await {
            Some(t) => Some(t),
            None if joined.len() <= 450 => translate_chunk_mymemory(client, &joined, tl).await,
            None => {
                // Single very long line (>450 bytes) when GTX is rate-limited: split per sentence
                let mut parts = Vec::new();
                let mut any_ok = false;
                for chunk in joined.split(". ") {
                    let c = chunk.trim();
                    if c.is_empty() {
                        continue;
                    }
                    if c.len() <= 450 {
                        if let Some(t) = translate_chunk_mymemory(client, c, tl).await {
                            any_ok = true;
                            parts.push(t);
                            continue;
                        }
                    }
                    parts.push(c.to_string());
                }
                if any_ok { Some(parts.join(". ")) } else { None }
            }
        };

        if let Some(t) = tr {
            let split: Vec<&str> = t.lines().collect();
            if split.len() == batch.len() {
                ok_batches += 1;
                for (&orig_idx, tr_line) in batch.iter().zip(split.into_iter()) {
                    translated_lines[orig_idx] = tr_line.trim().to_string();
                }
            } else if batch.len() == 1 {
                ok_batches += 1;
                translated_lines[batch[0]] = t.replace('\n', " ").trim().to_string();
            } else {
                // Line count shifted inside batch -> map sequentially without dropping lines
                ok_batches += 1;
                for (k, &orig_idx) in batch.iter().enumerate() {
                    if let Some(tl_line) = split.get(k) {
                        translated_lines[orig_idx] = tl_line.trim().to_string();
                    }
                }
            }
        }
    }

    if ok_batches == 0 {
        return None;
    }

    let out_lines: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, (prefix, _))| format!("{prefix}{}", translated_lines[i]))
        .collect();
    let result = out_lines.join("\n");

    // Only persist to disk when >= 80% of batches succeeded (never poison cache on partial 429!)
    if ok_batches * 5 >= total_batches * 4 {
        let _ = fs::create_dir_all(pkg_root);
        let _ = fs::write(&cache_path, &result);
    }
    Some(result)
}

fn save_release_cache(
    pkg_root: &Path,
    comp: &str,
    include_prereleases: bool,
    etag: &str,
    release: &ReleaseInfo,
) {
    let _ = fs::create_dir_all(pkg_root);
    let entry = CachedReleaseEntry {
        etag: etag.to_string(),
        release: release.clone(),
    };
    if let Ok(json) = serde_json::to_string(&entry) {
        let _ = fs::write(release_cache_path(pkg_root, comp, include_prereleases), json);
    }
}

fn refresh_local_cache_status(ri: &mut ReleaseInfo, comp: &str, pkg_root: &Path) {
    if ri.latest_tag.is_empty() {
        return;
    }
    let exact_dir = pkg_root.join(comp).join(&ri.latest_tag);
    if let Some(resolved) = resolve_package_script_dir(&exact_dir) {
        ri.cached_path = Some(resolved);
        ri.is_cached = true;
    } else {
        ri.cached_path = None;
        ri.is_cached = false;
    }
}

/// Rate-limit-free fallback via `https://github.com/{repo}/releases/latest` redirect -> `/releases/tag/{tag}`.
async fn fetch_latest_release_web_fallback(
    client: &reqwest::Client,
    comp: &str,
    repo: &str,
    pkg_root: &Path,
    cached_entry: Option<&CachedReleaseEntry>,
) -> Option<ReleaseInfo> {
    let web_url = format!("https://github.com/{repo}/releases/latest");
    let resp = client.get(&web_url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let final_url = resp.url().as_str();
    let tag = final_url
        .rsplit("/releases/tag/")
        .next()
        .filter(|t| *t != final_url && !t.is_empty())?
        .split(['?', '#'])
        .next()?
        .trim()
        .to_string();
    if tag.is_empty() {
        return None;
    }

    // If disk cache already has full metadata for this exact tag, reuse it!
    if let Some(ce) = cached_entry {
        if ce.release.latest_tag.eq_ignore_ascii_case(&tag) {
            let mut ri = ce.release.clone();
            ri.error = None;
            refresh_local_cache_status(&mut ri, comp, pkg_root);
            return Some(ri);
        }
    }

    let dl_base = format!("https://github.com/{repo}/releases/download/{tag}");
    let mut ri = ReleaseInfo {
        component: comp.to_string(),
        repo: repo.to_string(),
        latest_tag: tag.clone(),
        title: format!("{repo} {tag}"),
        sums_url: format!("{dl_base}/SHA256SUMS.txt"),
        ..Default::default()
    };

    match comp {
        "fg" => {
            ri.zip_name = format!("noexcuse-fg-{tag}-release.zip");
            ri.zip_url = format!("{dl_base}/{}", ri.zip_name);
        }
        "sr" => {
            ri.zip_name = format!("noexcuse-sr-{tag}-release.zip");
            ri.zip_url = format!("{dl_base}/{}", ri.zip_name);
        }
        "launcher" => {
            ri.setup_name = setup_asset_name(&tag);
            ri.setup_url = format!("{dl_base}/{}", ri.setup_name);
            ri.zip_name = format!("NoExcuseLauncher-{tag}-portable.zip");
            ri.zip_url = format!("{dl_base}/{}", ri.zip_name);
        }
        _ => {}
    }

    refresh_local_cache_status(&mut ri, comp, pkg_root);
    Some(ri)
}

pub async fn fetch_latest_release(
    client: &reqwest::Client,
    comp: &str,
    repo: &str,
    pkg_root: &Path,
    include_prereleases: bool,
) -> ReleaseInfo {
    let mut ri = cached_release_info(comp, repo, pkg_root);
    let disk_cache = load_release_cache(pkg_root, comp, include_prereleases);
    let url = if include_prereleases {
        format!("https://api.github.com/repos/{repo}/releases?per_page=10")
    } else {
        format!("https://api.github.com/repos/{repo}/releases/latest")
    };
    let mut req = client
        .get(&url)
        .header("Accept", "application/vnd.github+json");
    if let Some(ref ce) = disk_cache {
        if !ce.etag.is_empty() {
            req = req.header("If-None-Match", &ce.etag);
        }
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            if let Some(mut fb) =
                fetch_latest_release_web_fallback(client, comp, repo, pkg_root, disk_cache.as_ref())
                    .await
            {
                fb.error = None;
                return fb;
            }
            ri.error = Some(format!("Network error: {e}"));
            return ri;
        }
    };

    // HTTP 304 Not Modified: does NOT consume GitHub API rate-limit quota!
    if resp.status().as_u16() == 304 {
        if let Some(ce) = disk_cache {
            let mut cached = ce.release;
            cached.error = None;
            refresh_local_cache_status(&mut cached, comp, pkg_root);
            return cached;
        }
    }

    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        // On HTTP 403 / 429 (GitHub API rate limit), fall back to rate-limit-free web redirect!
        if matches!(code, 403 | 429) {
            if let Some(fb) =
                fetch_latest_release_web_fallback(client, comp, repo, pkg_root, disk_cache.as_ref())
                    .await
            {
                return fb;
            }
        }
        ri.error = Some(if code == 404 {
            "No published release yet".into()
        } else {
            format!("GitHub API HTTP {code}")
        });
        return ri;
    }

    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let Ok(raw_j) = resp.json::<serde_json::Value>().await else {
        ri.error = Some("Invalid GitHub JSON".into());
        return ri;
    };

    let selected: Option<&serde_json::Value> = if include_prereleases {
        raw_j.as_array().and_then(|arr| {
            let mut best: Option<&serde_json::Value> = None;
            for item in arr {
                if item.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
                    continue;
                }
                let tag = item.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
                if tag.is_empty() {
                    continue;
                }
                let replace = best
                    .and_then(|b| b.get("tag_name").and_then(|v| v.as_str()))
                    .map(|bt| compare_semver(tag, bt) > 0)
                    .unwrap_or(true);
                if replace {
                    best = Some(item);
                }
            }
            best
        })
    } else {
        Some(&raw_j)
    };

    let Some(j) = selected else {
        ri.error = Some("No published release yet".into());
        return ri;
    };

    if let Some(tag) = j.get("tag_name").and_then(|v| v.as_str()) {
        ri.latest_tag = tag.to_string();
    }
    ri.is_prerelease = j
        .get("prerelease")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    ri.title = repair_mojibake(
        j.get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&ri.latest_tag),
    );
    ri.published_at = j
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    ri.body = repair_mojibake(j.get("body").and_then(|v| v.as_str()).unwrap_or(""));

    if let Some(assets) = j.get("assets").and_then(|v| v.as_array()) {
        let mut fallback_zip: Option<(String, String, u64)> = None;
        for a in assets {
            let nm = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let dl = a
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let sz = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            let nl = nm.to_ascii_lowercase();
            if nl.ends_with(".zip") {
                if !nl.starts_with("optiscaler-plugin-") && ri.zip_url.is_empty() {
                    ri.zip_name = nm.to_string();
                    ri.zip_url = dl.to_string();
                    ri.zip_size = sz;
                } else if fallback_zip.is_none() {
                    fallback_zip = Some((nm.to_string(), dl.to_string(), sz));
                }
            } else if cfg!(windows) && nl.ends_with(".msi") {
                ri.setup_name = nm.to_string();
                ri.setup_url = dl.to_string();
                ri.setup_size = sz;
            } else if is_setup_asset(&nl) && ri.setup_url.is_empty() {
                ri.setup_name = nm.to_string();
                ri.setup_url = dl.to_string();
                ri.setup_size = sz;
            } else if nl == "sha256sums.txt" {
                ri.sums_url = dl.to_string();
            }
        }
        if ri.zip_url.is_empty() {
            if let Some((nm, dl, sz)) = fallback_zip {
                ri.zip_name = nm;
                ri.zip_url = dl;
                ri.zip_size = sz;
            }
        }
    }

    refresh_local_cache_status(&mut ri, comp, pkg_root);
    save_release_cache(pkg_root, comp, include_prereleases, &etag, &ri);
    ri
}

fn lookup_sha_in_sums(sums_text: &str, file_name: &str) -> Option<String> {
    let target = file_name.trim().to_ascii_lowercase();
    if target.is_empty() {
        return None;
    }
    let slash_target = format!("/{target}");
    let bslash_target = format!("\\{target}");
    for raw in sums_text.lines() {
        let t = raw.trim().trim_start_matches('\u{feff}');
        let (Some(hash_raw), Some(rest_raw)) = (t.get(..64), t.get(64..)) else {
            continue;
        };
        if !rest_raw.starts_with(char::is_whitespace) {
            continue;
        }
        let hash = hash_raw.to_ascii_lowercase();
        if !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let rest = rest_raw
            .trim()
            .trim_start_matches('*')
            .trim()
            .to_ascii_lowercase();
        if rest == target || rest.ends_with(&slash_target) || rest.ends_with(&bslash_target) {
            return Some(hash);
        }
    }
    None
}

async fn fetch_expected_sha256(
    client: &reqwest::Client,
    sums_url: &str,
    file_name: &str,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<String, String> {
    let _ = tx.send(JobUpdate::Log(
        "Fetching SHA256SUMS.txt from GitHub...".into(),
    ));
    let resp = client
        .get(sums_url)
        .send()
        .await
        .map_err(|e| format!("SHA-256 verification failed: could not fetch SHA256SUMS.txt ({e})"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "SHA-256 verification failed: SHA256SUMS.txt returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let sums_txt = resp
        .text()
        .await
        .map_err(|e| format!("SHA-256 verification failed: could not read SHA256SUMS.txt ({e})"))?;
    lookup_sha_in_sums(&sums_txt, file_name).ok_or_else(|| {
        format!(
            "SHA-256 verification failed: '{file_name}' not found in SHA256SUMS.txt"
        )
    })
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("Failed to open for SHA-256: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn extract_zip_pure(zip_path: &Path, dst_dir: &Path) -> Result<(), String> {
    if dst_dir.exists() {
        let _ = fs::remove_dir_all(dst_dir);
    }
    fs::create_dir_all(dst_dir).map_err(|e| format!("Create dir failed: {e}"))?;

    let file = File::open(zip_path).map_err(|e| format!("Open ZIP failed: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid ZIP archive: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("ZIP entry error: {e}"))?;
        let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path = dst_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| format!("mkdir failed: {e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
            }
            let mut out_file = File::create(&out_path).map_err(|e| format!("create file failed: {e}"))?;
            std::io::copy(&mut entry, &mut out_file).map_err(|e| format!("extract failed: {e}"))?;
        }
    }
    Ok(())
}

pub async fn download_and_verify_package(
    client: &reqwest::Client,
    ri: &mut ReleaseInfo,
    pkg_root: &Path,
    tx: &mpsc::UnboundedSender<JobUpdate>,
    progress_base: f32,
    progress_span: f32,
) -> Result<PathBuf, String> {
    if ri.zip_url.is_empty() || ri.latest_tag.is_empty() {
        return Err(format!("No ZIP asset available for {}", ri.repo));
    }

    let comp_dir = pkg_root.join(&ri.component);
    let dst_dir = comp_dir.join(&ri.latest_tag);
    let zip_name = if ri.zip_name.is_empty() {
        "pkg.zip".to_string()
    } else {
        ri.zip_name.clone()
    };
    let tmp_zip = comp_dir.join(&zip_name);
    let _ = fs::create_dir_all(&comp_dir);

    let expected_hash = if !ri.sums_url.is_empty() {
        let h = fetch_expected_sha256(client, &ri.sums_url, &zip_name, tx).await?;
        ri.expected_sha256 = h.clone();
        Some(h)
    } else {
        None
    };

    let _ = tx.send(JobUpdate::Log(format!(
        "Downloading {} ({})...",
        zip_name, ri.latest_tag
    )));
    let _ = tx.send(JobUpdate::Progress {
        progress: progress_base + progress_span * 0.08,
        title: None,
    });

    let resp = client
        .get(&ri.zip_url)
        .send()
        .await
        .map_err(|e| format!("Download request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Download failed (HTTP {})", resp.status().as_u16()));
    }

    let total = resp.content_length().unwrap_or(ri.zip_size).max(1);
    let mut out_file = File::create(&tmp_zip).map_err(|e| format!("Create temp ZIP failed: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut got: u64 = 0;
    let mut last_pct = 0u32;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("Stream read failed: {e}"))?;
        out_file
            .write_all(&bytes)
            .map_err(|e| format!("Write ZIP failed: {e}"))?;
        got += bytes.len() as u64;
        let pct = ((got * 100) / total).min(100) as u32;
        if pct >= last_pct + 5 {
            last_pct = pct;
            let mapped = progress_base + progress_span * (0.08 + 0.67 * (pct as f32 / 100.0));
            let _ = tx.send(JobUpdate::Progress {
                progress: mapped,
                title: None,
            });
        }
    }
    drop(out_file);

    let _ = tx.send(JobUpdate::Log("Verifying SHA-256 checksum...".into()));
    let _ = tx.send(JobUpdate::Progress {
        progress: progress_base + progress_span * 0.80,
        title: None,
    });

    let actual_hash = sha256_file_hex(&tmp_zip)?;
    if let Some(ref exp) = expected_hash {
        if !actual_hash.eq_ignore_ascii_case(exp) {
            let _ = fs::remove_file(&tmp_zip);
            return Err(format!(
                "SHA-256 MISMATCH! Expected {exp}, got {actual_hash}"
            ));
        }
        let _ = tx.send(JobUpdate::Log(format!(
            "[OK] SHA-256 verified: {}...",
            &actual_hash[..16]
        )));
    } else {
        let _ = tx.send(JobUpdate::Log(format!(
            "[INFO] SHA-256: {}... (no SHA256SUMS.txt asset)",
            &actual_hash[..16]
        )));
    }

    let _ = tx.send(JobUpdate::Log("Extracting package to local cache...".into()));
    let _ = tx.send(JobUpdate::Progress {
        progress: progress_base + progress_span * 0.90,
        title: None,
    });

    let tmp_zip_clone = tmp_zip.clone();
    let dst_dir_clone = dst_dir.clone();
    let extract_res =
        tokio::task::spawn_blocking(move || extract_zip_pure(&tmp_zip_clone, &dst_dir_clone))
            .await
            .map_err(|e| format!("Extract task error: {e}"))?;
    let _ = fs::remove_file(&tmp_zip);
    extract_res?;

    let resolved = resolve_package_script_dir(&dst_dir)
        .ok_or_else(|| "install_game.ps1 not found inside extracted package!".to_string())?;
    ri.cached_path = Some(resolved.clone());
    ri.is_cached = true;

    let _ = tx.send(JobUpdate::Log(format!(
        "[OK] Package ready: {}",
        ri.latest_tag
    )));
    let _ = tx.send(JobUpdate::Progress {
        progress: progress_base + progress_span,
        title: None,
    });

    Ok(resolved)
}

pub async fn download_launcher_setup(
    client: &reqwest::Client,
    ri: &mut ReleaseInfo,
    pkg_root: &Path,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<PathBuf, String> {
    if ri.setup_url.is_empty() || ri.latest_tag.is_empty() {
        return Err(format!("No Setup EXE release asset available for {}", ri.repo));
    }

    let dst_dir = pkg_root.join("launcher").join(&ri.latest_tag);
    let setup_name = if ri.setup_name.is_empty() {
        "NoExcuseLauncher-Setup.exe".to_string()
    } else {
        ri.setup_name.clone()
    };
    let dst_exe = dst_dir.join(&setup_name);
    fs::create_dir_all(&dst_dir).map_err(|e| format!("Failed to create launcher cache dir: {e}"))?;

    let expected_hash = if !ri.sums_url.is_empty() {
        let h = fetch_expected_sha256(client, &ri.sums_url, &setup_name, tx).await?;
        ri.expected_sha256 = h.clone();
        Some(h)
    } else {
        None
    };

    let _ = tx.send(JobUpdate::Log(format!(
        "Downloading {} ({})...",
        setup_name, ri.latest_tag
    )));
    let _ = tx.send(JobUpdate::Progress {
        progress: 12.0,
        title: Some(format!("Downloading NoExcuse Launcher {}...", ri.latest_tag)),
    });

    let resp = client
        .get(&ri.setup_url)
        .send()
        .await
        .map_err(|e| format!("Setup download request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Setup download failed (HTTP {})",
            resp.status().as_u16()
        ));
    }

    let total = resp.content_length().unwrap_or(ri.setup_size).max(1);
    let mut out_file =
        File::create(&dst_exe).map_err(|e| format!("Failed to create setup file: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut got: u64 = 0;
    let mut last_pct = 0u32;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("Stream read failed: {e}"))?;
        out_file
            .write_all(&bytes)
            .map_err(|e| format!("Write setup failed: {e}"))?;
        got += bytes.len() as u64;
        let pct = ((got * 100) / total).min(100) as u32;
        if pct >= last_pct + 5 {
            last_pct = pct;
            let mapped = 12.0 + 74.0 * (pct as f32 / 100.0);
            let _ = tx.send(JobUpdate::Progress {
                progress: mapped,
                title: None,
            });
        }
    }
    drop(out_file);

    let _ = tx.send(JobUpdate::Log("Verifying Setup SHA-256 checksum...".into()));
    let _ = tx.send(JobUpdate::Progress {
        progress: 92.0,
        title: None,
    });

    let actual_hash = sha256_file_hex(&dst_exe)?;
    if let Some(ref exp) = expected_hash {
        if !actual_hash.eq_ignore_ascii_case(exp) {
            let _ = fs::remove_file(&dst_exe);
            return Err(format!(
                "SHA-256 MISMATCH! Expected {exp}, got {actual_hash}"
            ));
        }
        let _ = tx.send(JobUpdate::Log(format!(
            "[OK] Setup SHA-256 verified: {}...",
            &actual_hash[..16]
        )));
    } else {
        let _ = tx.send(JobUpdate::Log(format!(
            "[INFO] Setup SHA-256: {}... (no SHA256SUMS.txt asset)",
            &actual_hash[..16]
        )));
    }

    let _ = tx.send(JobUpdate::Progress {
        progress: 100.0,
        title: None,
    });
    Ok(dst_exe)
}

#[cfg(windows)]
pub fn launch_silent_self_update(setup_path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let is_msi = setup_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("msi"))
        .unwrap_or(false);

    if is_msi {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let msi_str = setup_path.to_string_lossy();
        let relaunch_exe = dirs::data_local_dir()
            .map(|d| {
                d.join("Programs")
                    .join("NoExcuse Launcher")
                    .join("NoExcuseLauncher.exe")
            })
            .or_else(|| std::env::current_exe().ok());

        // Wait ~2s for this process to exit cleanly (releasing NoExcuseLauncher.exe & tray icon),
        // run the Windows Installer upgrade, then relaunch the updated NoExcuseLauncher.exe.
        let cmd_body = if let Some(exe) = relaunch_exe {
            let exe_str = exe.to_string_lossy();
            format!(
                "\"ping -n 3 127.0.0.1 >nul & msiexec.exe /i \"{msi_str}\" /qb && if exist \"{exe_str}\" start \"\" \"{exe_str}\"\""
            )
        } else {
            format!("\"ping -n 3 127.0.0.1 >nul & msiexec.exe /i \"{msi_str}\" /qb\"")
        };

        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/D", "/C"])
            .raw_arg(&cmd_body)
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(parent) = setup_path.parent() {
            cmd.current_dir(parent);
        }
        return cmd
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch MSI self-update: {e}"));
    }

    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = setup_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let params: Vec<u16> = "/S\0".encode_utf16().collect();
    let dir: Vec<u16> = setup_path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            dir.as_ptr(),
            SW_SHOWNORMAL,
        ) as isize
    };
    if res > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed (code {res})"))
    }
}

#[cfg(not(windows))]
pub fn launch_silent_self_update(setup_path: &Path) -> Result<(), String> {
    crate::linux::desktop::install_update(setup_path)
}

#[cfg(windows)]
pub fn can_self_update() -> bool {
    true
}

#[cfg(not(windows))]
pub use crate::linux::desktop::can_self_update;

/// Name of the release file that installs the launcher on this system.
fn setup_asset_name(tag: &str) -> String {
    if cfg!(windows) {
        format!("NoExcuseLauncher-Setup-{tag}.msi")
    } else {
        format!("NoExcuseLauncher-{tag}-x86_64.AppImage")
    }
}

fn is_setup_asset(lowercase_name: &str) -> bool {
    if cfg!(windows) {
        lowercase_name.ends_with(".exe") && lowercase_name.contains("setup")
    } else {
        lowercase_name.ends_with(".appimage")
    }
}

fn dir_needs_admin(dir: &Path) -> bool {
    let probe = dir.join(format!(".noexcuse_write_test_{}", std::process::id()));
    match fs::OpenOptions::new()
        .create(true)
        .write(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            false
        }
        Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
    }
}

/// Checked before any change to a game folder.
fn check_target_dir(target_dir: &Path) -> Result<(), String> {
    if is_excluded_path(target_dir) {
        return Err("Access to this path is restricted.".into());
    }
    // Windows asks for elevation later on. Game folders on Linux belong to the user, so a
    // read-only one is a mistake to report rather than to override as root.
    #[cfg(not(windows))]
    if target_dir.is_dir() && dir_needs_admin(target_dir) {
        return Err(format!("No write permission for {}", target_dir.display()));
    }
    Ok(())
}

pub const AMD_SDK_V240_ZIP_URL: &str =
    "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/archive/refs/tags/v2.4.0.zip";
#[cfg_attr(all(windows, test), allow(dead_code))]
pub const DXC_ZIP_URL: &str =
    "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.8.2502/dxc_2025_02_20.zip";

/// Installs or removes the mod in `pkg_dir`. The packages' scripts need PowerShell, so this
/// uses the native implementation instead.
#[cfg(not(windows))]
pub async fn run_install_script(
    pkg_dir: &Path,
    target_dir: &Path,
    uninstall: bool,
    legacy_monolithic: bool,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<(), String> {
    check_target_dir(target_dir)?;
    crate::linux::install::run(pkg_dir, target_dir, uninstall, legacy_monolithic, tx).await
}

#[cfg(windows)]
pub async fn run_install_script(
    pkg_dir: &Path,
    target_dir: &Path,
    uninstall: bool,
    legacy_monolithic: bool,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<(), String> {
    check_target_dir(target_dir)?;

    let script = pkg_dir.join("install_game.ps1");
    let script_txt = fs::read_to_string(&script).unwrap_or_default();
    let supports_exact = script_txt.contains("$ExactDir");
    let supports_legacy = legacy_monolithic && !uninstall && script_txt.contains("$LegacyMonolithic");
    let ps_invoke = format!(
        "& {} -GameDir {}{}{} -NoGui",
        ps_single_quote(&script.to_string_lossy()),
        ps_single_quote(&target_dir.to_string_lossy()),
        if supports_exact { " -ExactDir" } else { "" },
        if supports_legacy {
            " -LegacyMonolithic"
        } else {
            ""
        },
        // uninstall appended below
    );
    let ps_invoke = if uninstall {
        format!("{ps_invoke} -Uninstall")
    } else {
        ps_invoke
    };

    if dir_needs_admin(target_dir) {
        let _ = tx.send(JobUpdate::Log(
            "[INFO] Target folder requires Administrator permission (UAC)...".into(),
        ));
        let uac_log = std::env::temp_dir().join(format!(
            "noexcuse_uac_{}_{}.log",
            std::process::id(),
            chrono::Local::now().timestamp_millis()
        ));
        let ps_elevated = format!(
            "$ErrorActionPreference = 'Continue'; try {{ {ps_invoke} *>&1 | Out-File -LiteralPath {} -Encoding utf8; $rc = $LASTEXITCODE; if ($null -eq $rc) {{ $rc = 0 }}; exit $rc }} catch {{ $_ | Out-String | Add-Content -LiteralPath {} -Encoding utf8; exit 1 }}",
            ps_single_quote(&uac_log.to_string_lossy()),
            ps_single_quote(&uac_log.to_string_lossy()),
        );
        let rc = tokio::task::spawn_blocking(move || run_elevated_powershell(&ps_elevated))
            .await
            .map_err(|e| format!("UAC task failed: {e}"))??;
        if let Ok(captured) = fs::read_to_string(&uac_log) {
            for line in captured.lines() {
                let clean = line.trim().trim_start_matches('\u{feff}');
                if !clean.is_empty() {
                    let _ = tx.send(JobUpdate::Log(clean.to_string()));
                }
            }
        }
        let _ = fs::remove_file(&uac_log);
        if rc == 0 {
            let _ = tx.send(JobUpdate::Log(if uninstall {
                "[OK] Elevated uninstall finished.".into()
            } else {
                "[OK] Elevated install finished.".into()
            }));
            return Ok(());
        }
        return Err(format!("Elevated installer failed (exit code {rc})"));
    }

    let ps_inner = format!("{ps_invoke}; exit $LASTEXITCODE");
    let _ = tx.send(JobUpdate::Log(format!(
        "> powershell -NoProfile -ExecutionPolicy Bypass -Command \"{ps_inner}\""
    )));

    let mut cmd = tokio::process::Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        &ps_inner,
    ])
    .current_dir(pkg_dir)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start PowerShell: {e}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let tx_out = tx.clone();
    let h_out = tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut reader = BufReader::new(out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if !line.trim().is_empty() {
                    let _ = tx_out.send(JobUpdate::Log(line));
                }
            }
        }
    });

    let tx_err = tx.clone();
    let h_err = tokio::spawn(async move {
        if let Some(err) = stderr {
            let mut reader = BufReader::new(err).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if !line.trim().is_empty() {
                    let _ = tx_err.send(JobUpdate::Log(format!("[ERR] {line}")));
                }
            }
        }
    });

    let status = child
        .wait()
        .await
        .map_err(|e| format!("Installer wait failed: {e}"))?;
    let _ = h_out.await;
    let _ = h_err.await;

    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "Installer exited with code {}",
            status.code().unwrap_or(-1)
        ))
    }
}

/// Offline-capable direct uninstaller for Standalone NoExcuse-FG / NoExcuse-SR files.
/// Safely verifies PE version metadata before removing/restoring `.dll.old` / `_orig.dll` / `.dll.bak`,
/// so uninstall works even without cached packages and OptiScaler installs can auto-clean conflicting proxies.
pub async fn uninstall_standalone_direct(
    target_dir: &Path,
    uninstall_fg: bool,
    uninstall_sr: bool,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<(), String> {
    check_target_dir(target_dir)?;

    // First, because the SR core is stored under a name that looks like a stock backup.
    #[cfg(not(windows))]
    crate::linux::install::remove_deployed(target_dir, uninstall_fg, uninstall_sr, tx)?;

    enum Action {
        Restore { bak: PathBuf, dst: PathBuf, label: String },
        Remove { path: PathBuf, label: String },
    }

    let mut actions: Vec<Action> = Vec::new();
    let is_wrapper = |p: &Path| -> (bool, bool) {
        let vi = read_pe_version(p);
        (is_noexcuse_fg_pe(&vi), is_noexcuse_sr_pe(&vi))
    };

    let mut inspect_slot = |dll_name: &str, match_fg: bool, match_sr: bool| {
        let cur = join_ci(target_dir, dll_name);
        let old = join_ci(target_dir, &format!("{dll_name}.old"));
        let bak = join_ci(target_dir, &format!("{dll_name}.bak"));
        let orig = join_ci(target_dir, &dll_name.replace(".dll", "_orig.dll"));

        if cur.is_file() {
            let (is_fg, is_sr) = is_wrapper(&cur);
            if (match_fg && is_fg) || (match_sr && is_sr) {
                let good_bak = [&orig, &old, &bak].into_iter().find(|cand| {
                    if !cand.is_file() {
                        return false;
                    }
                    let (bfg, bsr) = is_wrapper(cand);
                    !bfg && !bsr
                });
                if let Some(b) = good_bak {
                    let bname = b.file_name().and_then(|s| s.to_str()).unwrap_or("backup");
                    actions.push(Action::Restore {
                        bak: b.to_path_buf(),
                        dst: cur,
                        label: format!("[RESTORED] {dll_name} <- {bname}"),
                    });
                } else {
                    actions.push(Action::Remove {
                        path: cur,
                        label: format!("[REMOVED] {dll_name} (NoExcuse proxy)"),
                    });
                }
            }
        }
    };

    if uninstall_fg {
        for name in [
            "version.dll",
            "dxgi.dll",
            "d3d12.dll",
            "amd_fidelityfx_framegeneration_dx12.dll",
            "amd_fidelityfx_dx12.dll",
        ] {
            inspect_slot(name, true, false);
        }
    }
    if uninstall_sr {
        for name in ["amd_fidelityfx_upscaler_dx12.dll", "amd_fidelityfx_dx12.dll"] {
            inspect_slot(name, false, true);
        }
    }

    if actions.is_empty() {
        return Ok(());
    }

    if dir_needs_admin(target_dir) {
        let _ = tx.send(JobUpdate::Log(
            "[INFO] Direct cleanup requires Administrator permission (UAC)...".into(),
        ));
        let mut cmds = Vec::new();
        for act in &actions {
            match act {
                Action::Restore { bak, dst, .. } => {
                    cmds.push(format!(
                        "Move-Item -Force -LiteralPath {} -Destination {}",
                        ps_single_quote(&bak.to_string_lossy()),
                        ps_single_quote(&dst.to_string_lossy()),
                    ));
                }
                Action::Remove { path, .. } => {
                    cmds.push(format!(
                        "Remove-Item -Force -LiteralPath {}",
                        ps_single_quote(&path.to_string_lossy()),
                    ));
                }
            }
        }
        let ps_inner = format!(
            "$ErrorActionPreference = 'Stop'; try {{ {}; exit 0 }} catch {{ exit 1 }}",
            cmds.join("; ")
        );
        let rc = tokio::task::spawn_blocking(move || run_elevated_powershell(&ps_inner))
            .await
            .map_err(|e| format!("UAC task failed: {e}"))??;
        if rc != 0 {
            return Err(format!("Elevated cleanup failed (exit code {rc})"));
        }
    } else {
        for act in &actions {
            match act {
                Action::Restore { bak, dst, .. } => {
                    if dst.exists() {
                        fs::remove_file(dst)
                            .map_err(|e| format!("Failed to replace {}: {e}", dst.display()))?;
                    }
                    fs::rename(bak, dst).map_err(|e| {
                        format!(
                            "Failed to restore {} -> {}: {e}",
                            bak.display(),
                            dst.display()
                        )
                    })?;
                }
                Action::Remove { path, .. } => {
                    fs::remove_file(path)
                        .map_err(|e| format!("Failed to remove {}: {e}", path.display()))?;
                }
            }
        }
    }

    for act in actions {
        let lbl = match act {
            Action::Restore { label, .. } | Action::Remove { label, .. } => label,
        };
        let _ = tx.send(JobUpdate::Log(lbl));
    }
    Ok(())
}

fn find_package_dll(pkg_dir: &Path, dll_name: &str) -> Option<PathBuf> {
    let direct = pkg_dir.join(dll_name);
    if direct.is_file() {
        return Some(direct);
    }
    let in_dist = pkg_dir.join("dist").join(dll_name);
    if in_dist.is_file() {
        return Some(in_dist);
    }
    None
}

pub(crate) fn is_official_fsr402_core(path: &Path) -> bool {
    let Ok(md) = fs::metadata(path) else {
        return false;
    };
    if !md.is_file() || md.len() < 15 * 1024 * 1024 {
        return false;
    }
    let vi = read_pe_version(path);
    !is_noexcuse_fg_pe(&vi) && vi.file_version.starts_with("4.0.2.")
}

pub(crate) fn is_official_fsr412_core(path: &Path) -> bool {
    let Ok(md) = fs::metadata(path) else {
        return false;
    };
    if !md.is_file() || md.len() < 40 * 1024 * 1024 || md.len() > 68 * 1024 * 1024 {
        return false;
    }
    let vi = read_pe_version(path);
    !is_noexcuse_sr_pe(&vi) && vi.file_version.starts_with("4.1.2.")
}

#[cfg_attr(all(windows, test), allow(dead_code))]
pub(crate) async fn run_cmd_streaming(
    mut cmd: tokio::process::Command,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<i32, String> {
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn process: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let tx_out = tx.clone();
    let h_out = tokio::spawn(async move {
        if let Some(out) = stdout {
            let mut reader = BufReader::new(out).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if !line.trim().is_empty() {
                    let _ = tx_out.send(JobUpdate::Log(line));
                }
            }
        }
    });
    let tx_err = tx.clone();
    let h_err = tokio::spawn(async move {
        if let Some(err) = stderr {
            let mut reader = BufReader::new(err).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if !line.trim().is_empty() {
                    let _ = tx_err.send(JobUpdate::Log(format!("[ERR] {line}")));
                }
            }
        }
    });
    let status = child
        .wait()
        .await
        .map_err(|e| format!("Process wait failed: {e}"))?;
    let _ = h_out.await;
    let _ = h_err.await;
    Ok(status.code().unwrap_or(-1))
}

/// Downloads official AMD FidelityFX SDK v2.4.0 (~242 MB) once and extracts whichever official core DLL(s)
/// (`fsr402_core.dll` and/or `fsr412_core.dll`) are missing into their shared `%LOCALAPPDATA%` cache directories.
pub async fn ensure_official_sdk_cores(
    client: &reqwest::Client,
    need_fg: bool,
    need_sr: bool,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<(), String> {
    let Some(local_app) = dirs::data_local_dir() else {
        return Err("Could not resolve %LOCALAPPDATA% directory.".into());
    };
    let fg_dir = local_app.join("RDNA3-MLFG");
    let sr_dir = local_app.join("FSR412_RDNA3_Opt");
    let fg_core = fg_dir.join("fsr402_core.dll");
    let sr_core = sr_dir.join("fsr412_core.dll");

    let missing_fg = need_fg && !is_official_fsr402_core(&fg_core);
    let missing_sr = need_sr && !is_official_fsr412_core(&sr_core);
    if !missing_fg && !missing_sr {
        return Ok(());
    }

    let _ = tx.send(JobUpdate::Log(
        "[INFO] Downloading official AMD FidelityFX SDK v2.4.0 (~242 MB) to extract official FSR core DLL(s)...".into(),
    ));
    let tmp_zip = std::env::temp_dir().join(format!(
        "FidelityFX-SDK-2.4.0-{}.zip",
        std::process::id()
    ));

    let resp = client
        .get(AMD_SDK_V240_ZIP_URL)
        .send()
        .await
        .map_err(|e| format!("AMD SDK download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "AMD SDK download returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let total = resp.content_length().unwrap_or(254_000_000).max(1);
    let mut out_file =
        File::create(&tmp_zip).map_err(|e| format!("Failed to create temp SDK ZIP: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut got: u64 = 0;
    let mut last_pct = 0u32;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("AMD SDK stream error: {e}"))?;
        out_file
            .write_all(&bytes)
            .map_err(|e| format!("AMD SDK write error: {e}"))?;
        got += bytes.len() as u64;
        let pct = ((got * 100) / total).min(100) as u32;
        if pct >= last_pct + 10 {
            last_pct = pct;
            let _ = tx.send(JobUpdate::Log(format!(
                "  Downloading AMD FidelityFX SDK v2.4.0... {pct}%"
            )));
        }
    }
    drop(out_file);

    let tmp_zip_clone = tmp_zip.clone();
    let fg_core_clone = fg_core.clone();
    let sr_core_clone = sr_core.clone();
    let extract_res = tokio::task::spawn_blocking(move || -> Result<(bool, bool), String> {
        let f = File::open(&tmp_zip_clone).map_err(|e| format!("Open SDK ZIP failed: {e}"))?;
        let mut archive =
            zip::ZipArchive::new(f).map_err(|e| format!("Invalid AMD SDK ZIP: {e}"))?;
        let mut got_fg = false;
        let mut got_sr = false;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| format!("ZIP entry error: {e}"))?;
            let entry_name = entry
                .name()
                .map_err(|e| format!("ZIP entry name error: {e}"))?;
            let name = entry_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let sz = entry.size();
            if !got_fg
                && name == "amd_fidelityfx_framegeneration_dx12.dll"
                && sz >= 15 * 1024 * 1024
                && !is_official_fsr402_core(&fg_core_clone)
            {
                if let Some(p) = fg_core_clone.parent() {
                    fs::create_dir_all(p).map_err(|e| format!("mkdir failed: {e}"))?;
                }
                let mut out = File::create(&fg_core_clone)
                    .map_err(|e| format!("create fsr402_core.dll failed: {e}"))?;
                std::io::copy(&mut entry, &mut out)
                    .map_err(|e| format!("extract fsr402_core.dll failed: {e}"))?;
                drop(out);
                if is_official_fsr402_core(&fg_core_clone) {
                    got_fg = true;
                } else {
                    let _ = fs::remove_file(&fg_core_clone);
                }
            } else if !got_sr
                && name == "amd_fidelityfx_upscaler_dx12.dll"
                && sz >= 40 * 1024 * 1024
                && !is_official_fsr412_core(&sr_core_clone)
            {
                if let Some(p) = sr_core_clone.parent() {
                    fs::create_dir_all(p).map_err(|e| format!("mkdir failed: {e}"))?;
                }
                let mut out = File::create(&sr_core_clone)
                    .map_err(|e| format!("create fsr412_core.dll failed: {e}"))?;
                std::io::copy(&mut entry, &mut out)
                    .map_err(|e| format!("extract fsr412_core.dll failed: {e}"))?;
                drop(out);
                if is_official_fsr412_core(&sr_core_clone) {
                    got_sr = true;
                } else {
                    let _ = fs::remove_file(&sr_core_clone);
                }
            }
            if got_fg && got_sr {
                break;
            }
        }
        Ok((got_fg, got_sr))
    })
    .await
    .map_err(|e| format!("SDK extract task failed: {e}"))?;
    let _ = fs::remove_file(&tmp_zip);
    let (got_fg, got_sr) = extract_res?;

    if got_fg {
        let _ = tx.send(JobUpdate::Log(format!(
            "[OK] Extracted official FSR 4.0.2 core -> {}",
            fg_core.display()
        )));
    }
    if got_sr {
        let _ = tx.send(JobUpdate::Log(format!(
            "[OK] Extracted official FSR 4.1.2 core -> {}",
            sr_core.display()
        )));
    }
    if need_fg && !is_official_fsr402_core(&fg_core) {
        return Err("Failed to extract official AMD FSR 4.0.2 core DLL from SDK.".into());
    }
    if need_sr && !is_official_fsr412_core(&sr_core) {
        return Err("Failed to extract official AMD FSR 4.1.2 core DLL from SDK.".into());
    }
    Ok(())
}

#[cfg_attr(all(windows, test), allow(dead_code))]
pub(crate) async fn ensure_dxc_exe(
    client: &reqwest::Client,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<PathBuf, String> {
    let Some(local_app) = dirs::data_local_dir() else {
        return Err("Could not resolve %LOCALAPPDATA%.".into());
    };
    let cands = [
        local_app.join("FSR412_RDNA3_Opt").join("dxc").join("bin").join("x64").join("dxc.exe"),
        local_app.join("RDNA3-MLFG").join("dxc").join("bin").join("x64").join("dxc.exe"),
    ];
    for c in &cands {
        if c.is_file() {
            return Ok(c.clone());
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join("dxc.exe");
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }
    let kits_root = Path::new("C:\\Program Files (x86)\\Windows Kits\\10\\bin");
    if let Ok(rd) = fs::read_dir(kits_root) {
        let mut versions: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        versions.sort();
        for v in versions.into_iter().rev() {
            let cand = v.join("x64").join("dxc.exe");
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }

    let _ = tx.send(JobUpdate::Log(
        "[INFO] Downloading Microsoft DXC (dxc_2025_02_20.zip) for one-time local shader compilation...".into(),
    ));
    let dxc_dir = local_app.join("FSR412_RDNA3_Opt").join("dxc");
    let tmp_zip = local_app.join("FSR412_RDNA3_Opt").join("dxc.zip");
    if let Some(p) = tmp_zip.parent() {
        let _ = fs::create_dir_all(p);
    }
    let resp = client
        .get(DXC_ZIP_URL)
        .send()
        .await
        .map_err(|e| format!("DXC download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("DXC download returned HTTP {}", resp.status().as_u16()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("DXC read failed: {e}"))?;
    fs::write(&tmp_zip, &bytes).map_err(|e| format!("DXC write failed: {e}"))?;

    let tmp_clone = tmp_zip.clone();
    let dir_clone = dxc_dir.clone();
    let res = tokio::task::spawn_blocking(move || extract_zip_pure(&tmp_clone, &dir_clone))
        .await
        .map_err(|e| format!("DXC extract task error: {e}"))?;
    let _ = fs::remove_file(&tmp_zip);
    res?;

    let exe = dxc_dir.join("bin").join("x64").join("dxc.exe");
    if exe.is_file() {
        Ok(exe)
    } else {
        Err("dxc.exe not found after extracting DXC archive.".into())
    }
}

/// Install NoExcuse-FG or NoExcuse-SR directly into OptiScaler v10+'s `OptiScaler/custom/` plugin tree.
/// - FG: `OptiScaler/custom/NoExcuse-FG/{ffx_fg,dlssg}/amd_fidelityfx_framegeneration_dx12.dll`
/// - SR: `OptiScaler/custom/NoExcuse-SR/ffx/amd_fidelityfx_upscaler_dx12.dll`
/// Also ensures both global FSR core DLLs + RDNA 2/3 shader caches exist and updates `OptiScaler.ini`
/// default provider keys when still set to `auto`.
pub async fn install_optiscaler_plugin(
    client: &reqwest::Client,
    pkg_dir: &Path,
    target_dir: &Path,
    is_fg: bool,
    is_rdna4: bool,
    fg_input_hint: &str,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<(), String> {
    check_target_dir(target_dir)?;
    let (dll_name, plugin_folder, subdirs): (&str, &str, &[&str]) = if is_fg {
        (
            "amd_fidelityfx_framegeneration_dx12.dll",
            "NoExcuse-FG",
            &["ffx_fg", "dlssg"],
        )
    } else {
        (
            "amd_fidelityfx_upscaler_dx12.dll",
            "NoExcuse-SR",
            &["ffx"],
        )
    };
    let src_dll = find_package_dll(pkg_dir, dll_name)
        .ok_or_else(|| format!("Package is missing {dll_name} in {}", pkg_dir.display()))?;

    let plugin_root = target_dir.join("OptiScaler").join("custom").join(plugin_folder);
    let dst_paths: Vec<PathBuf> = subdirs
        .iter()
        .map(|sub| plugin_root.join(sub).join(dll_name))
        .collect();

    if dir_needs_admin(target_dir) {
        let _ = tx.send(JobUpdate::Log(
            "[INFO] OptiScaler folder requires Administrator permission (UAC)...".into(),
        ));
        let mut cmds = Vec::new();
        for dst in &dst_paths {
            let parent = dst.parent().unwrap_or(&plugin_root);
            cmds.push(format!(
                "New-Item -ItemType Directory -Force -Path {} | Out-Null; Copy-Item -Force -LiteralPath {} -Destination {}",
                ps_single_quote(&parent.to_string_lossy()),
                ps_single_quote(&src_dll.to_string_lossy()),
                ps_single_quote(&dst.to_string_lossy()),
            ));
        }
        let ps_inner = format!(
            "$ErrorActionPreference = 'Stop'; try {{ {}; exit 0 }} catch {{ exit 1 }}",
            cmds.join("; ")
        );
        let rc = tokio::task::spawn_blocking(move || run_elevated_powershell(&ps_inner))
            .await
            .map_err(|e| format!("UAC task failed: {e}"))??;
        if rc != 0 {
            return Err(format!("Elevated OptiScaler plugin install failed (exit code {rc})"));
        }
    } else {
        for dst in &dst_paths {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
            }
            fs::copy(&src_dll, dst)
                .map_err(|e| format!("Failed to copy {} -> {}: {e}", src_dll.display(), dst.display()))?;
        }
    }

    for dst in &dst_paths {
        let _ = tx.send(JobUpdate::Log(format!(
            "[OK] Installed OptiScaler plugin -> {}",
            dst.display()
        )));
    }

    // Safely configure OptiScaler.ini so Frame Gen, Provider, Limiter, and Low Latency work
    // cleanly with NoExcuse-FG / NoExcuse-QC out of the box without Anti-Lag 2 conflicts.
    let opti_ini = target_dir.join("OptiScaler.ini");
    if opti_ini.is_file() {
        let set_if_auto = |sec: &str, key: &str, val: &str, also_replace: &[&str]| {
            let cur = read_ini_value(&opti_ini, sec, key, "auto");
            if cur.is_empty()
                || cur.eq_ignore_ascii_case("auto")
                || also_replace.iter().any(|r| cur.eq_ignore_ascii_case(r))
            {
                if write_ini_values(&opti_ini, sec, &[(key, val.to_string())]).is_ok() {
                    let _ = tx.send(JobUpdate::Log(format!(
                        "[OK] OptiScaler.ini: [{sec}] {key}={val}"
                    )));
                }
            }
        };

        if is_fg {
            let fg_in = match fg_input_hint {
                "dlssg" | "fsrfg" | "upscaler" => fg_input_hint,
                _ => "dlssg",
            };
            set_if_auto("FrameGen", "FGInput", fg_in, &["nofg"]);
            set_if_auto("FrameGen", "FGOutput", "fsrfg", &["nofg"]);
            if fg_in == "upscaler" {
                set_if_auto("FrameGen", "Enabled", "true", &["false"]);
            }
            set_if_auto("FSRFG", "Provider", "NoExcuse-FG", &[]);
            set_if_auto("FSRFG", "FramePacingTuning", "false", &["true"]);
            set_if_auto("Framerate", "FramerateLimit", "0.0", &[]);
            set_if_auto("fakenvapi", "LowLatencyOutput", "7", &["3"]);
        } else {
            set_if_auto("Upscalers", "Dx12Upscaler", "NoExcuse-SR", &[]);
        }
    }

    // Ensure global official core DLL + local RDNA 2/3 shader packs are ready for BOTH FG and SR!
    #[cfg(any(test, not(windows)))]
    let _ = (client, is_rdna4);
    #[cfg(all(not(test), not(windows)))]
    {
        use crate::linux::install::{deploy_plugin_assets, Mod};
        let kind = if is_fg { Mod::Fg } else { Mod::Sr };
        let dirs: Vec<&Path> = dst_paths.iter().filter_map(|p| p.parent()).collect();
        deploy_plugin_assets(kind, pkg_dir, &dirs, tx).await?;
    }
    #[cfg(all(not(test), windows))]
    {
        let Some(local_app) = dirs::data_local_dir() else {
            return Ok(());
        };

        if is_fg {
            let fg_cache = local_app.join("RDNA3-MLFG");
            let core_path = fg_cache.join("fsr402_core.dll");
            let core_ok = is_official_fsr402_core(&core_path);
            let ver_ok = fs::read_to_string(fg_cache.join("shader_pack_ver.txt"))
                .map(|s| s.trim() == "v1.5.6")
                .unwrap_or(false);
            let packs_ok = is_rdna4
                || (ver_ok
                    && fg_cache.join("rdna3_island.bin").is_file()
                    && fg_cache.join("rdna2_shaders.bin").is_file()
                    && fg_cache.join("rdna2_int8_shaders.bin").is_file()
                    && fg_cache.join("rdna2_int8_static_shaders.bin").is_file());

            if !core_ok || !packs_ok {
                let _ = tx.send(JobUpdate::Log(
                    "[INFO] Bootstrapping global FSR 4.0.2 core & shader cache in %LOCALAPPDATA%\\RDNA3-MLFG\\..."
                        .into(),
                ));
                if !core_ok {
                    ensure_official_sdk_cores(client, true, false, tx).await?;
                }
                if !is_rdna4 && !packs_ok {
                    let setup_ps1 = pkg_dir.join("setup_shaders.ps1");
                    if setup_ps1.is_file() {
                        let ps_inner = format!(
                            "& {} -OrigDll {} -OutDir {} -NoGui; exit $LASTEXITCODE",
                            ps_single_quote(&setup_ps1.to_string_lossy()),
                            ps_single_quote(&core_path.to_string_lossy()),
                            ps_single_quote(&fg_cache.to_string_lossy()),
                        );
                        let mut cmd = tokio::process::Command::new("powershell.exe");
                        cmd.args([
                            "-NoProfile",
                            "-NonInteractive",
                            "-ExecutionPolicy",
                            "Bypass",
                            "-Command",
                            &ps_inner,
                        ])
                        .current_dir(pkg_dir);
                        let code = run_cmd_streaming(cmd, tx).await?;
                        if code != 0 {
                            return Err(format!("FG shader setup exited with code {code}"));
                        }
                        let _ = fs::write(fg_cache.join("shader_pack_ver.txt"), "v1.5.6");
                    }
                }
                let _ = tx.send(JobUpdate::Log(
                    "[OK] Local FSR 4.0.2 core & shader packs ready in %LOCALAPPDATA%\\RDNA3-MLFG\\".into(),
                ));
            }
        } else {
            let sr_cache = local_app.join("FSR412_RDNA3_Opt");
            let core_path = sr_cache.join("fsr412_core.dll");
            let bin_path = sr_cache.join("fsr412_rdna3_opt.bin");
            let ver_path = sr_cache.join("shader_pack_ver.txt");
            let core_ok = is_official_fsr412_core(&core_path);
            let ver_ok = fs::read_to_string(&ver_path)
                .map(|s| s.trim() == "v2.2.0")
                .unwrap_or(false);
            let bin_ok = fs::metadata(&bin_path)
                .map(|m| m.is_file() && m.len() > 1024 * 1024)
                .unwrap_or(false);
            let packs_ok = is_rdna4 || (ver_ok && bin_ok);

            if !core_ok || !packs_ok {
                let _ = tx.send(JobUpdate::Log(
                    "[INFO] Bootstrapping global FSR 4.1.2 core & 528-shader cache in %LOCALAPPDATA%\\FSR412_RDNA3_Opt\\..."
                        .into(),
                ));
                if !core_ok {
                    ensure_official_sdk_cores(client, false, true, tx).await?;
                }
                if !is_rdna4 && !packs_ok {
                    let transpiler = pkg_dir.join("fsr412_transpiler.exe");
                    let shaders_dir = pkg_dir.join("shaders");
                    if transpiler.is_file() && shaders_dir.join("prepass_opt.hlsl").is_file() {
                        let dxc_exe = ensure_dxc_exe(client, tx).await?;
                        let _ = fs::create_dir_all(&sr_cache);
                        let mut cmd = tokio::process::Command::new(&transpiler);
                        cmd.arg(&core_path)
                            .arg(&bin_path)
                            .arg("--turbo")
                            .arg("--dxc")
                            .arg(&dxc_exe)
                            .arg("--shaders")
                            .arg(&shaders_dir)
                            .current_dir(pkg_dir);
                        let code = run_cmd_streaming(cmd, tx).await?;
                        if code != 0 {
                            return Err(format!("NoExcuse-SR shader transpilation exited with code {code}"));
                        }
                        let _ = fs::write(&ver_path, "v2.2.0");
                    }
                }
                let _ = tx.send(JobUpdate::Log(
                    "[OK] Local FSR 4.1.2 core & shader cache ready in %LOCALAPPDATA%\\FSR412_RDNA3_Opt\\".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Remove `OptiScaler/custom/NoExcuse-FG` or `OptiScaler/custom/NoExcuse-SR` and reset `OptiScaler.ini`
/// back to `auto` if it pointed to the removed plugin.
pub async fn uninstall_optiscaler_plugin(
    target_dir: &Path,
    is_fg: bool,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<(), String> {
    check_target_dir(target_dir)?;
    let plugin_folder = if is_fg { "NoExcuse-FG" } else { "NoExcuse-SR" };
    let plugin_root = target_dir.join("OptiScaler").join("custom").join(plugin_folder);
    if !plugin_root.exists() {
        let _ = tx.send(JobUpdate::Log(format!(
            "[INFO] OptiScaler plugin folder already absent: {}",
            plugin_root.display()
        )));
    } else if dir_needs_admin(target_dir) {
        let _ = tx.send(JobUpdate::Log(
            "[INFO] OptiScaler folder requires Administrator permission (UAC)...".into(),
        ));
        let ps_inner = format!(
            "$ErrorActionPreference = 'Stop'; try {{ Remove-Item -Recurse -Force -LiteralPath {}; exit 0 }} catch {{ exit 1 }}",
            ps_single_quote(&plugin_root.to_string_lossy())
        );
        let rc = tokio::task::spawn_blocking(move || run_elevated_powershell(&ps_inner))
            .await
            .map_err(|e| format!("UAC task failed: {e}"))??;
        if rc != 0 {
            return Err(format!("Elevated OptiScaler plugin uninstall failed (exit code {rc})"));
        }
        let _ = tx.send(JobUpdate::Log(format!(
            "[OK] Removed OptiScaler plugin -> {}",
            plugin_root.display()
        )));
    } else {
        fs::remove_dir_all(&plugin_root)
            .map_err(|e| format!("Failed to remove {}: {e}", plugin_root.display()))?;
        let _ = tx.send(JobUpdate::Log(format!(
            "[OK] Removed OptiScaler plugin -> {}",
            plugin_root.display()
        )));
    }

    let opti_ini = target_dir.join("OptiScaler.ini");
    if opti_ini.is_file() {
        let (sec, key, expected) = if is_fg {
            ("FSRFG", "Provider", "NoExcuse-FG")
        } else {
            ("Upscalers", "Dx12Upscaler", "NoExcuse-SR")
        };
        let cur = read_ini_value(&opti_ini, sec, key, "");
        if cur.eq_ignore_ascii_case(expected) {
            if write_ini_values(&opti_ini, sec, &[(key, "auto".to_string())]).is_ok() {
                let _ = tx.send(JobUpdate::Log(format!(
                    "[OK] OptiScaler.ini: reset [{sec}] {key}=auto"
                )));
            }
        }
        if is_fg {
            for (sec, key, vals) in [
                ("FrameGen", "FGInput", &["dlssg", "fsrfg", "upscaler"][..]),
                ("FrameGen", "FGOutput", &["fsrfg"][..]),
                ("FSRFG", "FramePacingTuning", &["false"][..]),
                ("Framerate", "FramerateLimit", &["0.0"][..]),
                ("fakenvapi", "LowLatencyOutput", &["7"][..]),
            ] {
                let v = read_ini_value(&opti_ini, sec, key, "");
                if vals.iter().any(|x| v.eq_ignore_ascii_case(x)) {
                    if write_ini_values(&opti_ini, sec, &[(key, "auto".to_string())]).is_ok() {
                        let _ = tx.send(JobUpdate::Log(format!(
                            "[OK] OptiScaler.ini: reset [{sec}] {key}=auto"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptiScalerManifest {
    pub version: String,
    pub proxy_dll: String,
    #[serde(default)]
    pub created_ini: bool,
    #[serde(default)]
    pub created_licenses: bool,
    #[serde(default)]
    pub copied_entries: Vec<String>,
}

pub fn resolve_optiscaler_package_dir(tag_dir: &Path) -> Option<PathBuf> {
    if is_excluded_path(tag_dir) || !tag_dir.is_dir() {
        return None;
    }
    if tag_dir.join("OptiScaler.dll").is_file() {
        return Some(tag_dir.to_path_buf());
    }
    if let Ok(rd) = fs::read_dir(tag_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && p.join("OptiScaler.dll").is_file() {
                return Some(p);
            }
        }
    }
    None
}

pub fn find_best_cached_optiscaler(pkg_root: &Path) -> Option<(String, PathBuf)> {
    let comp_dir = pkg_root.join("optiscaler");
    let rd = fs::read_dir(&comp_dir).ok()?;
    let mut best: Option<(String, PathBuf)> = None;
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let tag = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if let Some(resolved) = resolve_optiscaler_package_dir(&p) {
            let replace = best
                .as_ref()
                .map(|(bt, _)| {
                    let cmp = compare_semver(&tag, bt);
                    if cmp != 0 {
                        cmp > 0
                    } else {
                        tag > *bt
                    }
                })
                .unwrap_or(true);
            if replace {
                best = Some((tag, resolved));
            }
        }
    }
    best
}

fn is_optiscaler_v10_tag_or_asset(tag: &str, asset_name: &str) -> bool {
    if compare_semver(tag, "10.0.0-0") >= 0 {
        return true;
    }
    let tl = tag.to_ascii_lowercase();
    let al = asset_name.to_ascii_lowercase();
    tl.contains("v10.")
        || tl.starts_with("10.")
        || al.contains("v10.")
        || al.contains("_10.")
        || al.contains("-10.")
}

fn pick_optiscaler_archive_asset(rel: &serde_json::Value) -> Option<(String, String, u64)> {
    let assets = rel.get("assets")?.as_array()?;
    let mut zip_fallback: Option<(String, String, u64)> = None;
    for a in assets {
        let nm = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let dl = a
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let sz = a.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        if nm.is_empty() || dl.is_empty() {
            continue;
        }
        let nl = nm.to_ascii_lowercase();
        if nl.ends_with(".7z") {
            return Some((nm.to_string(), dl.to_string(), sz));
        }
        if nl.ends_with(".zip") && zip_fallback.is_none() {
            zip_fallback = Some((nm.to_string(), dl.to_string(), sz));
        }
    }
    zip_fallback
}

async fn fetch_optiscaler_repo_v10(
    client: &reqwest::Client,
    repo: &str,
    cache_key: &str,
    pkg_root: &Path,
    require_v10_marker: bool,
) -> Option<ReleaseInfo> {
    let disk_cache = load_release_cache(pkg_root, cache_key, false);
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page=10");
    let mut req = client
        .get(&url)
        .header("Accept", "application/vnd.github+json");
    if let Some(ref ce) = disk_cache {
        if !ce.etag.is_empty() {
            req = req.header("If-None-Match", &ce.etag);
        }
    }
    let resp = req.send().await.ok()?;
    if resp.status().as_u16() == 304 {
        if let Some(ce) = disk_cache {
            let mut ri = ce.release;
            ri.error = None;
            let exact = pkg_root.join("optiscaler").join(&ri.latest_tag);
            if let Some(resolved) = resolve_optiscaler_package_dir(&exact) {
                ri.cached_path = Some(resolved);
                ri.is_cached = true;
            } else {
                ri.cached_path = None;
                ri.is_cached = false;
            }
            if !ri.zip_url.is_empty() {
                return Some(ri);
            }
        }
        return None;
    }
    if !resp.status().is_success() {
        return None;
    }
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let arr = resp.json::<serde_json::Value>().await.ok()?;
    let list = arr.as_array()?;

    for item in list {
        if item.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let tag = item.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
        if tag.is_empty() {
            continue;
        }
        let Some((asset_name, asset_url, asset_size)) = pick_optiscaler_archive_asset(item) else {
            continue;
        };
        if require_v10_marker && !is_optiscaler_v10_tag_or_asset(tag, &asset_name) {
            continue;
        }
        let mut ri = ReleaseInfo {
            component: "optiscaler".to_string(),
            repo: repo.to_string(),
            latest_tag: tag.to_string(),
            title: repair_mojibake(
                item.get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(tag),
            ),
            published_at: item
                .get("published_at")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            body: repair_mojibake(item.get("body").and_then(|v| v.as_str()).unwrap_or("")),
            zip_name: asset_name,
            zip_url: asset_url,
            zip_size: asset_size,
            is_prerelease: item
                .get("prerelease")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            ..Default::default()
        };
        let exact = pkg_root.join("optiscaler").join(&ri.latest_tag);
        if let Some(resolved) = resolve_optiscaler_package_dir(&exact) {
            ri.cached_path = Some(resolved);
            ri.is_cached = true;
        }
        save_release_cache(pkg_root, cache_key, false, &etag, &ri);
        return Some(ri);
    }
    None
}

/// Fetches the latest OptiScaler v10+ release on demand:
/// 1. Prefers stable v10+ from `optiscaler/OptiScaler` when published,
/// 2. Falls back to `optiscaler/OptiScaler-nightly` v10+ builds,
/// 3. Falls back to locally cached OptiScaler v10 package if offline / rate-limited.
pub async fn fetch_optiscaler_v10_release(
    client: &reqwest::Client,
    pkg_root: &Path,
) -> ReleaseInfo {
    if let Some(stable_v10) = fetch_optiscaler_repo_v10(
        client,
        OPTISCALER_REPO,
        "optiscaler_stable",
        pkg_root,
        true,
    )
    .await
    {
        return stable_v10;
    }

    if let Some(nightly_v10) = fetch_optiscaler_repo_v10(
        client,
        OPTISCALER_NIGHTLY_REPO,
        "optiscaler_nightly",
        pkg_root,
        true,
    )
    .await
    {
        return nightly_v10;
    }

    if let Some(nightly_any) = fetch_optiscaler_repo_v10(
        client,
        OPTISCALER_NIGHTLY_REPO,
        "optiscaler_nightly",
        pkg_root,
        false,
    )
    .await
    {
        return nightly_any;
    }

    let mut ri = ReleaseInfo {
        component: "optiscaler".to_string(),
        repo: OPTISCALER_NIGHTLY_REPO.to_string(),
        ..Default::default()
    };
    if let Some((tag, path)) = find_best_cached_optiscaler(pkg_root) {
        ri.latest_tag = tag;
        ri.cached_path = Some(path);
        ri.is_cached = true;
    } else {
        ri.error = Some("Could not fetch OptiScaler v10 release from GitHub.".into());
    }
    ri
}

pub fn is_safe_archive_entry_path(rel_name: &str) -> bool {
    if rel_name.is_empty() {
        return false;
    }
    let p = Path::new(rel_name);
    for comp in p.components() {
        match comp {
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return false,
            _ => {}
        }
    }
    true
}

fn extract_7z_pure(archive_path: &Path, dst_dir: &Path) -> Result<(), String> {
    if dst_dir.exists() {
        let _ = fs::remove_dir_all(dst_dir);
    }
    fs::create_dir_all(dst_dir).map_err(|e| format!("Create dir failed: {e}"))?;

    sevenz_rust::decompress_file_with_extract_fn(archive_path, dst_dir, |entry, reader, dest| {
        if !is_safe_archive_entry_path(entry.name()) {
            return Err(sevenz_rust::Error::other(format!(
                "Blocked unsafe archive path: {}",
                entry.name()
            )));
        }
        sevenz_rust::default_entry_extract_fn(entry, reader, dest)
    })
    .map_err(|e| format!("7z extraction failed: {e}"))
}

pub async fn download_optiscaler_v10_package(
    client: &reqwest::Client,
    ri: &mut ReleaseInfo,
    pkg_root: &Path,
    tx: &mpsc::UnboundedSender<JobUpdate>,
    progress_base: f32,
    progress_span: f32,
) -> Result<PathBuf, String> {
    if ri.is_cached {
        if let Some(ref p) = ri.cached_path {
            if p.join("OptiScaler.dll").is_file() {
                let _ = tx.send(JobUpdate::Log(format!(
                    "[OK] Using cached OptiScaler v10 ({})",
                    ri.latest_tag
                )));
                return Ok(p.clone());
            }
        }
    }
    if ri.zip_url.is_empty() || ri.latest_tag.is_empty() {
        return Err(ri
            .error
            .clone()
            .unwrap_or_else(|| "No OptiScaler v10 archive asset available.".into()));
    }

    let comp_dir = pkg_root.join("optiscaler");
    let dst_dir = comp_dir.join(&ri.latest_tag);
    let archive_name = if ri.zip_name.is_empty() {
        "OptiScaler.7z".to_string()
    } else {
        ri.zip_name.clone()
    };
    let tmp_archive = comp_dir.join(&archive_name);
    let _ = fs::create_dir_all(&comp_dir);

    let _ = tx.send(JobUpdate::Log(format!(
        "Downloading OptiScaler v10: {} ({})...",
        archive_name, ri.latest_tag
    )));
    let _ = tx.send(JobUpdate::Progress {
        progress: progress_base + progress_span * 0.08,
        title: Some(format!("Downloading OptiScaler ({})...", ri.latest_tag)),
    });

    let resp = client
        .get(&ri.zip_url)
        .send()
        .await
        .map_err(|e| format!("OptiScaler download request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "OptiScaler download failed (HTTP {})",
            resp.status().as_u16()
        ));
    }

    let total = resp.content_length().unwrap_or(ri.zip_size).max(1);
    let mut out_file =
        File::create(&tmp_archive).map_err(|e| format!("Create temp archive failed: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut got: u64 = 0;
    let mut last_pct = 0u32;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("OptiScaler stream read failed: {e}"))?;
        out_file
            .write_all(&bytes)
            .map_err(|e| format!("Write OptiScaler archive failed: {e}"))?;
        got += bytes.len() as u64;
        let pct = ((got * 100) / total).min(100) as u32;
        if pct >= last_pct + 5 {
            last_pct = pct;
            let mapped = progress_base + progress_span * (0.08 + 0.67 * (pct as f32 / 100.0));
            let _ = tx.send(JobUpdate::Progress {
                progress: mapped,
                title: None,
            });
        }
    }
    drop(out_file);

    let _ = tx.send(JobUpdate::Log(format!(
        "Extracting {} to local cache...",
        archive_name
    )));
    let _ = tx.send(JobUpdate::Progress {
        progress: progress_base + progress_span * 0.85,
        title: Some("Extracting OptiScaler v10...".into()),
    });

    let is_7z = archive_name.to_ascii_lowercase().ends_with(".7z");
    let tmp_clone = tmp_archive.clone();
    let dst_clone = dst_dir.clone();
    let extract_res = tokio::task::spawn_blocking(move || {
        if is_7z {
            extract_7z_pure(&tmp_clone, &dst_clone)
        } else {
            extract_zip_pure(&tmp_clone, &dst_clone)
        }
    })
    .await
    .map_err(|e| format!("OptiScaler extract task error: {e}"))?;
    let _ = fs::remove_file(&tmp_archive);
    extract_res?;

    let resolved = resolve_optiscaler_package_dir(&dst_dir)
        .ok_or_else(|| "OptiScaler.dll not found inside extracted OptiScaler archive!".to_string())?;
    ri.cached_path = Some(resolved.clone());
    ri.is_cached = true;

    let _ = tx.send(JobUpdate::Log(format!(
        "[OK] OptiScaler v10 ready: {}",
        ri.latest_tag
    )));
    let _ = tx.send(JobUpdate::Progress {
        progress: progress_base + progress_span,
        title: None,
    });
    Ok(resolved)
}

/// Selects the first conflict-free host proxy DLL filename in `target_dir`:
/// `dxgi.dll` -> `winmm.dll` -> `version.dll` -> `dbghelp.dll`.
/// Never overwrites a third-party DLL (e.g. ReShade, SpecialK, game DLL, or Standalone NoExcuse).
pub fn select_optiscaler_proxy_name(target_dir: &Path) -> Result<&'static str, String> {
    for &cand in OPTISCALER_PROXY_CANDIDATES {
        let p = join_ci(target_dir, cand);
        if !p.exists() {
            return Ok(cand);
        }
        if p.is_file() {
            let vi = read_pe_version(&p);
            if is_optiscaler_pe(&vi) {
                return Ok(cand);
            }
        }
    }
    Err(
        "All supported OptiScaler proxy slots (dxgi.dll, winmm.dll, version.dll, dbghelp.dll) are occupied by third-party DLLs."
            .into(),
    )
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if is_excluded_path(src) || is_excluded_path(dst) {
        return Err("Access to this path is restricted.".into());
    }
    fs::create_dir_all(dst).map_err(|e| format!("Failed to create {}: {e}", dst.display()))?;
    let rd = fs::read_dir(src).map_err(|e| format!("Failed to read {}: {e}", src.display()))?;
    for entry in rd.flatten() {
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            copy_dir_recursive(&sp, &dp)?;
        } else if ft.is_file() {
            fs::copy(&sp, &dp)
                .map_err(|e| format!("Failed to copy {} -> {}: {e}", sp.display(), dp.display()))?;
        }
    }
    Ok(())
}

fn should_skip_optiscaler_root_entry(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    matches!(
        l.as_str(),
        "optiscaler.dll"
            | "optiscaler.ini"
            | "optiscaler"
            | "licenses"
            | "setup_windows.bat"
            | "setup_linux.sh"
            | "remove_optiscaler.bat"
            | "remove optiscaler.bat"
            | "streamlined_fetcher_windows.bat"
    ) || l.ends_with(".txt")
        || l.ends_with(".md")
        || l.ends_with(".bat")
        || l.ends_with(".sh")
}

/// Bootstraps OptiScaler v10 into `target_dir` (the game's `.exe` directory) using the first
/// conflict-free proxy DLL slot (`dxgi.dll` -> `winmm.dll` -> `version.dll` -> `dbghelp.dll`),
/// writes a manifest for clean uninstall, and ensures `OptiScaler/custom/` exists.
pub async fn install_optiscaler_v10_bootstrap(
    pkg_dir: &Path,
    target_dir: &Path,
    version_tag: &str,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<String, String> {
    check_target_dir(target_dir)?;
    let src_dll = pkg_dir.join("OptiScaler.dll");
    if !src_dll.is_file() {
        return Err(format!(
            "OptiScaler.dll not found in cached package: {}",
            pkg_dir.display()
        ));
    }

    let proxy_name = select_optiscaler_proxy_name(target_dir)?;
    let dst_proxy = join_ci(target_dir, proxy_name);
    let src_ini = pkg_dir.join("OptiScaler.ini");
    let dst_ini = target_dir.join("OptiScaler.ini");
    let create_ini = src_ini.is_file() && !dst_ini.exists();
    let src_opti_dir = pkg_dir.join("OptiScaler");
    let dst_opti_dir = target_dir.join("OptiScaler");
    let dst_custom_dir = dst_opti_dir.join("custom");
    let src_licenses = pkg_dir.join("Licenses");
    let dst_licenses = target_dir.join("Licenses");
    let create_licenses = src_licenses.is_dir() && !dst_licenses.exists();

    let mut extra_entries: Vec<(PathBuf, PathBuf, bool, String)> = Vec::new();
    if let Ok(rd) = fs::read_dir(pkg_dir) {
        for e in rd.flatten() {
            let nm = e.file_name().to_string_lossy().to_string();
            if should_skip_optiscaler_root_entry(&nm) {
                continue;
            }
            let sp = e.path();
            let dp = target_dir.join(&nm);
            if dp.exists() {
                continue;
            }
            if let Ok(ft) = e.file_type() {
                if ft.is_dir() || ft.is_file() {
                    extra_entries.push((sp, dp, ft.is_dir(), nm));
                }
            }
        }
    }

    let manifest = OptiScalerManifest {
        version: version_tag.to_string(),
        proxy_dll: proxy_name.to_string(),
        created_ini: create_ini,
        created_licenses: create_licenses,
        copied_entries: extra_entries.iter().map(|(_, _, _, n)| n.clone()).collect(),
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("Failed to serialize OptiScaler manifest: {e}"))?;
    let manifest_path = optiscaler_manifest_path(target_dir);

    let _ = tx.send(JobUpdate::Log(format!(
        "[INFO] Installing OptiScaler v10 ({version_tag}) -> {} as {proxy_name}...",
        target_dir.display()
    )));

    if dir_needs_admin(target_dir) {
        let _ = tx.send(JobUpdate::Log(
            "[INFO] Game folder requires Administrator permission (UAC)...".into(),
        ));
        let tmp_manifest = std::env::temp_dir().join(format!(
            "noexcuse_opti_manifest_{}.json",
            std::process::id()
        ));
        fs::write(&tmp_manifest, &manifest_json)
            .map_err(|e| format!("Failed to write temp manifest: {e}"))?;

        let mut cmds = vec![
            format!(
                "Copy-Item -Force -LiteralPath {} -Destination {}",
                ps_single_quote(&src_dll.to_string_lossy()),
                ps_single_quote(&dst_proxy.to_string_lossy()),
            ),
            format!(
                "New-Item -ItemType Directory -Force -Path {} | Out-Null",
                ps_single_quote(&dst_custom_dir.to_string_lossy()),
            ),
        ];
        if src_opti_dir.is_dir() {
            cmds.push(format!(
                "Copy-Item -Recurse -Force -Path {} -Destination {}",
                ps_single_quote(&format!("{}\\*", src_opti_dir.to_string_lossy())),
                ps_single_quote(&dst_opti_dir.to_string_lossy()),
            ));
        }
        if create_ini {
            cmds.push(format!(
                "Copy-Item -Force -LiteralPath {} -Destination {}",
                ps_single_quote(&src_ini.to_string_lossy()),
                ps_single_quote(&dst_ini.to_string_lossy()),
            ));
        }
        if create_licenses {
            cmds.push(format!(
                "Copy-Item -Recurse -Force -LiteralPath {} -Destination {}",
                ps_single_quote(&src_licenses.to_string_lossy()),
                ps_single_quote(&dst_licenses.to_string_lossy()),
            ));
        }
        for (sp, dp, is_dir, _) in &extra_entries {
            if *is_dir {
                cmds.push(format!(
                    "Copy-Item -Recurse -Force -LiteralPath {} -Destination {}",
                    ps_single_quote(&sp.to_string_lossy()),
                    ps_single_quote(&dp.to_string_lossy()),
                ));
            } else {
                cmds.push(format!(
                    "Copy-Item -Force -LiteralPath {} -Destination {}",
                    ps_single_quote(&sp.to_string_lossy()),
                    ps_single_quote(&dp.to_string_lossy()),
                ));
            }
        }
        cmds.push(format!(
            "Copy-Item -Force -LiteralPath {} -Destination {}",
            ps_single_quote(&tmp_manifest.to_string_lossy()),
            ps_single_quote(&manifest_path.to_string_lossy()),
        ));

        let ps_inner = format!(
            "$ErrorActionPreference = 'Stop'; try {{ {}; exit 0 }} catch {{ exit 1 }}",
            cmds.join("; ")
        );
        let rc = tokio::task::spawn_blocking(move || run_elevated_powershell(&ps_inner))
            .await
            .map_err(|e| format!("UAC task failed: {e}"))??;
        let _ = fs::remove_file(&tmp_manifest);
        if rc != 0 {
            return Err(format!(
                "Elevated OptiScaler v10 install failed (exit code {rc})"
            ));
        }
    } else {
        fs::copy(&src_dll, &dst_proxy).map_err(|e| {
            format!(
                "Failed to copy OptiScaler.dll -> {}: {e}",
                dst_proxy.display()
            )
        })?;
        if src_opti_dir.is_dir() {
            copy_dir_recursive(&src_opti_dir, &dst_opti_dir)?;
        }
        fs::create_dir_all(&dst_custom_dir)
            .map_err(|e| format!("Failed to create OptiScaler/custom: {e}"))?;
        if create_ini {
            fs::copy(&src_ini, &dst_ini)
                .map_err(|e| format!("Failed to copy OptiScaler.ini: {e}"))?;
        }
        if create_licenses {
            copy_dir_recursive(&src_licenses, &dst_licenses)?;
        }
        for (sp, dp, is_dir, _) in &extra_entries {
            if *is_dir {
                copy_dir_recursive(sp, dp)?;
            } else {
                fs::copy(sp, dp).map_err(|e| {
                    format!("Failed to copy {} -> {}: {e}", sp.display(), dp.display())
                })?;
            }
        }
        fs::write(&manifest_path, &manifest_json)
            .map_err(|e| format!("Failed to write OptiScaler manifest: {e}"))?;
    }

    let _ = tx.send(JobUpdate::Log(format!(
        "[OK] OptiScaler v10 installed -> {} (proxy: {proxy_name})",
        target_dir.display()
    )));
    Ok(proxy_name.to_string())
}

fn is_safe_to_remove_optiscaler_proxy(proxy_path: &Path) -> bool {
    if !proxy_path.is_file() {
        return false;
    }
    let vi = read_pe_version(proxy_path);
    if is_optiscaler_pe(&vi) {
        return true;
    }
    #[cfg(test)]
    {
        if let Ok(bytes) = fs::read(proxy_path) {
            if bytes.starts_with(b"OPTISCALER_MOCK_DLL") {
                return true;
            }
        }
    }
    false
}

/// Cleanly removes a Launcher-managed OptiScaler v10 installation (including NoExcuse plugins
/// under `OptiScaler/custom/`, verified OptiScaler host proxy DLL, and manifest-recorded files).
pub async fn uninstall_optiscaler_v10_bootstrap(
    target_dir: &Path,
    tx: &mpsc::UnboundedSender<JobUpdate>,
) -> Result<(), String> {
    check_target_dir(target_dir)?;
    let manifest_path = optiscaler_manifest_path(target_dir);
    let raw = fs::read_to_string(&manifest_path).map_err(|_| {
        "OptiScaler in this folder was not installed by NoExcuse Launcher (manifest missing)."
            .to_string()
    })?;
    let manifest: OptiScalerManifest = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid OptiScaler manifest: {e}"))?;

    let mut files_to_remove: Vec<PathBuf> = Vec::new();
    let mut dirs_to_remove: Vec<PathBuf> = Vec::new();

    if !manifest.proxy_dll.is_empty() {
        let proxy_path = join_ci(target_dir, &manifest.proxy_dll);
        if proxy_path.is_file() {
            if is_safe_to_remove_optiscaler_proxy(&proxy_path) {
                files_to_remove.push(proxy_path);
            } else {
                let _ = tx.send(JobUpdate::Log(format!(
                    "[WARN] Skipped removing {} — file is not identified as OptiScaler.dll",
                    manifest.proxy_dll
                )));
            }
        }
    }

    if manifest.created_ini {
        let ini_p = target_dir.join("OptiScaler.ini");
        if ini_p.is_file() {
            files_to_remove.push(ini_p);
        }
    }
    let log_p = target_dir.join("OptiScaler.log");
    if log_p.is_file() {
        files_to_remove.push(log_p);
    }

    for entry_name in &manifest.copied_entries {
        if !is_safe_archive_entry_path(entry_name) {
            continue;
        }
        let ep = target_dir.join(entry_name);
        if ep.is_dir() {
            dirs_to_remove.push(ep);
        } else if ep.is_file() {
            files_to_remove.push(ep);
        }
    }

    if manifest.created_licenses {
        let lic = target_dir.join("Licenses");
        if lic.is_dir() {
            dirs_to_remove.push(lic);
        }
    }

    let opti_dir = target_dir.join("OptiScaler");
    if opti_dir.is_dir() {
        dirs_to_remove.push(opti_dir);
    }

    if dir_needs_admin(target_dir) {
        let _ = tx.send(JobUpdate::Log(
            "[INFO] Removing OptiScaler v10 requires Administrator permission (UAC)...".into(),
        ));
        let mut cmds = Vec::new();
        for f in &files_to_remove {
            cmds.push(format!(
                "Remove-Item -Force -LiteralPath {}",
                ps_single_quote(&f.to_string_lossy())
            ));
        }
        for d in &dirs_to_remove {
            cmds.push(format!(
                "Remove-Item -Recurse -Force -LiteralPath {}",
                ps_single_quote(&d.to_string_lossy())
            ));
        }
        if !cmds.is_empty() {
            let ps_inner = format!(
                "$ErrorActionPreference = 'Stop'; try {{ {}; exit 0 }} catch {{ exit 1 }}",
                cmds.join("; ")
            );
            let rc = tokio::task::spawn_blocking(move || run_elevated_powershell(&ps_inner))
                .await
                .map_err(|e| format!("UAC task failed: {e}"))??;
            if rc != 0 {
                return Err(format!(
                    "Elevated OptiScaler v10 uninstall failed (exit code {rc})"
                ));
            }
        }
    } else {
        for f in &files_to_remove {
            fs::remove_file(f)
                .map_err(|e| format!("Failed to remove {}: {e}", f.display()))?;
        }
        for d in &dirs_to_remove {
            fs::remove_dir_all(d)
                .map_err(|e| format!("Failed to remove {}: {e}", d.display()))?;
        }
    }

    for f in &files_to_remove {
        let _ = tx.send(JobUpdate::Log(format!("[REMOVED] {}", f.display())));
    }
    for d in &dirs_to_remove {
        let _ = tx.send(JobUpdate::Log(format!("[REMOVED] {}", d.display())));
    }
    let _ = tx.send(JobUpdate::Log(
        "[OK] OptiScaler v10 & NoExcuse plugins cleanly removed.".into(),
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const H1: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const H2: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    #[test]
    fn lookup_sha_exact_and_path_boundaries() {
        let sums = format!(
            "\u{feff}{H1}  other_pkg.zip\n{H2} *dist/pkg.zip\n"
        );
        assert_eq!(lookup_sha_in_sums(&sums, "pkg.zip").as_deref(), Some(H2));
        assert_eq!(lookup_sha_in_sums(&sums, "other_pkg.zip").as_deref(), Some(H1));

        // Must NOT match partial suffix without path boundary
        let only_other = format!("{H1}  other_pkg.zip\n");
        assert_eq!(lookup_sha_in_sums(&only_other, "pkg.zip"), None);
    }

    #[test]
    fn lookup_sha_windows_backslash_and_case_insensitive() {
        let upper = H1.to_ascii_uppercase();
        let sums = format!("{upper}  release\\NoExcuseLauncher-Setup.exe\r\n");
        assert_eq!(
            lookup_sha_in_sums(&sums, "noexcuseLauncher-setup.exe").as_deref(),
            Some(H1)
        );
    }

    #[test]
    fn lookup_sha_rejects_malformed_lines() {
        let sums = format!(
            "not-a-valid-hash  pkg.zip\n\
             zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz  pkg.zip\n\
             {H1}pkg.zip\n\
             şğıöüçŞĞİÖÜÇ  pkg.zip\n"
        );
        assert_eq!(lookup_sha_in_sums(&sums, "pkg.zip"), None);
    }

    #[tokio::test]
    async fn optiscaler_plugin_install_and_uninstall_round_trip() {
        let tmp = std::env::temp_dir().join(format!("noexcuse_opti_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let pkg_fg = tmp.join("pkg_fg");
        let pkg_sr = tmp.join("pkg_sr");
        let game_dir = tmp.join("game");
        fs::create_dir_all(&pkg_fg).unwrap();
        fs::create_dir_all(&pkg_sr).unwrap();
        fs::create_dir_all(game_dir.join("OptiScaler").join("custom")).unwrap();
        fs::write(pkg_fg.join("amd_fidelityfx_framegeneration_dx12.dll"), b"FG_BYTES").unwrap();
        fs::write(pkg_sr.join("amd_fidelityfx_upscaler_dx12.dll"), b"SR_BYTES").unwrap();

        let client = build_http_client();
        let (tx, _rx) = mpsc::unbounded_channel();
        // Create OptiScaler.ini with auto providers to also test INI auto-sync & reset
        fs::write(
            game_dir.join("OptiScaler.ini"),
            "[Upscalers]\r\nDx12Upscaler=auto\r\n\r\n[FrameGen]\r\nFGInput=auto\r\nFGOutput=auto\r\n\r\n[FSRFG]\r\nProvider=auto\r\nFramePacingTuning=auto\r\n\r\n[Framerate]\r\nFramerateLimit=auto\r\n\r\n[fakenvapi]\r\nLowLatencyOutput=auto\r\n",
        )
        .unwrap();
        install_optiscaler_plugin(&client, &pkg_fg, &game_dir, true, true, "dlssg", &tx)
            .await
            .unwrap();
        install_optiscaler_plugin(&client, &pkg_sr, &game_dir, false, true, "dlssg", &tx)
            .await
            .unwrap();

        let ffx_fg = game_dir.join("OptiScaler").join("custom").join("NoExcuse-FG").join("ffx_fg").join("amd_fidelityfx_framegeneration_dx12.dll");
        let dlssg = game_dir.join("OptiScaler").join("custom").join("NoExcuse-FG").join("dlssg").join("amd_fidelityfx_framegeneration_dx12.dll");
        let ffx_sr = game_dir.join("OptiScaler").join("custom").join("NoExcuse-SR").join("ffx").join("amd_fidelityfx_upscaler_dx12.dll");
        assert_eq!(fs::read(&ffx_fg).unwrap(), b"FG_BYTES");
        assert_eq!(fs::read(&dlssg).unwrap(), b"FG_BYTES");
        assert_eq!(fs::read(&ffx_sr).unwrap(), b"SR_BYTES");
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "FrameGen", "FGInput", ""),
            "dlssg"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "FrameGen", "FGOutput", ""),
            "fsrfg"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "FSRFG", "Provider", ""),
            "NoExcuse-FG"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "FSRFG", "FramePacingTuning", ""),
            "false"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "Framerate", "FramerateLimit", ""),
            "0.0"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "fakenvapi", "LowLatencyOutput", ""),
            "7"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "Upscalers", "Dx12Upscaler", ""),
            "NoExcuse-SR"
        );

        uninstall_optiscaler_plugin(&game_dir, true, &tx).await.unwrap();
        uninstall_optiscaler_plugin(&game_dir, false, &tx).await.unwrap();
        assert!(!game_dir.join("OptiScaler").join("custom").join("NoExcuse-FG").exists());
        assert!(!game_dir.join("OptiScaler").join("custom").join("NoExcuse-SR").exists());
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "FrameGen", "FGInput", ""),
            "auto"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "FrameGen", "FGOutput", ""),
            "auto"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "FSRFG", "Provider", ""),
            "auto"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "fakenvapi", "LowLatencyOutput", ""),
            "auto"
        );
        assert_eq!(
            read_ini_value(&game_dir.join("OptiScaler.ini"), "Upscalers", "Dx12Upscaler", ""),
            "auto"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn repair_mojibake_fixes_utf8_as_cp1252() {
        let broken = "NoExcuse-FG v1.7.0 â€” Smooth Adaptive FG (1.0Ã—â€“6.0Ã—) â†’ 2Ã—â€“6Ã—";
        assert_eq!(
            repair_mojibake(broken),
            "NoExcuse-FG v1.7.0 — Smooth Adaptive FG (1.0×–6.0×) → 2×–6×"
        );
        let clean = "NoExcuse-FG v1.7.0 — Smooth Adaptive FG (1.0×–6.0×)";
        assert_eq!(repair_mojibake(clean), clean);
    }

    #[test]
    fn optiscaler_proxy_selection_respects_third_party_conflicts() {
        let tmp = std::env::temp_dir().join(format!("noexcuse_proxy_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        // Empty dir -> dxgi.dll
        assert_eq!(select_optiscaler_proxy_name(&tmp).unwrap(), "dxgi.dll");

        // Third-party dxgi.dll (e.g. ReShade) -> falls back to winmm.dll
        fs::write(tmp.join("dxgi.dll"), b"RESHADE_DLL").unwrap();
        assert_eq!(select_optiscaler_proxy_name(&tmp).unwrap(), "winmm.dll");

        // Occupy winmm.dll and version.dll -> dbghelp.dll
        fs::write(tmp.join("winmm.dll"), b"OTHER_1").unwrap();
        fs::write(tmp.join("version.dll"), b"OTHER_2").unwrap();
        assert_eq!(select_optiscaler_proxy_name(&tmp).unwrap(), "dbghelp.dll");

        // All 4 occupied -> Err
        fs::write(tmp.join("dbghelp.dll"), b"OTHER_3").unwrap();
        assert!(select_optiscaler_proxy_name(&tmp).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn archive_path_traversal_guard_blocks_unsafe_entries() {
        assert!(is_safe_archive_entry_path("OptiScaler.dll"));
        assert!(is_safe_archive_entry_path("OptiScaler/D3D12_Optiscaler/D3D12Core.dll"));
        assert!(!is_safe_archive_entry_path(""));
        assert!(!is_safe_archive_entry_path("../evil.dll"));
        assert!(!is_safe_archive_entry_path("OptiScaler/../../evil.dll"));
        assert!(!is_safe_archive_entry_path("/abs/evil.dll"));
    }

    #[tokio::test]
    async fn optiscaler_v10_bootstrap_install_and_clean_uninstall_round_trip() {
        let tmp = std::env::temp_dir().join(format!("noexcuse_boot_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let pkg = tmp.join("opti_pkg");
        let game = tmp.join("game_exe_dir");
        fs::create_dir_all(pkg.join("OptiScaler").join("D3D12_Optiscaler")).unwrap();
        fs::create_dir_all(pkg.join("Licenses")).unwrap();
        fs::create_dir_all(&game).unwrap();

        fs::write(pkg.join("OptiScaler.dll"), b"OPTISCALER_MOCK_DLL_BYTES").unwrap();
        fs::write(pkg.join("OptiScaler.ini"), b"[Upscalers]\r\nDx12Upscaler=auto\r\n").unwrap();
        fs::write(pkg.join("setup_windows.bat"), b"@echo off\r\n").unwrap();
        fs::write(pkg.join("OptiScaler").join("D3D12_Optiscaler").join("D3D12Core.dll"), b"D3D12").unwrap();
        fs::write(pkg.join("Licenses").join("LICENSE.txt"), b"MIT").unwrap();

        // Pre-existing third-party dxgi.dll (e.g. ReShade) must be untouched!
        fs::write(game.join("dxgi.dll"), b"THIRD_PARTY_RESHADE").unwrap();

        let (tx, _rx) = mpsc::unbounded_channel();
        let chosen = install_optiscaler_v10_bootstrap(&pkg, &game, "nightly-20261229", &tx)
            .await
            .unwrap();
        assert_eq!(chosen, "winmm.dll");
        assert_eq!(fs::read(game.join("dxgi.dll")).unwrap(), b"THIRD_PARTY_RESHADE");
        assert_eq!(fs::read(game.join("winmm.dll")).unwrap(), b"OPTISCALER_MOCK_DLL_BYTES");
        assert!(game.join("OptiScaler.ini").is_file());
        assert!(game.join("OptiScaler").join("custom").is_dir());
        assert!(game.join("OptiScaler").join("D3D12_Optiscaler").join("D3D12Core.dll").is_file());
        assert!(optiscaler_manifest_path(&game).is_file());
        assert!(!game.join("setup_windows.bat").exists());

        // Clean uninstall removes winmm.dll, OptiScaler/, OptiScaler.ini, Licenses/ — leaves dxgi.dll intact!
        uninstall_optiscaler_v10_bootstrap(&game, &tx).await.unwrap();
        assert_eq!(fs::read(game.join("dxgi.dll")).unwrap(), b"THIRD_PARTY_RESHADE");
        assert!(!game.join("winmm.dll").exists());
        assert!(!game.join("OptiScaler").exists());
        assert!(!game.join("OptiScaler.ini").exists());
        assert!(!game.join("Licenses").exists());

        let _ = fs::remove_dir_all(&tmp);
    }
}
