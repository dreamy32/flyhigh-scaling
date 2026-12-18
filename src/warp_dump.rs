use std::{
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        mpsc::{Sender, channel},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::session::{Picture, Pixels};

const BURSTS: u32 = 12;
const EVERY: Duration = Duration::from_secs(2);
const BASES: u32 = 2;

struct Burst {
    number: u32,
    started: Instant,
    base: Option<(usize, u64)>,
    bases: u32,
    turns: u32,
}

struct Dump {
    writer: Sender<(PathBuf, Pixels)>,
    folder: PathBuf,
    burst: Option<Burst>,
    done: u32,
    next: Instant,
}

static DUMP: OnceLock<Option<Mutex<Dump>>> = OnceLock::new();

fn dump() -> Option<&'static Mutex<Dump>> {
    DUMP.get_or_init(|| {
        let started = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let folder = PathBuf::from(std::env::var_os("FLYHIGHSCALING_WARP_DUMP")?)
            .join(format!("run-{started}"));
        std::fs::create_dir_all(&folder).ok()?;
        let (writer, files) = channel::<(PathBuf, Pixels)>();
        std::thread::Builder::new()
            .name("warp-dump".into())
            .spawn(move || {
                for (path, pixels) in files {
                    if let Ok(bytes) = pixels.bytes() {
                        let _ = std::fs::write(path, &bytes[..]);
                    }
                }
            })
            .ok()?;
        Some(Mutex::new(Dump {
            writer,
            folder,
            burst: None,
            done: 0,
            next: Instant::now() + EVERY,
        }))
    })
    .as_ref()
}

pub(crate) fn offer(base: &Picture, turned: &Pixels) {
    let Some(dump) = dump() else {
        return;
    };
    let mut guard = dump.lock().unwrap();
    let dump = &mut *guard;
    let now = Instant::now();
    if dump.burst.is_none() {
        if dump.done >= BURSTS || now < dump.next {
            return;
        }
        dump.done += 1;
        dump.burst = Some(Burst {
            number: dump.done,
            started: now,
            base: None,
            bases: 0,
            turns: 0,
        });
    }
    let burst = dump.burst.as_mut().unwrap();
    let key = base.pixels.key();
    let at = now.saturating_duration_since(burst.started).as_secs_f64() * 1000.0;
    let size = format!("{}x{}", base.width, base.height);
    let mut files = Vec::new();
    if burst.base != Some(key) {
        if burst.bases == BASES {
            dump.burst = None;
            dump.next = now + EVERY;
            return;
        }
        burst.bases += 1;
        burst.base = Some(key);
        burst.turns = 0;
        let name = format!(
            "b{:02}_base{}_{at:06.1}ms_{size}.rgba",
            burst.number, burst.bases
        );
        files.push((name, base.pixels.clone()));
    }
    burst.turns += 1;
    let name = format!(
        "b{:02}_base{}_turn{}_{at:06.1}ms_{size}.rgba",
        burst.number, burst.bases, burst.turns
    );
    files.push((name, turned.clone()));
    for (name, pixels) in files {
        let _ = dump.writer.send((dump.folder.join(name), pixels));
    }
}
