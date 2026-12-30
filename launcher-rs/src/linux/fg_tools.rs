//! The programs that build the FG shader packs.
//!
//! NoExcuse-FG releases contain them only as Windows programs, and its licence does not let
//! anyone else publish builds. It does let every user compile the original source for personal
//! use, so the launcher downloads the release's source from the mod's own repository and
//! compiles it on the user's PC. Wine runs the Windows programs where that is not possible.

use super::shaders::log;
use super::wine::{find_in_path, find_wine, win_arg, Wine};
use crate::core::updater::{ensure_dxc_exe, extract_zip_pure, sha256_file_hex, JobUpdate, FG_REPO};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;

type Tx = UnboundedSender<JobUpdate>;

const TOOLS: [&str; 9] = [
    "extract_4k_shaders",
    "transpile_fp8_island",
    "gen_rdna3_fasternet",
    "pack_island",
    "transpile_rdna2_swm",
    "patch_rdna2_fast_swm",
    "gen_rdna2_conv",
    "gen_rdna2_fasternet",
    "pack_rdna2",
];

/// Linux build of the DXC release that the packages' `setup_shaders.ps1` uses.
const DXC_URL: &str = "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.8.2502/linux_dxc_2025_02_20.x86_64.tar.gz";
const DXC_SHA256: &str = "e0580d90dbf6053a783ddd8d5153285f0606e5deaad17a7a6452f03acdf88c71";

/// Stands in for the Windows header in the two pack tools. They only use it to look up the
/// compression functions of `ntdll.dll`, and store the pack uncompressed when there are none.
const WINDOWS_H: &str = "\
#pragma once
#include <cstdint>
#define NTAPI
typedef int32_t LONG;
typedef uint32_t ULONG, *PULONG;
typedef uint16_t USHORT;
typedef unsigned char *PUCHAR;
typedef void *PVOID, *HMODULE;
static inline HMODULE GetModuleHandleA(const char *) { return nullptr; }
static inline void *GetProcAddress(HMODULE, const char *) { return nullptr; }
";

pub struct FgTools {
    /// Runs the Windows programs. `None` for tools compiled on this PC.
    wine: Option<Wine>,
    dir: PathBuf,
    dxc: PathBuf,
}

impl FgTools {
    /// `work` is an empty directory that lives as long as the build.
    pub async fn prepare(client: &reqwest::Client, pkg_dir: &Path, work: &Path, tx: &Tx) -> Result<Self, String> {
        let native_error = match Self::native(client, pkg_dir, work, tx).await {
            Ok(tools) => return Ok(tools),
            Err(e) => e,
        };
        if find_wine().is_none() {
            return Err(format!(
                "{native_error}. Wine or Proton can build the shader packs too, but neither was \
                 found. Install g++ or Wine, then try again."
            ));
        }
        log(tx, format!("[INFO] {native_error}. Using the Windows tools through Wine instead."));
        let dxc = ensure_dxc_exe(client, tx).await?; // before Wine, whose server does not wait long
        let wine = Wine::start().await?;
        log(tx, format!("[INFO] Running the tools with {}", wine.description()));
        Ok(Self { wine: Some(wine), dir: pkg_dir.join("tools_bin"), dxc })
    }

    async fn native(client: &reqwest::Client, pkg_dir: &Path, work: &Path, tx: &Tx) -> Result<Self, String> {
        let compiler = ["g++", "clang++", "c++"]
            .into_iter()
            .find_map(find_in_path)
            .ok_or("No C++ compiler (g++ or clang++) is installed")?;
        let tag = release_tag(pkg_dir).ok_or("The version of this NoExcuse-FG package is unknown")?;
        let dxc = ensure_linux_dxc(client, work, tx).await?;

        log(tx, format!("[INFO] Compiling the NoExcuse-FG {tag} shader tools for this PC..."));
        let zip = work.join("source.zip");
        let url = format!("https://github.com/{FG_REPO}/archive/refs/tags/{tag}.zip");
        download(client, &url, &zip).await?;
        let unpacked = work.join("source");
        let source = tokio::task::spawn_blocking(move || {
            extract_zip_pure(&zip, &unpacked)?;
            source_root(&unpacked).ok_or_else(|| "The NoExcuse-FG source has no tools folder".to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        let dir = work.join("bin");
        compile(&compiler, &source, &dir).await?;
        Ok(Self { wine: None, dir, dxc })
    }

    /// A path in the form the tools understand.
    pub fn arg(&self, path: &Path) -> OsString {
        match self.wine {
            Some(_) => win_arg(path),
            None => path.into(),
        }
    }

    pub fn tool(&self, name: &str) -> Result<Command, String> {
        let file = if self.wine.is_some() { format!("{name}.exe") } else { name.to_string() };
        let program = self.dir.join(&file);
        if !program.is_file() {
            return Err(format!("This NoExcuse-FG package has no {file}"));
        }
        Ok(self.command(&program))
    }

    pub fn dxc(&self) -> Command {
        self.command(&self.dxc)
    }

    fn command(&self, program: &Path) -> Command {
        match &self.wine {
            Some(wine) => wine.command(program),
            None => {
                let mut cmd = Command::new(program);
                cmd.kill_on_drop(true);
                cmd
            }
        }
    }
}

/// The release a package came from. Packages are cached in `packages/fg/<tag>`, and some
/// archives add a folder of their own below that.
fn release_tag(pkg_dir: &Path) -> Option<&str> {
    pkg_dir
        .ancestors()
        .find(|p| p.parent().is_some_and(|parent| parent.ends_with("packages/fg")))?
        .file_name()?
        .to_str()
}

/// GitHub puts everything in one folder named after the repository and tag.
fn source_root(unpacked: &Path) -> Option<PathBuf> {
    fs::read_dir(unpacked)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("tools").is_dir())
}

async fn compile(compiler: &Path, source: &Path, out: &Path) -> Result<(), String> {
    let include = out.join("include");
    fs::create_dir_all(&include)
        .and_then(|()| fs::write(include.join("windows.h"), WINDOWS_H))
        .map_err(|e| format!("Failed to write {}: {e}", include.display()))?;
    let mut running = JoinSet::new();
    for name in TOOLS {
        let mut cmd = Command::new(compiler);
        cmd.args(["-O2", "-std=c++17", "-I"])
            .arg(&include)
            .arg(source.join("tools").join(format!("{name}.cpp")))
            .arg("-o")
            .arg(out.join(name))
            .kill_on_drop(true);
        running.spawn(async move { check(cmd, &format!("Compiling {name}")).await });
    }
    while let Some(done) = running.join_next().await {
        done.map_err(|e| e.to_string())??;
    }
    Ok(())
}

async fn ensure_linux_dxc(client: &reqwest::Client, work: &Path, tx: &Tx) -> Result<PathBuf, String> {
    let dir = dirs::data_local_dir()
        .ok_or("Could not resolve the user data directory")?
        .join("RDNA3-MLFG")
        .join("dxc-linux");
    let dxc = dir.join("bin").join("dxc");
    if !dxc.is_file() {
        log(tx, "[INFO] Downloading Microsoft's shader compiler (DXC) for Linux...");
        let archive = work.join("dxc.tar.gz");
        download(client, DXC_URL, &archive).await?;
        if sha256_file_hex(&archive)? != DXC_SHA256 {
            return Err("The downloaded DXC does not have the expected checksum".into());
        }
        // Renamed when complete, so an interrupted install is never mistaken for a finished one.
        let part = dir.with_extension("part");
        for old in [&part, &dir] {
            let _ = fs::remove_dir_all(old);
        }
        fs::create_dir_all(&part).map_err(|e| format!("Failed to create {}: {e}", part.display()))?;
        let mut tar = Command::new("tar");
        tar.arg("-xzf").arg(&archive).arg("-C").arg(&part);
        check(tar, "Unpacking DXC").await?;
        fs::rename(&part, &dir).map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    }
    let mut version = Command::new(&dxc);
    version.arg("--version");
    check(version, "Starting DXC").await?; // fails on other CPUs and C libraries
    Ok(dxc)
}

async fn download(client: &reqwest::Client, url: &str, to: &Path) -> Result<(), String> {
    let failed = |e: reqwest::Error| format!("Download failed: {e}");
    let response = client.get(url).send().await.map_err(failed)?;
    let bytes = response.error_for_status().map_err(failed)?.bytes().await.map_err(failed)?;
    fs::write(to, &bytes).map_err(|e| format!("Failed to write {}: {e}", to.display()))
}

/// Runs `cmd` and turns a failure into the first error line it printed.
async fn check(mut cmd: Command, what: &str) -> Result<(), String> {
    let out = cmd.output().await.map_err(|e| format!("{what} failed: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let reason = stderr.lines().find(|l| l.contains("error")).or(stderr.lines().next());
    Err(format!("{what} failed: {}", reason.unwrap_or("no error message").trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_tag_is_the_folder_below_packages_fg() {
        let tag = |p: &str| release_tag(Path::new(p)).map(str::to_string);
        assert_eq!(tag("/d/packages/fg/v1.7.3").as_deref(), Some("v1.7.3"));
        assert_eq!(tag("/d/packages/fg/v1.7.3/noexcuse-fg").as_deref(), Some("v1.7.3"));
        assert_eq!(tag("/d/packages/fg"), None);
        assert_eq!(tag("/d/packages/sr/v2.2.6"), None);
    }

    /// Uses the Windows names the way the mod's pack tools do.
    #[tokio::test]
    async fn tools_that_look_up_ntdll_compile_and_find_nothing() {
        let Some(compiler) = find_in_path("g++").or_else(|| find_in_path("clang++")) else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("noexcuse_fg_tools_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("tools")).unwrap();
        let program = "#include <windows.h>\n\
            typedef LONG (NTAPI *Fn)(USHORT, PUCHAR, ULONG, PULONG, PVOID);\n\
            int main() {\n\
              HMODULE dll = GetModuleHandleA(\"ntdll.dll\");\n\
              auto fn = (Fn)GetProcAddress(dll, \"RtlCompressBuffer\");\n\
              return dll || fn;\n\
            }\n";
        for name in TOOLS {
            fs::write(dir.join("tools").join(format!("{name}.cpp")), program).unwrap();
        }
        let out = dir.join("bin");
        compile(&compiler, &dir, &out).await.unwrap();
        check(Command::new(out.join("pack_island")), "run").await.unwrap();

        fs::write(dir.join("tools/pack_rdna2.cpp"), "int main() { return x; }").unwrap();
        let error = compile(&compiler, &dir, &out).await.unwrap_err();
        assert!(error.starts_with("Compiling pack_rdna2 failed: ") && error.contains("error"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
