//! "Manage templates…": the whole store as a tree, with what's chosen shown
//! beside it, and everything that can be done to templates and folders.

use crate::templates_view::SUGGESTED_UNITS;
use crate::theme::{AMBER, RED};
use eframe::egui::{self, RichText};
use follow_core::templates::{
    shown, summary, Id, OnTaken, Removed, Scan, State, Summary, Template, TemplateStore,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// So files added by other programs show.
const RESCAN: Duration = Duration::from_secs(2);

/// A change, as what undoes it: running one returns the one that undoes that.
#[derive(Clone, Debug)]
enum Op {
    Remove(Vec<String>),
    /// Put these entries in Removed back.
    Restore(Vec<String>),
    /// Put one back under another id, its own being taken.
    RestoreAs {
        entry: String,
        to: String,
    },
    Rename {
        from: String,
        to: String,
    },
}

pub enum Request {
    Add(Template, Option<f64>),
    /// Make a preset that plays only this.
    UseAsNew(String),
}

pub struct Manager {
    scan: Option<Scan>,
    scanned: Option<Instant>,
    search: String,
    chosen: Option<String>,
    details: Option<Result<(Template, Option<Summary>), String>>,
    name_field: String,
    move_field: String,
    folder_field: String,
    units: f64,
    show_removed: bool,
    removed: Vec<Removed>,
    undo: Vec<Op>,
    redo: Vec<Op>,
    pub error: Option<String>,
    note: Option<String>,
    pub focused: bool,
}

impl Manager {
    pub fn new() -> Manager {
        Manager {
            scan: None,
            scanned: None,
            search: String::new(),
            chosen: None,
            details: None,
            name_field: String::new(),
            move_field: String::new(),
            folder_field: String::new(),
            units: SUGGESTED_UNITS,
            show_removed: false,
            removed: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            error: None,
            note: None,
            focused: false,
        }
    }

    fn rescan(&mut self, store: &TemplateStore) {
        let _ = store.install_starters();
        self.scan = store.scan(None).ok();
        self.removed = store.removed().unwrap_or_default();
        self.scanned = Some(Instant::now());
        // What was chosen may have gone.
        if let Some(id) = &self.chosen {
            let there = self
                .scan
                .as_ref()
                .is_some_and(|s| s.entries.iter().any(|e| &e.id == id));
            if !there {
                self.choose(store, None);
            }
        }
    }

    fn choose(&mut self, store: &TemplateStore, id: Option<String>) {
        self.details = id.as_ref().and_then(|id| {
            let parsed = Id::parse(id).ok()?;
            let folder = self.is_folder(id);
            (!folder).then(|| {
                store
                    .load(&parsed)
                    .map(|found| {
                        let s = summary(&found.template).ok();
                        (found.template, s)
                    })
                    .map_err(|e| format!("{e:#}"))
            })
        });
        if let Some(Ok((t, _))) = &self.details {
            self.units = t.units_per_degree.unwrap_or(SUGGESTED_UNITS);
        }
        self.name_field = id.as_deref().map(leaf).unwrap_or_default().to_string();
        self.move_field = id
            .as_deref()
            .and_then(|i| i.rsplit_once('/').map(|(f, _)| f.to_string()))
            .unwrap_or_default();
        self.chosen = id;
    }

    fn is_folder(&self, id: &str) -> bool {
        self.scan.as_ref().is_some_and(|s| {
            s.entries
                .iter()
                .any(|e| e.id == id && matches!(e.state, State::Folder))
        })
    }

    fn run(&mut self, store: &TemplateStore, op: Op) -> bool {
        self.note = None;
        match apply(store, &op) {
            Ok(back) => {
                self.undo.push(back);
                self.redo.clear();
                self.error = None;
                self.rescan(store);
                true
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }

    fn step(&mut self, store: &TemplateStore, back: bool) {
        let (from, to) = if back {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let Some(op) = from.pop() else { return };
        self.note = None;
        match apply(store, &op) {
            Ok(inverse) => {
                to.push(inverse);
                self.error = None;
            }
            Err(e) => {
                from.push(op);
                self.error = Some(format!("Couldn't: {e}"));
            }
        }
        self.rescan(store);
    }
}

pub(crate) fn open_folder(path: &Path) -> std::io::Result<()> {
    let program = if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(path)
        .spawn()
        .map(drop)
}

fn leaf(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// New folders, which take what's in them, and new templates in old folders.
fn outermost(folders: &[String], templates: &[String]) -> Vec<String> {
    let inside_new = |id: &String| {
        folders.iter().any(|f| {
            id.strip_prefix(f.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    folders
        .iter()
        .chain(templates)
        .filter(|id| !inside_new(id))
        .cloned()
        .collect()
}

fn apply(store: &TemplateStore, op: &Op) -> Result<Op, String> {
    let e = |e: anyhow::Error| format!("{e:#}");
    match op {
        Op::Remove(ids) => {
            let mut entries = Vec::new();
            for id in ids {
                let found = store
                    .find_to_remove(&Id::parse(id).map_err(e)?)
                    .map_err(e)?;
                entries.push(store.remove(&found).map_err(e)?);
            }
            Ok(Op::Restore(entries))
        }
        Op::Restore(entries) => {
            let mut ids = Vec::new();
            for entry in entries {
                ids.push(store.restore(entry, None).map_err(e)?.as_str().to_string());
            }
            Ok(Op::Remove(ids))
        }
        Op::RestoreAs { entry, to } => {
            let id = store
                .restore(entry, Some(&Id::parse(to).map_err(e)?))
                .map_err(e)?;
            Ok(Op::Remove(vec![id.as_str().to_string()]))
        }
        Op::Rename { from, to } => {
            let now = store
                .rename(&Id::parse(from).map_err(e)?, &Id::parse(to).map_err(e)?)
                .map_err(e)?;
            Ok(Op::Rename {
                from: now.as_str().to_string(),
                to: from.clone(),
            })
        }
    }
}

pub fn manager_window(
    ctx: &egui::Context,
    manager: &mut Manager,
    root: &Path,
    open: &mut bool,
    can_add: bool,
) -> Option<Request> {
    let store = TemplateStore::new(root);
    if manager.scanned.is_none_or(|at| at.elapsed() >= RESCAN) {
        manager.rescan(&store);
    }
    ctx.request_repaint_after(RESCAN);
    let mut request = None;
    let response = egui::Window::new("Templates")
        .open(open)
        .default_size([720.0, 460.0])
        .resizable(true)
        .show(ctx, |ui| {
            manager.keys(ui, &store, &mut request, can_add);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!manager.undo.is_empty(), egui::Button::new("Undo"))
                    .on_hover_text("Ctrl+Z")
                    .clicked()
                {
                    manager.step(&store, true);
                }
                if ui
                    .add_enabled(!manager.redo.is_empty(), egui::Button::new("Redo"))
                    .on_hover_text("Ctrl+Y")
                    .clicked()
                {
                    manager.step(&store, false);
                }
                ui.separator();
                if ui.button("Import file…").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Template", &["toml"])
                        .pick_file()
                    {
                        manager.import(&store, &path);
                    }
                }
                if ui.button("Import folder…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        manager.import(&store, &path);
                    }
                }
                if ui
                    .button("Export…")
                    .on_hover_text("What's chosen, or everything")
                    .clicked()
                {
                    manager.export(&store);
                }
                if ui.button("Open folder").clicked() {
                    let _ = std::fs::create_dir_all(store.root());
                    if let Err(e) = open_folder(store.root()) {
                        manager.error = Some(format!("Couldn't open the folder: {e}"));
                    }
                }
                ui.separator();
                ui.toggle_value(
                    &mut manager.show_removed,
                    format!("Removed ({})", manager.removed.len()),
                );
            });
            if let Some(e) = &manager.error {
                ui.colored_label(RED, e);
            }
            if let Some(n) = &manager.note {
                ui.colored_label(AMBER, n);
            }
            ui.separator();
            if manager.show_removed {
                manager.removed_ui(ui, &store);
                return;
            }
            ui.columns(2, |cols| {
                manager.tree_ui(&mut cols[0], &store);
                manager.details_ui(&mut cols[1], &store, &mut request, can_add);
            });
        });
    match &response {
        Some(r) if r.response.hovered() => manager.focused = true,
        Some(_) if ctx.input(|i| i.pointer.any_pressed()) => manager.focused = false,
        Some(_) => {}
        None => manager.focused = false,
    }
    request
}

impl Manager {
    fn keys(
        &mut self,
        ui: &egui::Ui,
        store: &TemplateStore,
        request: &mut Option<Request>,
        can_add: bool,
    ) {
        if !self.focused || ui.ctx().wants_keyboard_input() {
            return;
        }
        let (undo, redo, rename, remove, enter) = ui.ctx().input_mut(|i| {
            let mut shortcut = |key| {
                i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key))
            };
            let (z, y) = (shortcut(egui::Key::Z), shortcut(egui::Key::Y));
            (
                z,
                y,
                i.consume_key(egui::Modifiers::NONE, egui::Key::F2),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        if undo {
            self.step(store, true);
        }
        if redo {
            self.step(store, false);
        }
        if remove {
            self.remove_chosen(store);
        }
        if rename {
            self.note = Some("Type the new name beside Rename, then press it.".into());
        }
        if enter && can_add {
            if let Some(Ok((t, _))) = &self.details {
                *request = Some(Request::Add(t.clone(), t.turns().then_some(self.units)));
            }
        }
    }

    fn remove_chosen(&mut self, store: &TemplateStore) {
        if let Some(id) = self.chosen.clone() {
            if self.run(store, Op::Remove(vec![id.clone()])) {
                self.note = Some(format!("{id} is in Removed. Undo puts it back."));
                self.choose(store, None);
            }
        }
    }

    fn import(&mut self, store: &TemplateStore, path: &Path) {
        let into = self
            .chosen
            .as_deref()
            .filter(|id| self.is_folder(id))
            .and_then(|id| Id::parse(id).ok());
        match store.import(path, into.as_ref(), OnTaken::Number, false) {
            Ok(done) => {
                let made = outermost(&done.folders, &done.added);
                if !made.is_empty() {
                    self.undo.push(Op::Remove(made));
                    self.redo.clear();
                }
                self.note = Some(format!(
                    "Imported {} template{}{}.",
                    done.added.len(),
                    if done.added.len() == 1 { "" } else { "s" },
                    if done.folders.is_empty() {
                        String::new()
                    } else {
                        format!(" and {} folders", done.folders.len())
                    }
                ));
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Nothing was imported: {e:#}")),
        }
        self.rescan(store);
    }

    fn export(&mut self, store: &TemplateStore) {
        let what = self.chosen.clone();
        let folder = what.as_deref().is_none_or(|id| self.is_folder(id));
        let name = what.as_deref().map_or("templates", leaf);
        let dest: Option<PathBuf> = if folder {
            rfd::FileDialog::new()
                .set_title("Choose where the folder goes")
                .pick_folder()
                .map(|d| d.join(name))
        } else {
            rfd::FileDialog::new()
                .set_file_name(format!("{name}.toml"))
                .save_file()
        };
        let Some(dest) = dest else { return };
        let id = what.as_deref().and_then(|id| Id::parse(id).ok());
        match store.export(id.as_ref(), &dest) {
            Ok(done) => {
                self.note = Some(format!(
                    "Exported {} template{} to {}. They hold everything they type, so check them before sharing.{}",
                    done.templates,
                    if done.templates == 1 { "" } else { "s" },
                    dest.display(),
                    if done.left_out.is_empty() { String::new() } else { format!(" {} broken ones were left out.", done.left_out.len()) }
                ));
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Not exported: {e:#}")),
        }
    }

    fn tree_ui(&mut self, ui: &mut egui::Ui, store: &TemplateStore) {
        ui.horizontal(|ui| {
            ui.label("Search");
            ui.text_edit_singleline(&mut self.search);
        });
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.folder_field)
                .on_hover_text("Such as my_game/combat");
            if ui.button("New folder").clicked() {
                self.new_folder(store);
            }
        });
        let Some(scan) = &self.scan else {
            ui.weak("Nothing here yet.");
            return;
        };
        let needle = self.search.to_lowercase();
        let mut pick = None;
        egui::ScrollArea::vertical().id_salt("tree").show(ui, |ui| {
            if scan.entries.is_empty() {
                ui.weak("Empty");
            }
            for entry in &scan.entries {
                if !needle.is_empty() && !entry.id.to_lowercase().contains(&needle) {
                    continue;
                }
                let depth = entry.id.matches('/').count();
                let name = leaf(&entry.id);
                let (text, colour) = match &entry.state {
                    State::Folder => (format!("▸ {name}"), None),
                    State::Ready { .. } => (name.to_string(), None),
                    State::Broken(_) => (format!("{name} (broken)"), Some(RED)),
                    State::Skipped => (format!("{name} (a link, skipped)"), Some(AMBER)),
                };
                ui.horizontal(|ui| {
                    ui.add_space(depth as f32 * 14.0);
                    let mut label = RichText::new(shown(&text));
                    if let Some(c) = colour {
                        label = label.color(c);
                    }
                    let chosen = self.chosen.as_deref() == Some(entry.id.as_str());
                    if ui.selectable_label(chosen, label).clicked() {
                        pick = Some(entry.id.clone());
                    }
                });
            }
            if scan.truncated {
                ui.colored_label(AMBER, "There's more than can be shown.");
            }
        });
        if let Some(id) = pick {
            self.choose(store, Some(id));
        }
    }

    fn details_ui(
        &mut self,
        ui: &mut egui::Ui,
        store: &TemplateStore,
        request: &mut Option<Request>,
        can_add: bool,
    ) {
        let Some(id) = self.chosen.clone() else {
            ui.weak("Choose a template or folder.");
            return;
        };
        ui.label(RichText::new(shown(&id)).strong());
        match &self.details {
            Some(Ok((template, summary))) => {
                if !template.description.is_empty() {
                    ui.label(shown(&template.description));
                }
                if let Some(s) = summary {
                    ui.label(format!(
                        "Takes {:.2} s, {}.",
                        s.duration_us as f64 / 1e6,
                        if s.positioned {
                            "at screen positions"
                        } else {
                            "from wherever the pointer is"
                        }
                    ));
                    egui::ScrollArea::vertical()
                        .id_salt("inputs")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            for line in &s.inputs {
                                ui.monospace(shown(line));
                            }
                            for text in &s.typed {
                                ui.label(format!("Types: {}", shown(text)));
                            }
                        });
                    for w in &s.warnings {
                        ui.colored_label(AMBER, shown(w));
                    }
                }
                if template.turns() {
                    ui.horizontal(|ui| {
                        ui.label("Mouse counts per degree");
                        ui.add(
                            egui::DragValue::new(&mut self.units)
                                .range(0.001..=1000.0)
                                .speed(0.01),
                        );
                    });
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can_add, egui::Button::new("Add to preset"))
                        .on_hover_text("Enter")
                        .clicked()
                    {
                        *request = Some(Request::Add(
                            template.clone(),
                            template.turns().then_some(self.units),
                        ));
                    }
                    if ui.button("Use as new preset").clicked() {
                        *request = Some(Request::UseAsNew(id.clone()));
                    }
                });
            }
            Some(Err(e)) => {
                ui.colored_label(RED, shown(e));
            }
            None => {
                ui.weak("A folder.");
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.name_field);
            if ui.button("Rename").on_hover_text("F2").clicked() {
                let to = match id.rsplit_once('/') {
                    Some((folder, _)) => format!("{folder}/{}", self.name_field.trim()),
                    None => self.name_field.trim().to_string(),
                };
                self.rename(store, &id, to);
            }
        });
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.move_field)
                .on_hover_text("The folder to move it to, such as my_game. Empty for the top");
            if ui.button("Move to folder").clicked() {
                let name = leaf(&id);
                let folder = self.move_field.trim().trim_matches('/');
                let to = if folder.is_empty() {
                    name.to_string()
                } else {
                    format!("{folder}/{name}")
                };
                self.rename(store, &id, to);
            }
        });
        if ui
            .button("Remove")
            .on_hover_text("Del. It goes to Removed, and Undo puts it back")
            .clicked()
        {
            self.remove_chosen(store);
        }
    }

    /// Renames or moves `from`, keeping it chosen.
    fn rename(&mut self, store: &TemplateStore, from: &str, to: String) {
        let op = Op::Rename {
            from: from.to_string(),
            to: to.clone(),
        };
        if self.run(store, op) {
            self.choose(store, Some(to));
        }
    }

    fn new_folder(&mut self, store: &TemplateStore) {
        let name = self.folder_field.trim();
        if name.is_empty() {
            return;
        }
        match Id::parse(name).and_then(|id| store.mkdir(&id)) {
            Ok(made) => {
                self.undo.push(Op::Remove(vec![made.as_str().to_string()]));
                self.redo.clear();
                self.folder_field.clear();
                self.rescan(store);
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn restore_entry(&mut self, store: &TemplateStore, entry: String, was: Option<Id>) {
        let free = was
            .filter(|id| store.find(id).is_ok_and(|f| f.is_some()))
            .and_then(|id| {
                (2..1000)
                    .map(|n| format!("{}-{n}", id.as_str()))
                    .find(|alt| {
                        Id::parse(alt).is_ok_and(|a| store.find(&a).is_ok_and(|f| f.is_none()))
                    })
            });
        match free {
            Some(to) => {
                self.run(
                    store,
                    Op::RestoreAs {
                        entry,
                        to: to.clone(),
                    },
                );
                if self.error.is_none() {
                    self.note = Some(format!("Its name was taken, so it's back as \"{to}\"."));
                }
            }
            None => {
                self.run(store, Op::Restore(vec![entry]));
            }
        }
    }

    fn removed_ui(&mut self, ui: &mut egui::Ui, store: &TemplateStore) {
        if self.removed.is_empty() {
            ui.weak("Nothing's been removed.");
            return;
        }
        let mut restore = None;
        egui::ScrollArea::vertical()
            .id_salt("removed")
            .show(ui, |ui| {
                for r in &self.removed {
                    ui.horizontal(|ui| {
                        let was = match &r.was {
                            Ok((id, _)) => id.as_str().to_string(),
                            Err(why) => why.clone(),
                        };
                        ui.label(shown(&was));
                        if ui.button("Restore").clicked() {
                            restore =
                                Some((r.entry.clone(), r.was.as_ref().ok().map(|w| w.0.clone())));
                        }
                    });
                }
            });
        if let Some((entry, was)) = restore {
            self.restore_entry(store, entry, was);
        }
        ui.separator();
        if ui
            .button("Empty Removed")
            .on_hover_text("Deletes them for good. This can't be undone")
            .clicked()
        {
            match store.empty_removed() {
                Ok(n) => {
                    self.note = Some(format!("Deleted {n} for good."));
                    // Nothing that refers to them can be undone now.
                    self.undo.retain(|op| !matches!(op, Op::Restore(_)));
                    self.redo.clear();
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            }
            self.rescan(store);
        }
    }
}

#[cfg(test)]
// Tests set up files directly; only saves need to be atomic.
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    const WAIT: &str = "format = 1\n[[steps]]\naction = \"wait\"\nduration = \"1s\"\n";

    fn home(name: &str) -> (PathBuf, TemplateStore) {
        let root = std::env::temp_dir().join(format!("fm-manager-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store = TemplateStore::new(&root);
        (root, store)
    }

    fn id(s: &str) -> Id {
        Id::parse(s).unwrap()
    }

    #[test]
    fn the_manager_has_the_keys_while_pointed_at_or_last_clicked() {
        let (root, _) = home("keys");
        let ctx = egui::Context::default();
        let mut m = Manager::new();
        let frame = |m: &mut Manager, open: bool, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                manager_window(ctx, m, &root, &mut { open }, false);
            });
        };
        frame(&mut m, true, vec![]);
        let window = ctx.memory(|mem| mem.area_rect(egui::Id::new("Templates")));
        let inside = window.unwrap().center();
        frame(&mut m, true, vec![egui::Event::PointerMoved(inside)]);
        assert!(m.focused, "pointed at");

        let outside = egui::pos2(5000.0, 5000.0);
        frame(&mut m, true, vec![egui::Event::PointerMoved(outside)]);
        assert!(m.focused, "and still, until something else is clicked");
        let click = egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut m, true, vec![click]);
        assert!(!m.focused, "clicked away from");

        frame(&mut m, true, vec![egui::Event::PointerMoved(inside)]);
        frame(&mut m, false, vec![]);
        assert!(!m.focused, "closed");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn removing_renaming_and_moving_undo_and_redo() {
        let (root, store) = home("ops");
        store.add(&id("g/a"), WAIT.as_bytes(), false).unwrap();
        let mut m = Manager::new();
        m.rescan(&store);
        m.choose(&store, Some("g/a".into()));
        m.remove_chosen(&store);
        assert!(store.find(&id("g/a")).unwrap().is_none());
        m.step(&store, true);
        assert!(
            store.find(&id("g/a")).unwrap().is_some(),
            "undo restores it"
        );
        m.step(&store, false);
        assert!(
            store.find(&id("g/a")).unwrap().is_none(),
            "redo removes it again"
        );
        m.step(&store, true);
        assert!(m.run(
            &store,
            Op::Rename {
                from: "g/a".into(),
                to: "h/b".into()
            }
        ));
        assert!(store.find(&id("h/b")).unwrap().is_some());
        m.step(&store, true);
        assert!(
            store.find(&id("g/a")).unwrap().is_some() && store.find(&id("h/b")).unwrap().is_none()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn restoring_over_a_taken_name_puts_it_beside() {
        let (root, store) = home("restore-taken");
        store.add(&id("g/ring"), WAIT.as_bytes(), false).unwrap();
        let mut m = Manager::new();
        assert!(m.run(&store, Op::Remove(vec!["g/ring".into()])));
        store.add(&id("g/ring"), WAIT.as_bytes(), false).unwrap();
        let Some(Op::Restore(entries)) = m.undo.pop() else {
            panic!("no restore to undo with");
        };
        m.restore_entry(&store, entries[0].clone(), Some(id("g/ring")));
        assert!(m.error.is_none(), "{:?}", m.error);
        assert!(store.find(&id("g/ring-2")).unwrap().is_some());
        m.step(&store, true);
        assert!(store.find(&id("g/ring-2")).unwrap().is_none(), "undone");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn making_a_folder_and_importing_can_be_undone() {
        let (root, store) = home("undo-new");
        let mut m = Manager::new();
        m.folder_field = "g/new".into();
        m.new_folder(&store);
        assert!(m.error.is_none(), "{:?}", m.error);
        assert!(m.is_folder("g/new"));
        let file = root.join("zig.toml");
        std::fs::write(&file, WAIT).unwrap();
        m.import(&store, &file);
        assert!(store.find(&id("zig")).unwrap().is_some());
        m.step(&store, true);
        assert!(store.find(&id("zig")).unwrap().is_none());
        m.step(&store, true);
        assert!(!m.is_folder("g/new"));
        m.step(&store, false);
        assert!(m.is_folder("g/new"), "and redone");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn importing_folders_is_undone_with_what_is_in_them() {
        let (root, store) = home("undo-folders");
        let mut m = Manager::new();
        let src = root.join("pack");
        std::fs::create_dir_all(src.join("empty")).unwrap();
        std::fs::create_dir_all(src.join("moves/deeper")).unwrap();
        std::fs::write(src.join("moves/zig.toml"), WAIT).unwrap();
        std::fs::write(src.join("top.toml"), WAIT).unwrap();
        m.import(&store, &src);
        assert!(m.error.is_none(), "{:?}", m.error);
        for f in ["empty", "moves", "moves/deeper"] {
            assert!(m.is_folder(f), "{f} imported");
        }
        m.step(&store, true);
        assert!(m.error.is_none(), "{:?}", m.error);
        for f in ["empty", "moves", "moves/deeper"] {
            assert!(!m.is_folder(f), "{f} undone");
        }
        for t in ["moves/zig", "top"] {
            assert!(store.find(&id(t)).unwrap().is_none(), "{t} undone");
        }
        m.step(&store, false);
        assert!(
            m.is_folder("moves/deeper") && m.is_folder("empty"),
            "redone"
        );
        assert!(store.find(&id("moves/zig")).unwrap().is_some(), "redone");

        // Only folders: before, Undo had nothing to remove.
        let only = root.join("only");
        std::fs::create_dir_all(only.join("a/b")).unwrap();
        m.import(&store, &only);
        m.step(&store, true);
        assert!(!m.is_folder("a") && !m.is_folder("a/b"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_undo_that_cant_be_done_loses_nothing() {
        let (root, store) = home("taken");
        store.add(&id("a"), WAIT.as_bytes(), false).unwrap();
        let mut m = Manager::new();
        assert!(m.run(
            &store,
            Op::Rename {
                from: "a".into(),
                to: "b".into()
            }
        ));
        // Something takes the old name, so renaming back can't happen.
        store.add(&id("a"), WAIT.as_bytes(), false).unwrap();
        m.step(&store, true);
        assert!(m.error.is_some());
        assert_eq!(m.undo.len(), 1, "it's still there to try again");
        assert!(store.find(&id("b")).unwrap().is_some());
        let _ = std::fs::remove_dir_all(root);
    }
}
