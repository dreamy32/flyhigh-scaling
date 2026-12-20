use std::collections::HashSet;

use windows::Win32::Graphics::{
    Direct3D11::ID3D11Device,
    Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
        IDXGIAdapter1, IDXGIDevice, IDXGIFactory6,
    },
};
use windows::core::Interface;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gpu {
    pub name: String,
    pub selector: String,
    pub memory: u64,
    pub luid: String,
}

/// The adapter a D3D11 device lives on, in the same terms as [`list`]:
/// the `vendor:device` selector Preferences stores and the LUID string
/// the engine reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AdapterInfo {
    pub name: String,
    pub selector: String,
    pub luid: String,
}

pub(crate) fn format_luid(high: i32, low: u32) -> String {
    format!("luid_0x{:08x}_0x{:08x}", high as u32, low)
}

pub(crate) fn parse_luid(text: &str) -> Option<(i32, u32)> {
    let text = text.trim().to_ascii_lowercase();
    let (high, low) = text.strip_prefix("luid_0x")?.split_once("_0x")?;
    let part = |part: &str| {
        (!part.is_empty() && part.len() <= 8 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(part, 16).ok())
            .flatten()
    };
    Some((part(high)? as i32, part(low)?))
}

fn same_luid(one: &str, other: &str) -> bool {
    match (parse_luid(one), parse_luid(other)) {
        (Some(one), Some(other)) => one == other,
        _ => one.eq_ignore_ascii_case(other),
    }
}

fn format_selector(vendor: u32, device: u32) -> String {
    format!("{vendor:04x}:{device:04x}")
}

fn adapter_name(description: &[u16]) -> String {
    let end = description
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(description.len());
    String::from_utf16_lossy(&description[..end])
        .trim()
        .to_owned()
}

pub(crate) fn device_adapter(device: &ID3D11Device) -> Option<AdapterInfo> {
    let desc = unsafe {
        device
            .cast::<IDXGIDevice>()
            .ok()?
            .GetAdapter()
            .ok()?
            .cast::<IDXGIAdapter1>()
            .ok()?
            .GetDesc1()
            .ok()?
    };
    Some(AdapterInfo {
        name: adapter_name(&desc.Description),
        selector: format_selector(desc.VendorId, desc.DeviceId),
        luid: format_luid(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart),
    })
}

/// Whether an explicitly chosen engine GPU is a different adapter from
/// the one capture runs on. Automatic (`None`) is unknown, and a
/// selector that no longer resolves says nothing either: no warning in
/// both cases. Note `list` keeps one entry per selector, so with two
/// identical GPUs the resolved LUID is the first one's.
pub(crate) fn on_different_gpu(
    engine_selector: Option<&str>,
    capture_luid: &str,
    gpus: &[Gpu],
) -> bool {
    let Some(selector) = engine_selector else {
        return false;
    };
    gpus.iter()
        .find(|gpu| gpu.selector.eq_ignore_ascii_case(selector))
        .is_some_and(|gpu| !same_luid(&gpu.luid, capture_luid))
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
        let selector = format_selector(desc.VendorId, desc.DeviceId);
        if !seen.insert(selector.clone()) {
            continue;
        }
        gpus.push(Gpu {
            name: adapter_name(&desc.Description),
            selector,
            memory: desc.DedicatedVideoMemory as u64,
            luid: format_luid(desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart),
        });
    }
    gpus
}

#[cfg(test)]
mod tests {
    #[test]
    fn luids_round_trip() {
        for (high, low) in [(0, 0), (0, 0x1234_abcd), (-1, u32::MAX), (0x7fff_ffff, 1)] {
            let text = super::format_luid(high, low);
            assert_eq!(super::parse_luid(&text), Some((high, low)), "{text}");
        }
        assert_eq!(
            super::format_luid(0, 0x1234_abcd),
            "luid_0x00000000_0x1234abcd"
        );
        assert_eq!(
            super::parse_luid("LUID_0X00000000_0X1234ABCD"),
            Some((0, 0x1234_abcd))
        );
        for text in [
            "",
            "0x00000000_0x1234abcd",
            "luid_0x_0x1234abcd",
            "luid_0x00000000",
            "luid_0x000000000_0x1",
            "luid_0xzzzzzzzz_0x1",
            "luid_0x+1_0x1",
        ] {
            assert_eq!(super::parse_luid(text), None, "{text}");
        }
    }

    #[test]
    fn a_different_engine_gpu_is_told_from_the_same_one() {
        let gpu = |selector: &str, luid: &str| super::Gpu {
            name: selector.into(),
            selector: selector.into(),
            memory: 0,
            luid: luid.into(),
        };
        let gpus = [
            gpu("8086:46a6", "luid_0x00000000_0x0000aaaa"),
            gpu("10de:2803", "luid_0x00000000_0x0000bbbb"),
        ];
        let capture = "luid_0x00000000_0x0000aaaa";
        assert!(!super::on_different_gpu(None, capture, &gpus), "automatic");
        assert!(
            !super::on_different_gpu(Some("8086:46a6"), capture, &gpus),
            "the capture adapter itself"
        );
        assert!(
            super::on_different_gpu(Some("10de:2803"), capture, &gpus),
            "the other GPU"
        );
        assert!(
            super::on_different_gpu(Some("10DE:2803"), capture, &gpus),
            "selectors compare without case"
        );
        assert!(
            !super::on_different_gpu(Some("1002:744c"), capture, &gpus),
            "a selector that resolves to nothing warns about nothing"
        );
        assert!(
            !super::on_different_gpu(Some("10de:2803"), capture, &[]),
            "no adapters listed"
        );
    }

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
