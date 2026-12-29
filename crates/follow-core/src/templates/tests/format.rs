use crate::math::Step;
use crate::preset::Preset;
use crate::templates::{limits, parse, Template, EXAMPLE};
use std::time::{Duration, Instant};

/// A template of `body`, whose first line is line 3.
fn file(body: &str) -> String {
    format!("format = 1\n\n{body}\n")
}

fn step(body: &str) -> String {
    file(&format!("[[steps]]\n{body}"))
}

fn check(bytes: &[u8]) -> Result<Template, Vec<String>> {
    parse("t.toml", bytes).map_err(|problems| problems.iter().map(ToString::to_string).collect())
}

fn assert_ok(text: &str) {
    if let Err(problems) = check(text.as_bytes()) {
        let start: String = text.chars().take(120).collect();
        panic!("{start}: {problems:?}");
    }
}

/// Exactly one problem, on `line`, saying `says`.
fn assert_refused(bytes: &[u8], line: Option<usize>, says: &str) {
    let start: String = String::from_utf8_lossy(bytes).chars().take(120).collect();
    let problems = check(bytes).expect_err(&start);
    let at = line.map_or("t.toml: ".to_string(), |line| format!("t.toml:{line}: "));
    assert!(
        problems.len() == 1 && problems[0].starts_with(&at) && problems[0].contains(says),
        "{start}: wanted {at}…{says}, got {problems:?}"
    );
}

#[test]
fn every_error_has_its_line_and_says_how_to_fix_it() {
    let wait = "[[steps]]\naction = \"wait\"\nduration = \"1s\"";
    let whole_files: Vec<(String, usize, &str)> = vec![
        (format!("{wait}\n"), 1, "`format` is missing. Put format = 1 at the top, above the first [[steps]]"),
        (format!("format = \"1\"\n{wait}"), 1, "`format` must be 1. Write format = 1"),
        (format!("format = 0\n{wait}"), 1, "`format` must be 1"),
        (format!("format = 2\nanything = true\n{wait}"), 1, "needs a newer follow-me: it's format 2"),
        (file(&format!("description = 5\n{wait}")), 3, "`description` must be text in double quotes"),
        (file(&format!("description = \"a\\nb\"\n{wait}")), 3, r"one line of plain text. Take out \u{a}"),
        (file(&format!("description = \"\\u001b[31m\"\n{wait}")), 3, r"Take out \u{1b}"),
        (file(&format!("description = \"a\u{202e}b\"\n{wait}")), 3, r"Take out \u{202e}"),
        (file(&format!("units_per_degree = 0\n{wait}")), 3, "must be a number above 0, such as units_per_degree = 6.667"),
        (file(&format!("units_per_degree = nan\n{wait}")), 3, "must be a number above 0"),
        (file(&format!("units_per_degree = \"6\"\n{wait}")), 3, "must be a number above 0"),
        (file(&format!("speed = 2\n{wait}")), 3, "unknown setting `speed`. A template only has format, description, units_per_degree and steps"),
        (file(&format!("name = \"x\"\n{wait}")), 3, "A template's name is its file's name, so take this out"),
        (file("description = \"none\""), 1, "needs at least one step. Add [[steps]]"),
        (file("steps = []"), 3, "needs at least one step"),
        (file("[steps]\naction = \"wait\""), 3, "Start each step with [[steps]], in two brackets"),
        (file("steps = [1]"), 3, "step 1: a step must be a table, such as { action ="),
        (file("description.long = \"x\"\n[[steps]]"), 3, "dotted names can't be used"),
    ];
    for (text, line, says) in &whole_files {
        assert_refused(text.as_bytes(), Some(*line), says);
    }

    // The body starts on line 4, below its [[steps]] on line 3.
    let tap = "action = \"tap\"\n";
    let moving = "action = \"line\"\ndx = 1\ndy = 1\n";
    let steps: Vec<(String, usize, &str)> = vec![
        ("duration = \"1s\"".into(), 3, "step 1: `action` is missing. Add action ="),
        ("action = 5".into(), 4, "step 1: `action` must be in double quotes"),
        ("action = \"fly\"".into(), 4, "step 1: unknown action \"fly\". It's one of wait, hold"),
        ("action = \"Tap\"".into(), 4, "step 1: unknown action \"Tap\". Did you mean \"tap\"?"),
        ("action = \"wait\"".into(), 3, "step 1 (wait): `duration` is missing. Add duration = \"1s\""),
        ("action = \"wait\"\nduration = 5".into(), 5, "must be in double quotes with a unit"),
        ("action = \"wait\"\nduration = \"1.5s\"".into(), 5, "Use whole numbers: \"1500ms\""),
        ("action = \"wait\"\nduration = \"250\"".into(), 5, "Add a unit, such as \"250ms\""),
        ("action = \"wait\"\nduration = \"soon\"".into(), 5, "Use whole numbers with ms, s, m or h"),
        ("action = \"wait\"\nduration = \"500us\"".into(), 5, "templates don't take. Use whole ms"),
        ("action = \"wait\"\nduration = \"99999999999999999999h\"".into(), 5, "isn't a duration"),
        ("action = \"wait\"\nduration = \"1s\"\ndescription = \"x\"".into(), 6, "step 1 (wait): unknown setting `description`. File settings go above the first [[steps]]"),
        ("action = \"wait\"\nduration = \"1s\"\ncount = 2".into(), 6, "unknown setting `count`. A wait takes only action, duration"),
        ("action = \"wait\"\nduration = \"1s\"\nduration = \"2s\"".into(), 6, "duplicate key. Give each setting once"),
        ("action = \"wait\"\nrepeat.count = 5".into(), 5, "dotted names can't be used"),
        (tap.to_string(), 3, "a tap needs a key or button. Add keys ="),
        ("action = \"hold\"\nduration = \"1s\"".into(), 3, "a hold needs a key or button"),
        (format!("{tap}keys = [\"W\"]"), 5, "step 1 (tap): unknown key \"W\". Did you mean \"KeyW\"?"),
        (format!("{tap}keys = [\n  \"KeyA\",\n  \"Nope\",\n]"), 7, "`follow-me templates schema` lists every key's name"),
        (format!("{tap}keys = [\"hid:65535\"]"), 5, "unknown key \"hid:65535\""),
        (format!("{tap}keys = [\"left\"]"), 5, "use buttons = [\"left\"]"),
        (format!("{tap}keys = [5]"), 5, "each key must be a name in double quotes"),
        (format!("{tap}keys = [\"KeyA\", \"KeyA\"]"), 5, "\"KeyA\" is listed twice. Take one out"),
        (format!("{tap}buttons = [\"left\", \"left\"]"), 5, "\"left\" is listed twice"),
        (format!("{tap}buttons = [\"Left\"]"), 5, "unknown button \"Left\". Did you mean \"left\"?"),
        (format!("{tap}buttons = [\"thumb\"]"), 5, "It's one of left, right, middle, back, forward"),
        (format!("{tap}keys = \"KeyW\"\nbuttons = [\"left\"]"), 5, "must be a list in square brackets, such as keys = [\"KeyW\"]"),
        ("action = \"line\"\ndy = 1\nduration = \"1s\"".into(), 3, "`dx` is missing. Add dx = 100"),
        ("action = \"line\"\ndx = \"1\"\ndy = 1\nduration = \"1s\"".into(), 5, "must be an ordinary number without quotes"),
        ("action = \"line\"\ndx = inf\ndy = 1\nduration = \"1s\"".into(), 5, "must be an ordinary number"),
        ("action = \"line\"\ndx = 1e400\ndy = 1\nduration = \"1s\"".into(), 5, "must be an ordinary number"),
        ("action = \"line\"\ndx = 1e10\ndy = 1\nduration = \"1s\"".into(), 5, "1,000,000 at most, either way. Split it"),
        (format!("{moving}duration = \"0ms\""), 7, "movement can't take zero time. Use a duration such as"),
        ("action = \"circle\"\nradius = 0\nduration = \"1s\"".into(), 5, "`radius` must be more than 0"),
        ("action = \"circle\"\nradius = 9\nturns = -1\nduration = \"1s\"".into(), 6, "Set clockwise = false to go the other way"),
        ("action = \"circle\"\nradius = 9\nturns = 1e308\nduration = \"1s\"".into(), 6, "`turns` is too big"),
        ("action = \"circle\"\nradius = 9\nclockwise = \"no\"\nduration = \"1s\"".into(), 6, "must be true or false, without quotes"),
        ("action = \"move_to\"\ny = 1".into(), 3, "`x` is missing. Add x = 100"),
        ("action = \"move_to\"\nx = 1.5\ny = 1".into(), 5, "must be a whole number from -100,000 to 100,000"),
        ("action = \"scroll\"\ndy = 99999999999999999999".into(), 5, "must be a whole number from -1,000 to 1,000"),
        ("action = \"repeat\"\nsteps = []".into(), 3, "`count` is missing. Add count = 2"),
        ("action = \"repeat\"\ncount = 0\nsteps = []".into(), 5, "from 1 to 200,000"),
        ("action = \"repeat\"\ncount = 2".into(), 3, "`steps` is missing. Add steps = [{"),
        ("action = \"together\"\nsteps = 5".into(), 5, "`steps` must be a list in square brackets"),
        (format!("{moving}duration = \"1s\"\n\n[[steps]]\naction = \"move_to\"\nx = 1\ny = 1"), 3, "movement before the first move_to. Put a move_to above it"),
    ];
    for (body, line, says) in &steps {
        assert_refused(step(body).as_bytes(), Some(*line), says);
    }
}

#[test]
fn an_error_inside_a_step_names_that_step() {
    let text = step(concat!(
        "action = \"wait\"\nduration = \"1s\"\n\n",
        "[[steps]]\naction = \"repeat\"\ncount = 2\nsteps = [\n",
        "  { action = \"wait\", duration = \"1s\" },\n",
        "  { action = \"tap\", keys = [\"W\"] },\n",
        "]",
    ));
    assert_refused(
        text.as_bytes(),
        Some(12),
        "step 2.2 (tap): unknown key \"W\"",
    );
    let headed = step("action = \"repeat\"\ncount = 2\n\n[[steps.steps]]\naction = \"wait\"");
    assert_refused(
        headed.as_bytes(),
        Some(7),
        "step 1.1 (wait): `duration` is missing",
    );
}

#[test]
fn bytes_that_arent_utf8_text_say_what_to_save_as() {
    let text = step("action = \"wait\"\nduration = \"1s\"");
    let little: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let big: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
    for bytes in [
        little.clone(),
        big.clone(),
        [&[0xff, 0xfe][..], &little].concat(),
        [&[0xfe, 0xff][..], &big].concat(),
    ] {
        assert_refused(&bytes, Some(1), "this is UTF-16: save it as UTF-8");
    }
    assert_refused(
        b"format = 1\n\n# caf\xe9\n",
        Some(3),
        "isn't UTF-8 text: save it as UTF-8",
    );

    let marked = format!("\u{feff}{}", text.replace('\n', "\r\n"));
    assert_eq!(check(marked.as_bytes()), check(text.as_bytes()));
    let crlf = step("action = \"wait\"\nduration = \"1.5s\"").replace('\n', "\r\n");
    assert_refused(crlf.as_bytes(), Some(5), "1500ms");
}

#[test]
fn toml_mistakes_have_lines_and_a_fix() {
    let cases = [
        ("format = 1\naction = tap\n", 2),
        ("format = 1\n[[steps]]\nkeys = [KeyW]\n", 3),
        ("format = 1\n[[steps]\n", 2),
        ("{\"format\": 1}", 1),
        ("format = 1\n[[steps]]\nduration =\n", 3),
    ];
    for (text, line) in cases {
        let problems = check(text.as_bytes()).unwrap_err();
        let at = format!("t.toml:{line}: this isn't valid TOML: ");
        assert!(problems[0].starts_with(&at), "{problems:?}");
        assert!(
            problems[0].ends_with("such as duration = \"1s\""),
            "{problems:?}"
        );
    }
}

#[test]
fn every_problem_is_listed_up_to_twenty_in_line_order() {
    let bad = "[[steps]]\naction = \"tap\"\nkeys = [\"W\"]\n";
    let few = check(file(&bad.repeat(7)).as_bytes()).unwrap_err();
    assert_eq!(few.len(), 7);
    for (i, problem) in few.iter().enumerate() {
        let (line, n) = (5 + 3 * i, i + 1);
        assert_eq!(
            *problem,
            format!("t.toml:{line}: step {n} (tap): unknown key \"W\". Did you mean \"KeyW\"?")
        );
    }
    let many = check(file(&bad.repeat(25)).as_bytes()).unwrap_err();
    assert_eq!(many.len(), limits::PROBLEMS + 1);
    assert_eq!(
        many[20],
        "t.toml: 5 more problems aren't shown. Fix these, then check it again"
    );
}

fn repeated(count: u64, inside: &str) -> String {
    step(&format!(
        "action = \"repeat\"\ncount = {count}\nsteps = [{{ {inside} }}]"
    ))
}

fn nested_inline(levels: usize) -> String {
    let inner = "{ action = \"tap\", keys = [\"KeyW\"] }".to_string();
    let steps = (1..levels).fold(inner, |steps, _| {
        format!("{{ action = \"together\", steps = [{steps}] }}")
    });
    file(&format!("steps = [{steps}]"))
}

fn nested_headers(levels: usize) -> String {
    let mut body = String::new();
    for level in 1..=levels {
        body += &format!("[[{}]]\n", vec!["steps"; level].join("."));
        body += if level == levels {
            "action = \"tap\"\nkeys = [\"KeyW\"]\n"
        } else {
            "action = \"together\"\n"
        };
    }
    file(&body)
}

#[test]
fn each_limit_is_allowed_and_one_past_it_isnt() {
    let wait = |duration: &str| step(&format!("action = \"wait\"\nduration = \"{duration}\""));
    let line = |dx: &str| {
        step(&format!(
            "action = \"line\"\ndx = {dx}\ndy = 0\nduration = \"8ms\""
        ))
    };
    let circle = |r: &str| {
        step(&format!(
            "action = \"circle\"\nradius = {r}\nduration = \"8ms\""
        ))
    };
    let turn = |yaw: &str| {
        let turn = format!("[[steps]]\naction = \"turn\"\nyaw = {yaw}\nduration = \"8ms\"");
        file(&format!("units_per_degree = 10\n{turn}"))
    };
    let keys = |n: usize| {
        let keys: Vec<&str> = crate::keys::KEYS[..n].iter().map(|key| key.name).collect();
        step(&format!("action = \"tap\"\nkeys = {keys:?}"))
    };
    let sixteen = {
        let keys: Vec<&str> = crate::keys::KEYS[..16].iter().map(|key| key.name).collect();
        format!("action = \"tap\", hold = \"0ms\", keys = {keys:?}")
    };
    let described = |n: usize| {
        file(&format!(
            "description = \"{}\"\n[[steps]]\naction = \"scroll\"",
            "é".repeat(n)
        ))
    };
    let sized = |bytes: usize| {
        let text = wait("1s");
        format!("{text}#{}", "x".repeat(bytes - text.len() - 1))
    };
    let written = |n: usize| file(&"[[steps]]\naction = \"scroll\"\n".repeat(n));
    let still = |duration: &str| {
        format!("[[steps]]\naction = \"line\"\ndx = 0\ndy = 0\nduration = \"{duration}\"\n")
    };

    #[rustfmt::skip]
    let cases: Vec<(&str, String, String, Option<usize>, &str)> = vec![
        ("file", sized(limits::BYTES), sized(limits::BYTES + 1), None, "over 1 MiB"),
        ("written steps", written(10_000), written(10_001), Some(3 + 2 * 10_000), "10,000 written steps at most"),
        ("levels inline", nested_inline(16), nested_inline(17), Some(3), "Steps can be 16 levels deep"),
        ("levels in headers", nested_headers(16), nested_headers(17), Some(3 + 2 * 16), "Steps can be 16 levels deep"),
        ("steps after repeats", repeated(199_999, "action = \"wait\", duration = \"0ms\""), repeated(200_000, "action = \"wait\", duration = \"0ms\""), Some(3), "over 200,000 steps after repeats"),
        ("motion samples", file(&still("16000s")), file(&format!("{}{}", still("16000s"), still("8ms"))), Some(8), "over 2,000,000 motion samples"),
        ("events", repeated(15_625, &sixteen), repeated(15_626, &sixteen), Some(3), "over 500,000 events"),
        ("events from movement", repeated(1, "action = \"line\", dx = 490000, dy = 0, duration = \"3920s\""), repeated(1, "action = \"line\", dx = 600000, dy = 0, duration = \"4800s\""), Some(3), "over the limit of 500,000"),
        ("total duration", wait("24h"), wait("24h1ms"), Some(3), "over 24 hours"),
        ("repeated duration", repeated(24, "action = \"wait\", duration = \"1h\""), repeated(25, "action = \"wait\", duration = \"1h\""), Some(3), "over 24 hours"),
        ("duration text", wait(&format!("{}1ms", "0".repeat(29))), wait(&format!("{}1ms", "0".repeat(30))), Some(5), "32 characters at most"),
        ("inputs", keys(16), keys(17), Some(5), "16 keys and buttons at most"),
        ("counts", line("1000000"), line("1000000.5"), Some(5), "1,000,000 at most"),
        ("counts back", line("-1000000"), line("-1000001"), Some(5), "1,000,000 at most"),
        ("radius", circle("500000"), circle("500001"), Some(5), "500,000 at most"),
        ("calibrated turn", turn("100000"), turn("100001"), Some(6), "1,000,000 counts at 10 per degree"),
        ("uncalibrated turn", step("action = \"turn\"\npitch = -1000000\nduration = \"8ms\""), step("action = \"turn\"\npitch = -1000001\nduration = \"8ms\""), Some(5), "1,000,000 counts at 1 per degree"),
        ("pixels", step("action = \"move_to\"\nx = 100000\ny = -100000"), step("action = \"move_to\"\nx = 0\ny = -100001"), Some(6), "from -100,000 to 100,000"),
        ("notches", step("action = \"scroll\"\ndx = -1000\ndy = 1000"), step("action = \"scroll\"\ndy = 1001"), Some(5), "from -1,000 to 1,000"),
        ("description", described(500), described(501), Some(3), "500 characters at most"),
    ];
    for (name, at, past, line, says) in &cases {
        eprintln!("{name}");
        assert_ok(at);
        assert_refused(past.as_bytes(), *line, says);
    }
}

#[test]
fn a_repeat_too_big_to_expand_is_refused_without_expanding_it() {
    let most = "action = \"repeat\", count = 200000, steps = [";
    let nested = format!("{}{}", format!("{{ {most}").repeat(14), "] }".repeat(14));
    let began = Instant::now();
    assert_refused(
        file(&format!("steps = [{nested}]")).as_bytes(),
        Some(3),
        "steps after repeats",
    );
    assert!(began.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_position_that_leaves_every_screen_is_an_error() {
    let text = step(concat!(
        "action = \"move_to\"\nx = 100000\ny = 0\n",
        "[[steps]]\naction = \"repeat\"\ncount = 2200\n",
        "steps = [{ action = \"line\", dx = 1000000, dy = 0, duration = \"8ms\" }]",
    ));
    assert_refused(
        text.as_bytes(),
        Some(7),
        "step 2 (repeat): that moves too far off the screen. Use shorter or fewer steps",
    );
}

#[test]
fn hostile_files_cant_overflow_a_small_stack_or_hang() {
    let dotted = ["a"; 79].join(".");
    let megabyte = limits::BYTES;
    let hostile: Vec<(&str, Vec<u8>)> = vec![
        (
            "brackets",
            format!("x={}", "[".repeat(500_000)).into_bytes(),
        ),
        (
            "braces",
            format!("x={}", "{a=".repeat(300_000)).into_bytes(),
        ),
        (
            "dots",
            format!("{} = 1", ["a"; 100_000].join(".")).into_bytes(),
        ),
        (
            "header",
            format!("[{}]", ["a"; 100_000].join(".")).into_bytes(),
        ),
        (
            "dotted braces",
            format!(
                "steps=[{}1{}]",
                format!("{{{dotted}=").repeat(78),
                "}".repeat(78)
            )
            .into_bytes(),
        ),
        ("bad lines", "@\n".repeat(megabyte / 2).into_bytes()),
        ("duplicates", "a = 1\n".repeat(megabyte / 6).into_bytes()),
        (
            "settings",
            (0..90_000)
                .map(|i| format!("k{i}=1\n"))
                .collect::<String>()
                .into_bytes(),
        ),
        ("headers", "[[steps]]\n".repeat(megabyte / 10).into_bytes()),
        (
            "not tables",
            format!("format=1\nsteps=[{}]", "1,".repeat(megabyte / 2 - 20)).into_bytes(),
        ),
        (
            "a long name",
            format!("format=1\n{}=1", "k".repeat(megabyte - 20)).into_bytes(),
        ),
        (
            "a long key",
            step(&format!(
                "action=\"tap\"\nkeys=[\"{}\"]",
                "W".repeat(megabyte - 100)
            ))
            .into_bytes(),
        ),
        (
            "many keys",
            step(&format!(
                "action=\"tap\"\nkeys=[{}]",
                "\"\",".repeat(megabyte / 3 - 50)
            ))
            .into_bytes(),
        ),
        ("newlines", vec![b'\n'; megabyte]),
        ("zeros", vec![0; megabyte]),
    ];
    for (name, bytes) in hostile {
        let began = Instant::now();
        let checked = std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || check(&bytes).map(|_| ()))
            .unwrap();
        let problems = checked.join().expect(name).expect_err(name);
        assert!(problems.len() <= limits::PROBLEMS + 1, "{name}");
        assert!(
            problems.iter().all(|p| p.len() < 600),
            "{name} echoes the file"
        );
        assert!(began.elapsed() < Duration::from_secs(15), "{name}");
    }
}

#[test]
fn the_deepest_template_allowed_works_on_a_small_stack() {
    for text in [nested_inline(16), nested_headers(16)] {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || {
                let template = check(text.as_bytes()).unwrap();
                crate::templates::summary(&template).unwrap();
                let preset = template.to_preset(None).unwrap();
                Preset::parse(&preset.to_toml().unwrap()).unwrap();
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[test]
fn terminal_escapes_in_a_file_are_never_echoed() {
    let cases = [
        step("action = \"tap\"\nkeys = [\"\\u001b]0;owned\\u0007\"]"),
        step("action = \"\\u001b[2J\""),
        step("action = \"wait\"\nduration = \"\\u009b31m\""),
        step("action = \"wait\"\nduration = \"1s\"\n\"\\u001b[31m\" = 1"),
        step("action = \"tap\"\nkeys = [\"Key\u{202e}W\"]"),
        "format = 1\n# \u{1b}[31m\n".to_string(),
    ];
    for text in cases {
        for problem in check(text.as_bytes()).unwrap_err() {
            assert!(
                !problem.chars().any(|c| c.is_control() || c == '\u{202e}'),
                "{problem:?}"
            );
        }
    }
    let named = parse("\u{1b}[31m.toml", b"").unwrap_err();
    assert!(named[0].to_string().starts_with(r"\u{1b}[31m.toml"));
}

#[test]
fn it_reads_steps_as_a_preset_does() {
    let bodies = [
        "action = \"wait\"\nduration = \"1s\"",
        "action = \"hold\"\nkeys = [\"KeyW\"]\nduration = \"1s\"",
        "action = \"tap\"\nbuttons = [\"back\", \"forward\"]",
        "action = \"line\"\ndx = 0x10\ndy = -1_000.25\nduration = \"1h30m\"",
        "action = \"circle\"\nradius = 5\nduration = \"1s\"",
        "action = \"curve\"\ndx = 1\ndy = 2\nc1x = 3\nc1y = 4\nc2x = 5\nc2y = 6\nduration = \"1s\"",
        "action = \"move_to\"\nx = +5\ny = -5",
        "action = \"turn\"\nduration = \"1s\"",
        "action = \"scroll\"",
        "action = \"together\"\nsteps = []",
        "action = \"repeat\"\ncount = 3\nsteps = [{ action = \"scroll\", dy = 1 }]",
    ];
    #[derive(serde::Deserialize)]
    struct Steps {
        steps: Vec<Step>,
    }
    for body in bodies {
        let preset: Steps = toml::from_str(&format!("[[steps]]\n{body}")).unwrap();
        assert_eq!(
            check(step(body).as_bytes()).unwrap().steps,
            preset.steps,
            "{body}"
        );
    }
}

#[test]
fn random_bytes_and_mangled_examples_never_panic() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let bits: [&[u8]; 16] = [
        b"[",
        b"]",
        b"{",
        b"}",
        b"=",
        b".",
        b"\"",
        b"\n",
        b"\r",
        b"9999999999",
        b"-inf",
        b"[[steps]]",
        b"\xff",
        b"\0",
        b"\\u",
        b",",
    ];
    let mut accepted = 0;
    for round in 0..20_000 {
        let mut bytes: Vec<u8> = if round % 5 == 0 {
            (0..next(200)).map(|_| next(256) as u8).collect()
        } else {
            EXAMPLE.as_bytes().to_vec()
        };
        for _ in 0..=next(3) {
            let at = next(bytes.len() + 1);
            let end = (at + next(4)).min(bytes.len());
            bytes.splice(
                at..end,
                bits[next(bits.len())].iter().copied().take(next(12)),
            );
        }
        if let Ok(template) = check(&bytes) {
            accepted += 1;
            template.to_preset(Some(1.0)).unwrap();
            let written = template.to_toml().unwrap();
            assert_eq!(check(written.as_bytes()), Ok(template));
        }
    }
    assert!(accepted > 0);
}

#[test]
fn too_much_nested_work_is_one_clear_error() {
    let line =
        "{ action = \"line\", dx = 1000000, dy = 999999, duration = \"16000s\" }".to_string();
    let nested = (0..15).fold(line, |steps, _| {
        format!("{{ action = \"together\", steps = [{steps}] }}")
    });
    let text = file(&format!("steps = [{nested}]"));
    assert_refused(
        text.as_bytes(),
        Some(3),
        "step 1 (together): this script is too much work to prepare",
    );
}
