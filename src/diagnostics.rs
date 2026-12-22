use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    sync::{
        OnceLock,
        mpsc::{Sender, SyncSender, channel, sync_channel},
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: u64 = 1024 * 1024;
static LOG: OnceLock<SyncSender<Entry>> = OnceLock::new();

enum Entry {
    Line(String),
    Flush(Sender<()>),
}

pub(crate) fn init() {
    let Ok(folder) = crate::preferences::folder().map(|folder| folder.join("logs")) else {
        return;
    };
    if fs::create_dir_all(&folder).is_err() {
        return;
    }
    let path = folder.join("flyhighscaling.jsonl");
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    let mut bytes = file.metadata().map_or(0, |info| info.len());
    let (sender, receiver) = sync_channel::<Entry>(128);
    let worker =
        thread::Builder::new()
            .name("diagnostics".into())
            .spawn(move || -> io::Result<()> {
                while let Ok(entry) = receiver.recv() {
                    let line = match entry {
                        Entry::Line(line) => line,
                        Entry::Flush(done) => {
                            let _ = done.send(());
                            continue;
                        }
                    };
                    if bytes.saturating_add(line.len() as u64) > LIMIT {
                        drop(file);
                        fs::copy(&path, path.with_file_name("previous.jsonl"))?;
                        file = File::create(&path)?;
                        bytes = 0;
                    }
                    file.write_all(line.as_bytes())?;
                    bytes += line.len() as u64;
                }
                Ok(())
            });
    if worker.is_err() {
        return;
    }
    let _ = LOG.set(sender);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        event("error", "panic", None, panic.to_string());
        previous(panic);
    }));
    event("info", "app.started", None, env!("CARGO_PKG_VERSION"));
}

pub(crate) fn event(level: &str, name: &str, session: Option<u64>, detail: impl AsRef<str>) {
    let Some(log) = LOG.get() else { return };
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let message: String = detail.as_ref().chars().take(3500).collect();
    let line = serde_json::json!({
        "utc_unix_ms": time, "level": level, "event": name,
        "session": session, "message": message,
    })
    .to_string()
        + "\n";
    let _ = log.try_send(Entry::Line(line));
}

pub(crate) fn reveal() {
    if let Ok(folder) = crate::preferences::folder() {
        let _ = std::process::Command::new("explorer.exe")
            .arg(folder.join("logs"))
            .spawn();
    }
}

pub(crate) fn flush() {
    let Some(log) = LOG.get() else { return };
    let (done, flushed) = channel();
    if log.send(Entry::Flush(done)).is_ok() {
        let _ = flushed.recv();
    }
}
