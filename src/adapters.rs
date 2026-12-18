use std::collections::HashSet;

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
    IDXGIAdapter1, IDXGIFactory6,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gpu {
    pub name: String,
    pub selector: String,
    pub memory: u64,
    pub luid: String,
}

pub(crate) fn list() -> Vec<Gpu> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory6>() }) else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    let mut seen = HashSet::new();
    for index in 0.. {
        let Ok(adapter) = (unsafe {
            factory.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                index,
                DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
            )
        }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || desc.VendorId == 0x1414 {
            continue;
        }
        let selector = format!("{:04x}:{:04x}", desc.VendorId, desc.DeviceId);
        if !seen.insert(selector.clone()) {
            continue;
        }
        let end = desc
            .Description
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(desc.Description.len());
        gpus.push(Gpu {
            name: String::from_utf16_lossy(&desc.Description[..end])
                .trim()
                .to_owned(),
            selector,
            memory: desc.DedicatedVideoMemory as u64,
            luid: format!(
                "luid_0x{:08x}_0x{:08x}",
                desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
            ),
        });
    }
    gpus
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "prints this machine's displays"]
    fn displays_colour() {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6};
        use windows::core::Interface;
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let mut adapter_index = 0;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_index) } {
            let mut output_index = 0;
            while let Ok(output) = unsafe { adapter.EnumOutputs(output_index) } {
                let output: IDXGIOutput6 = output.cast().unwrap();
                let desc = unsafe { output.GetDesc1() }.unwrap();
                let name = String::from_utf16_lossy(&desc.DeviceName);
                println!(
                    "{} colour space {} ({}), {} bits, luminance {:.0}..{:.0} nits, full frame {:.0}",
                    name.trim_end_matches('\0'),
                    desc.ColorSpace.0,
                    if desc.ColorSpace.0 == 12 {
                        "HDR10 PQ"
                    } else if desc.ColorSpace.0 == 0 {
                        "SDR sRGB"
                    } else {
                        "other"
                    },
                    desc.BitsPerColor,
                    desc.MinLuminance,
                    desc.MaxLuminance,
                    desc.MaxFullFrameLuminance,
                );
                output_index += 1;
            }
            adapter_index += 1;
        }
    }

    #[test]
    fn gpus_are_listed_with_flyhigh_selectors() {
        let gpus = super::list();
        println!("{gpus:?}");
        for gpu in &gpus {
            assert!(!gpu.name.is_empty());
            let (vendor, device) = gpu.selector.split_once(':').unwrap();
            assert!(
                u16::from_str_radix(vendor, 16).is_ok() && u16::from_str_radix(device, 16).is_ok()
            );
            assert_ne!(vendor, "1414", "Microsoft's software renderer");
        }
        let mut selectors: Vec<_> = gpus.iter().map(|gpu| &gpu.selector).collect();
        selectors.dedup();
        assert_eq!(selectors.len(), gpus.len(), "one entry a GPU");
    }
}
