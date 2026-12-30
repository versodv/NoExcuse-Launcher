#[derive(Debug, Clone)]
pub struct GpuInfo {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub is_rdna4: bool,
}

impl Default for GpuInfo {
    fn default() -> Self {
        Self {
            name: "Unknown GPU".to_string(),
            vendor_id: 0,
            device_id: 0,
            is_rdna4: false,
        }
    }
}

#[cfg(not(windows))]
impl GpuInfo {
    /// RDNA 3 and 3.5, including the APUs.
    pub fn is_rdna3(&self) -> bool {
        self.vendor_id == 0x1002
            && matches!(
                self.device_id,
                0x7440..=0x749F | 0x15BF | 0x15C8 | 0x150E | 0x1586 | 0x1114
            )
    }
}

fn is_rdna4_adapter(vendor_id: u32, device_id: u32, name: &str) -> bool {
    if vendor_id == 0x1002 && (device_id & 0xFF00) == 0x7500 {
        return true; // Navi 48 / Navi 44 (RX 9000 series)
    }
    let lower = name.to_ascii_lowercase();
    lower.contains("rx 90") || lower.contains("rx 9070") || lower.contains("rx 9060")
}

#[cfg(windows)]
pub fn detect_gpu_info() -> GpuInfo {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE,
    };

    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return GpuInfo::default();
        };

        let mut best: Option<(u64, GpuInfo)> = None;
        let mut idx = 0u32;

        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let mut desc = DXGI_ADAPTER_DESC1::default();
            if adapter.GetDesc1(&mut desc).is_err() {
                continue;
            }
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let nul = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..nul])
                .trim()
                .to_string();
            if name.is_empty() || name.eq_ignore_ascii_case("Microsoft Basic Render Driver") {
                continue;
            }

            let vram = desc.DedicatedVideoMemory as u64;
            let info = GpuInfo {
                is_rdna4: is_rdna4_adapter(desc.VendorId, desc.DeviceId, &name),
                name,
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
            };

            let replace = match &best {
                None => true,
                Some((best_vram, _)) => vram > *best_vram,
            };
            if replace {
                best = Some((vram, info));
            }
        }

        best.map(|(_, info)| info).unwrap_or_default()
    }
}

/// Picks the GPU with the most dedicated memory, like the Windows version does.
#[cfg(not(windows))]
pub fn detect_gpu_info() -> GpuInfo {
    use std::fs;
    use std::path::Path;

    let hex = |p: &Path| -> Option<u32> {
        let s = fs::read_to_string(p).ok()?;
        u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok()
    };
    let cards = fs::read_dir("/sys/class/drm").into_iter().flatten().flatten();
    cards
        // `card0`, not connectors such as `card0-DP-1`
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("card").is_some_and(|n| n.parse::<u32>().is_ok())
        })
        .filter_map(|e| {
            let dev = e.path().join("device");
            let vendor_id = hex(&dev.join("vendor"))?;
            let device_id = hex(&dev.join("device"))?;
            let revision = hex(&dev.join("revision")).unwrap_or(0);
            // Only amdgpu reports this. A GPU without it still beats having none.
            let vram: u64 = fs::read_to_string(dev.join("mem_info_vram_total"))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0);
            Some((vram, vendor_id, device_id, revision))
        })
        .max()
        .map(|(_, vendor_id, device_id, revision)| {
            let name = gpu_name(vendor_id, device_id, revision);
            GpuInfo {
                is_rdna4: is_rdna4_adapter(vendor_id, device_id, &name),
                name,
                vendor_id,
                device_id,
            }
        })
        .unwrap_or_default()
}

#[cfg(not(windows))]
fn gpu_name(vendor: u32, device: u32, revision: u32) -> String {
    let read = |paths: &[&str]| paths.iter().find_map(|p| std::fs::read_to_string(p).ok());
    let from_libdrm = (vendor == 0x1002)
        .then(|| read(&["/usr/share/libdrm/amdgpu.ids"]))
        .flatten()
        .and_then(|t| parse_amdgpu_ids(&t, device, revision));
    from_libdrm
        .or_else(|| {
            let t = read(&["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"])?;
            parse_pci_ids(&t, vendor, device)
        })
        .unwrap_or_else(|| format!("GPU {vendor:04x}:{device:04x}"))
}

/// Lines look like `747E,\tC8,\tAMD Radeon RX 7800 XT`.
#[cfg(not(windows))]
fn parse_amdgpu_ids(text: &str, device: u32, revision: u32) -> Option<String> {
    text.lines().find_map(|l| {
        let mut f = l.splitn(3, ',').map(str::trim);
        let dev = u32::from_str_radix(f.next()?, 16).ok()?;
        let rev = u32::from_str_radix(f.next()?, 16).ok()?;
        (dev == device && rev == revision).then(|| f.next().map(str::to_string))?
    })
}

/// Vendors start at column 0 (`1002  Advanced Micro...`), their devices follow after one tab.
#[cfg(not(windows))]
fn parse_pci_ids(text: &str, vendor: u32, device: u32) -> Option<String> {
    let (v, d) = (format!("{vendor:04x}  "), format!("\t{device:04x}  "));
    text.lines()
        .skip_while(|l| !l.starts_with(&v))
        .skip(1)
        .take_while(|l| l.starts_with('\t') || l.starts_with('#') || l.is_empty())
        .find_map(|l| l.strip_prefix(&d))
        .map(|s| s.trim().to_string())
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_the_system_databases() {
        let amd = "# comment\n747E,\tC8,\tAMD Radeon RX 7800 XT\n747E,\tFF,\tAMD Radeon RX 7700 XT\n";
        assert_eq!(parse_amdgpu_ids(amd, 0x747E, 0xFF).as_deref(), Some("AMD Radeon RX 7700 XT"));
        assert_eq!(parse_amdgpu_ids(amd, 0x747E, 0x01), None);
        let pci = "1002  AMD\n\t73bf  Navi 21\n\t\t1002 0e3a  RX 6900\n10de  NVIDIA\n\t2684  AD102 [GeForce RTX 4090]\n";
        assert_eq!(parse_pci_ids(pci, 0x10DE, 0x2684).as_deref(), Some("AD102 [GeForce RTX 4090]"));
        assert_eq!(parse_pci_ids(pci, 0x1002, 0x2684), None);
    }

    #[test]
    fn generations_by_device_id() {
        let gpu = |device_id| GpuInfo { vendor_id: 0x1002, device_id, ..Default::default() };
        assert!(gpu(0x747E).is_rdna3() && gpu(0x15BF).is_rdna3());
        assert!(!gpu(0x73BF).is_rdna3() && !gpu(0x7550).is_rdna3() && !gpu(0x164E).is_rdna3());
        assert!(is_rdna4_adapter(0x1002, 0x7550, ""));
    }
}
