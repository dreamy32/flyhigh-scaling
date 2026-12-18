use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, GetKeyNameTextW, HOT_KEY_MODIFIERS, MAPVK_VK_TO_VSC, MOD_ALT,
            MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MapVirtualKeyW, RegisterHotKey,
            UnregisterHotKey,
        },
        WindowsAndMessaging::{
            GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY,
            WM_USER,
        },
    },
};

use crate::diagnostics;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Action {
    Playback,
    FpsCounter,
    DebugOverlay,
    MoreFrames,
    FewerFrames,
    Window,
}

impl Action {
    pub(crate) const ALL: [Self; 6] = [
        Self::Playback,
        Self::FpsCounter,
        Self::DebugOverlay,
        Self::MoreFrames,
        Self::FewerFrames,
        Self::Window,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Playback => "Start / Stop",
            Self::FpsCounter => "FPS counter",
            Self::DebugOverlay => "Debug overlay",
            Self::MoreFrames => "More frames",
            Self::FewerFrames => "Fewer frames",
            Self::Window => "Show / hide FlyHighScaling",
        }
    }

    pub(crate) fn hint(self) -> Option<&'static str> {
        match self {
            Self::MoreFrames | Self::FewerFrames => Some(
                "One step of Settings' output rate: the multiplier with Fixed, the limit with Auto, the frame rate with FPS. It applies at once, without restarting.",
            ),
            _ => None,
        }
    }

    fn id(self) -> i32 {
        Self::ALL
            .iter()
            .position(|a| *a == self)
            .unwrap_or_default() as i32
            + 1
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub(crate) struct Binding {
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub win: bool,
    pub key: u16,
}

impl Binding {
    const fn ctrl_alt(key: u16) -> Self {
        Self {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            key,
        }
    }

    fn modifiers(&self) -> HOT_KEY_MODIFIERS {
        let mut modifiers = MOD_NOREPEAT;
        for (held, modifier) in [
            (self.ctrl, MOD_CONTROL),
            (self.alt, MOD_ALT),
            (self.shift, MOD_SHIFT),
            (self.win, MOD_WIN),
        ] {
            if held {
                modifiers |= modifier;
            }
        }
        modifiers
    }

    pub(crate) fn caps(&self) -> Vec<String> {
        let mut caps = Vec::new();
        for (held, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.win, "Win"),
        ] {
            if held {
                caps.push(name.to_owned());
            }
        }
        caps.push(key_name(self.key));
        caps
    }

    pub(crate) fn usable(&self) -> bool {
        self.ctrl || self.alt || self.win || is_function_key(self.key)
    }
}

const VK_F1: u16 = 0x70;
const VK_F24: u16 = 0x87;

fn is_function_key(key: u16) -> bool {
    (VK_F1..=VK_F24).contains(&key)
}

fn bindable_keys() -> impl Iterator<Item = u16> {
    (0x30..=0x39)
        .chain(0x41..=0x5A)
        .chain(VK_F1..=VK_F24)
        .chain([0x20, 0x21, 0x22, 0x23, 0x24])
        .chain(0x25..=0x28)
        .chain([0x2D, 0x2E, 0x13, 0x91])
        .chain(0x60..=0x6F)
        .chain(0xBA..=0xC0)
        .chain(0xDB..=0xDE)
}

pub(crate) fn held() -> Option<Binding> {
    let down = |key: u16| unsafe { GetAsyncKeyState(i32::from(key)) } as u16 & 0x8000 != 0;
    let key = bindable_keys().find(|&key| down(key))?;
    Some(Binding {
        ctrl: down(0x11),
        alt: down(0x12),
        shift: down(0x10),
        win: down(0x5B) || down(0x5C),
        key,
    })
}

pub(crate) fn key_name(key: u16) -> String {
    let named = match key {
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x2D => "Ins",
        0x2E => "Del",
        0x13 => "Pause",
        0x91 => "ScrLk",
        0x6A => "Num *",
        0x6B => "Num +",
        0x6D => "Num -",
        0x6E => "Num .",
        0x6F => "Num /",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    if is_function_key(key) {
        return format!("F{}", key - VK_F1 + 1);
    }
    if (0x30..=0x39).contains(&key) || (0x41..=0x5A).contains(&key) {
        return char::from(key as u8).to_string();
    }
    if (0x60..=0x69).contains(&key) {
        return format!("Num {}", key - 0x60);
    }
    unsafe {
        let scan = MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC);
        let mut name = [0u16; 32];
        let length = GetKeyNameTextW((scan << 16) as i32, &mut name);
        if length > 0 {
            return String::from_utf16_lossy(&name[..length as usize]);
        }
    }
    format!("Key {key:#04x}")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Bindings {
    pub playback: Option<Binding>,
    pub fps_counter: Option<Binding>,
    pub debug_overlay: Option<Binding>,
    pub more_frames: Option<Binding>,
    pub fewer_frames: Option<Binding>,
    pub window: Option<Binding>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            playback: Some(Binding::ctrl_alt(0x79)),
            fps_counter: Some(Binding::ctrl_alt(0x7A)),
            debug_overlay: None,
            more_frames: None,
            fewer_frames: None,
            window: None,
        }
    }
}

impl Bindings {
    pub(crate) fn get(&self, action: Action) -> Option<Binding> {
        *self.slot(action)
    }

    pub(crate) fn set(&mut self, action: Action, binding: Option<Binding>) {
        if let Some(binding) = binding {
            for other in Action::ALL {
                if other != action && self.get(other) == Some(binding) {
                    *self.slot_mut(other) = None;
                }
            }
        }
        *self.slot_mut(action) = binding;
    }

    fn slot(&self, action: Action) -> &Option<Binding> {
        match action {
            Action::Playback => &self.playback,
            Action::FpsCounter => &self.fps_counter,
            Action::DebugOverlay => &self.debug_overlay,
            Action::MoreFrames => &self.more_frames,
            Action::FewerFrames => &self.fewer_frames,
            Action::Window => &self.window,
        }
    }

    fn slot_mut(&mut self, action: Action) -> &mut Option<Binding> {
        match action {
            Action::Playback => &mut self.playback,
            Action::FpsCounter => &mut self.fps_counter,
            Action::DebugOverlay => &mut self.debug_overlay,
            Action::MoreFrames => &mut self.more_frames,
            Action::FewerFrames => &mut self.fewer_frames,
            Action::Window => &mut self.window,
        }
    }
}

const APPLY: u32 = WM_APP + 1;
const PAUSE: u32 = WM_APP + 2;
const RESUME: u32 = WM_APP + 3;

pub(crate) struct Hotkeys {
    thread: u32,
    bindings: Arc<Mutex<Bindings>>,
    refused: Arc<Mutex<Vec<Action>>>,
    pressed: Receiver<Action>,
}

impl Hotkeys {
    pub(crate) fn start(bindings: Bindings) -> Self {
        let bindings = Arc::new(Mutex::new(bindings));
        let refused = Arc::new(Mutex::new(Vec::new()));
        let (sender, pressed) = mpsc::channel();
        let (started, thread_id) = mpsc::channel();
        {
            let (bindings, refused) = (bindings.clone(), refused.clone());
            thread::Builder::new()
                .name("hotkeys".into())
                .spawn(move || run(&bindings, &refused, &sender, &started))
                .expect("a thread for the shortcuts");
        }
        Self {
            thread: thread_id.recv().unwrap_or_default(),
            bindings,
            refused,
            pressed,
        }
    }

    pub(crate) fn pressed(&self) -> Vec<Action> {
        self.pressed.try_iter().collect()
    }

    pub(crate) fn refused(&self, action: Action) -> bool {
        self.refused.lock().unwrap().contains(&action)
    }

    pub(crate) fn apply(&self, bindings: Bindings) {
        *self.bindings.lock().unwrap() = bindings;
        self.post(APPLY);
    }

    pub(crate) fn pause(&self, paused: bool) {
        self.post(if paused { PAUSE } else { RESUME });
    }

    fn post(&self, message: u32) {
        unsafe {
            let _ = PostThreadMessageW(self.thread, message, WPARAM(0), LPARAM(0));
        }
    }
}

fn run(
    bindings: &Mutex<Bindings>,
    refused: &Mutex<Vec<Action>>,
    pressed: &Sender<Action>,
    started: &Sender<u32>,
) {
    unsafe {
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
        let _ = started.send(GetCurrentThreadId());
        let mut held = HashMap::new();
        register(&bindings.lock().unwrap(), &mut held, refused);
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            match message.message {
                WM_HOTKEY => {
                    let id = message.wParam.0 as i32;
                    if let Some(action) = Action::ALL.into_iter().find(|a| a.id() == id) {
                        let _ = pressed.send(action);
                    }
                }
                APPLY => {
                    unregister(&mut held);
                    register(&bindings.lock().unwrap(), &mut held, refused);
                }
                PAUSE => unregister(&mut held),
                RESUME => {
                    unregister(&mut held);
                    register(&bindings.lock().unwrap(), &mut held, refused);
                }
                _ => {}
            }
        }
    }
}

fn register(
    bindings: &Bindings,
    held: &mut HashMap<Action, Binding>,
    refused: &Mutex<Vec<Action>>,
) {
    let mut failed = Vec::new();
    for action in Action::ALL {
        let Some(binding) = bindings.get(action) else {
            continue;
        };
        let registered = unsafe {
            RegisterHotKey(
                None,
                action.id(),
                binding.modifiers(),
                u32::from(binding.key),
            )
        };
        if registered.is_ok() {
            held.insert(action, binding);
        } else {
            diagnostics::event(
                "warn",
                "hotkey.unavailable",
                None,
                format!("{}: {}", action.name(), binding.caps().join("+")),
            );
            failed.push(action);
        }
    }
    *refused.lock().unwrap() = failed;
}

fn unregister(held: &mut HashMap<Action, Binding>) {
    for (action, _) in held.drain() {
        unsafe {
            let _ = UnregisterHotKey(None, action.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_keep_the_defaults_and_the_clearing() {
        let empty: Bindings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, Bindings::default());
        let cleared: Bindings = serde_json::from_str(r#"{"playback": null}"#).unwrap();
        assert_eq!(cleared.playback, None);
        assert_eq!(cleared.fps_counter, Bindings::default().fps_counter);
    }

    #[test]
    fn a_binding_moves_rather_than_doubles() {
        let mut bindings = Bindings::default();
        let f10 = bindings.playback;
        bindings.set(Action::Window, f10);
        assert_eq!(bindings.window, f10);
        assert_eq!(bindings.playback, None);
    }

    #[test]
    fn keys_read_as_their_caps() {
        assert_eq!(Binding::ctrl_alt(0x79).caps(), ["Ctrl", "Alt", "F10"]);
        assert_eq!(key_name(0x21), "PgUp");
        assert_eq!(key_name(0x41), "A");
        assert!(
            !Binding {
                ctrl: false,
                alt: false,
                shift: true,
                win: false,
                key: 0x41
            }
            .usable()
        );
        assert!(
            Binding {
                ctrl: false,
                alt: false,
                shift: false,
                win: false,
                key: 0x7A
            }
            .usable()
        );
    }
}
