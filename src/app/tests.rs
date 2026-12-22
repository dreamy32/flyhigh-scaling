use super::*;
#[test]
fn reconnect_uses_monitor_interface_even_when_windows_reuses_handle_and_label() {
    let monitor = |handle, id: &str| Source {
        target: Target::Monitor(handle),
        monitor_key: Some(id.into()),
        label: "Identical display".into(),
        application: String::new(),
    };
    let saved = HashSet::from(["physical-a".into()]);
    let old = HashSet::from([Target::Monitor(1)]);
    assert!(resolve_displays(&[monitor(1, "physical-b")], &saved, &old).is_empty());
    assert_eq!(
        resolve_displays(
            &[monitor(1, "physical-b"), monitor(2, "physical-a")],
            &saved,
            &old
        ),
        HashSet::from([Target::Monitor(2)])
    );
}

#[test]
fn a_dead_session_starts_again_after_a_doubling_wait() {
    let delays: Vec<u64> = (1..=9).map(|n| restart_delay(n).as_secs()).collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60, 60]);

    let start = Instant::now();
    let mut backoff = Backoff::default();
    assert!(!backoff.due(start));
    assert!(!backoff.due(start + Duration::from_millis(999)));
    assert!(backoff.due(start + Duration::from_secs(1)));
    let second = start + Duration::from_secs(5);
    assert!(!backoff.due(second));
    assert!(!backoff.due(second + Duration::from_millis(1999)));
    assert!(backoff.due(second + Duration::from_secs(2)));
    assert_eq!(backoff.failures, 2);
}

#[test]
fn a_stopping_session_holds_its_target_until_done_or_too_long() {
    assert!(still_dying(false, Duration::ZERO));
    assert!(still_dying(false, DYING_FOR - Duration::from_millis(1)));
    assert!(!still_dying(false, DYING_FOR));
    assert!(!still_dying(true, Duration::ZERO));
}
