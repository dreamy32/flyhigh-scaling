use super::*;

#[test]
fn readers_get_motion_after_their_cursor_and_old_motion_expires() {
    let start = Instant::now();
    let (_, cursor) = since(0);
    record(Motion {
        at: start,
        dx: 3,
        dy: -1,
    });
    record(Motion {
        at: start + Duration::from_millis(1),
        dx: 2,
        dy: 0,
    });
    let (motion, next) = since(cursor);
    assert_eq!(
        motion.iter().map(|m| (m.dx, m.dy)).collect::<Vec<_>>(),
        [(3, -1), (2, 0)]
    );
    assert!(since(next).0.is_empty());

    record(Motion {
        at: start + KEEP + Duration::from_millis(5),
        dx: 7,
        dy: 7,
    });
    let (motion, _) = since(cursor);
    assert_eq!(motion.iter().map(|m| m.dx).collect::<Vec<_>>(), [7]);
}
