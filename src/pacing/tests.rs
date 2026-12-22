use super::*;

#[test]
fn a_rate_on_the_line_does_not_flip_the_slow_spread() {
    let mut slow = false;
    let mut flips = 0;
    for n in 0..200 {
        let now = is_slow(slow, 20.0 + if n % 2 == 0 { 0.9 } else { -0.9 });
        flips += u32::from(now != slow);
        slow = now;
    }
    assert!(slow && flips == 1, "{flips} flips");
    assert!(!is_slow(slow, 1000. / 60.));
    assert!(is_slow(false, 1000. / 30.));
}
