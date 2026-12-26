//! Showing text that came from someone else's file.

/// The most of a file's text that a message quotes.
const QUOTED: usize = 60;

/// Characters that can reorder or break up the text around them.
pub(super) fn redirects(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether `c` would act on a terminal, or pass unseen, rather than show.
fn hidden(c: char) -> bool {
    c.is_control()
        || redirects(c)
        || matches!(c, '\u{200b}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
}

/// `text` on one line, with anything hidden written out, so that a file can't
/// send escapes to a terminal or disguise what it says.
pub fn shown(text: &str) -> String {
    text.chars()
        .map(|c| {
            if hidden(c) {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// [`shown`], keeping lines and tabs.
pub fn shown_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let parts: Vec<String> = line.split('\t').map(shown).collect();
        out.push_str(&parts.join("\t"));
        out.push('\n');
    }
    out
}

/// The start of some text from a file, as it could be a megabyte long.
pub(super) fn short(text: &str) -> String {
    match text.char_indices().nth(QUOTED) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_and_hidden_characters_are_written_out() {
        let text = "a\u{1b}[31m\r\nb\u{202e}c\u{9b}d\u{200b}";
        assert_eq!(
            shown(text),
            r"a\u{1b}[31m\u{d}\u{a}b\u{202e}c\u{9b}d\u{200b}"
        );
        assert_eq!(shown_lines("a\tb\r\nc\u{1b}"), "a\tb\nc\\u{1b}\n");
        assert_eq!(shown("café 👩‍💻"), "café 👩‍💻");
    }
}
