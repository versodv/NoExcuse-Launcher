//! One-time builds of the FSR shader packs, replacing `setup_shaders.ps1`.
//!
//! The build order and compiler flags follow the script that ships in the same package, which
//! stays the reference when a new mod release changes them.

use super::wine::{scratch_dir, win_arg, Wine};
use crate::core::updater::{ensure_dxc_exe, run_cmd_streaming, JobUpdate};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;

type Tx = UnboundedSender<JobUpdate>;

pub const FG_PACKS: [&str; 4] = [
    "rdna3_island.bin",
    "rdna2_shaders.bin",
    "rdna2_int8_shaders.bin",
    "rdna2_int8_static_shaders.bin",
];
pub const SR_PACK: &str = "fsr412_rdna3_opt.bin";
const STAMP: &str = "shader_pack_ver.txt";

/// `$ShaderPackVer` from the package's installer: which pack version this release expects.
fn pack_version(pkg_dir: &Path) -> Result<String, String> {
    let script = pkg_dir.join("install_game.ps1");
    fs::read_to_string(&script)
        .ok()
        .and_then(|t| parse_pack_version(&t))
        .ok_or_else(|| format!("No shader pack version found in {}", script.display()))
}

fn parse_pack_version(script: &str) -> Option<String> {
    let rest = script
        .lines()
        .find_map(|l| l.trim().strip_prefix("$ShaderPackVer"))?;
    let value = rest.trim_start().strip_prefix('=')?.trim();
    let value = value.strip_prefix('"')?.split('"').next()?;
    (!value.is_empty()).then(|| value.to_string())
}

fn is_current(cache: &Path, version: &str, packs: &[&str]) -> bool {
    fs::read_to_string(cache.join(STAMP)).is_ok_and(|s| s.trim() == version)
        && packs
            .iter()
            .all(|p| fs::metadata(cache.join(p)).is_ok_and(|m| m.len() > 0))
}

/// Directory removed again when the build ends, whether or not it succeeded.
struct Scratch(PathBuf);

impl Scratch {
    fn dir(&self, name: &str) -> Result<PathBuf, String> {
        let d = self.0.join(name);
        fs::create_dir_all(&d).map_err(|e| format!("Failed to create {}: {e}", d.display()))?;
        Ok(d)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn log(tx: &Tx, line: impl Into<String>) {
    let _ = tx.send(JobUpdate::Log(line.into()));
}

/// Runs one of the packages' tools. The limit is far above what a slow CPU needs and only keeps
/// a tool that hangs inside Wine from blocking the launcher forever.
async fn run_tool(name: &str, cmd: tokio::process::Command, tx: &Tx) -> Result<(), String> {
    const LIMIT: Duration = Duration::from_secs(20 * 60);
    match tokio::time::timeout(LIMIT, run_cmd_streaming(cmd, tx)).await {
        Ok(Ok(0)) => Ok(()),
        Ok(Ok(code)) => Err(format!("{name} failed (exit code {code})")),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(format!("{name} did not finish within {} minutes and was stopped", LIMIT.as_secs() / 60)),
    }
}

/// Moves finished packs into the cache and stamps them last, so an interrupted build is
/// never mistaken for a complete one.
fn publish(work: &Path, cache: &Path, packs: &[&str], version: &str) -> Result<(), String> {
    fs::create_dir_all(cache).map_err(|e| format!("Failed to create {}: {e}", cache.display()))?;
    let _ = fs::remove_file(cache.join(STAMP));
    for pack in packs {
        let built = work.join(pack);
        if !fs::metadata(&built).is_ok_and(|m| m.len() > 0) {
            return Err(format!("The shader build did not produce {pack}"));
        }
        fs::copy(&built, cache.join(pack)).map_err(|e| format!("Failed to cache {pack}: {e}"))?;
    }
    fs::write(cache.join(STAMP), version).map_err(|e| format!("Failed to write {STAMP}: {e}"))
}

/// Makes sure the four FG packs for this package are in `cache`.
pub async fn ensure_fg_packs(
    client: &reqwest::Client,
    pkg_dir: &Path,
    core: &Path,
    cache: &Path,
    tx: &Tx,
) -> Result<(), String> {
    let version = pack_version(pkg_dir)?;
    if is_current(cache, &version, &FG_PACKS) {
        return Ok(());
    }
    let dxc = ensure_dxc_exe(client, tx).await?; // before Wine, whose server does not wait long
    let wine = Wine::start().await?;
    log(tx, format!("[INFO] Building the FG shader packs once, using {}...", wine.description()));

    let work = Scratch(scratch_dir("fg-shaders")?);
    let tools = pkg_dir.join("tools_bin");
    let build = FgBuild { wine: &wine, dxc: &dxc, tools: &tools, tx };

    log(tx, "[1/4] Extracting and disassembling the FSR 4.0.2 shaders...");
    let all = work.dir("all_4k")?;
    let ll = work.dir("all_4k_ll")?;
    build.tool("extract_4k_shaders", &[win_arg(core), win_arg(&all)]).await?;
    let extracted = passes(&all, ".dxbc")?;
    if extracted.len() < 180 {
        return Err(format!(
            "Expected at least 180 frame generation shaders in the FSR 4.0.2 core, found {}",
            extracted.len()
        ));
    }
    let dumps = extracted
        .iter()
        .map(|pass| Dxc {
            args: vec!["-dumpbin".into(), win_arg(&all.join(format!("{pass}.dxbc")))],
            stdout_to: Some(ll.join(format!("{pass}.ll"))),
        })
        .collect();
    build.dxc(dumps).await?;

    log(tx, "[2/4] Building the RDNA 3 pack...");
    let island = work.dir("island")?;
    build.tool("transpile_fp8_island", &[win_arg(&ll), win_arg(&island)]).await?;
    build.tool("gen_rdna3_fasternet", &[win_arg(&island), "1".into(), "4".into()]).await?;
    build.compile(&island, "_fp16", &island, true).await?;
    let out = |i: usize| win_arg(&work.0.join(FG_PACKS[i]));
    build.tool("pack_island", &[win_arg(&island), out(0)]).await?;

    log(tx, "[3/4] Building the RDNA 2 pack...");
    let raw = work.dir("rdna2_raw")?;
    let r2 = work.dir("rdna2")?;
    build.tool("transpile_rdna2_swm", &[win_arg(&ll), win_arg(&raw)]).await?;
    build.tool("patch_rdna2_fast_swm", &[win_arg(&raw), win_arg(&r2)]).await?;
    build.tool("gen_rdna2_conv", &[win_arg(&r2)]).await?;
    build.tool("gen_rdna2_fasternet", &[win_arg(&r2)]).await?;
    build.compile(&r2, "_rdna2", &r2, true).await?;
    build.tool("pack_rdna2", &[win_arg(&r2), win_arg(&island), out(1)]).await?;

    log(tx, "[4/4] Building the RDNA 2 INT8 packs...");
    for (i, flag) in [(2, "--int8"), (3, "--int8-static")] {
        // Passes the INT8 generators do not replace keep their FP16 version.
        let dir = work.dir(flag.trim_start_matches('-'))?;
        copy_shaders(&r2, &dir, "_rdna2.dxbc")?;
        build.tool("gen_rdna2_conv", &[win_arg(&dir), flag.into()]).await?;
        build.tool("gen_rdna2_fasternet", &[win_arg(&dir), flag.into()]).await?;
        build.compile(&dir, "_rdna2", &dir, true).await?;

        let odd = if flag == "--int8-static" {
            let odd = work.dir("int8-static-odd")?;
            copy_shaders(&island, &odd, "_fp16.dxbc")?;
            build.compile(&dir, "_fp16", &odd, false).await?;
            odd
        } else {
            island.clone()
        };
        build
            .tool("pack_rdna2", &[win_arg(&dir), win_arg(&odd), out(i), flag.into()])
            .await?;
    }

    publish(&work.0, cache, &FG_PACKS, &version)?;
    log(tx, "[OK] FG shader packs are ready and shared by all games");
    Ok(())
}

/// Makes sure the SR shader cache for this package is in `cache`.
pub async fn ensure_sr_pack(
    client: &reqwest::Client,
    pkg_dir: &Path,
    core: &Path,
    cache: &Path,
    tx: &Tx,
) -> Result<(), String> {
    let version = pack_version(pkg_dir)?;
    if is_current(cache, &version, &[SR_PACK]) {
        return Ok(());
    }
    let dxc = ensure_dxc_exe(client, tx).await?; // before Wine, whose server does not wait long
    let wine = Wine::start_d3d12().await?;
    log(tx, format!("[INFO] Building the SR shader cache once, using {}...", wine.description()));

    let work = Scratch(scratch_dir("sr-shaders")?);
    let mut cmd = wine.command(&pkg_dir.join("fsr412_transpiler.exe"));
    cmd.arg(win_arg(core))
        .arg(win_arg(&work.0.join(SR_PACK)))
        .arg("--turbo")
        .arg("--dxc")
        .arg(win_arg(&dxc))
        .arg("--shaders")
        .arg(win_arg(&pkg_dir.join("shaders")))
        .current_dir(&work.0);
    run_tool("fsr412_transpiler.exe", cmd, tx).await?;
    publish(&work.0, cache, &[SR_PACK], &version)?;
    log(tx, "[OK] SR shader cache is ready and shared by all games");
    Ok(())
}

/// Names of the `mlfi_4k_passN` files in `dir` that end in `suffix`, without the suffix.
fn passes(dir: &Path, suffix: &str) -> Result<Vec<String>, String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("Failed to read {}: {e}", dir.display()))?;
    let mut out: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let pass = name.strip_suffix(suffix)?;
            let number = pass.strip_prefix("mlfi_4k_pass")?;
            number.parse::<u32>().ok().map(|_| pass.to_string())
        })
        .collect();
    out.sort();
    Ok(out)
}

fn copy_shaders(from: &Path, to: &Path, suffix: &str) -> Result<(), String> {
    for pass in passes(from, suffix)? {
        let name = format!("{pass}{suffix}");
        fs::copy(from.join(&name), to.join(&name)).map_err(|e| format!("Failed to copy {name}: {e}"))?;
    }
    Ok(())
}

struct Dxc {
    args: Vec<OsString>,
    stdout_to: Option<PathBuf>,
}

struct FgBuild<'a> {
    wine: &'a Wine,
    dxc: &'a Path,
    tools: &'a Path,
    tx: &'a Tx,
}

impl FgBuild<'_> {
    async fn tool(&self, name: &str, args: &[OsString]) -> Result<(), String> {
        let exe = self.tools.join(format!("{name}.exe"));
        if !exe.is_file() {
            return Err(format!("This NoExcuse-FG package has no {name}.exe"));
        }
        let mut cmd = self.wine.command(&exe);
        cmd.args(args);
        run_tool(&format!("{name}.exe"), cmd, self.tx).await
    }

    /// Compiles every `<pass><suffix>.hlsl` in `src` to `<pass><suffix>.dxbc` in `dst`.
    async fn compile(&self, src: &Path, suffix: &str, dst: &Path, native_16bit: bool) -> Result<(), String> {
        let tasks = passes(src, &format!("{suffix}.hlsl"))?
            .into_iter()
            .map(|pass| {
                let mut args: Vec<OsString> =
                    vec!["-T".into(), "cs_6_6".into(), "-E".into(), pass.clone().into()];
                if native_16bit {
                    args.push("-enable-16bit-types".into());
                }
                args.extend([
                    "-O3".into(),
                    "-Fo".into(),
                    win_arg(&dst.join(format!("{pass}{suffix}.dxbc"))),
                    win_arg(&src.join(format!("{pass}{suffix}.hlsl"))),
                ]);
                Dxc { args, stdout_to: None }
            })
            .collect();
        self.dxc(tasks).await
    }

    async fn dxc(&self, tasks: Vec<Dxc>) -> Result<(), String> {
        let limit = std::thread::available_parallelism().map_or(4, |n| n.get());
        let mut running = JoinSet::new();
        for task in tasks {
            if running.len() >= limit {
                if let Some(done) = running.join_next().await {
                    done.map_err(|e| e.to_string())??;
                }
            }
            let mut cmd = self.wine.command(self.dxc);
            cmd.args(&task.args).stdout(Stdio::piped()).stderr(Stdio::piped());
            running.spawn(async move {
                let out = cmd.output().await.map_err(|e| format!("Failed to run dxc: {e}"))?;
                if !out.status.success() {
                    return Err(format!(
                        "dxc failed ({}) for {:?}: {}",
                        out.status,
                        task.args.last(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                match task.stdout_to {
                    Some(p) => fs::write(&p, &out.stdout)
                        .map_err(|e| format!("Failed to write {}: {e}", p.display())),
                    None => Ok(()),
                }
            });
        }
        while let Some(done) = running.join_next().await {
            done.map_err(|e| e.to_string())??;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_version_comes_from_the_package_script() {
        let script = "# x\r\n$ShaderPackVer = \"v1.7.3\"\r\n$CompatShaderPackVers = @(\"v1.7.2\")\r\n";
        assert_eq!(parse_pack_version(script).as_deref(), Some("v1.7.3"));
        assert_eq!(parse_pack_version("$ShaderPackVer = \"\""), None);
        assert_eq!(parse_pack_version("param()"), None);
    }

    #[test]
    fn cache_is_current_only_with_matching_stamp_and_all_packs() {
        let dir = std::env::temp_dir().join(format!("noexcuse_packs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let work = dir.join("work");
        let cache = dir.join("cache");
        fs::create_dir_all(&work).unwrap();

        assert!(publish(&work, &cache, &[SR_PACK], "v1").is_err());
        assert!(!is_current(&cache, "v1", &[SR_PACK]));

        fs::write(work.join(SR_PACK), b"pack").unwrap();
        publish(&work, &cache, &[SR_PACK], "v1").unwrap();
        assert!(is_current(&cache, "v1", &[SR_PACK]));
        assert!(!is_current(&cache, "v2", &[SR_PACK]));
        assert!(!is_current(&cache, "v1", &FG_PACKS));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn passes_ignores_unrelated_files() {
        let dir = std::env::temp_dir().join(format!("noexcuse_passes_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for f in ["mlfi_4k_pass2_rdna2.hlsl", "mlfi_4k_pass10_rdna2.hlsl", "mlfi_4k_pass2.dxbc", "common.hlsl", "mlfi_4k_passX_rdna2.hlsl"] {
            fs::write(dir.join(f), b"").unwrap();
        }
        assert_eq!(passes(&dir, "_rdna2.hlsl").unwrap(), ["mlfi_4k_pass10", "mlfi_4k_pass2"]);
        assert_eq!(passes(&dir, ".dxbc").unwrap(), ["mlfi_4k_pass2"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
