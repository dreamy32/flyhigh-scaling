use std::{
    fs::{File, OpenOptions},
    io::{Error, ErrorKind, Read, Result, Write},
    sync::{Condvar, Mutex, Once},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

const APPLICATION: &str = "1585190218913546373";
const LINK: &str = "https://github.com/getflyhigh/FlyHigh-Scaling";

const HANDSHAKE: u32 = 0;
const MESSAGE: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;
const LONGEST: usize = 64 * 1024;

const BETWEEN_NUMBERS: Duration = Duration::from_secs(15);
const BETWEEN_SWITCHES: Duration = Duration::from_secs(4);
const STILL_THERE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Activity {
    pub running: bool,
    pub fps: Option<(u32, u32)>,
}

static WANTED: Mutex<Option<Activity>> = Mutex::new(None);
static CHANGED: Condvar = Condvar::new();

pub(crate) fn show(activity: Option<Activity>) {
    static WORKER: Once = Once::new();
    if activity.is_some() {
        WORKER.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("discord".into())
                .spawn(work);
        });
    }
    let mut wanted = WANTED.lock().unwrap();
    if *wanted != activity {
        *wanted = activity;
        CHANGED.notify_one();
    }
}

#[derive(Default)]
struct Shown {
    activity: Option<Activity>,
    sent: Option<Instant>,
    since: u64,
}

impl Shown {
    fn wait(&self, wanted: Option<&Activity>, now: Instant) -> Option<Duration> {
        let gap = match (self.activity.as_ref(), wanted) {
            (None, None) => return None,
            (Some(shown), Some(wanted)) if shown == wanted => STILL_THERE,
            (Some(shown), Some(wanted)) if shown.running == wanted.running => BETWEEN_NUMBERS,
            _ => BETWEEN_SWITCHES,
        };
        Some(self.sent.map_or(Duration::ZERO, |sent| {
            gap.saturating_sub(now.saturating_duration_since(sent))
        }))
    }

    fn take(&mut self, wanted: Option<Activity>, now: Instant, clock: u64) {
        let same =
            matches!((&self.activity, &wanted), (Some(a), Some(b)) if a.running == b.running);
        if !same {
            self.since = clock;
        }
        self.activity = wanted;
        self.sent = Some(now);
    }
}

fn work() {
    let mut shown = Shown::default();
    let mut pipe: Option<File> = None;
    loop {
        let mut wanted = WANTED.lock().unwrap();
        loop {
            wanted = match shown.wait(wanted.as_ref(), Instant::now()) {
                None => CHANGED.wait(wanted).unwrap(),
                Some(Duration::ZERO) => break,
                Some(left) => CHANGED.wait_timeout(wanted, left).unwrap().0,
            };
        }
        let next = wanted.clone();
        drop(wanted);
        let clock = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        shown.take(next, Instant::now(), clock);
        let message = activity_message(shown.activity.as_ref(), shown.since, clock);
        let kept = pipe
            .as_mut()
            .is_some_and(|pipe| exchange(pipe, MESSAGE, &message).is_ok());
        if !kept {
            pipe = shown.activity.as_ref().and_then(|_| {
                let mut pipe = connect()?;
                exchange(&mut pipe, MESSAGE, &message).ok()?;
                Some(pipe)
            });
        }
        if shown.activity.is_none() {
            pipe = None;
        }
    }
}

fn activity_message(activity: Option<&Activity>, since: u64, nonce: u64) -> Value {
    let activity = activity.map(|activity| {
        let mut body = json!({
            "timestamps": { "start": since },
            "assets": {
                "large_image": "logo",
                "large_text": "FlyHighScaling",
                "large_url": LINK,
                "small_image": if activity.running { "running" } else { "badge" },
                "small_text": version(),
            },
            "buttons": [{ "label": "Get FlyHighScaling", "url": LINK }],
        });
        if let Some((game, screen)) = activity.fps {
            body["details"] = format!("{game} → {screen} fps").into();
            body["state"] = "Frame generation".into();
        }
        body
    });
    json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": std::process::id(), "activity": activity },
        "nonce": nonce.to_string(),
    })
}

fn version() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION").replace('-', ""))
}

fn connect() -> Option<File> {
    (0..10).find_map(|index| {
        let mut pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\discord-ipc-{index}"))
            .ok()?;
        let hello = json!({ "v": 1, "client_id": APPLICATION });
        match exchange(&mut pipe, HANDSHAKE, &hello) {
            Ok(_) => {
                crate::diagnostics::event("info", "discord.connected", None, "");
                Some(pipe)
            }
            Err(error) => {
                crate::diagnostics::event("warn", "discord.refused", None, error.to_string());
                None
            }
        }
    })
}

fn exchange(pipe: &mut (impl Read + Write), kind: u32, body: &Value) -> Result<Value> {
    send(pipe, kind, body.to_string().as_bytes())?;
    loop {
        let (kind, body) = receive(pipe)?;
        match kind {
            MESSAGE => return Ok(serde_json::from_slice(&body)?),
            PING => send(pipe, PONG, &body)?,
            CLOSE => return Err(Error::other(String::from_utf8_lossy(&body).into_owned())),
            _ => {}
        }
    }
}

fn send(pipe: &mut impl Write, kind: u32, body: &[u8]) -> Result<()> {
    let mut packet = Vec::with_capacity(8 + body.len());
    packet.extend(kind.to_le_bytes());
    packet.extend((body.len() as u32).to_le_bytes());
    packet.extend(body);
    pipe.write_all(&packet)
}

fn receive(pipe: &mut impl Read) -> Result<(u32, Vec<u8>)> {
    let (mut kind, mut length) = ([0; 4], [0; 4]);
    pipe.read_exact(&mut kind)?;
    pipe.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > LONGEST {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; length];
    pipe.read_exact(&mut body)?;
    Ok((u32::from_le_bytes(kind), body))
}

#[cfg(test)]
mod tests;
