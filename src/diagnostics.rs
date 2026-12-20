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

/// One message to the log writer. `Flush` is a barrier: the writer
/// answers only after every line queued before it is on disk, so a
/// diagnostic bundle never misses the newest log lines.
enum Msg {
    Line(String),
    Flush(Sender<()>),
}

static LOG: OnceLock<SyncSender<Msg>> = OnceLock::new();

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
    let (sender, receiver) = sync_channel::<Msg>(128);
    let worker =
        thread::Builder::new()
            .name("diagnostics".into())
            .spawn(move || -> io::Result<()> {
                while let Ok(message) = receiver.recv() {
                    match message {
                        Msg::Line(line) => {
                            if bytes.saturating_add(line.len() as u64) > LIMIT {
                                drop(file);
                                fs::copy(&path, path.with_file_name("previous.jsonl"))?;
                                file = File::create(&path)?;
                                bytes = 0;
                            }
                            file.write_all(line.as_bytes())?;
                            bytes += line.len() as u64;
                        }
                        Msg::Flush(done) => {
                            let _ = file.flush();
                            let _ = done.send(());
                        }
                    }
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
    let _ = log.try_send(Msg::Line(line));
}

/// Wait until every log line queued so far is written. A no-op when
/// logging never started or the writer is gone. Blocks while the
/// queue drains, so call it off the UI thread (bundle creation does).
pub(crate) fn flush() {
    let Some(log) = LOG.get() else { return };
    let (done, flushed) = channel();
    if log.send(Msg::Flush(done)).is_ok() {
        let _ = flushed.recv();
    }
}
