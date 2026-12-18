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
