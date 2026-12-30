//! The programs that build the FG shader packs: compiled on this PC, or else the package's
//! Windows programs in Wine.

use super::native_tools::NativeTools;
use super::shaders::log;
use super::wine::{find_wine, win_arg, Wine};
use crate::core::updater::{ensure_dxc_exe, JobUpdate, FG_REPO};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;

const SOURCES: [&str; 9] = [
    "tools/extract_4k_shaders.cpp",
    "tools/transpile_fp8_island.cpp",
    "tools/gen_rdna3_fasternet.cpp",
    "tools/pack_island.cpp",
    "tools/transpile_rdna2_swm.cpp",
    "tools/patch_rdna2_fast_swm.cpp",
    "tools/gen_rdna2_conv.cpp",
    "tools/gen_rdna2_fasternet.cpp",
    "tools/pack_rdna2.cpp",
];

pub struct FgTools {
    /// Runs the Windows programs. `None` for tools compiled on this PC.
    wine: Option<Wine>,
    dir: PathBuf,
    dxc: PathBuf,
}

impl FgTools {
    /// `work` is an empty directory that lives as long as the build.
    pub async fn prepare(
        client: &reqwest::Client,
        pkg_dir: &Path,
        work: &Path,
        tx: &UnboundedSender<JobUpdate>,
    ) -> Result<Self, String> {
        let error = match NativeTools::build(client, FG_REPO, pkg_dir, &SOURCES, work, tx).await {
            Ok(tools) => return Ok(Self { wine: None, dir: tools.bin, dxc: tools.dxc }),
            Err(e) => e,
        };
        if find_wine().is_none() {
            return Err(format!(
                "{error}. Wine or Proton can build the shader packs too, but neither was found. \
                 Install g++ or Wine, then try again."
            ));
        }
        log(tx, format!("[INFO] {error}. Using the Windows tools through Wine instead."));
        let dxc = ensure_dxc_exe(client, tx).await?; // before Wine, whose server does not wait long
        let wine = Wine::start().await?;
        log(tx, format!("[INFO] Running the tools with {}", wine.description()));
        Ok(Self { wine: Some(wine), dir: pkg_dir.join("tools_bin"), dxc })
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
