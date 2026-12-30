//! Linux builds of the mods' shader tools.
//!
//! The mods' releases contain these tools only as Windows programs, and their licence does not
//! let anyone else publish builds. It does let every user compile the original source for
//! personal use. The headers in `stand_ins/`, which are part of the launcher, take the place of
//! the Windows ones.
//!
//! Official builds of the launcher bring the tools along, compiled by `scripts/build_linux.sh`.
//! If they do not fit the installed mod, or in a launcher built from source, the launcher
//! downloads the source of the installed release from the mod's repository and compiles it.

use super::shaders::{log, pack_version, STAMP};
use super::wine::find_in_path;
use crate::core::updater::{extract_zip_pure, sha256_file_hex, JobUpdate};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;

type Tx = UnboundedSender<JobUpdate>;

/// Linux build of the DXC release that the packages' Windows scripts use.
const DXC_URL: &str = "https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.8.2502/linux_dxc_2025_02_20.x86_64.tar.gz";
const DXC_SHA256: &str = "e0580d90dbf6053a783ddd8d5153285f0606e5deaad17a7a6452f03acdf88c71";

const STAND_INS: [(&str, &str); 5] = [
    ("windows.h", include_str!("stand_ins/windows.h")),
    ("dxgi1_6.h", include_str!("stand_ins/dxgi1_6.h")),
    ("d3d12.h", include_str!("stand_ins/d3d12.h")),
    ("ffx_api_dx12.h", include_str!("stand_ins/ffx_api_dx12.h")),
    ("fsr412_shaders.h", include_str!("stand_ins/fsr412_shaders.h")),
];

fn find_compiler() -> Option<PathBuf> {
    ["g++", "clang++", "c++"].into_iter().find_map(find_in_path)
}

/// `lib/noexcuse-launcher/tools` next to the `bin` folder that the launcher runs from.
fn bundle_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.join("lib/noexcuse-launcher/tools"))
}

/// Tools in `bundle` that produce the pack version that the installed release of `repo` expects.
/// Mods only raise that version when their tools change, so it outlasts most mod updates.
fn bundled_tools(bundle: &Path, repo: &str, pkg_dir: &Path) -> Option<PathBuf> {
    let dir = bundle.join(Path::new(repo).file_name()?);
    let version = fs::read_to_string(dir.join(STAMP)).ok()?;
    (version.trim() == pack_version(pkg_dir).ok()?).then_some(dir)
}

/// Whether `NativeTools::prepare` has a chance to succeed.
pub fn available(repo: &str, pkg_dir: &Path) -> bool {
    find_compiler().is_some() || bundle_dir().is_some_and(|b| bundled_tools(&b, repo, pkg_dir).is_some())
}

pub struct NativeTools {
    /// Contains the compiled programs, named after their source files.
    pub bin: PathBuf,
    pub dxc: PathBuf,
}

impl NativeTools {
    /// Finds or compiles `sources`, paths inside the `repo` that `pkg_dir` is a release of.
    /// `work` is an empty directory that lives as long as the tools are needed.
    pub async fn prepare(
        client: &reqwest::Client,
        repo: &str,
        pkg_dir: &Path,
        sources: &[&str],
        work: &Path,
        tx: &Tx,
    ) -> Result<Self, String> {
        if let Some(bin) = bundle_dir().and_then(|b| bundled_tools(&b, repo, pkg_dir)) {
            return Ok(Self { bin, dxc: ensure_dxc(client, work, tx).await? });
        }
        let compiler = find_compiler().ok_or("No C++ compiler (g++ or clang++) is installed")?;
        let tag = release_tag(pkg_dir).ok_or("The version of the installed mod package is unknown")?;
        let dxc = ensure_dxc(client, work, tx).await?;

        log(tx, format!("[INFO] Compiling the shader tools of {repo} {tag} for this PC..."));
        let zip = work.join("source.zip");
        download(client, &format!("https://github.com/{repo}/archive/refs/tags/{tag}.zip"), &zip).await?;
        let unpacked = work.join("source");
        let root = tokio::task::spawn_blocking(move || {
            extract_zip_pure(&zip, &unpacked)?;
            // GitHub puts everything in one folder named after the repository and tag.
            let entry = fs::read_dir(&unpacked).ok().and_then(|mut d| d.next()?.ok());
            entry.map(|e| e.path()).ok_or_else(|| "The mod's source archive is empty".to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        let bin = work.join("bin");
        compile(&compiler, &root, sources, &bin).await?;
        Ok(Self { bin, dxc })
    }
}

/// The release a package came from. Packages are cached in `packages/<mod>/<tag>`, and some
/// archives add a folder of their own below that.
fn release_tag(pkg_dir: &Path) -> Option<&str> {
    pkg_dir
        .ancestors()
        .find(|p| p.ancestors().nth(2).is_some_and(|d| d.ends_with("packages")))?
        .file_name()?
        .to_str()
}

async fn compile(compiler: &Path, root: &Path, sources: &[&str], bin: &Path) -> Result<(), String> {
    let include = bin.join("include");
    fs::create_dir_all(&include).map_err(|e| format!("Failed to create {}: {e}", include.display()))?;
    for (name, text) in STAND_INS {
        fs::write(include.join(name), text).map_err(|e| format!("Failed to write {name}: {e}"))?;
    }
    let mut running = JoinSet::new();
    for source in sources {
        let name = Path::new(source).file_stem().unwrap_or_default();
        let mut cmd = Command::new(compiler);
        cmd.args(["-O2", "-std=c++17", "-pthread", "-I"])
            .arg(&include)
            .arg("-I")
            .arg(root.join("third_party/ffx_sdk"))
            .arg(root.join(source))
            .arg("-o")
            .arg(bin.join(name))
            .kill_on_drop(true);
        let what = format!("Compiling {source}");
        running.spawn(async move { check(cmd, &what).await });
    }
    while let Some(done) = running.join_next().await {
        done.map_err(|e| e.to_string())??;
    }
    Ok(())
}

async fn ensure_dxc(client: &reqwest::Client, work: &Path, tx: &Tx) -> Result<PathBuf, String> {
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
    fn release_tag_is_the_folder_below_the_mod() {
        let tag = |p: &str| release_tag(Path::new(p)).map(str::to_string);
        assert_eq!(tag("/d/packages/fg/v1.7.3").as_deref(), Some("v1.7.3"));
        assert_eq!(tag("/d/packages/sr/v2.2.6/noexcuse-sr").as_deref(), Some("v2.2.6"));
        assert_eq!(tag("/d/packages/fg"), None);
        assert_eq!(tag("/d/downloads/fg/v1.7.3"), None);
    }

    #[test]
    fn bundled_tools_are_used_only_for_their_pack_version() {
        let dir = std::env::temp_dir().join(format!("noexcuse_bundle_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (bundle, pkg) = (dir.join("tools"), dir.join("pkg"));
        fs::create_dir_all(bundle.join("noexcuse-fg")).unwrap();
        fs::create_dir_all(&pkg).unwrap();
        let find = || bundled_tools(&bundle, "versodv/noexcuse-fg", &pkg);

        fs::write(pkg.join("install_game.ps1"), "$ShaderPackVer = \"v1.7.3\"\r\n").unwrap();
        assert_eq!(find(), None);
        fs::write(bundle.join("noexcuse-fg").join(STAMP), "v1.7.3\n").unwrap();
        assert_eq!(find(), Some(bundle.join("noexcuse-fg")));
        fs::write(pkg.join("install_game.ps1"), "$ShaderPackVer = \"v1.8.0\"\r\n").unwrap();
        assert_eq!(find(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Uses the Windows names the way the mods' tools do.
    #[tokio::test]
    async fn windows_code_compiles_and_runs_with_the_stand_ins() {
        let Some(compiler) = find_compiler() else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("noexcuse_native_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let program = r#"
            #include <windows.h>
            #include <d3d12.h>
            typedef LONG (NTAPI *PFN)(USHORT, PUCHAR, ULONG, PULONG, PVOID);
            int main(int, char **argv) {
                HMODULE ntdll = GetModuleHandleA("ntdll.dll");
                if (ntdll || (PFN)GetProcAddress(ntdll, "RtlCompressBuffer")) return 1;

                HANDLE out = CreateFileA(argv[1], GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, 0, nullptr);
                STARTUPINFOA si{};
                si.dwFlags = STARTF_USESTDHANDLES;
                si.hStdOutput = out;
                PROCESS_INFORMATION pi{};
                char line[] = "\"/bin/sh\" -c \"echo $0,$1; exit 3\" \"a b\" c";
                if (!CreateProcessA(nullptr, line, nullptr, nullptr, TRUE, 0, nullptr, nullptr, &si, &pi)) return 2;
                CloseHandle(out);
                WaitForSingleObject(pi.hProcess, INFINITE);
                DWORD code = 0;
                GetExitCodeProcess(pi.hProcess, &code);
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
                return code == 3 ? 0 : 3;
            }"#;
        fs::write(dir.join("good.cpp"), program).unwrap();
        fs::write(dir.join("bad.cpp"), "int main() { return x; }").unwrap();
        let bin = dir.join("bin");

        compile(&compiler, &dir, &["good.cpp"], &bin).await.unwrap();
        let mut run = Command::new(bin.join("good"));
        run.arg(dir.join("out.txt"));
        check(run, "good").await.unwrap();
        assert_eq!(fs::read_to_string(dir.join("out.txt")).unwrap(), "a b,c\n");

        let error = compile(&compiler, &dir, &["bad.cpp"], &bin).await.unwrap_err();
        assert!(error.starts_with("Compiling bad.cpp failed: ") && error.contains("error"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
