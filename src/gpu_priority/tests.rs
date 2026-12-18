use super::*;

#[test]
fn auto_turns_realtime_only_while_others_keep_the_gpu_busy() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut auto = Auto::default();
    assert_eq!(auto.update(0.9, at(0)), None);
    assert_eq!(auto.update(0.9, at(900)), None);
    assert_eq!(auto.update(0.9, at(1000)), Some(true));
    assert!(auto.realtime());
    assert_eq!(auto.update(0.1, at(1500)), None);
    assert_eq!(auto.update(0.6, at(2500)), None);
    assert_eq!(auto.update(0.1, at(3000)), None);
    assert_eq!(auto.update(0.1, at(4900)), None);
    assert_eq!(auto.update(0.1, at(5000)), Some(false));
    assert_eq!(auto.update(0.4, at(9000)), None);
    assert_eq!(auto.update(0.4, at(20000)), None);
    assert!(!auto.realtime());
}

#[test]
fn a_slow_gpu_holds_realtime_and_auto_goes_on_from_there() {
    let start = Instant::now();
    let mut auto = Auto::default();
    assert!(auto.hold_realtime());
    assert!(!auto.hold_realtime());
    assert!(auto.realtime());
    assert_eq!(auto.update(0.1, start), None);
    assert_eq!(
        auto.update(0.1, start + Duration::from_secs(2)),
        Some(false)
    );
}
