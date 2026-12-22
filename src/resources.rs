use std::{
    sync::{Condvar, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
        PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    },
    core::w,
};

const PERIOD: Duration = Duration::from_millis(250);
const STALE: Duration = PERIOD.saturating_mul(3);
const UNREAD: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Sample {
    pub gpu: f32,
    pub vram: u64,
    pub gpu_all: f32,
    pub vram_all: u64,
}

struct Reading {
    at: Instant,
    sample: Sample,
    adapters: Vec<(String, u64)>,
}

#[derive(Default)]
struct Measured {
    latest: Mutex<Option<Reading>>,
    read: Mutex<Option<Instant>>,
    reader: Condvar,
}

impl Measured {
    fn fresh<T>(&self, take: impl FnOnce(&Reading) -> Option<T>) -> Option<T> {
        self.reading();
        let latest = self.latest.lock().unwrap();
        latest
            .as_ref()
            .filter(|reading| reading.at.elapsed() < STALE)
            .and_then(take)
    }

    fn latest(&self) -> Option<Sample> {
        self.fresh(|reading| Some(reading.sample))
    }

    fn adapter_used(&self, luid: &str) -> Option<u64> {
        self.fresh(|reading| {
            let mut found = reading
                .adapters
                .iter()
                .filter(|(name, _)| name.to_ascii_lowercase().starts_with(luid))
                .peekable();
            found.peek()?;
            Some(found.map(|(_, bytes)| bytes).sum())
        })
    }

    fn reading(&self) {
        *self.read.lock().unwrap() = Some(Instant::now());
        self.reader.notify_one();
    }

    fn read_lately(&self) -> bool {
        self.read
            .lock()
            .unwrap()
            .is_some_and(|at| at.elapsed() < UNREAD)
    }

    fn wait_for_reader(&self) {
        let mut read = self.read.lock().unwrap();
        while read.is_none_or(|at| at.elapsed() >= UNREAD) {
            read = self.reader.wait(read).unwrap();
        }
    }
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
    measured().latest()
}

pub(crate) fn adapter_used(luid: &str) -> Option<u64> {
    measured().adapter_used(luid)
}

fn sample_forever(measured: &Measured) {
    let Some(gpu) = Gpu::open() else {
        return;
    };
    loop {
        measured.wait_for_reader();
        // A rate counter averages over the time since the collection before.
        gpu.collect();
        while measured.read_lately() {
            thread::sleep(PERIOD);
            gpu.collect();
            let (gpu_all, vram_all) = gpu.adapter();
            let sample = Sample {
                gpu: gpu.engines(),
                vram: gpu.memory(),
                gpu_all,
                vram_all,
            };
            let adapters = gpu
                .values(gpu.adapters)
                .into_iter()
                .map(|(name, bytes)| (name, bytes as u64))
                .collect();
            *measured.latest.lock().unwrap() = Some(Reading {
                at: Instant::now(),
                sample,
                adapters,
            });
        }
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
