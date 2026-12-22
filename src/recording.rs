use std::{
    fmt::Write as _,
    fs::{self, File},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::{diagnostics, session::Shared};

mod computer;
#[cfg(test)]
mod tests;

const CHUNK: Duration = Duration::from_secs(60);
const CHUNKS: usize = 15;
const CHUNK_BYTES: usize = 2_500_000;
const KEEP: usize = 10;
const BUNDLES: usize = 5;
const LOG_TAIL: usize = 64 * 1024;
const SHARED_PROFILES: [&str; 4] = ["public", "default", "default user", "all users"];
const SHORTEST: f64 = 10.;
const WAITING: usize = 16_384;
const DRAIN: Duration = Duration::from_millis(200);
const OPEN: &str = "open";

static ON: AtomicBool = AtomicBool::new(false);
static CLOSING: AtomicBool = AtomicBool::new(false);
static WRITING: AtomicUsize = AtomicUsize::new(0);
static NEWS: AtomicBool = AtomicBool::new(false);

pub(crate) fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Moment {
    Captured {
        what: &'static str,
        behind_ms: f32,
        copy_ms: f32,
        sequence: u64,
    },
    Source {
        id: u32,
        kind: u32,
        motion: Option<f64>,
        skipped: u32,
        pair_ms: Option<f32>,
    },
    Made {
        id: u32,
        t: f32,
        cost_ms: f32,
        left_ms: f32,
    },
    Skipped {
        id: u32,
        t: f32,
    },
    Shown {
        generated: bool,
        fresh: bool,
        factor: u32,
        fallback: bool,
        late_ms: f32,
        age_ms: f32,
        draw_ms: f32,
        sequence: u64,
    },
}

const FRAMES_HEADER: &str = "\
# ms since the start, then:
# c,what,ms after Windows composed it,copy ms,seq  a captured frame
# s,id,kind,motion,dropped before it,pair ms       a frame given to the engine
# m,before source id,t,ms to make,ms to spare      an in-between made
# x,before source id,t                             an in-between asked for and not made
# p,r|g|f|w,factor,late ms,age ms,draw ms,ms from an earlier present to the screen,way,seq
#   shown: r real, g generated, f a real one in place of a late in-between, w one shown before
#   and turned by the camera warp;
#   way: 0 through DWM, 1 past it on a hardware plane, 2 past it directly;
#   seq: a captured frame's number, counted from 1 among new ones: in a c line the newest new one,
#   in a p line the one shown or, for a generated frame, the newest when it was made
";

const SECONDS_HEADER: &str = "s,captured,new,busy,sources,made,skipped,shown,generated,fallbacks,\
longest_new_ms,longest_shown_ms,worst_pair_ms,worst_mid_ms,factor,delay_ms,pair_ms,mid_ms,queued,\
drops,way,gpu_own,gpu_all,vram_own_mb,vram_all_mb,cpu_own,cpu_all,ram_free_mb,game_in_front\n";

pub(crate) struct Recorder {
    started: Instant,
    waiting: Mutex<Waiting>,
}

#[derive(Default)]
struct Waiting {
    moments: Vec<(Instant, Moment)>,
    lost: u64,
    lag_ms: f32,
    way: Option<usize>,
}

impl Recorder {
    pub(crate) fn start() -> Option<Self> {
        ON.load(Ordering::Relaxed).then(|| Self {
            started: Instant::now(),
            waiting: Mutex::default(),
        })
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub(crate) fn note(&self, moment: Moment) {
        self.note_at(Instant::now(), moment);
    }

    pub(crate) fn note_at(&self, at: Instant, moment: Moment) {
        let mut waiting = self.waiting.lock().unwrap();
        if waiting.moments.len() < WAITING {
            waiting.moments.push((at, moment));
        } else {
            waiting.lost += 1;
        }
    }

    pub(crate) fn displayed(&self, lag: Duration) {
        self.waiting.lock().unwrap().lag_ms = lag.as_secs_f32() * 1000.;
    }

    pub(crate) fn shown_by(&self, way: usize) {
        self.waiting.lock().unwrap().way = Some(way);
    }
}

pub(crate) fn write(shared: Arc<Shared>, engine: String, settings: Value) {
    if shared.recorder().is_none() {
        return;
    }
    WRITING.fetch_add(1, Ordering::AcqRel);
    let writer = thread::Builder::new()
        .name("recording".into())
        .spawn(move || {
            let id = shared.id();
            match Writer::open(&shared, &engine, settings)
                .and_then(|mut writer| writer.run(&shared))
            {
                Ok(Some(saved)) => {
                    let name = saved.file_name().unwrap_or_default().to_string_lossy();
                    diagnostics::event("info", "recording.saved", Some(id), name);
                    NEWS.store(true, Ordering::Release);
                }
                Ok(None) => {}
                Err(error) => {
                    let error = format!("{error:#}");
                    diagnostics::event("warn", "recording.failed", Some(id), error);
                }
            }
            WRITING.fetch_sub(1, Ordering::AcqRel);
        });
    if writer.is_err() {
        WRITING.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn close() {
    CLOSING.store(true, Ordering::Release);
    let started = Instant::now();
    while WRITING.load(Ordering::Acquire) > 0 && started.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(20));
    }
}

pub(crate) fn recover() {
    let left: Vec<PathBuf> = folder()
        .and_then(|folder| Ok(fs::read_dir(folder)?))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.extension().is_some_and(|end| end == OPEN))
        .collect();
    if left.is_empty() {
        return;
    }
    let _ = thread::Builder::new()
        .name("recording-recover".into())
        .spawn(move || {
            for open in left {
                match pack(&open, true) {
                    Ok(_) => NEWS.store(true, Ordering::Release),
                    Err(error) => {
                        diagnostics::event("warn", "recording.failed", None, format!("{error:#}"));
                    }
                }
            }
        });
}

pub(crate) fn news() -> bool {
    NEWS.swap(false, Ordering::AcqRel)
}

pub(crate) fn newest() -> Option<PathBuf> {
    saved(&folder().ok()?).pop()
}

pub(crate) fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
}

pub(crate) fn newest_bundle() -> Option<PathBuf> {
    saved(&crate::preferences::folder().ok()?.join("diagnostics")).pop()
}

pub(crate) struct BundleInputs {
    pub(crate) settings: Value,
    pub(crate) engine: Option<String>,
    pub(crate) engine_error: Option<String>,
    pub(crate) gpu: Option<String>,
    pub(crate) recordings: usize,
}

const BUNDLE_BYTES: usize = 24_000_000;

const BUNDLE_README: &str = "\
FlyHighScaling diagnostic bundle

Attach this file to an issue on GitHub. Inside:

  manifest.json  this computer's parts, the versions of FlyHighScaling and FlyHigh, the GPU in use,
                 and what is missing from the bundle and why
  settings.json  FlyHighScaling's settings: programs by their file name only, no window titles,
                 monitors only counted
  logs/          FlyHighScaling's log: this run and the one before it
  recording/     the newest diagnostics recordings, when there are any

No picture, no sound, no keys. A path in a user's folder starts with ~ instead of C:\\Users\\<name>, and
a folder named like this account is written as ~ in any path; the folder and program names after it
stay.
";

pub(crate) fn bundle(inputs: BundleInputs) -> Result<PathBuf> {
    diagnostics::flush();
    let made = crate::preferences::folder().and_then(|base| {
        bundle_in(
            &base,
            &inputs,
            computer::facts(),
            &computer::local_time(),
            &std::env::var("USERPROFILE").unwrap_or_default(),
        )
    });
    match &made {
        Ok(path) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            diagnostics::event("info", "bundle.saved", None, name);
        }
        Err(error) => diagnostics::event("warn", "bundle.failed", None, format!("{error:#}")),
    }
    made
}

fn bundle_in(
    base: &Path,
    inputs: &BundleInputs,
    computer: Value,
    stamp: &str,
    home: &str,
) -> Result<PathBuf> {
    let mut files = vec![("README.txt".to_owned(), BUNDLE_README.as_bytes().to_vec())];
    let mut notes = Vec::new();
    let settings = serde_json::to_string_pretty(&sanitized_settings(&inputs.settings))?;
    files.push(("settings.json".into(), redact(&settings, home).into_bytes()));

    let log: String = ["previous.jsonl", "flyhighscaling.jsonl"]
        .iter()
        .filter_map(|name| fs::read(base.join("logs").join(name)).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect();
    if log.is_empty() {
        notes.push("No log yet.".to_owned());
    } else {
        let log = redact(recent_runs(&log), home);
        files.push(("logs/flyhighscaling.jsonl".into(), log.into_bytes()));
    }

    let recordings = base.join("recordings");
    let mut writing: Vec<String> = fs::read_dir(&recordings)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.path().is_dir() && entry.path().extension().is_some_and(|end| end == OPEN)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    writing.sort();
    for name in writing {
        notes.push(format!(
            "{name} was still being written and is not in here: stop the session, then make the \
             bundle again."
        ));
    }
    let saved_recordings = saved(&recordings);
    if saved_recordings.is_empty() {
        notes.push(
            "No diagnostics recording: turn on Record diagnostics, play until it lags, stop the \
             session, then make the bundle again."
                .to_owned(),
        );
    }
    let mut packed = 0;
    for path in saved_recordings.iter().rev().take(inputs.recordings.max(1)) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match redacted_recording(path, home) {
            Ok(bytes) if packed > 0 && packed + bytes.len() > BUNDLE_BYTES => {
                notes.push(format!(
                    "{name} is not in here: the bundle would be too large to attach to an issue."
                ));
            }
            Ok(bytes) => {
                packed += bytes.len();
                files.push((format!("recording/{name}"), bytes));
            }
            Err(error) => notes.push(format!("{name} could not be read: {error:#}")),
        }
    }

    let manifest = json!({
        "version": 1,
        "created": stamp,
        "app": env!("CARGO_PKG_VERSION"),
        "engine": {
            "wanted": crate::framegen::FLYHIGH_VERSION,
            "found": inputs.engine,
            "error": inputs.engine_error,
        },
        "gpu": inputs.gpu,
        "computer": computer,
        "notes": notes,
    });
    let manifest = redact(&serde_json::to_string_pretty(&manifest)?, home);
    files.insert(1, ("manifest.json".into(), manifest.into_bytes()));

    let folder = base.join("diagnostics");
    fs::create_dir_all(&folder)?;
    let stem = format!("FlyHighScaling_diagnostics_{stamp}");
    let into = (1..)
        .map(|count| match count {
            1 => folder.join(format!("{stem}.zip")),
            count => folder.join(format!("{stem}_{count}.zip")),
        })
        .find(|path| !path.exists())
        .context("no free name")?;
    let partial = into.with_extension("part");
    let written = zipped(&partial, &files).and_then(|()| Ok(fs::rename(&partial, &into)?));
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written?;
    let mut old = saved(&folder);
    old.truncate(old.len().saturating_sub(BUNDLES));
    for old in old {
        let _ = fs::remove_file(old);
    }
    Ok(into)
}

fn zipped(path: &Path, files: &[(String, Vec<u8>)]) -> Result<()> {
    let mut archive = zip::ZipWriter::new(BufWriter::new(File::create(path)?));
    let options = zip::write::SimpleFileOptions::default();
    for (name, bytes) in files {
        archive.start_file(name.as_str(), options)?;
        archive.write_all(bytes)?;
    }
    archive.finish()?.flush()?;
    Ok(())
}

fn redacted_recording(path: &Path, home: &str) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(File::open(path)?)?;
    let mut copy = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name().to_owned();
        let text = name == "session.json" || name == "log.jsonl";
        let numbers =
            name == "seconds.csv" || (name.starts_with("frames-") && name.ends_with(".csv"));
        if !text && !numbers {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        if text {
            bytes = redact(&String::from_utf8_lossy(&bytes), home).into_bytes();
        }
        copy.start_file(name, options)?;
        copy.write_all(&bytes)?;
    }
    Ok(copy.finish()?.into_inner())
}

fn sanitized_settings(settings: &Value) -> Value {
    let mut settings = settings.clone();
    if let Some(monitors) = settings.get_mut("monitors") {
        *monitors = Value::from(monitors.as_array().map_or(0, Vec::len));
    }
    if let Some(rates) = settings.get_mut("rates").and_then(Value::as_object_mut) {
        let mut monitors: Vec<String> = rates
            .keys()
            .filter(|key| key.starts_with("monitor:"))
            .cloned()
            .collect();
        monitors.sort();
        for (index, key) in monitors.into_iter().enumerate() {
            if let Some(rate) = rates.remove(&key) {
                rates.insert(format!("monitor {}", index + 1), rate);
            }
        }
    }
    if let Some(matching) = settings.get_mut("matching").and_then(Value::as_object_mut) {
        for rule in matching.values_mut().filter_map(Value::as_object_mut) {
            rule.remove("title");
        }
    }
    file_names(&settings)
}

fn file_names(value: &Value) -> Value {
    let name = |text: &str| -> String {
        text.rsplit(['\\', '/'])
            .find(|part| !part.is_empty())
            .unwrap_or(text)
            .to_owned()
    };
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (name(key), file_names(value)))
                .collect(),
        ),
        Value::Array(items) => {
            let mut kept = Vec::new();
            for item in items.iter().map(file_names) {
                if !item.is_string() || !kept.contains(&item) {
                    kept.push(item);
                }
            }
            Value::Array(kept)
        }
        Value::String(text) => Value::String(name(text)),
        other => other.clone(),
    }
}

fn recent_runs(log: &str) -> &str {
    let starts: Vec<usize> = log
        .match_indices("\"event\":\"app.started\"")
        .map(|(at, _)| log[..at].rfind('\n').map_or(0, |line| line + 1))
        .collect();
    if let Some(&from) = starts.get(starts.len().saturating_sub(2)) {
        return &log[from..];
    }
    let mut from = log.len().saturating_sub(LOG_TAIL);
    while !log.is_char_boundary(from) {
        from += 1;
    }
    if from > 0 && !log[..from].ends_with('\n') {
        match log[from..].find('\n') {
            Some(end) if from + end + 1 < log.len() => from += end + 1,
            _ => {}
        }
    }
    &log[from..]
}

fn redact(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(separator);
    let text = if home.contains(separator) {
        replaced(text, |text, at, _| Some((at, home_at(text, at, home)?)))
    } else {
        text.to_owned()
    };
    let text = replaced(&text, profile_at);
    match home.rsplit(separator).next() {
        Some(account) if home.contains(separator) && !account.ends_with(':') => {
            replaced(&text, |text, at, _| {
                Some((at, account_at(text, at, account)?))
            })
        }
        _ => text,
    }
}

fn replaced(text: &str, found: impl Fn(&str, usize, usize) -> Option<(usize, usize)>) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut done, mut at) = (0, 0);
    while let Some(next) = text[at..].chars().next() {
        match found(text, at, done) {
            Some((start, end)) => {
                out.push_str(&text[done..start]);
                out.push('~');
                (done, at) = (end, end);
            }
            None => at += next.len_utf8(),
        }
    }
    out.push_str(&text[done..]);
    out
}

fn separator(c: char) -> bool {
    c == '\\' || c == '/'
}

// Windows allows none of these in a user name, so an account's folder name ends at one.
fn ends_name(c: char) -> bool {
    separator(c) || c.is_control() || "\"[]:;|=,+*?<>".contains(c)
}

fn opens_path(before: Option<char>) -> bool {
    before.is_none_or(|c| {
        !c.is_alphanumeric() && !separator(c) && !matches!(c, '.' | '_' | '-' | '~' | '$' | '%')
    })
}

fn name_end(text: &str, from: usize) -> usize {
    text[from..]
        .find(ends_name)
        .map_or(text.len(), |end| from + end)
}

fn past_separators(text: &str, from: usize) -> usize {
    let mut at = from;
    loop {
        let rest = &text[at..];
        if rest.starts_with(separator)
            || (at > from && rest.starts_with('.') && rest[1..].starts_with(separator))
        {
            at += 1;
        } else {
            return at;
        }
    }
}

fn starts_with_ci(text: &str, word: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    for wanted in word.chars() {
        let (_, found) = chars.next()?;
        if !found.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
    }
    Some(chars.next().map_or(text.len(), |(end, _)| end))
}

// A space ends the name too, unless the words after it run on to a separator: then they belong
// to a longer folder name.
fn account_ends(text: &str, start: usize, end: usize) -> bool {
    match text[end..].chars().next() {
        None => true,
        Some(next) if next.is_whitespace() => !text[name_end(text, start)..].starts_with(separator),
        Some(next) => ends_name(next) || next == '\'',
    }
}

fn home_at(text: &str, at: usize, home: &str) -> Option<usize> {
    let parts = home.trim_start_matches(separator);
    let lead = home.len() - parts.len();
    let mut end = at;
    if lead > 0 {
        end = past_separators(text, at);
        if end - at < lead {
            return None;
        }
    }
    let mut parts = parts
        .split(separator)
        .filter(|part| !part.is_empty() && *part != ".")
        .peekable();
    let mut start = end;
    while let Some(part) = parts.next() {
        start = end;
        end += starts_with_ci(&text[end..], part)?;
        if parts.peek().is_some() {
            let next = past_separators(text, end);
            if next == end {
                return None;
            }
            end = next;
        }
    }
    let before = text[..at].chars().next_back();
    (!before.is_some_and(char::is_alphanumeric) && account_ends(text, start, end)).then_some(end)
}

fn profile_at(text: &str, at: usize, done: usize) -> Option<(usize, usize)> {
    let users = at + starts_with_ci(&text[at..], "users")?;
    let starts = match text[..at].chars().next_back() {
        Some(before) if separator(before) => true,
        // After a word, as in "All Users", it ends a folder's name.
        Some(before) if before.is_whitespace() => {
            !text[..at].trim_end().ends_with(char::is_alphanumeric)
        }
        before => opens_path(before),
    };
    if !starts {
        return None;
    }
    let start = past_separators(text, users);
    if start == users {
        return None;
    }
    let run = &text[start..name_end(text, start)];
    let account = run.trim_end_matches(|c: char| c.is_whitespace() || c == '.' || c == '\'');
    if account.is_empty() || SHARED_PROFILES.contains(&account.to_lowercase().as_str()) {
        return None;
    }
    Some((profile_root(text, at, done), start + account.len()))
}

fn profile_root(text: &str, users: usize, done: usize) -> usize {
    let bytes = text.as_bytes();
    let in_name = |byte: u8| {
        !byte.is_ascii() || (!byte.is_ascii_whitespace() && !ends_name(char::from(byte)))
    };
    let back = |mut at: usize, over: &dyn Fn(u8) -> bool| {
        while at > done && over(bytes[at - 1]) {
            at -= 1;
        }
        at
    };
    let slash = |byte: u8| separator(char::from(byte));
    let root = back(users, &slash);
    if root == users {
        return users;
    }
    if root >= done + 2
        && bytes[root - 1] == b':'
        && bytes[root - 2].is_ascii_alphabetic()
        && opens_path(text[..root - 2].chars().next_back())
    {
        return root - 2;
    }
    let share = back(root, &in_name);
    let host_end = back(share, &slash);
    let host = back(host_end, &in_name);
    let lead = back(host, &slash);
    if share < root
        && host_end < share
        && host < host_end
        && host - lead >= 2
        && opens_path(text[..lead].chars().next_back())
    {
        return lead;
    }
    users
}

fn account_at(text: &str, at: usize, account: &str) -> Option<usize> {
    let end = at + starts_with_ci(&text[at..], account)?;
    let before = text[..at].chars().next_back();
    let component =
        before.is_some_and(separator) || (opens_path(before) && text[end..].starts_with(separator));
    (component && account_ends(text, at, end)).then_some(end)
}

fn folder() -> Result<PathBuf> {
    Ok(crate::preferences::folder()?.join("recordings"))
}

fn saved(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(SystemTime, PathBuf)> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|end| end == "zip"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

struct Frames {
    folder: PathBuf,
    index: usize,
    until: f64,
    bytes: usize,
    file: BufWriter<File>,
}

impl Frames {
    fn open(folder: &Path) -> Result<Self> {
        Ok(Self {
            folder: folder.to_owned(),
            index: 0,
            until: CHUNK.as_secs_f64() * 1000.,
            bytes: 0,
            file: Self::chunk(folder, 0)?,
        })
    }

    fn path(folder: &Path, index: usize) -> PathBuf {
        folder.join(format!("frames-{index:04}.csv"))
    }

    fn chunk(folder: &Path, index: usize) -> Result<BufWriter<File>> {
        let mut file = BufWriter::new(File::create(Self::path(folder, index))?);
        file.write_all(FRAMES_HEADER.as_bytes())?;
        Ok(file)
    }

    fn write(&mut self, at: f64, line: &str) -> Result<()> {
        if at >= self.until || self.bytes >= CHUNK_BYTES {
            self.file.flush()?;
            self.index += 1;
            self.until = at + CHUNK.as_secs_f64() * 1000.;
            self.bytes = 0;
            self.file = Self::chunk(&self.folder, self.index)?;
            if let Some(old) = self.index.checked_sub(CHUNKS) {
                let _ = fs::remove_file(Self::path(&self.folder, old));
            }
        }
        self.file.write_all(line.as_bytes())?;
        self.bytes += line.len();
        Ok(())
    }
}

#[derive(Default)]
struct Second {
    captured: u32,
    new: u32,
    busy: u32,
    sources: u32,
    made: u32,
    skipped: u32,
    shown: u32,
    generated: u32,
    fallbacks: u32,
    longest_new: f64,
    longest_shown: f64,
    worst_pair: f32,
    worst_mid: f32,
}

#[derive(Default)]
struct Last {
    new: Option<f64>,
    shown: Option<f64>,
    lag_ms: f32,
    way: Option<usize>,
}

fn since(last: Option<f64>, now: f64) -> f64 {
    last.map_or(0., |last| now - last)
}

fn way_number(way: Option<usize>) -> String {
    way.map_or_else(String::new, |way| way.to_string())
}

impl Second {
    fn add(&mut self, last: &mut Last, at: f64, moment: Moment, line: &mut String) {
        let _ = write!(line, "{at:.1},");
        let _ = match moment {
            Moment::Captured {
                what,
                behind_ms,
                copy_ms,
                sequence,
            } => {
                self.captured += 1;
                self.busy += u32::from(what == "busy");
                if what == "new" {
                    self.new += 1;
                    self.longest_new = self.longest_new.max(since(last.new, at));
                    last.new = Some(at);
                }
                writeln!(line, "c,{what},{behind_ms:.1},{copy_ms:.2},{sequence}")
            }
            Moment::Source {
                id,
                kind,
                motion,
                skipped,
                pair_ms,
            } => {
                self.sources += 1;
                self.worst_pair = self.worst_pair.max(pair_ms.unwrap_or_default());
                let motion = motion.map_or_else(String::new, |motion| format!("{motion:.2}"));
                let pair = pair_ms.map_or_else(String::new, |pair| format!("{pair:.2}"));
                writeln!(line, "s,{id},{kind},{motion},{skipped},{pair}")
            }
            Moment::Made {
                id,
                t,
                cost_ms,
                left_ms,
            } => {
                self.made += 1;
                self.worst_mid = self.worst_mid.max(cost_ms);
                writeln!(line, "m,{id},{t:.2},{cost_ms:.2},{left_ms:.1}")
            }
            Moment::Skipped { id, t } => {
                self.skipped += 1;
                writeln!(line, "x,{id},{t:.2}")
            }
            Moment::Shown {
                generated,
                fresh,
                factor,
                fallback,
                late_ms,
                age_ms,
                draw_ms,
                sequence,
            } => {
                self.shown += 1;
                self.generated += u32::from(generated);
                let fallback = fallback && fresh && !generated;
                self.fallbacks += u32::from(fallback);
                self.longest_shown = self.longest_shown.max(since(last.shown, at));
                last.shown = Some(at);
                let kind = match fresh {
                    false => 'w',
                    true if generated => 'g',
                    true if fallback => 'f',
                    true => 'r',
                };
                writeln!(
                    line,
                    "p,{kind},{factor},{late_ms:.1},{age_ms:.1},{draw_ms:.2},{:.1},{},{sequence}",
                    last.lag_ms,
                    way_number(last.way)
                )
            }
        };
    }
}

struct Writer {
    open: PathBuf,
    frames: Frames,
    seconds: BufWriter<File>,
    cpu: computer::Cpu,
}

impl Writer {
    fn open(shared: &Shared, engine: &str, settings: Value) -> Result<Self> {
        let target = shared.target().context("no source")?;
        let name = computer::application(target);
        let stem = format!(
            "FlyHighScaling_{}_{}",
            name.trim_end_matches(".exe"),
            computer::local_time()
        );
        let open = fresh_folder(&folder()?, &stem)?;
        let facts = json!({
            "version": 2,
            "app": env!("CARGO_PKG_VERSION"),
            "engine": engine,
            "session": shared.id(),
            "started_unix_ms": SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            "source": computer::source(target, name),
            "settings": settings,
            "computer": computer::facts(),
        });
        fs::write(
            open.join("session.json"),
            serde_json::to_vec_pretty(&facts)?,
        )?;
        let mut seconds = BufWriter::new(File::create(open.join("seconds.csv"))?);
        seconds.write_all(SECONDS_HEADER.as_bytes())?;
        Ok(Self {
            frames: Frames::open(&open)?,
            seconds,
            cpu: computer::Cpu::start(),
            open,
        })
    }

    fn run(&mut self, shared: &Shared) -> Result<Option<PathBuf>> {
        let recorder = shared.recorder().context("no recorder")?;
        let mut last = Last::default();
        let mut second = Second::default();
        let mut next = 1.;
        let mut moments = Vec::new();
        let mut line = String::new();
        loop {
            let ending = shared.stopped() || CLOSING.load(Ordering::Acquire);
            thread::sleep(DRAIN);
            moments.clear();
            {
                let mut waiting = recorder.waiting.lock().unwrap();
                std::mem::swap(&mut waiting.moments, &mut moments);
                (last.lag_ms, last.way) = (waiting.lag_ms, waiting.way);
            }
            for &(at, moment) in &moments {
                let at = at.saturating_duration_since(recorder.started).as_secs_f64() * 1000.;
                line.clear();
                second.add(&mut last, at, moment, &mut line);
                self.frames.write(at, &line)?;
            }
            let now = recorder.elapsed().as_secs_f64();
            if now >= next || ending {
                self.second(shared, now, &last, &std::mem::take(&mut second))?;
                next = now.floor() + 1.;
            }
            if ending {
                break;
            }
        }
        let lost = recorder.waiting.lock().unwrap().lost;
        if lost > 0 {
            shared.log("warn", "recording.lost", format!("{lost} moments"));
        }
        pack(
            &self.open,
            shared.failed() || recorder.elapsed().as_secs_f64() >= SHORTEST,
        )
    }

    fn second(&mut self, shared: &Shared, now: f64, last: &Last, second: &Second) -> Result<()> {
        let report: Value = shared
            .pacer_report()
            .and_then(|report| serde_json::from_str(&report).ok())
            .unwrap_or_default();
        let ms = |key: &str| report[key].as_f64().unwrap_or_default();
        let sample = crate::resources::latest().unwrap_or_default();
        let (cpu_own, cpu_all) = self.cpu.load();
        let megabytes = |bytes: u64| bytes >> 20;
        writeln!(
            self.seconds,
            "{now:.1},{},{},{},{},{},{},{},{},{},{:.1},{:.1},{:.1},{:.1},{},{:.1},{:.1},{:.1},\
             {},{},{},{:.2},{:.2},{},{},{cpu_own:.2},{cpu_all:.2},{},{}",
            second.captured,
            second.new,
            second.busy,
            second.sources,
            second.made,
            second.skipped,
            second.shown,
            second.generated,
            second.fallbacks,
            second.longest_new.max(since(last.new, now * 1000.)),
            second.longest_shown.max(since(last.shown, now * 1000.)),
            second.worst_pair,
            second.worst_mid,
            report["factor"].as_u64().unwrap_or_default(),
            ms("delay_ms"),
            ms("pair_cost_ms"),
            ms("mid_cost_ms"),
            report["queued"].as_u64().unwrap_or_default(),
            report["counters"]["drops"].as_u64().unwrap_or_default(),
            way_number(last.way),
            sample.gpu,
            sample.gpu_all,
            megabytes(sample.vram),
            megabytes(sample.vram_all),
            megabytes(computer::free_memory()),
            u8::from(shared.target().is_some_and(computer::in_front)),
        )?;
        self.seconds.flush()?;
        self.frames.file.flush()?;
        Ok(())
    }
}

fn fresh_folder(folder: &Path, stem: &str) -> Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let mut count = 1;
    loop {
        let open = match count {
            1 => folder.join(format!("{stem}.{OPEN}")),
            count => folder.join(format!("{stem}_{count}.{OPEN}")),
        };
        if !open.with_extension("zip").exists() {
            match fs::create_dir(&open) {
                Ok(()) => return Ok(open),
                Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                    return Err(error.into());
                }
                Err(_) => {}
            }
        }
        count += 1;
    }
}

fn pack(open: &Path, keep: bool) -> Result<Option<PathBuf>> {
    let facts: Option<Value> = fs::read(open.join("session.json"))
        .ok()
        .and_then(|facts| serde_json::from_slice(&facts).ok());
    let Some(facts) = facts.filter(|_| keep) else {
        fs::remove_dir_all(open)?;
        return Ok(None);
    };
    let mut files: Vec<PathBuf> = fs::read_dir(open)?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    files.sort();
    let partial = open.with_extension("part");
    let mut archive = zip::ZipWriter::new(BufWriter::new(File::create(&partial)?));
    let options = zip::write::SimpleFileOptions::default();
    for path in &files {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        archive.start_file(name, options)?;
        std::io::copy(&mut File::open(path)?, &mut archive)?;
    }
    archive.start_file("log.jsonl", options)?;
    archive.write_all(log(&facts).as_bytes())?;
    archive.finish()?.flush()?;
    let into = open.with_extension("zip");
    fs::rename(&partial, &into)?;
    fs::remove_dir_all(open)?;
    let mut old = saved(open.parent().context("no folder")?);
    old.truncate(old.len().saturating_sub(KEEP));
    for old in old {
        let _ = fs::remove_file(old);
    }
    Ok(Some(into))
}

fn log(facts: &Value) -> String {
    let Ok(folder) = crate::preferences::folder() else {
        return String::new();
    };
    diagnostics::flush();
    let lines: String = ["previous.jsonl", "flyhighscaling.jsonl"]
        .iter()
        .filter_map(|name| fs::read_to_string(folder.join("logs").join(name)).ok())
        .collect();
    session_lines(
        &lines,
        facts["session"].as_u64().unwrap_or_default(),
        facts["started_unix_ms"].as_u64().unwrap_or_default(),
        &std::env::var("USERPROFILE").unwrap_or_default(),
    )
}

fn session_lines(log: &str, session: u64, started: u64, home: &str) -> String {
    let mut lines = String::new();
    for line in log.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if entry["event"] == "app.started" {
            if entry["utc_unix_ms"].as_u64().unwrap_or_default() > started {
                break;
            }
            lines.clear();
        }
        if entry["session"].is_null() || entry["session"] == session {
            lines += &redact(line, home);
            lines.push('\n');
        }
    }
    lines
}
