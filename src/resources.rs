use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use windows::{
    Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
        PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    },
    core::w,
};

const PERIOD: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Sample {
    pub gpu: f32,
    pub vram: u64,
    pub gpu_all: f32,
    pub vram_all: u64,
}

#[derive(Default)]
struct Measured {
    latest: Mutex<Option<Sample>>,
    adapters: Mutex<Vec<(String, u64)>>,
    // When a reader last asked. Nobody reads in the tray without a
    // session, and PDH sampling every 250 ms forever is pure idle
    // cost; the sampler parks until a reader returns.
    last_read_ms: AtomicU64,
    sampled_ms: AtomicU64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |at| at.as_millis() as u64)
}

fn measured() -> &'static Measured {
    static MEASURED: OnceLock<&'static Measured> = OnceLock::new();
    MEASURED.get_or_init(|| {
        let measured: &'static Measured = Box::leak(Box::default());
        thread::Builder::new()
            .name("resources".into())
            .spawn(move || sample_forever(measured))
            .ok();
        measured
    })
}

pub(crate) fn start() {
    measured();
}

pub(crate) fn latest() -> Option<Sample> {
    let measured = measured();
    measured.last_read_ms.store(now_ms(), Ordering::Relaxed);
    // A sample from before the sampler parked is not a reading;
    // say so instead of gating decisions on stale load.
    if now_ms().saturating_sub(measured.sampled_ms.load(Ordering::Relaxed)) > 750 {
        return None;
    }
    *measured.latest.lock().unwrap()
}

pub(crate) fn adapter_used(luid: &str) -> Option<u64> {
    let measured = measured();
    measured.last_read_ms.store(now_ms(), Ordering::Relaxed);
    let adapters = measured.adapters.lock().unwrap();
    let mut found = adapters
        .iter()
        .filter(|(name, _)| name.to_ascii_lowercase().starts_with(luid))
        .peekable();
    found.peek()?;
    Some(found.map(|(_, bytes)| bytes).sum())
}

fn sample_forever(measured: &Measured) {
    let Some(gpu) = Gpu::open() else {
        return;
    };
    gpu.collect();
    let mut parked = true;
    loop {
        thread::sleep(PERIOD);
        if now_ms().saturating_sub(measured.last_read_ms.load(Ordering::Relaxed)) > 2_000 {
            parked = true;
            continue;
        }
        if parked {
            // PDH rates average since the last collect; prime one
            // and wait a period, or the first published load is
            // the parked hours averaged in.
            gpu.collect();
            thread::sleep(PERIOD);
            parked = false;
        }
        gpu.collect();
        measured.sampled_ms.store(now_ms(), Ordering::Relaxed);
        let (gpu_all, vram_all) = gpu.adapter();
        *measured.latest.lock().unwrap() = Some(Sample {
            gpu: gpu.engines(),
            vram: gpu.memory(),
            gpu_all,
            vram_all,
        });
        *measured.adapters.lock().unwrap() = gpu
            .values(gpu.adapters)
            .into_iter()
            .map(|(name, bytes)| (name, bytes as u64))
            .collect();
    }
}

struct Gpu {
    query: PDH_HQUERY,
    engines: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
    adapters: PDH_HCOUNTER,
    own: String,
}

unsafe impl Send for Gpu {}

impl Gpu {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(None, 0, &mut query) != 0 {
                return None;
            }
            let counter = |path| {
                let mut counter = PDH_HCOUNTER::default();
                (PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0).then_some(counter)
            };
            Some(Self {
                query,
                engines: counter(w!("\\GPU Engine(*)\\Utilization Percentage"))?,
                memory: counter(w!("\\GPU Process Memory(*)\\Dedicated Usage"))?,
                adapters: counter(w!("\\GPU Adapter Memory(*)\\Dedicated Usage"))?,
                own: format!("pid_{}_", std::process::id()),
            })
        }
    }

    fn collect(&self) {
        unsafe {
            PdhCollectQueryData(self.query);
        }
    }

    fn own_values(&self, counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        let mut values = self.values(counter);
        values.retain(|(name, _)| name.starts_with(&self.own));
        values
    }

    fn values(&self, counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        unsafe {
            let (mut size, mut count) = (0_u32, 0_u32);
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None)
                != PDH_MORE_DATA
            {
                return Vec::new();
            }
            let item = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut buffer =
                vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (size as usize).div_ceil(item)];
            if PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(buffer.as_mut_ptr()),
            ) != 0
            {
                return Vec::new();
            }
            buffer[..count as usize]
                .iter()
                .filter(|item| item.FmtValue.CStatus == 0)
                .map(|item| {
                    (
                        item.szName.to_string().unwrap_or_default(),
                        item.FmtValue.Anonymous.doubleValue,
                    )
                })
                .collect()
        }
    }

    fn engines(&self) -> f32 {
        let busiest = self
            .own_values(self.engines)
            .iter()
            .map(|(_, value)| *value)
            .fold(0.0, f64::max);
        (busiest / 100.0).clamp(0.0, 1.0) as f32
    }

    fn adapter(&self) -> (f32, u64) {
        let Some(luid) = self
            .own_values(self.memory)
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .and_then(|(name, _)| {
                let from = name.find("luid_")?;
                let to = name[from..]
                    .find("_phys")
                    .map_or(name.len(), |at| from + at);
                Some(name[from..to].to_owned())
            })
        else {
            return (0.0, 0);
        };
        let mut engines = std::collections::HashMap::<String, f64>::new();
        for (name, value) in self.values(self.engines) {
            if let Some(at) = name.find(&luid) {
                *engines.entry(name[at..].to_owned()).or_default() += value;
            }
        }
        let busiest = engines.values().copied().fold(0.0, f64::max);
        let memory: f64 = self
            .values(self.adapters)
            .iter()
            .filter(|(name, _)| name.starts_with(&luid))
            .map(|(_, value)| value)
            .sum();
        ((busiest / 100.0).clamp(0.0, 1.0) as f32, memory as u64)
    }

    fn memory(&self) -> u64 {
        let own: f64 = self
            .own_values(self.memory)
            .iter()
            .map(|(_, value)| *value)
            .sum();
        own as u64
    }
}

#[cfg(test)]
mod tests;
