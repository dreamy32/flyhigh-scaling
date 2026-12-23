use std::{path::Path, sync::OnceLock};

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
    pub reached_by: Vec<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub(crate) struct Listed {
    pub selector: String,
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub vendor: u32,
    pub device: u32,
    pub luid: Option<String>,
    pub uuid: Option<String>,
}

struct Seen {
    selector: String,
    counter: String,
    vendor: u32,
    device: u32,
    memory: u64,
}

pub(crate) fn list(root: &Path) -> Vec<Gpu> {
    static LISTED: OnceLock<Vec<Listed>> = OnceLock::new();
    let listed = LISTED.get_or_init(|| {
        crate::framegen::adapters(root).unwrap_or_else(|error| {
            crate::diagnostics::event("warn", "adapters.unlisted", None, format!("{error:#}"));
            Vec::new()
        })
    });
    cards(listed, &seen_by_dxgi())
}

fn cards(listed: &[Listed], seen: &[Seen]) -> Vec<Gpu> {
    let native = listed.iter().any(|entry| entry.backend != "gl");
    let mut found: Vec<&Listed> = Vec::new();
    let mut by_uuid: Vec<&Listed> = listed.iter().filter(|entry| entry.uuid.is_some()).collect();
    by_uuid.extend(listed.iter().filter(|entry| entry.uuid.is_none()));
    for entry in by_uuid {
        if native && entry.backend == "gl" {
            continue;
        }
        let known = found.iter().any(|card| {
            (card.vendor, card.device) == (entry.vendor, entry.device)
                && (entry.uuid.is_none() || card.uuid == entry.uuid)
        });
        if !known {
            found.push(entry);
        }
    }
    let same = |card: &Listed, vendor, device| (card.vendor, card.device) == (vendor, device);
    found
        .iter()
        .enumerate()
        .map(|(index, card)| {
            let twins = found
                .iter()
                .filter(|other| same(other, card.vendor, card.device))
                .count();
            let first = !found[..index]
                .iter()
                .any(|other| same(other, card.vendor, card.device));
            let own = |selector: &String| {
                found
                    .iter()
                    .any(|other| other.selector == *selector && other.uuid != card.uuid)
            };
            let mut reached_by = vec![card.selector.clone()];
            if first {
                let others = listed
                    .iter()
                    .filter(|entry| entry.luid.is_some() && same(entry, card.vendor, card.device))
                    .map(|entry| &entry.selector)
                    .chain(
                        seen.iter()
                            .filter(|entry| same(card, entry.vendor, entry.device))
                            .map(|entry| &entry.selector),
                    );
                for selector in others {
                    if !reached_by.contains(selector) && !own(selector) {
                        reached_by.push(selector.clone());
                    }
                }
            }
            let dxgi = seen.iter().find(|entry| entry.selector == card.selector);
            Gpu {
                name: card.name.clone(),
                selector: match &card.uuid {
                    Some(uuid) if twins > 1 => format!("uuid:{uuid}"),
                    _ => format!("{:04x}:{:04x}", card.vendor, card.device),
                },
                memory: dxgi.map_or(0, |entry| entry.memory),
                luid: dxgi.map(|entry| entry.counter.clone()).unwrap_or_default(),
                reached_by,
            }
        })
        .collect()
}

pub(crate) fn chosen<'a>(gpus: &'a [Gpu], choice: &str) -> Option<&'a Gpu> {
    gpus.iter()
        .find(|gpu| gpu.selector == choice || gpu.reached_by.iter().any(|one| one == choice))
}

pub(crate) fn wanted(gpus: &[Gpu], choice: &str, capture: Option<String>) -> Option<String> {
    let Some(gpu) = chosen(gpus, choice) else {
        return capture;
    };
    capture
        .filter(|capture| gpu.reached_by.contains(capture))
        .or_else(|| gpu.reached_by.first().cloned())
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

fn seen_by_dxgi() -> Vec<Seen> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    for index in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let luid = desc.AdapterLuid;
        seen.push(Seen {
            selector: selector(luid),
            counter: format!("luid_0x{:08x}_0x{:08x}", luid.HighPart as u32, luid.LowPart),
            vendor: desc.VendorId,
            device: desc.DeviceId,
            memory: desc.DedicatedVideoMemory as u64,
        });
    }
    seen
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
            assert!(!gpu.selector.starts_with("luid:"), "{}", gpu.selector);
            assert!(gpu.reached_by[0].starts_with("luid:"), "{gpu:?}");
        }
        let mut selectors: Vec<_> = gpus.iter().map(|gpu| &gpu.selector).collect();
        selectors.sort();
        selectors.dedup();
        assert_eq!(selectors.len(), gpus.len(), "one entry a GPU");
    }

    fn listed(backend: &str, device: u32, luid: u32, uuid: Option<&str>) -> super::Listed {
        let luid = (luid > 0).then(|| format!("{luid:016x}"));
        super::Listed {
            selector: luid.as_ref().map_or_else(
                || format!("10de:{device:04x}"),
                |luid| format!("luid:{luid}"),
            ),
            name: format!("card {device:x} by {backend}"),
            backend: backend.into(),
            device_type: "discrete".into(),
            vendor: 0x10de,
            device,
            luid,
            uuid: uuid.map(str::to_owned),
        }
    }

    fn luid(value: u32) -> String {
        format!("luid:{value:016x}")
    }

    #[test]
    fn a_card_that_virtual_displays_repeat_is_listed_once() {
        let mut all = vec![listed("vulkan", 0x2c05, 1, Some("aa"))];
        all.extend((1..=4).map(|at| listed("dx12", 0x2c05, at, None)));
        all.push(listed("gl", 0, 0, None));
        let later = super::Seen {
            selector: luid(9),
            counter: String::new(),
            vendor: 0x10de,
            device: 0x2c05,
            memory: 0,
        };
        let gpus = super::cards(&all, &[later]);
        assert_eq!(gpus.len(), 1, "{gpus:?}");
        assert_eq!(gpus[0].selector, "10de:2c05");
        let wanted = |choice: &str, capture| super::wanted(&gpus, choice, Some(luid(capture)));
        assert_eq!(wanted("10de:2c05", 3), Some(luid(3)));
        assert_eq!(wanted("10de:2c05", 9), Some(luid(9)));
        assert_eq!(wanted("10de:2c05", 77), Some(luid(1)));
        assert_eq!(wanted(&luid(2), 77), Some(luid(1)));
        assert_eq!(wanted(&luid(0xdead), 3), Some(luid(3)));
    }

    #[test]
    fn different_cards_and_two_of_one_model_stay_apart() {
        let gpus = super::cards(
            &[
                listed("vulkan", 0x2c05, 1, Some("aa")),
                listed("vulkan", 0x2c05, 2, Some("bb")),
                listed("dx12", 0x2c05, 1, None),
                listed("dx12", 0x2c05, 2, None),
                listed("dx12", 0x1111, 3, None),
            ],
            &[],
        );
        let selectors: Vec<_> = gpus.iter().map(|gpu| gpu.selector.as_str()).collect();
        assert_eq!(selectors, ["uuid:aa", "uuid:bb", "10de:1111"]);
        assert_eq!(gpus[0].reached_by, [luid(1)]);
        assert_eq!(
            super::wanted(&gpus, "uuid:bb", Some(luid(1))),
            Some(luid(2))
        );
    }

    #[test]
    fn a_card_only_opengl_reaches_is_still_listed() {
        assert_eq!(super::cards(&[listed("gl", 0, 0, None)], &[]).len(), 1);
    }
}
