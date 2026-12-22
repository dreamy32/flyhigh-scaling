use std::{
    collections::BTreeSet,
    path::{Component, Path},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Threading::{
            OpenProcess, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
        },
        UI::{
            Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::{
                GetWindowThreadProcessId, IsWindow, IsWindowVisible, PostMessageW, SW_HIDE,
                WM_CLOSE,
            },
        },
    },
    core::{HSTRING, Owned, PCWSTR, w},
};

const LOOK_EVERY: Duration = Duration::from_secs(1);
const MOST_NAMES: usize = 3;
const STAYS_FOR: Duration = Duration::from_secs(15);

static IGNORED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Program {
    pub(crate) name: String,
    pub(crate) path: Option<String>,
    pub(crate) process: u32,
    pub(crate) windows: Vec<isize>,
}

impl Program {
    pub(crate) fn key(&self) -> String {
        self.path
            .clone()
            .unwrap_or_else(|| format!("pid {}", self.process))
    }

    pub(crate) fn still_there(&self) -> bool {
        self.windows.iter().any(|&window| {
            let window = HWND(window as _);
            unsafe { IsWindow(Some(window)).as_bool() && IsWindowVisible(window).as_bool() }
        })
    }

    pub(crate) fn closable(&self) -> bool {
        let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let windows = format!("{}\\", windows.trim_end_matches('\\').to_lowercase());
        self.path
            .as_ref()
            .is_some_and(|path| !path.to_lowercase().starts_with(&windows))
    }

    fn same_process(&self) -> bool {
        self.path.is_some() && crate::capture::application_path(self.process) == self.path
    }

    pub(crate) fn ask_to_close(&self) {
        if !self.closable() || !self.same_process() {
            return;
        }
        for &window in &self.windows {
            let window = HWND(window as _);
            let mut owner = 0;
            unsafe {
                GetWindowThreadProcessId(window, Some(&mut owner));
                if owner == self.process {
                    let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    pub(crate) fn end(&self) -> bool {
        if !self.closable() || !self.same_process() {
            return false;
        }
        let ended = unsafe {
            OpenProcess(PROCESS_TERMINATE, false, self.process).and_then(|process| {
                let process = Owned::new(process);
                TerminateProcess(*process, 1)
            })
        };
        ended.is_ok() || self.end_as_admin().is_ok()
    }

    fn end_as_admin(&self) -> windows::core::Result<()> {
        let arguments = HSTRING::from(format!("/F /PID {}", self.process));
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let taskkill = HSTRING::from(format!(r"{root}\System32\taskkill.exe"));
        let mut run = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(taskkill.as_ptr()),
            lpParameters: PCWSTR(arguments.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        unsafe {
            ShellExecuteExW(&mut run)?;
            let process = Owned::new(run.hProcess);
            WaitForSingleObject(*process, 10_000);
        }
        Ok(())
    }
}

pub(crate) fn ignore(program: &Program) {
    IGNORED.lock().unwrap().insert(program.key());
}

#[derive(Default)]
pub(crate) struct Cover {
    above: Mutex<Vec<(Program, Instant)>>,
}

impl Cover {
    pub(super) fn see(&self, programs: Vec<Program>, now: Instant) {
        let mut above = self.above.lock().unwrap();
        let seen = programs
            .into_iter()
            .map(|program| {
                let since = above
                    .iter()
                    .find(|(last, _)| last.key() == program.key())
                    .map_or(now, |(_, since)| *since);
                (program, since)
            })
            .collect();
        *above = seen;
    }

    pub(crate) fn programs(&self, now: Instant) -> Vec<Program> {
        let ignored = IGNORED.lock().unwrap();
        self.above
            .lock()
            .unwrap()
            .iter()
            .filter(|(program, since)| {
                now.saturating_duration_since(*since) >= STAYS_FOR
                    && !ignored.contains(&program.key())
            })
            .map(|(program, _)| program.clone())
            .collect()
    }

    pub(super) fn names(&self, now: Instant) -> Option<String> {
        listed(
            self.programs(now)
                .into_iter()
                .map(|program| program.path.is_some().then_some(program.name)),
        )
    }
}

#[derive(Default)]
pub(super) struct Lookout {
    last: Option<Instant>,
    busy: Arc<AtomicBool>,
}

impl Lookout {
    pub(super) fn due(&mut self, now: Instant) -> bool {
        if self.busy.load(Ordering::Acquire)
            || self
                .last
                .is_some_and(|last| now.saturating_duration_since(last) < LOOK_EVERY)
        {
            return false;
        }
        self.last = Some(now);
        true
    }

    pub(super) fn look(&self, work: impl FnOnce() + Send + 'static) {
        let busy = self.busy.clone();
        busy.store(true, Ordering::Release);
        let done = busy.clone();
        let started = std::thread::Builder::new()
            .name("windows-above".into())
            .spawn(move || {
                work();
                done.store(false, Ordering::Release);
            });
        if started.is_err() {
            busy.store(false, Ordering::Release);
        }
    }
}

pub(super) fn listed(names: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let mut known: Vec<String> = Vec::new();
    let mut unknown = false;
    for name in names {
        match name {
            Some(name) if !known.contains(&name) => known.push(name),
            Some(_) => {}
            None => unknown = true,
        }
    }
    known.sort();
    let more = known.len().saturating_sub(MOST_NAMES);
    known.truncate(MOST_NAMES);
    if more > 0 {
        known.push(format!("{more} more"));
    } else if unknown {
        known.push("an unknown program".into());
    }
    (!known.is_empty()).then(|| known.join(", "))
}

pub(super) fn named(path: &str, name: String) -> String {
    let mut folders = Path::new(path).components().filter_map(|part| match part {
        Component::Normal(part) => part.to_str(),
        _ => None,
    });
    let maker = folders
        .find(|part| part.to_lowercase().starts_with("program files"))
        .and_then(|_| folders.next())
        .filter(|_| folders.next().is_some())
        .and_then(|folder| folder.split_whitespace().next());
    match maker {
        Some(maker) if !name.to_lowercase().contains(&maker.to_lowercase()) => {
            let mut letters = maker.chars();
            let maker: String = letters
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(letters)
                .collect();
            format!("{name} ({maker})")
        }
        _ => name,
    }
}
