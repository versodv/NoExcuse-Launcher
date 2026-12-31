//! Everything the launcher needs on Linux that Windows gets from Win32, the registry or the
//! packages' PowerShell scripts. None of these modules depend on the UI.

pub mod desktop;
pub mod fg_tools;
pub mod games;
pub mod install;
pub mod launch;
pub mod native_tools;
pub mod shaders;
pub mod wine;
