//! Text helpers shared by the printing paths.

/// Session files are model output and quote raw tool output, so a field can
/// carry ESC sequences that would drive the user's terminal, or bidi
/// overrides that reorder what is shown. Replace both with U+FFFD before
/// printing. Newlines go too; callers print one field per line.
#[must_use]
pub fn printable(s: &str) -> String {
    s.chars()
        .map(|c| {
            let bidi = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            if c.is_control() || bidi {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::printable;

    #[test]
    fn control_and_bidi_characters_are_replaced() {
        assert_eq!(printable("a\u{1b}[2Jb\u{202E}c"), "a\u{FFFD}[2Jb\u{FFFD}c");
    }
}
