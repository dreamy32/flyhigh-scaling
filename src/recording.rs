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
        /// Picture sequence of the frame (for a repeat/busy/waiting
        /// note, of the last accepted frame).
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
        /// Picture sequence shown. For a generated frame this is the
        /// newest source sequence when it was made, not the pair it
        /// interpolates; the pair is the s/m ids.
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
#   seq: the picture sequence, matching c lines; for a generated frame, the newest
#   source sequence when it was made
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
            // Preallocated: note() runs on capture/present/worker
            // threads and must not grow the Vec under its lock. The
            // writer swaps in its own preallocated Vec, so neither
            // side ever reallocates.
            waiting: Mutex::new(Waiting {
                moments: Vec::with_capacity(WAITING),
                ..Waiting::default()
            }),
        })
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub(crate) fn note(&self, moment: Moment) {
        self.note_at(moment, Instant::now());
    }

    /// Note with the moment's own timestamp, for callers that had to
    /// drop another lock before taking the recorder's: the line
    /// still sorts where the moment happened.
    pub(crate) fn note_at(&self, moment: Moment, at: Instant) {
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

pub(crate) fn write(shared: Arc<Shared>, settings: Value) {
    if shared.recorder().is_none() {
        return;
    }
    WRITING.fetch_add(1, Ordering::AcqRel);
    let writer = thread::Builder::new()
        .name("recording".into())
        .spawn(move || {
            let id = shared.id();
            match Writer::open(&shared, settings).and_then(|mut writer| writer.run(&shared)) {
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

/// Open a folder itself in Explorer (no file selected).
pub(crate) fn reveal_folder(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
}

/// Open the logs folder, creating it first so Explorer always has
/// somewhere to land even before the first log line.
pub(crate) fn open_logs() -> Result<()> {
    let folder = crate::preferences::folder()?.join("logs");
    fs::create_dir_all(&folder)
        .with_context(|| format!("could not create {}", folder.display()))?;
    reveal_folder(&folder);
    Ok(())
}

pub(crate) fn newest_bundle() -> Option<PathBuf> {
    saved(&crate::preferences::folder().ok()?.join("diagnostics")).pop()
}

/// What the UI knows and the bundle cannot read for itself. Captured
/// before the background spawn; everything else bundle() reads from
/// disk. Settings are the raw preferences as JSON: sanitising them
/// is the bundle's job, not the caller's.
pub(crate) struct BundleInputs {
    pub(crate) settings: Value,
    pub(crate) engine_installed: Option<String>,
    pub(crate) engine_error: Option<String>,
    /// The GPU setting as stored; `None` means Automatic.
    pub(crate) gpu_setting: Option<String>,
    /// The GPU that setting resolves to, when it resolves.
    pub(crate) gpu_name: Option<String>,
    pub(crate) record: bool,
}

const BUNDLE_README: &str = "\
FlyHighScaling diagnostic bundle
================================

Attach this zip to your GitHub issue. It holds:

  manifest.json   what this bundle is, this computer, and an
                  inventory of everything inside (and what is
                  missing, and why)
  settings.json   FlyHighScaling's settings, with folder paths
                  reduced to program names and window titles removed
  logs/           FlyHighScaling's log, the last two runs
  recording/      the newest diagnostics recording, when there is
                  one, plus its session.json on its own
  gpu-costs.json  this GPU's measured generation cost, when measured

No picture, no sound and no key presses are in here. Paths under
a user profile folder are replaced with ~ wherever they are
found, including inside the recording; program names the log
mentions, and whatever follows ~ in a path, are not removed. The recording holds frame
timings and load, never what was on the screen.
";

/// Make one diagnostic bundle zip in
/// `%LOCALAPPDATA%\FlyHighScaling\diagnostics`, keeping the newest
/// few. Flushes the log first so its last lines are included.
/// Missing pieces (no recording yet, no measured GPU costs) are
/// noted in the manifest; failing to write the bundle at all is an
/// error for the caller to show, never a silent no-op.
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
        Ok(path) => diagnostics::event(
            "info",
            "bundle.created",
            None,
            path.file_name().unwrap_or_default().to_string_lossy(),
        ),
        Err(error) => {
            diagnostics::event("warn", "bundle.failed", None, format!("{error:#}"));
        }
    }
    made
}

fn push_bytes(files: &mut Vec<(String, Vec<u8>)>, name: &str, bytes: Vec<u8>) {
    files.push((name.to_owned(), bytes));
}

fn bundle_in(
    base: &Path,
    inputs: &BundleInputs,
    computer: Value,
    stamp: &str,
    home: &str,
) -> Result<PathBuf> {
    let folder = base.join("diagnostics");
    fs::create_dir_all(&folder)
        .with_context(|| format!("could not create {}", folder.display()))?;

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    // A text file from disk, with the account's home folder taken
    // out. `None` when it is not there or cannot be read.
    let read_text = |path: &Path| {
        fs::read(path)
            .ok()
            .map(|bytes| redact(&String::from_utf8_lossy(&bytes), home).into_bytes())
    };

    push_bytes(&mut files, "README.txt", BUNDLE_README.as_bytes().to_vec());
    let settings = serde_json::to_string_pretty(&sanitized_settings(&inputs.settings))?;
    let mut settings = redact(&settings, home).into_bytes();
    settings.push(b'\n');
    push_bytes(&mut files, "settings.json", settings);

    // The log rotates by size, so both files whole can be months
    // of activity. The bundle takes the last two runs of the app:
    // this one, and the one before it, where a crash would be.
    let mut log = String::new();
    for name in ["previous.jsonl", "flyhighscaling.jsonl"] {
        if let Ok(bytes) = fs::read(base.join("logs").join(name)) {
            if !log.is_empty() && !log.ends_with('\n') {
                log.push('\n');
            }
            // Lossy: a torn last line from a crash is exactly the
            // log a bundle exists for.
            log.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    if log.is_empty() {
        missing.push("logs/flyhighscaling.jsonl".into());
        notes.push("No log file was found.".into());
    } else {
        push_bytes(
            &mut files,
            "logs/flyhighscaling.jsonl",
            redact(&recent_runs(&log), home).into_bytes(),
        );
    }

    // A recording still being written is never snapshotted: its
    // files are open and half-flushed. Say so instead.
    let mut live: Vec<String> = fs::read_dir(base.join("recordings"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.path().is_dir() && entry.path().extension().is_some_and(|end| end == OPEN)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    live.sort();
    for name in live {
        missing.push(format!("recording/{name}"));
        notes.push(format!(
            "A recording is still being written ({name}) and is not included. \
             Stop the session, then create the bundle again."
        ));
    }

    match saved(&base.join("recordings")).pop() {
        Some(path) => {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            // The recording is rebuilt entry by entry with the home
            // folder redacted, never nested as it was: its own
            // session.json and log.jsonl carry unredacted paths. If
            // it cannot be rebuilt it is left out entirely rather
            // than included raw.
            match redacted_recording(&path, home) {
                Ok(bytes) => push_bytes(&mut files, &format!("recording/{name}"), bytes),
                Err(error) => {
                    missing.push(format!("recording/{name}"));
                    notes.push(format!(
                        "The newest recording could not be read and redacted: {error:#}"
                    ));
                }
            }
            match recording_session(&path, home) {
                Ok(Some(bytes)) => push_bytes(&mut files, "recording/session.json", bytes),
                Ok(None) => {
                    missing.push("recording/session.json".into());
                    notes.push("The newest recording has no session.json.".into());
                }
                Err(error) => {
                    missing.push("recording/session.json".into());
                    notes.push(format!(
                        "The recording's session.json could not be read: {error:#}"
                    ));
                }
            }
        }
        None => {
            missing.push("recording/".into());
            notes.push(
                "No diagnostics recording yet. Turn on Record diagnostics, play the game \
                 or video that lags, stop the session, then create the bundle again."
                    .into(),
            );
        }
    }

    match read_text(&base.join("gpu-costs.json")) {
        Some(bytes) => push_bytes(&mut files, "gpu-costs.json", bytes),
        None => {
            missing.push("gpu-costs.json".into());
            notes.push("No measured GPU costs yet.".into());
        }
    }

    let mut inventory: Vec<Value> = files
        .iter()
        .map(|(name, bytes)| json!({"path": name, "bytes": bytes.len(), "included": true}))
        .chain(
            missing
                .iter()
                .map(|name| json!({"path": name, "included": false})),
        )
        .collect();
    inventory.push(json!({"path": "manifest.json", "included": true}));
    inventory.sort_by(|one, other| one["path"].as_str().cmp(&other["path"].as_str()));

    let manifest = json!({
        "schema": 1,
        "created_local": stamp,
        "created_unix_ms": SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        "app": {"name": "FlyHighScaling", "version": env!("CARGO_PKG_VERSION")},
        "engine": {
            "expected": crate::framegen::FLYHIGH_VERSION,
            "installed": inputs.engine_installed,
            "error": inputs.engine_error.as_deref().map(|error| redact(error, home)),
        },
        "record_diagnostics": inputs.record,
        "selected_gpu": {
            "setting": inputs.gpu_setting.as_deref().unwrap_or("automatic"),
            "name": inputs.gpu_name,
        },
        "computer": computer,
        "files": inventory,
        "notes": notes,
    });
    // Redact the serialized manifest whole: fields added later
    // must not leak a home path by being forgotten here.
    let manifest = redact(&serde_json::to_string_pretty(&manifest)?, home);
    let mut manifest = manifest.into_bytes();
    manifest.push(b'\n');

    // Two bundles in the same second get distinct names rather
    // than one replacing the other.
    let stem = format!("FlyHighScaling_diagnostics_{stamp}");
    let mut into = folder.join(format!("{stem}.zip"));
    for extra in 2.. {
        if !into.exists() {
            break;
        }
        into = folder.join(format!("{stem}_{extra}.zip"));
    }
    let partial = into.with_extension("part");
    let written = (|| -> Result<()> {
        let mut archive = zip::ZipWriter::new(BufWriter::new(
            File::create(&partial)
                .with_context(|| format!("could not create {}", partial.display()))?,
        ));
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("manifest.json", options)?;
        archive.write_all(&manifest)?;
        for (name, bytes) in &files {
            archive.start_file(name.clone(), options)?;
            archive.write_all(bytes)?;
        }
        archive.finish()?.flush()?;
        fs::rename(&partial, &into)
            .with_context(|| format!("could not finish {}", into.display()))?;
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written?;

    let mut old = saved(&folder);
    let excess = old.len().saturating_sub(BUNDLES);
    for old in old.drain(..excess) {
        let _ = fs::remove_file(old);
    }
    Ok(into)
}

/// The recording's own session.json, lifted out so it can be read
/// without unpacking the nested zip. `None` when the recording has
/// none (or is not a readable zip at all).
fn recording_session(path: &Path, home: &str) -> Result<Option<Vec<u8>>> {
    let mut archive = zip::ZipArchive::new(File::open(path)?)?;
    let Ok(mut session) = archive.by_name("session.json") else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    session.read_to_end(&mut bytes)?;
    Ok(Some(
        redact(&String::from_utf8_lossy(&bytes), home).into_bytes(),
    ))
}

/// Take the account's home folder out of text, in the plain,
/// JSON-escaped and forward-slash spellings a path can appear in.
/// Matching is case-insensitive (Windows paths are), and the match
/// must end at a path-component boundary: `C:\\Users\\Ann` must not
/// eat the head of `C:\\Users\\Anna\\...`, which is a different
/// account's folder, nor of `Ann.bak` or `Ann-2`.
fn redact(text: &str, home: &str) -> String {
    // Any account under a `users` component goes, not just this
    // one: 8.3 names, a renamed profile, another account, a UNC
    // share and the builder's paths in panics all spell the account
    // differently from USERPROFILE, and an empty USERPROFILE must
    // not turn redaction off.
    let text = redact_users(text);
    let home = home.trim_end_matches(['\\', '/']);
    if home.is_empty() {
        return text;
    }
    let mut spellings = vec![
        // Plain, JSON-escaped, and JSON-inside-JSON (a log line
        // quoting engine JSON with a path in it).
        home.replace('\\', "\\\\\\\\"),
        home.replace('\\', "\\\\"),
        home.to_owned(),
        home.replace('\\', "/"),
        home.replace('/', "\\"),
    ];
    spellings.sort();
    spellings.dedup();
    let mut out = text;
    for spelling in &spellings {
        out = redact_spelling(&out, spelling);
    }
    // The account name as a lone path component (a mapped drive, a
    // relative path) is still the account name.
    if let Some(user) = home.rsplit(['\\', '/']).find(|part| !part.is_empty()) {
        out = redact_component(&out, user);
    }
    out
}

/// Replace `<anything>\users\<account>` with `~`, whatever the
/// account is called and however the separators are spelled (any
/// run of `\\` or `/` is one separator, which covers JSON escaping
/// and mixed spellings). `Public` and the default profiles are not
/// an account and stay.
fn redact_users(text: &str) -> String {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let sep = |c: char| c == '\\' || c == '/';
    // An account name can hold an apostrophe, comma or equals sign;
    // only whitespace and quoting end a component.
    let delim = |c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '|');
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        // One component: a run of non-separator, non-delimiter chars.
        let start = index;
        while index < chars.len() && !sep(chars[index].1) && !delim(chars[index].1) {
            index += 1;
        }
        let component: String = chars[start..index].iter().map(|&(_, c)| c).collect();
        let after = index;
        if component.eq_ignore_ascii_case("users") && after < chars.len() && sep(chars[after].1) {
            // Skip separators and `.` components to the account.
            let mut at = after;
            loop {
                while at < chars.len() && sep(chars[at].1) {
                    at += 1;
                }
                if at < chars.len() && chars[at].1 == '.' {
                    let mut dot = at;
                    while dot < chars.len() && chars[dot].1 == '.' {
                        dot += 1;
                    }
                    if dot < chars.len() && sep(chars[dot].1) {
                        at = dot;
                        continue;
                    }
                }
                break;
            }
            let account_start = at;
            while at < chars.len() && !sep(chars[at].1) && !delim(chars[at].1) {
                at += 1;
            }
            // An account name can hold a space; extend over
            // `word word` only when a separator follows, so prose
            // after a path is not eaten.
            loop {
                let mut probe = at;
                if probe < chars.len() && chars[probe].1 == ' ' {
                    probe += 1;
                    let word = probe;
                    while probe < chars.len() && !sep(chars[probe].1) && !delim(chars[probe].1) {
                        probe += 1;
                    }
                    if probe > word && probe < chars.len() && sep(chars[probe].1) {
                        at = probe;
                        continue;
                    }
                }
                break;
            }
            let account: String = chars[account_start..at].iter().map(|&(_, c)| c).collect();
            let shared = ["public", "default", "default user", "all users"]
                .iter()
                .any(|name| account.eq_ignore_ascii_case(name));
            if at > account_start && !shared {
                // Walk back over the path prefix only: a drive, a
                // UNC host and share, the \\?\UNC spelling. A plain
                // folder before `users` (a backup of a profile) is
                // not prefix and stays.
                let floor = spans.last().map_or(0, |&(_, to)| to);
                let mut begin = start;
                loop {
                    let mut probe = begin;
                    while probe > 0 && sep(chars[probe - 1].1) {
                        probe -= 1;
                    }
                    let comp_end = probe;
                    while probe > 0 && !sep(chars[probe - 1].1) && !delim(chars[probe - 1].1) {
                        probe -= 1;
                    }
                    if probe == comp_end || chars[probe].0 < floor {
                        break;
                    }
                    let comp: String = chars[probe..comp_end].iter().map(|&(_, c)| c).collect();
                    let unc_host = {
                        let mut before = probe;
                        while before > 0 && sep(chars[before - 1].1) {
                            before -= 1;
                        }
                        before < probe && (before == 0 || delim(chars[before - 1].1))
                    };
                    let include = comp.contains(':')
                        || comp.contains('$')
                        || comp == "?"
                        || comp.eq_ignore_ascii_case("unc")
                        || unc_host;
                    if !include {
                        break;
                    }
                    begin = probe;
                    if comp.contains(':') {
                        break;
                    }
                }
                // A leading separator run (UNC) goes with the span.
                let mut lead = begin;
                while lead > 0 && sep(chars[lead - 1].1) {
                    lead -= 1;
                }
                if lead < begin && (lead == 0 || delim(chars[lead - 1].1)) {
                    begin = lead;
                }
                let from = chars[begin].0;
                let to = chars.get(at).map_or(text.len(), |&(at, _)| at);
                spans.push((from, to));
                index = at;
                continue;
            }
        }
        if index == start {
            index += 1;
        }
    }
    if spans.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (from, to) in spans {
        // A second users component inside the first path (a backup
        // of another profile) clamps to what is already copied
        // instead of being skipped with its account in the clear.
        let from = from.max(copied);
        if to <= copied {
            continue;
        }
        out.push_str(&text[copied..from]);
        out.push('~');
        copied = to;
    }
    out.push_str(&text[copied..]);
    out
}

/// Replace the account name as a lone path component with `~`,
/// taking the path prefix with it: a UNC host name is as
/// identifying as the account after it.
fn redact_component(text: &str, user: &str) -> String {
    if user.is_empty() {
        return text.to_owned();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let user: Vec<char> = user.chars().collect();
    let sep = |c: char| c == '\\' || c == '/';
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 1;
    while index + user.len() <= chars.len() {
        let before_sep = sep(chars[index - 1].1);
        let matches = chars[index..index + user.len()]
            .iter()
            .zip(&user)
            .all(|(&(_, c), &u)| c.to_lowercase().eq(u.to_lowercase()));
        let after = chars.get(index + user.len()).map(|&(_, c)| c);
        let after_ok = after.is_none_or(|c| {
            sep(c) || c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | ']')
        });
        if before_sep && matches && after_ok {
            let mut begin = index;
            while begin > 0 {
                let c = chars[begin - 1].1;
                if c.is_whitespace()
                    || matches!(c, '"' | '<' | '>' | '|' | '(' | '[' | '`' | ';' | ',' | '=')
                {
                    break;
                }
                begin -= 1;
            }
            if chars[begin].0 < copied {
                begin = index;
            }
            out.push_str(&text[copied..chars[begin].0]);
            out.push('~');
            index += user.len();
            copied = chars.get(index).map_or(text.len(), |&(at, _)| at);
        } else {
            index += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_spelling(text: &str, needle: &str) -> String {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() {
        return text.to_owned();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let same = |a: char, b: char| a.to_lowercase().eq(b.to_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    let mut copied = 0;
    while index + needle.len() <= chars.len() {
        let before_ok = index == 0 || !chars[index - 1].1.is_alphanumeric();
        let after = chars.get(index + needle.len()).map(|&(_, c)| c);
        let after_ok = after.is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'));
        if before_ok
            && after_ok
            && chars[index..index + needle.len()]
                .iter()
                .zip(&needle)
                .all(|(&(_, c), &n)| same(c, n))
        {
            out.push_str(&text[copied..chars[index].0]);
            out.push('~');
            index += needle.len();
            copied = chars.get(index).map_or(text.len(), |&(at, _)| at);
        } else {
            index += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// The newest recording rebuilt with every entry redacted: the
/// nested zip's own session.json and log.jsonl hold home paths the
/// bundle must not carry. Entries are all text (csv, json, jsonl);
/// anything that is not is passed through lossily rather than raw,
/// which for a text recording never happens in practice.
fn redacted_recording(path: &Path, home: &str) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(File::open(path)?)?;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_owned();
        // Only the recording's own files; anything else that ended
        // up in the zip does not ride along into a bundle.
        let known = name == "session.json"
            || name == "seconds.csv"
            || name == "log.jsonl"
            || (name.starts_with("frames-") && name.ends_with(".csv"));
        if !known {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        writer.start_file(name, options)?;
        writer.write_all(redact(&String::from_utf8_lossy(&bytes), home).as_bytes())?;
    }
    Ok(writer.finish()?.into_inner())
}

/// Settings fit to send: every folder path reduced to the program
/// name at its end, and window titles (which can name a document,
/// a chat, a video) dropped. Everything else is kept as stored.
fn sanitized_settings(settings: &Value) -> Value {
    let mut settings = settings.clone();
    // Monitor entries are PnP device interface names: model plus a
    // stable instance id, sometimes the serial. Only the count is
    // diagnostic, and per-monitor keys become one plain key. This
    // runs before sanitized(), whose basename would collapse every
    // monitor to the same GUID and dedupe the count away.
    fn monitors(value: &mut Value) {
        match value {
            Value::Object(map) => {
                if let Some(list) = map.get_mut("monitors") {
                    let count = list.as_array().map_or(0, Vec::len);
                    *list = Value::from(count);
                }
                let keys: Vec<String> = map
                    .keys()
                    .filter(|key| key.starts_with("monitor:") || key.contains("display#"))
                    .cloned()
                    .collect();
                for key in keys {
                    if let Some(value) = map.remove(&key) {
                        map.insert("monitor".into(), value);
                    }
                }
                for value in map.values_mut() {
                    monitors(value);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(monitors),
            _ => {}
        }
    }
    monitors(&mut settings);
    let mut settings = sanitized(&settings);
    if let Some(matching) = settings.get_mut("matching").and_then(Value::as_object_mut) {
        for rule in matching.values_mut() {
            if let Some(rule) = rule.as_object_mut() {
                rule.remove("title");
            }
        }
    }
    settings
}

fn sanitized(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let key = if looks_like_path(key) {
                        basename(key).to_owned()
                    } else {
                        key.clone()
                    };
                    (key, sanitized(value))
                })
                .collect(),
        ),
        Value::Array(items) => {
            let mut kept: Vec<Value> = Vec::new();
            for item in items {
                let item = sanitized(item);
                // Two folders can hold the same program; once paths
                // are program names the duplicates say nothing.
                if !item.is_string() || !kept.contains(&item) {
                    kept.push(item);
                }
            }
            Value::Array(kept)
        }
        Value::String(text) if looks_like_path(text) => Value::String(basename(text).to_owned()),
        other => other.clone(),
    }
}

fn looks_like_path(text: &str) -> bool {
    text.contains('\\') || text.contains('/')
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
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

fn capture_adapter(shared: &Shared) -> Value {
    shared.capture_adapter().map_or(Value::Null, |adapter| {
        json!({
            "name": adapter.name,
            "selector": adapter.selector,
            "luid": adapter.luid,
        })
    })
}

struct Writer {
    open: PathBuf,
    frames: Frames,
    seconds: BufWriter<File>,
    cpu: computer::Cpu,
}

impl Writer {
    fn open(shared: &Shared, settings: Value) -> Result<Self> {
        let target = shared.target().context("no source")?;
        let name = computer::application(target);
        // Two sessions of one app in the same second (two monitors,
        // a fast restart) must not share a folder: create_dir, not
        // create_dir_all, and suffix until it is ours alone.
        let folder = folder()?;
        let stem = format!(
            "FlyHighScaling_{}_{}",
            name.trim_end_matches(".exe"),
            computer::local_time()
        );
        let mut open = folder.join(format!("{stem}.{OPEN}"));
        for extra in 2.. {
            match fs::create_dir(&open) {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    open = folder.join(format!("{stem}_{extra}.{OPEN}"));
                }
                Err(error) => return Err(error.into()),
            }
        }
        let facts = json!({
            "version": 2,
            "app": env!("CARGO_PKG_VERSION"),
            "engine": crate::framegen::FLYHIGH_VERSION,
            "session": shared.id(),
            "started_unix_ms": SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            "source": computer::source(target, name),
            // Capture starts after the writer, so this is usually
            // still unknown here; run() fills it in before packing.
            "capture_adapter": capture_adapter(shared),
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
        let mut moments = Vec::with_capacity(WAITING);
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
        self.note_capture_adapter(shared);
        pack(
            &self.open,
            shared.failed() || recorder.elapsed().as_secs_f64() >= SHORTEST,
        )
    }

    fn note_capture_adapter(&self, shared: &Shared) {
        let adapter = capture_adapter(shared);
        if adapter.is_null() {
            return;
        }
        let path = self.open.join("session.json");
        let Some(mut facts) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            return;
        };
        facts["capture_adapter"] = adapter;
        if let Ok(bytes) = serde_json::to_vec_pretty(&facts) {
            // Atomic: a crash mid-write used to leave a truncated
            // session.json, and pack then deleted the recording.
            let partial = path.with_extension("json.part");
            if fs::write(&partial, bytes).is_ok() {
                let _ = fs::rename(&partial, &path);
            }
        }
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

fn pack(open: &Path, keep: bool) -> Result<Option<PathBuf>> {
    if !keep {
        fs::remove_dir_all(open)?;
        return Ok(None);
    }
    // A damaged session.json must not delete a whole recording:
    // salvage with synthesized facts, frames and seconds intact.
    let facts: Value = fs::read(open.join("session.json"))
        .ok()
        .and_then(|facts| serde_json::from_slice(&facts).ok())
        .unwrap_or_else(|| json!({"version": 2, "recovered": true}));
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

/// The last two `app.started` segments of the log. With no start
/// marker (rotation cut it, an older version), the tail only:
/// both files whole is the history this exists to avoid.
fn recent_runs(log: &str) -> String {
    let starts: Vec<usize> = log
        .match_indices("\"event\":\"app.started\"")
        .map(|(at, _)| log[..at].rfind('\n').map_or(0, |line| line + 1))
        .collect();
    match starts.get(starts.len().saturating_sub(2)) {
        Some(&from) if !starts.is_empty() => log[from..].to_owned(),
        _ => {
            let tail = log.len().saturating_sub(64 * 1024);
            let from = log[tail..].find('\n').map_or(tail, |at| tail + at + 1);
            log[from..].to_owned()
        }
    }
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
