use std::{collections::HashMap, path::Path, sync::OnceLock};

use windows::{
    Win32::{
        Foundation::LUID,
        Graphics::{
            Direct3D11::ID3D11Device,
            Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1},
        },
    },
    core::Interface,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gpu {
    pub name: String,
    pub selector: String,
    pub memory: u64,
    pub luid: String,
}

pub(crate) fn list(root: &Path) -> Vec<Gpu> {
    static LISTED: OnceLock<Vec<(String, String)>> = OnceLock::new();
    let listed = LISTED.get_or_init(|| {
        crate::framegen::adapters(root).unwrap_or_else(|error| {
            crate::diagnostics::event("warn", "adapters.unlisted", None, format!("{error:#}"));
            Vec::new()
        })
    });
    let memory = dxgi_memory();
    let mut gpus: Vec<Gpu> = Vec::new();
    for (selector, name) in listed {
        if gpus.iter().any(|gpu| &gpu.selector == selector) {
            continue;
        }
        let (memory, luid) = memory.get(selector).cloned().unwrap_or_default();
        gpus.push(Gpu {
            name: name.clone(),
            selector: selector.clone(),
            memory,
            luid,
        });
    }
    gpus
}

pub(crate) fn selector(luid: LUID) -> String {
    format!("luid:{:08x}{:08x}", luid.HighPart as u32, luid.LowPart)
}

pub(crate) fn of_device(device: &ID3D11Device) -> Option<String> {
    let adapter = unsafe { device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()? };
    Some(selector(unsafe { adapter.GetDesc() }.ok()?.AdapterLuid))
}

pub(crate) fn capture() -> Option<String> {
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
    let adapter = unsafe { factory.EnumAdapters1(0) }.ok()?;
    Some(selector(unsafe { adapter.GetDesc1() }.ok()?.AdapterLuid))
}

fn dxgi_memory() -> HashMap<String, (u64, String)> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return HashMap::new();
    };
    let mut memory = HashMap::new();
    for index in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let luid = desc.AdapterLuid;
        memory.insert(
            selector(luid),
            (
                desc.DedicatedVideoMemory as u64,
                format!("luid_0x{:08x}_0x{:08x}", luid.HighPart as u32, luid.LowPart),
            ),
        );
    }
    memory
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
    fn a_luid_reads_as_the_engine_selector() {
        use windows::Win32::Foundation::LUID;
        let luid = LUID {
            LowPart: 0x0001_2a4c,
            HighPart: 0,
        };
        assert_eq!(super::selector(luid), "luid:0000000000012a4c");
        let high = LUID {
            LowPart: 0xffff_fffe,
            HighPart: -1,
        };
        assert_eq!(super::selector(high), "luid:fffffffffffffffe");
    }

    #[test]
    #[ignore = "needs the FlyHigh runtime"]
    fn gpus_are_listed_with_flyhigh_selectors() {
        let gpus = super::list(&crate::test_support::engine().root);
        println!("{gpus:?}");
        for gpu in &gpus {
            assert!(!gpu.name.is_empty());
            assert!(gpu.selector.starts_with("luid:"), "{}", gpu.selector);
        }
        let mut selectors: Vec<_> = gpus.iter().map(|gpu| &gpu.selector).collect();
        selectors.dedup();
        assert_eq!(selectors.len(), gpus.len(), "one entry a GPU");
    }
}
