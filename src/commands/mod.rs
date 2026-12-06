//! All commands. Each works as both `$name` (prefix) and `/name` (slash).
//!
//! To add a command: write it in one of these files (or a new one) and list it in [`all`].

mod backfill;
mod general;
pub mod music;
mod stats;
mod template;

use crate::{Data, Error};

pub fn all() -> Vec<poise::Command<Data, Error>> {
    vec![
        general::help(),
        general::ping(),
        general::avatar(),
        general::register(),
        stats::stats(),
        stats::rank(),
        stats::top(),
        template::template(),
        template::templates(),
        backfill::backfill(),
        music::play(),
        music::skip(),
        music::pause(),
        music::resume(),
        music::stop(),
        music::queue(),
        music::nowplaying(),
        music::volume(),
        music::shuffle(),
        music::remove(),
        music::leave(),
    ]
}

/// 1234567 -> "1,234,567"
pub fn fmt_num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn fmt_num() {
        assert_eq!(super::fmt_num(0), "0");
        assert_eq!(super::fmt_num(999), "999");
        assert_eq!(super::fmt_num(1000), "1,000");
        assert_eq!(super::fmt_num(1234567), "1,234,567");
    }
}
