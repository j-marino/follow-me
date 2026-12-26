//! `follow-me templates`, which is also how agents and scripts write templates.
//! It exits with 0 for success, 1 for anything invalid or failed, and 2 for bad
//! arguments. Results go to stdout, and warnings and errors to stderr.

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use follow_core::preset::{validate_new_name, MouseMode, PresetStore};
use follow_core::templates::{
    self as core, shown, shown_lines, Id, Kind, Problems, State, Summary, Template, TemplateStore,
};
use std::io::{BufRead, ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Subcommand)]
pub enum TemplatesCommand {
    /// Explain the format, with every step, key name and limit. Start here
    Schema {
        /// Print just the example, to start a draft from
        #[arg(long)]
        example: bool,
    },
    /// List templates
    List {
        /// Only what's in this folder
        folder: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print a template
    Show {
        id: String,
        /// Print what it would do instead: its inputs, in order
        #[arg(long)]
        summary: bool,
    },
    /// Check a template file, or every installed one
    Validate {
        /// The file, or - for stdin
        #[arg(required_unless_present = "all")]
        file: Option<PathBuf>,
        #[arg(long, conflicts_with = "file")]
        all: bool,
    },
    /// Save a file or a preset's math steps as a template
    Add {
        /// Its folders and name, such as my_game/do_action
        id: String,
        /// The file, or - for stdin
        #[arg(required_unless_present = "from_preset")]
        file: Option<PathBuf>,
        /// Save this preset's math steps instead of a file
        #[arg(long, value_name = "PRESET", conflicts_with = "file")]
        from_preset: Option<String>,
        /// Only these of the preset's steps, such as 2-4,6
        // Both, as clap waives `requires` for what conflicts with an argument given.
        #[arg(long, requires = "from_preset", conflicts_with = "file", value_parser = StepNumbers::parse)]
        steps: Option<StepNumbers>,
        /// If the id is taken, move the old one to Removed
        #[arg(long)]
        replace: bool,
    },
    /// Make a new preset that plays a template. It never plays it
    Use {
        id: String,
        new_preset: String,
        /// Mouse counts in a degree, for turn steps
        #[arg(long, value_name = "N", value_parser = parse_units)]
        units_per_degree: Option<f64>,
    },
    /// Move a template or folder to Removed, from where it can be restored
    Rm {
        id: String,
        /// Don't ask before removing a folder
        #[arg(long)]
        yes: bool,
    },
    /// List what's in Removed
    Removed,
    /// Put something in Removed back
    Restore {
        /// Its name in `templates removed`
        entry: String,
        /// Put it back as this id instead
        #[arg(long = "as", value_name = "ID")]
        as_id: Option<String>,
    },
    /// Make a folder, with any it's in
    Mkdir { folder: String },
    /// Rename or move a template or folder
    Mv { id: String, new_id: String },
    /// Bring in a template file, or a folder of them. Everything is checked first
    Import {
        path: PathBuf,
        /// Put it in this folder
        #[arg(long, value_name = "FOLDER")]
        into: Option<String>,
        /// Say what it would do, and write nothing
        #[arg(long)]
        dry_run: bool,
        /// Where an id is taken, move the old one to Removed
        #[arg(long, conflicts_with = "number")]
        replace: bool,
        /// Where an id is taken, use a free name such as "jump 2"
        #[arg(long)]
        number: bool,
    },
    /// Copy a template or folder out, or . for everything
    Export { id: String, path: PathBuf },
    /// Delete everything in Removed for good
    EmptyRemoved {
        /// Confirm it, as it can't be undone
        #[arg(long)]
        yes: bool,
    },
}

/// The most an id is padded to in `list`.
const LIST_WIDTH: usize = 48;

/// Which of a preset's steps to save, as ranges so that a huge one costs nothing.
#[derive(Clone, Debug)]
pub struct StepNumbers(Vec<(usize, usize)>);

impl StepNumbers {
    fn parse(text: &str) -> std::result::Result<StepNumbers, String> {
        let ranges: Option<Vec<_>> = text
            .split(',')
            .map(|part| {
                let (from, to) = part.split_once('-').unwrap_or((part, part));
                let (from, to): (usize, usize) =
                    (from.trim().parse().ok()?, to.trim().parse().ok()?);
                (1 <= from && from <= to).then_some((from, to))
            })
            .collect();
        ranges
            .map(StepNumbers)
            .ok_or_else(|| "use step numbers from 1, such as 2-4,6".into())
    }

    fn has(&self, n: usize) -> bool {
        self.0.iter().any(|&(from, to)| (from..=to).contains(&n))
    }

    fn last(&self) -> usize {
        self.0.iter().map(|&(_, to)| to).max().unwrap_or(0)
    }
}

fn parse_units(text: &str) -> std::result::Result<f64, String> {
    text.parse()
        .ok()
        .filter(|units: &f64| units.is_finite() && *units > 0.0)
        .ok_or_else(|| "use a number above 0, such as 6.667".into())
}

/// A mistake in the arguments, which exits with 2.
#[derive(Debug)]
struct Usage(String);

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Usage {}

fn usage(message: impl std::fmt::Display) -> anyhow::Error {
    Usage(message.to_string()).into()
}

fn id(text: &str) -> Result<Id> {
    Id::parse(text).map_err(|e| usage(format!("{e:#}")))
}

pub fn run(command: TemplatesCommand) -> ExitCode {
    match follow_app::default_store().and_then(|presets| dispatch(&presets, command)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            match e.downcast_ref::<Problems>() {
                Some(problems) => print_problems(&problems.0),
                None => complain("error", &format!("{e:#}")),
            }
            ExitCode::from(if e.is::<Usage>() { 2 } else { 1 })
        }
    }
}

fn dispatch(presets: &PresetStore, command: TemplatesCommand) -> Result<bool> {
    match command {
        TemplatesCommand::Schema { example: true } => out(core::EXAMPLE)?,
        TemplatesCommand::Schema { example: false } => out(&core::schema())?,
        TemplatesCommand::List { folder, json } => list(presets, folder.as_deref(), json)?,
        TemplatesCommand::Show { id, summary } => show(presets, &id, summary)?,
        TemplatesCommand::Validate { file, .. } => {
            return match file {
                Some(file) => validate(presets, &file),
                None => validate_all(presets),
            }
        }
        TemplatesCommand::Add {
            id,
            file,
            from_preset,
            steps,
            replace,
        } => {
            let source = match (file, from_preset) {
                (Some(file), _) => Source::File(file),
                (None, Some(preset)) => Source::Preset(preset, steps),
                (None, None) => return Err(usage("give a file, - for stdin, or --from-preset")),
            };
            add(presets, &id, source, replace)?
        }
        TemplatesCommand::Use {
            id,
            new_preset,
            units_per_degree,
        } => use_as_preset(presets, &id, &new_preset, units_per_degree)?,
        TemplatesCommand::Rm { id, yes } => remove(presets, &id, yes)?,
        TemplatesCommand::Removed => list_removed(presets)?,
        TemplatesCommand::Restore { entry, as_id } => restore(presets, &entry, as_id.as_deref())?,
        TemplatesCommand::EmptyRemoved { yes } => empty_removed(presets, yes)?,
        TemplatesCommand::Mkdir { folder } => {
            let made = installed(presets).mkdir(&id(&folder)?)?;
            out(&format!("made {made}\n"))?;
        }
        TemplatesCommand::Mv { id: from, new_id } => {
            let now = installed(presets).rename(&id(&from)?, &id(&new_id)?)?;
            out(&format!("moved {from} to {now}\n"))?;
        }
        TemplatesCommand::Import {
            path,
            into,
            dry_run,
            replace,
            number,
        } => import(presets, &path, into.as_deref(), dry_run, replace, number)?,
        TemplatesCommand::Export { id: what, path } => {
            let store = installed(presets);
            let what = if what == "." { None } else { Some(id(&what)?) };
            let done = store.export(what.as_ref(), &path)?;
            for left in &done.left_out {
                complain(
                    "warning",
                    &format!("{left} is broken or a link, so it was left out"),
                );
            }
            out(&format!(
                "exported {} template{} and {} folder{} to {}. Templates hold everything they type, so check them before sharing\n",
                done.templates,
                if done.templates == 1 { "" } else { "s" },
                done.folders,
                if done.folders == 1 { "" } else { "s" },
                path.display()
            ))?;
        }
    }
    Ok(true)
}

/// The store, with Shapes and Actions copied in the first time.
fn installed(presets: &PresetStore) -> TemplateStore {
    let store = TemplateStore::new(presets.root());
    if let Err(e) = store.install_starters() {
        complain(
            "warning",
            &format!("Shapes and Actions couldn't be copied in: {e:#}"),
        );
    }
    store
}

/// Escaped, as it can quote someone else's file. A reader that has had enough,
/// such as `head`, isn't an error.
fn out(text: &str) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    match stdout
        .write_all(shown_lines(text).as_bytes())
        .and_then(|()| stdout.flush())
    {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

fn complain(kind: &str, message: &str) {
    let _ = writeln!(std::io::stderr().lock(), "{kind}: {}", shown(message));
}

fn print_problems(problems: &[core::Problem]) {
    for problem in problems {
        complain("error", &problem.to_string());
    }
}

fn seconds(us: u64) -> String {
    format!("{:.3}s", us as f64 / 1e6)
}

/// A template's file, and what to call it in errors.
fn read(file: &Path) -> Result<(String, Vec<u8>)> {
    if file.as_os_str() == "-" {
        let bytes = core::read_limited(std::io::stdin().lock()).context("reading stdin")?;
        return Ok(("stdin".into(), bytes));
    }
    Ok((file.display().to_string(), core::read_file(file)?))
}

fn parse(source: &str, bytes: &[u8]) -> Result<Template> {
    core::parse(source, bytes).map_err(|problems| Problems(problems).into())
}

fn warn_about(presets: &PresetStore, summary: &Summary, calibrated: bool) {
    let mut warnings = summary.warnings.clone();
    if !calibrated {
        warnings.extend(summary.calibration.clone());
    }
    if let Ok(keys) = presets.hotkeys() {
        for (key, job) in [
            (keys.record, "record"),
            (keys.play_pause, "play and pause"),
            (keys.panic, "panic stop"),
            (keys.overlay, "overlay"),
        ] {
            if summary.presses(key) {
                warnings.push(format!(
                    "it presses {key}, which is follow-me's {job} hotkey"
                ));
            }
        }
    }
    for warning in warnings {
        complain("warning", &warning);
    }
}

fn validate(presets: &PresetStore, file: &Path) -> Result<bool> {
    let (source, bytes) = read(file)?;
    let template = parse(&source, &bytes)?;
    let summary = core::summary(&template)?;
    out(&format!(
        "{}: ok, {}",
        shown(&source),
        seconds(summary.duration_us)
    ))?;
    warn_about(presets, &summary, false);
    Ok(true)
}

fn validate_all(presets: &PresetStore) -> Result<bool> {
    let scan = installed(presets).scan(None)?;
    let (mut ok, mut broken) = (0, 0);
    for entry in &scan.entries {
        match &entry.state {
            State::Folder => {}
            State::Ready { .. } => ok += 1,
            State::Broken(problems) => {
                broken += 1;
                print_problems(problems);
            }
            State::Skipped => complain(
                "warning",
                &format!("{}: skipped, as links are never followed", entry.id),
            ),
        }
    }
    if scan.truncated {
        complain("error", &too_many());
    }
    out(&format!("{ok} ok, {broken} broken"))?;
    Ok(broken == 0 && !scan.truncated)
}

fn too_many() -> String {
    format!(
        "only the first {} entries were looked at: give some folders their own list, or move out what isn't templates",
        core::limits::SCANNED
    )
}

/// An entry as `list` shows it.
struct Row {
    id: String,
    status: &'static str,
    duration_us: Option<u64>,
    description: String,
    problems: Vec<String>,
    /// For the table: the description, or what's wrong.
    note: String,
}

fn row(entry: &core::Entry) -> Option<Row> {
    let (mut duration, mut description, mut problems) = (None, String::new(), Vec::new());
    let (status, note) = match &entry.state {
        State::Folder => return None,
        State::Skipped => ("skipped", "a link, which is never followed".to_string()),
        State::Ready {
            description: text,
            duration_us,
        } => {
            duration = Some(*duration_us);
            description = text.clone();
            ("ok", text.clone())
        }
        State::Broken(found) => {
            problems = found.iter().map(ToString::to_string).collect();
            let first = found
                .first()
                .map_or(String::new(), |problem| match problem.line {
                    Some(line) => format!("line {line}: {}", problem.message),
                    None => problem.message.clone(),
                });
            ("broken", first)
        }
    };
    Some(Row {
        id: shown(&entry.id),
        status,
        duration_us: duration,
        description: shown(&description),
        problems,
        note: shown(&note),
    })
}

fn list(presets: &PresetStore, folder: Option<&str>, json: bool) -> Result<()> {
    let folder = folder.map(id).transpose()?;
    let scan = installed(presets).scan(folder.as_ref())?;
    let rows: Vec<Row> = scan.entries.iter().filter_map(row).collect();
    if json {
        let rows: Vec<_> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.id,
                    "status": row.status,
                    "duration_us": row.duration_us,
                    "description": row.description,
                    "problems": row.problems,
                })
            })
            .collect();
        out(&serde_json::to_string_pretty(&rows)?)?;
    } else {
        // Capped, as a dropped-in name could pad every line by kilobytes.
        let width = rows
            .iter()
            .map(|row| row.id.chars().count())
            .max()
            .unwrap_or(0)
            .min(LIST_WIDTH);
        let mut text = String::new();
        for row in &rows {
            let lasts = row.duration_us.map_or("-".to_string(), seconds);
            let line = format!(
                "{:width$}  {:7}  {lasts:>10}  {}",
                row.id, row.status, row.note
            );
            text += line.trim_end();
            text.push('\n');
        }
        out(&text)?;
    }
    if scan.truncated {
        complain("warning", &too_many());
    }
    Ok(())
}

fn show(presets: &PresetStore, name: &str, summary: bool) -> Result<()> {
    let name = id(name)?;
    let found = installed(presets).load(&name)?;
    if summary {
        let summary = core::summary(&found.template)?;
        out(&format!("{}\n{summary}", found.id))?;
        warn_about(presets, &summary, false);
        return Ok(());
    }
    let text = String::from_utf8_lossy(&found.bytes);
    out(text.strip_prefix('\u{feff}').unwrap_or(&text))
}

enum Source {
    File(PathBuf),
    Preset(String, Option<StepNumbers>),
}

fn add(presets: &PresetStore, name: &str, source: Source, replace: bool) -> Result<()> {
    let name = id(name)?;
    let (bytes, template) = match source {
        Source::File(file) => {
            let (source, bytes) = read(&file)?;
            let template = parse(&source, &bytes)?;
            (bytes, template)
        }
        Source::Preset(preset, steps) => from_preset(presets, &preset, steps.as_ref())?,
    };
    let added = installed(presets).add(&name, &bytes, replace)?;
    let mut text = format!("added {}", added.id);
    if let Some(entry) = &added.replaced {
        text += &format!(
            "\nthe one it replaced is in Removed: `follow-me templates restore {entry} --as <id>` gets it back"
        );
    }
    out(&text)?;
    warn_about(presets, &core::summary(&template)?, false);
    Ok(())
}

fn from_preset(
    presets: &PresetStore,
    name: &str,
    chosen: Option<&StepNumbers>,
) -> Result<(Vec<u8>, Template)> {
    let preset = presets.load(name)?;
    let count = preset.steps.len();
    if let Some(last) = chosen
        .map(StepNumbers::last)
        .filter(|last| count > 0 && *last > count)
    {
        return Err(usage(format!(
            "there's no step {last}, as {name:?} has {count}: give numbers from 1 to {count}"
        )));
    }
    let template = Template::from_preset(&preset, |n| chosen.is_none_or(|chosen| chosen.has(n)))?;
    let bytes = template.to_toml()?.into_bytes();
    let source = format!("the steps chosen from preset {name:?}, counted from the first chosen");
    core::parse(&source, &bytes).map_err(|mut problems| {
        // Their lines would be of a file that nobody has seen.
        for problem in &mut problems {
            problem.line = None;
        }
        Problems(problems)
    })?;
    if preset.mouse_mode == MouseMode::Absolute && !template.positioned() && template.moves() {
        complain(
            "warning",
            "those steps will start from wherever the pointer is, as none of them is a move_to: to keep their place on the screen, include the move_to before them",
        );
    }
    Ok((bytes, template))
}

fn use_as_preset(presets: &PresetStore, name: &str, new: &str, units: Option<f64>) -> Result<()> {
    let name = id(name)?;
    validate_new_name(new).map_err(|e| usage(format!("{e:#}")))?;
    if presets.exists(new)? {
        bail!(
            "a preset named {new:?} already exists: choose another name, as use never changes one"
        );
    }
    let found = installed(presets).load(&name)?;
    let mut preset = found.template.to_preset(units)?;
    preset.start_delay_secs = presets.config()?.timers.play_countdown_secs;
    presets.save(new, &preset)?;
    let as_used = Template {
        units_per_degree: preset.units_per_degree,
        ..found.template
    };
    let summary = core::summary(&as_used)?;
    out(&format!("made preset {new} from {}\n{summary}", found.id))?;
    warn_about(presets, &summary, units.is_some());
    Ok(())
}

fn import(
    presets: &PresetStore,
    path: &Path,
    into: Option<&str>,
    dry_run: bool,
    replace: bool,
    number: bool,
) -> Result<()> {
    let into = into.map(id).transpose()?;
    let on_taken = match (replace, number) {
        (true, _) => core::OnTaken::Replace,
        (_, true) => core::OnTaken::Number,
        _ => core::OnTaken::Skip,
    };
    let done = installed(presets).import(path, into.as_ref(), on_taken, dry_run)?;
    let would = if dry_run { "would " } else { "" };
    let mut text = String::new();
    for folder in &done.folders {
        text += &format!("{would}make folder {folder}\n");
    }
    for added in &done.added {
        text += &format!("{would}add {added}\n");
    }
    for replaced in &done.replaced {
        text += &format!("{would}replace {replaced}, putting the old one in Removed\n");
    }
    out(&text)?;
    for skipped in &done.skipped {
        complain(
            "warning",
            &format!("{skipped} is taken, so it was skipped: --number or --replace brings it in"),
        );
    }
    Ok(())
}

fn remove(presets: &PresetStore, name: &str, yes: bool) -> Result<()> {
    let name = id(name)?;
    let store = installed(presets);
    let found = store.find_to_remove(&name)?;
    if found.kind == Kind::Folder && !yes {
        let count = store.count_in(&found)?;
        let templates = if count == 1 { "template" } else { "templates" };
        if !std::io::stdin().is_terminal() {
            return Err(usage(format!(
                "\"{}\" is a folder, with {count} {templates} in it: run it again with --yes to remove it all",
                found.id
            )));
        }
        let mut stdout = std::io::stdout();
        write!(
            stdout,
            "remove the folder {}, with {count} {templates} in it? [y/N] ",
            shown(found.id.as_str())
        )?;
        stdout.flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !answer.trim().eq_ignore_ascii_case("y") {
            return out("kept");
        }
    }
    let entry = store.remove(&found)?;
    out(&format!(
        "removed {}: `follow-me templates restore {entry}` puts it back",
        found.id
    ))
}

fn list_removed(presets: &PresetStore) -> Result<()> {
    let mut text = String::new();
    for removed in installed(presets).removed()? {
        let was = match &removed.was {
            Ok((id, Kind::Template)) => id.to_string(),
            Ok((id, Kind::Folder)) => format!("{id}/"),
            Err(why) => format!("can't be restored: {why}"),
        };
        text += &format!("{}  {}\n", shown(&removed.entry), shown(&was));
    }
    out(&text)
}

fn restore(presets: &PresetStore, entry: &str, to: Option<&str>) -> Result<()> {
    let to = to.map(id).transpose()?;
    let restored = installed(presets).restore(entry, to.as_ref())?;
    out(&format!("restored {restored}"))
}

fn empty_removed(presets: &PresetStore, yes: bool) -> Result<()> {
    if !yes {
        return Err(usage(
            "this deletes everything in Removed for good: run it again with --yes if that's what you want",
        ));
    }
    let count = installed(presets).empty_removed()?;
    out(&format!("deleted {count} from Removed, for good"))
}
