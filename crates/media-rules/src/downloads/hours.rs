//! "Download only between": minutes since midnight. The same start and end means always.

const DAY: u32 = 24 * 60;

pub fn allowed(minute: u32, from: u32, to: u32) -> bool {
    let (m, from, to) = (minute % DAY, from % DAY, to % DAY);
    match from.cmp(&to) {
        std::cmp::Ordering::Equal => true,
        std::cmp::Ordering::Less => (from..to).contains(&m),
        std::cmp::Ordering::Greater => m >= from || m < to,
    }
}

/// Minutes until it changes between allowed and not. None: it never does.
pub fn next(minute: u32, from: u32, to: u32) -> Option<u32> {
    let (m, from, to) = (minute % DAY, from % DAY, to % DAY);
    if from == to {
        return None;
    }
    let edge = if allowed(m, from, to) { to } else { from };
    Some((edge + DAY - m) % DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_over_midnight_and_always() {
        assert!(allowed(0, 0, 420) && allowed(419, 0, 420) && !allowed(420, 0, 420));
        assert!(allowed(1400, 1380, 60) && allowed(10, 1380, 60) && !allowed(60, 1380, 60) && !allowed(700, 1380, 60));
        assert!(allowed(5, 300, 300));
        assert_eq!(next(400, 0, 420), Some(20));
        assert_eq!(next(420, 0, 420), Some(DAY - 420));
        assert_eq!(next(1400, 1380, 60), Some(100));
        assert_eq!(next(700, 1380, 60), Some(680));
        assert_eq!(next(1, 9, 9), None);
        // Counting minute by minute gives the same.
        for (from, to) in [(0, 420), (1380, 60), (1, 0), (719, 720)] {
            for m in 0..DAY {
                let now = allowed(m, from, to);
                let steps = (1..=DAY).find(|s| allowed(m + s, from, to) != now);
                assert_eq!(next(m, from, to), steps, "{m} {from} {to}");
            }
        }
    }
}
