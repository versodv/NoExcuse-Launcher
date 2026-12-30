//! One-time builds of the FSR shader packs, replacing `setup_shaders.ps1`.
//!
//! The build order and compiler flags follow the script that ships in the same package, which
//! stays the reference when a new mod release changes them.

use super::fg_tools::FgTools;
use super::native_tools::{self, NativeTools};
use super::wine::{scratch_dir, win_arg, Wine};
use crate::core::updater::{ensure_dxc_exe, run_cmd_streaming, sha256_file_hex, JobUpdate, SR_REPO};
use crate::gpu::GpuInfo;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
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
pub(super) const STAMP: &str = "shader_pack_ver.txt";

/// `$ShaderPackVer` from the package's installer: which pack version this release expects.
pub(super) fn pack_version(pkg_dir: &Path) -> Result<String, String> {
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

pub(super) fn log(tx: &Tx, line: impl Into<String>) {
    let _ = tx.send(JobUpdate::Log(line.into()));
}

/// Runs one of the packages' tools. The limit is far above what a slow CPU needs and only keeps
/// a tool that hangs inside Wine from blocking the launcher forever.
async fn run_tool(name: &str, cmd: Command, tx: &Tx) -> Result<(), String> {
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
    log(tx, "[INFO] Building the FG shader packs once...");
    let work = Scratch(scratch_dir("fg-shaders")?);
    let tools = FgTools::prepare(client, pkg_dir, &work.dir("tools")?, tx).await?;
    let build = FgBuild { tools: &tools, tx };
    let arg = |p: &Path| tools.arg(p);

    log(tx, "[1/4] Extracting and disassembling the FSR 4.0.2 shaders...");
    let all = work.dir("all_4k")?;
    let ll = work.dir("all_4k_ll")?;
    build.tool("extract_4k_shaders", &[arg(core), arg(&all)]).await?;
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
            args: vec!["-dumpbin".into(), arg(&all.join(format!("{pass}.dxbc")))],
            stdout_to: Some(ll.join(format!("{pass}.ll"))),
        })
        .collect();
    build.dxc(dumps).await?;

    log(tx, "[2/4] Building the RDNA 3 pack...");
    let island = work.dir("island")?;
    build.tool("transpile_fp8_island", &[arg(&ll), arg(&island)]).await?;
    build.tool("gen_rdna3_fasternet", &[arg(&island), "1".into(), "4".into()]).await?;
    build.compile(&island, "_fp16", &island, true).await?;
    let out = |i: usize| arg(&work.0.join(FG_PACKS[i]));
    build.tool("pack_island", &[arg(&island), out(0)]).await?;

    log(tx, "[3/4] Building the RDNA 2 pack...");
    let raw = work.dir("rdna2_raw")?;
    let r2 = work.dir("rdna2")?;
    build.tool("transpile_rdna2_swm", &[arg(&ll), arg(&raw)]).await?;
    build.tool("patch_rdna2_fast_swm", &[arg(&raw), arg(&r2)]).await?;
    build.tool("gen_rdna2_conv", &[arg(&r2)]).await?;
    build.tool("gen_rdna2_fasternet", &[arg(&r2)]).await?;
    build.compile(&r2, "_rdna2", &r2, true).await?;
    build.tool("pack_rdna2", &[arg(&r2), arg(&island), out(1)]).await?;

    log(tx, "[4/4] Building the RDNA 2 INT8 packs...");
    for (i, flag) in [(2, "--int8"), (3, "--int8-static")] {
        // Passes the INT8 generators do not replace keep their FP16 version.
        let dir = work.dir(flag.trim_start_matches('-'))?;
        copy_shaders(&r2, &dir, "_rdna2.dxbc")?;
        build.tool("gen_rdna2_conv", &[arg(&dir), flag.into()]).await?;
        build.tool("gen_rdna2_fasternet", &[arg(&dir), flag.into()]).await?;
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
            .tool("pack_rdna2", &[arg(&dir), arg(&odd), out(i), flag.into()])
            .await?;
    }

    publish(&work.0, cache, &FG_PACKS, &version)?;
    log(tx, "[OK] FG shader packs are ready and shared by all games");
    Ok(())
}

/// The only build of the FSR 4.1.2 library that `stand_ins/fsr412_shaders.h` describes. It is the
/// one in AMD's SDK 2.4.0, which the launcher downloads.
const FSR412_SHA256: &str = "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace";

/// Which of AMD's two FSR 4.1.2 INT8 shader sets the SR mod uses on a GPU. As in the mod's
/// `apu_compat.h`, all APUs but Strix Halo use the RDNA 2 set.
fn sr_shader_set(gpu: &GpuInfo) -> Option<&'static str> {
    match (gpu.vendor_id, gpu.device_id) {
        (0x1002, 0x7440..=0x749F | 0x1586) => Some("rdna3"),
        (0x1002, 0x73A0..=0x73FF) => Some("rdna2"),
        (0x1002, 0x163F | 0x1435 | 0x164D | 0x1681 | 0x164E | 0x1506 | 0x15BF | 0x15C8 | 0x150E | 0x1114) => {
            Some("rdna2")
        }
        _ => None,
    }
}

/// Whether the SR shader cache can be built without Proton on this PC.
pub fn can_build_sr_natively(gpu: &GpuInfo, pkg_dir: &Path) -> bool {
    sr_shader_set(gpu).is_some() && native_tools::available(SR_REPO, pkg_dir)
}

/// The Linux build of the SR tool, except for its arguments, and the path of its DXC.
async fn native_sr_tool(
    client: &reqwest::Client,
    pkg_dir: &Path,
    core: &Path,
    gpu: &GpuInfo,
    work: &Path,
    tx: &Tx,
) -> Result<(Command, PathBuf), String> {
    let set = sr_shader_set(gpu).ok_or_else(|| format!("The native build does not know the GPU {}", gpu.name))?;
    if sha256_file_hex(core)? != FSR412_SHA256 {
        return Err("The native build does not know this build of the FSR 4.1.2 library".into());
    }
    let tools = NativeTools::prepare(client, SR_REPO, pkg_dir, &["src/fsr412_transpiler.cpp"], work, tx).await?;
    let mut cmd = Command::new(tools.bin.join("fsr412_transpiler"));
    cmd.env("NOEXCUSE_GPU_DEVICE_ID", format!("{:04X}", gpu.device_id))
        .env("NOEXCUSE_FSR4_SHADERS", set)
        .env("TMPDIR", work)
        .kill_on_drop(true);
    Ok((cmd, tools.dxc))
}

/// Makes sure the SR shader cache for this package is in `cache`.
pub async fn ensure_sr_pack(
    client: &reqwest::Client,
    pkg_dir: &Path,
    core: &Path,
    gpu: &GpuInfo,
    cache: &Path,
    tx: &Tx,
) -> Result<(), String> {
    let version = pack_version(pkg_dir)?;
    if is_current(cache, &version, &[SR_PACK]) {
        return Ok(());
    }
    log(tx, "[INFO] Building the SR shader cache once...");
    let work = Scratch(scratch_dir("sr-shaders")?);
    let mut wine = None; // has to outlive the tool
    let (mut cmd, dxc) = match native_sr_tool(client, pkg_dir, core, gpu, &work.dir("tools")?, tx).await {
        Ok(tool) => tool,
        Err(e) => {
            log(tx, format!("[INFO] {e}. Using the Windows tool through Proton instead."));
            let dxc = ensure_dxc_exe(client, tx).await?; // before Wine, whose server does not wait long
            let wine = wine.insert(Wine::start_d3d12().await?);
            log(tx, format!("[INFO] Running the tool with {}", wine.description()));
            (wine.command(&pkg_dir.join("fsr412_transpiler.exe")), dxc)
        }
    };
    let arg = |p: &Path| if wine.is_some() { win_arg(p) } else { p.into() };
    cmd.arg(arg(core))
        .arg(arg(&work.0.join(SR_PACK)))
        .arg("--turbo")
        .arg("--dxc")
        .arg(arg(&dxc))
        .arg("--shaders")
        .arg(arg(&pkg_dir.join("shaders")))
        .current_dir(&work.0);
    run_tool("fsr412_transpiler", cmd, tx).await?;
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
    tools: &'a FgTools,
    tx: &'a Tx,
}

impl FgBuild<'_> {
    async fn tool(&self, name: &str, args: &[OsString]) -> Result<(), String> {
        let mut cmd = self.tools.tool(name)?;
        cmd.args(args);
        run_tool(name, cmd, self.tx).await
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
                    self.tools.arg(&dst.join(format!("{pass}{suffix}.dxbc"))),
                    self.tools.arg(&src.join(format!("{pass}{suffix}.hlsl"))),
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
            let mut cmd = self.tools.dxc();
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
    fn sr_shader_set_follows_the_mod() {
        let set = |vendor_id, device_id| {
            sr_shader_set(&GpuInfo { vendor_id, device_id, ..GpuInfo::default() })
        };
        assert_eq!(set(0x1002, 0x747E), Some("rdna3")); // RX 7800 XT
        assert_eq!(set(0x1002, 0x73BF), Some("rdna2")); // RX 6800
        assert_eq!(set(0x1002, 0x163F), Some("rdna2")); // Steam Deck
        assert_eq!(set(0x1002, 0x15BF), Some("rdna2")); // Radeon 780M
        assert_eq!(set(0x1002, 0x731F), None); // RX 5700
        assert_eq!(set(0x10DE, 0x747E), None);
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
