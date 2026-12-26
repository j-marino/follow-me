//! Refuses TOML that's nested too deeply, before it's parsed. The parser and
//! what it builds are recursive, so a 3 KB file could overflow the stack.

use anyhow::{bail, Result};
use toml_parser::parser::{parse_document, Event, EventKind, RecursionGuard};
use toml_parser::Source;

/// Containers inside one another, counting each part of a dotted name. Each part
/// of a header counts twice, as `[[steps.steps]]` is a list of tables at each.
const MAX_DEPTH: u32 = 80;

pub fn check(text: &str) -> Result<()> {
    match first_fault(text, MAX_DEPTH, Dotted::OutsideBraces) {
        Some((_, Fault::Dotted)) => {
            bail!("this can't be read: dotted names can't be used inside {{ }}")
        }
        Some((_, Fault::TooDeep)) => bail!("this can't be read: it's nested too deeply"),
        None => Ok(()),
    }
}

/// Where a file can write a name with dots in it, apart from in a header.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Dotted {
    OutsideBraces,
    Nowhere,
}

pub(crate) enum Fault {
    Dotted,
    TooDeep,
}

/// The first thing that makes `text` unsafe to parse, and the byte it's at.
pub(crate) fn first_fault(text: &str, max_depth: u32, dotted: Dotted) -> Option<(usize, Fault)> {
    let tokens = Source::new(text).lex().into_vec();
    let (mut open, mut header, mut key) = (0u32, 0u32, 0u32);
    let mut in_header = false;
    let mut problem = None;
    let mut see = |event: Event| {
        match event.kind() {
            EventKind::StdTableOpen | EventKind::ArrayTableOpen => {
                in_header = true;
                (header, key) = (2, 0);
            }
            EventKind::StdTableClose | EventKind::ArrayTableClose => in_header = false,
            EventKind::ArrayOpen | EventKind::InlineTableOpen => open += 1,
            EventKind::ArrayClose | EventKind::InlineTableClose => open = open.saturating_sub(1),
            EventKind::KeySep if in_header => header = header.saturating_add(2),
            EventKind::KeySep if open > 0 || dotted == Dotted::Nowhere => {
                problem.get_or_insert((event.span().start(), Fault::Dotted));
            }
            EventKind::KeySep => key += 1,
            EventKind::Newline if open == 0 => key = 0,
            _ => {}
        }
        if open + header + key > max_depth {
            problem.get_or_insert((event.span().start(), Fault::TooDeep));
        }
    };
    // The parser's own recursion is stopped a little after that limit.
    let mut guarded = RecursionGuard::new(&mut see, max_depth + 1);
    parse_document(&tokens, &mut guarded, &mut ());
    problem
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn ordinary_presets_pass() {
        for text in [
            "repeat.count = 5\nsafety.max_runtime = \"2h\"\n",
            "x = 6.667\ny = \"a.b.c {[\" # q.r {{{\n",
            "[[steps]]\naction = \"together\"\nsteps = [\n  { action = \"wait\", duration = \"1s\" },\n]\n",
        ] {
            check(text).unwrap();
        }
    }

    #[test]
    fn deep_nesting_is_refused_on_a_small_stack() {
        let dotted = vec!["a"; 79].join(".");
        let cases = [
            format!(
                "steps=[{}1{}]",
                format!("{{{dotted}=").repeat(78),
                "}".repeat(78)
            ),
            format!("x={}", "[".repeat(500_000)),
            format!("[{}]", vec!["a"; 100_000].join(".")),
            format!("{} = 1", vec!["a"; 100_000].join(".")),
        ];
        for text in cases {
            let checked = std::thread::Builder::new()
                .stack_size(1024 * 1024)
                .spawn(move || check(&text).is_err())
                .unwrap();
            assert!(checked.join().unwrap());
        }
    }
}
