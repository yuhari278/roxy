//! Level maths. Levels come straight from message counts, so nothing extra is stored.
//!
//! Reaching level `n` takes `5n² + 15n` messages in total:
//! level 1 = 20, level 5 = 200, level 10 = 650, level 20 = 2300.

/// Total messages needed to reach `level`.
pub fn messages_for_level(level: u32) -> u64 {
    let n = level as u64;
    5 * n * n + 15 * n
}

/// Level reached with `messages` total messages.
pub fn level_for(messages: u64) -> u32 {
    // Closed-form guess, then nudge to fix floating point rounding.
    let mut level = ((-15.0 + (225.0 + 20.0 * messages as f64).sqrt()) / 10.0).floor().max(0.0) as u32;
    while messages_for_level(level + 1) <= messages {
        level += 1;
    }
    while level > 0 && messages_for_level(level) > messages {
        level -= 1;
    }
    level
}

/// Where someone is inside their current level.
pub struct Progress {
    pub level: u32,
    /// Messages sent since reaching `level`.
    pub into_level: u64,
    /// Messages between `level` and `level + 1`.
    pub level_span: u64,
}

impl Progress {
    pub fn of(messages: u64) -> Self {
        let level = level_for(messages);
        let start = messages_for_level(level);
        Self { level, into_level: messages - start, level_span: messages_for_level(level + 1) - start }
    }

    pub fn fraction(&self) -> f64 {
        self.into_level as f64 / self.level_span as f64
    }

    /// e.g. `▰▰▰▰▱▱▱▱▱▱`
    pub fn bar(&self, width: usize) -> String {
        let filled = ((self.fraction() * width as f64).floor() as usize).min(width);
        "▰".repeat(filled) + &"▱".repeat(width - filled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds() {
        assert_eq!(messages_for_level(1), 20);
        assert_eq!(messages_for_level(5), 200);
        assert_eq!(messages_for_level(10), 650);
    }

    #[test]
    fn level_boundaries() {
        assert_eq!(level_for(0), 0);
        assert_eq!(level_for(19), 0);
        assert_eq!(level_for(20), 1);
        assert_eq!(level_for(49), 1);
        assert_eq!(level_for(50), 2);
        for level in 0..500 {
            let at = messages_for_level(level);
            assert_eq!(level_for(at), level);
            if at > 0 {
                assert_eq!(level_for(at - 1), level - 1);
            }
        }
    }

    #[test]
    fn progress_bar() {
        let p = Progress::of(35); // level 1 (20), next at 50 -> 15/30
        assert_eq!(p.level, 1);
        assert_eq!(p.into_level, 15);
        assert_eq!(p.level_span, 30);
        assert_eq!(p.bar(10), "▰▰▰▰▰▱▱▱▱▱");
    }
}
