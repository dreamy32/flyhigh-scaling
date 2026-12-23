use super::*;

struct Fake {
    answers: std::io::Cursor<Vec<u8>>,
    sent: Vec<u8>,
}

impl Fake {
    fn new(answers: &[(u32, &str)]) -> Self {
        let mut bytes = Vec::new();
        for (kind, body) in answers {
            send(&mut bytes, *kind, body.as_bytes()).unwrap();
        }
        Self {
            answers: std::io::Cursor::new(bytes),
            sent: Vec::new(),
        }
    }
}

impl Read for Fake {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        self.answers.read(buffer)
    }
}

impl Write for Fake {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.sent.write(bytes)
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

fn running(fps: Option<(u32, u32)>) -> Activity {
    Activity { running: true, fps }
}

#[test]
fn a_ping_is_answered_and_a_close_is_an_error() {
    let mut pipe = Fake::new(&[(PING, "7"), (MESSAGE, r#"{"evt":"READY"}"#)]);
    let answer = exchange(&mut pipe, HANDSHAKE, &json!({ "v": 1 })).unwrap();
    assert_eq!(answer["evt"], "READY");
    let mut sent = std::io::Cursor::new(pipe.sent);
    assert_eq!(
        receive(&mut sent).unwrap(),
        (HANDSHAKE, br#"{"v":1}"#.to_vec())
    );
    assert_eq!(receive(&mut sent).unwrap(), (PONG, b"7".to_vec()));

    let mut pipe = Fake::new(&[(CLOSE, "no such application")]);
    let error = exchange(&mut pipe, HANDSHAKE, &json!({})).unwrap_err();
    assert_eq!(error.to_string(), "no such application");
}

#[test]
fn an_oversized_answer_is_refused() {
    let mut bytes = MESSAGE.to_le_bytes().to_vec();
    bytes.extend(u32::MAX.to_le_bytes());
    assert!(receive(&mut std::io::Cursor::new(bytes)).is_err());
}

#[test]
fn the_message_holds_the_frame_rates_and_no_game() {
    let message = activity_message(Some(&running(Some((45, 225)))), 100, 1);
    let activity = &message["args"]["activity"];
    assert_eq!(activity["details"], "45 → 225 fps");
    assert_eq!(activity["state"], "Frame generation");
    assert_eq!(activity["timestamps"]["start"], 100);
    assert_eq!(activity["assets"]["small_image"], "running");
    assert_eq!(activity["assets"]["small_text"], version());
    assert!(version().starts_with("v0.") && !version().contains('-'));
    let idle = activity_message(Some(&Activity::default()), 100, 1);
    let activity = &idle["args"]["activity"];
    assert!(activity.get("details").is_none() && activity.get("state").is_none());
    assert_eq!(activity["assets"]["small_image"], "badge");
    assert!(activity_message(None, 0, 1)["args"]["activity"].is_null());
}

#[test]
fn numbers_wait_longer_than_start_and_stop() {
    let start = Instant::now();
    let mut shown = Shown::default();
    let slow = running(Some((45, 225)));
    assert_eq!(shown.wait(None, start), None);
    assert_eq!(shown.wait(Some(&slow), start), Some(Duration::ZERO));
    shown.take(Some(slow), start, 100);
    assert_eq!(shown.wait(Some(&slow), start), Some(STILL_THERE));
    let fast = running(Some((60, 240)));
    assert_eq!(shown.wait(Some(&fast), start), Some(BETWEEN_NUMBERS));
    let idle = Activity::default();
    assert_eq!(shown.wait(Some(&idle), start), Some(BETWEEN_SWITCHES));
    assert_eq!(shown.wait(None, start), Some(BETWEEN_SWITCHES));
    shown.take(Some(fast), start + BETWEEN_NUMBERS, 115);
    assert_eq!(shown.since, 100);
    shown.take(Some(idle), start + STILL_THERE, 160);
    assert_eq!(shown.since, 160);
}

#[test]
#[ignore = "talks to the Discord that runs on this computer"]
fn the_running_discord_understands_the_handshake() {
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(r"\\.\pipe\discord-ipc-0")
        .unwrap();
    let hello = json!({ "v": 1, "client_id": APPLICATION });
    let answer = exchange(&mut pipe, HANDSHAKE, &hello).unwrap();
    assert_eq!(answer["evt"], "READY");
    let clock = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for activity in [Activity::default(), running(Some((45, 225)))] {
        let message = activity_message(Some(&activity), clock, 1);
        let answer = exchange(&mut pipe, MESSAGE, &message).unwrap();
        assert!(answer["evt"].is_null(), "{}", answer["data"]["message"]);
        println!("{}", answer["data"]);
    }
    let answer = exchange(&mut pipe, MESSAGE, &activity_message(None, clock, 2)).unwrap();
    assert!(answer["evt"].is_null());
}
