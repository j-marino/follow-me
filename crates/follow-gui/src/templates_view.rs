//! Templates in the Math steps tab: the menu of every template, a preview for
//! any that didn't come with follow-me unchanged, and saving steps as one.

use crate::theme::{AMBER, RED};
use eframe::egui::{self, RichText};
use follow_core::math::{self, Step};
use follow_core::preset::{MouseMode, Preset};
use follow_core::templates::{
    self, shown, summary, Id, Problem, Scan, State, Summary, Template, TemplateStore,
};
use std::path::Path;
use std::sync::Arc;

/// What was chosen in the menu.
pub enum Pick {
    /// One that came with follow-me, unchanged, which adds on one click.
    Unchanged(String),
    /// Any other, which is previewed first.
    Other(String),
    SaveSteps,
    Manage,
}

/// The menu's tree, as a scan found it when the menu opened.
#[derive(Default)]
struct Folder {
    folders: Vec<(String, Folder)>,
    items: Vec<(String, String, Item)>,
}

#[derive(Clone)]
enum Item {
    Ready { hint: String, unchanged: bool },
    Broken(String),
    Skipped,
}

fn tree(scan: &Scan, unchanged: &[&str]) -> Folder {
    let mut root = Folder::default();
    for entry in &scan.entries {
        let parts: Vec<&str> = entry.id.split('/').collect();
        let (name, folders) = parts.split_last().expect("an id has a name");
        let mut here = &mut root;
        for part in folders {
            let at = match here.folders.iter().position(|(n, _)| n == part) {
                Some(at) => at,
                None => {
                    here.folders.push((part.to_string(), Folder::default()));
                    here.folders.len() - 1
                }
            };
            here = &mut here.folders[at].1;
        }
        let item = match &entry.state {
            State::Folder => {
                if !here.folders.iter().any(|(n, _)| n == name) {
                    here.folders.push((name.to_string(), Folder::default()));
                }
                continue;
            }
            State::Ready {
                description,
                duration_us,
            } => Item::Ready {
                hint: format!(
                    "{}{}{:.2} s",
                    shown(description),
                    if description.is_empty() { "" } else { ". " },
                    *duration_us as f64 / 1e6
                ),
                unchanged: unchanged.contains(&entry.id.as_str()),
            },
            State::Broken(problems) => Item::Broken(describe(problems)),
            State::Skipped => Item::Skipped,
        };
        here.items.push((name.to_string(), entry.id.clone(), item));
    }
    root
}

fn describe(problems: &[Problem]) -> String {
    let lines: Vec<String> = problems
        .iter()
        .take(4)
        .map(|p| shown(&p.to_string()))
        .collect();
    lines.join("\n")
}

/// The menu of templates. It's read when it opens, and doesn't change under the
/// pointer while it's open.
pub fn template_menu(ui: &mut egui::Ui, root: &Path, enabled: bool) -> Option<Pick> {
    let cache = ui.id().with("template-tree");
    let mut pick = None;
    let shown = ui.add_enabled_ui(enabled, |ui| {
        ui.menu_button("Add from template", |ui| {
            let menu = ui.data(|data| data.get_temp::<Arc<Folder>>(cache));
            let menu = menu.unwrap_or_else(|| {
                let store = TemplateStore::new(root);
                // Without them there's only less to show, and the command line says why.
                let _ = store.install_starters();
                let unchanged = store.unchanged_starters();
                let scan = store.scan(None).unwrap_or_default();
                let menu = Arc::new(tree(&scan, &unchanged));
                ui.data_mut(|data| data.insert_temp(cache, menu.clone()));
                menu
            });
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .show(ui, |ui| {
                    folder_ui(ui, &menu, &mut pick);
                });
            ui.separator();
            if ui.button("Save steps as template…").clicked() {
                pick = Some(Pick::SaveSteps);
            }
            if ui.button("Manage templates…").clicked() {
                pick = Some(Pick::Manage);
            }
            if pick.is_some() {
                ui.close();
            }
        })
    });
    if shown.inner.inner.is_none() {
        // It's closed, so it's read afresh when it next opens.
        ui.data_mut(|data| data.remove::<Arc<Folder>>(cache));
    }
    pick
}

fn folder_ui(ui: &mut egui::Ui, folder: &Folder, pick: &mut Option<Pick>) {
    if folder.folders.is_empty() && folder.items.is_empty() {
        ui.weak("Empty");
    }
    for (name, inner) in &folder.folders {
        ui.menu_button(label(name), |ui| {
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .show(ui, |ui| folder_ui(ui, inner, pick));
        });
    }
    for (name, id, item) in &folder.items {
        match item {
            Item::Ready { hint, unchanged } => {
                if ui.button(label(name)).on_hover_text(hint).clicked() {
                    *pick = Some(if *unchanged {
                        Pick::Unchanged(id.clone())
                    } else {
                        Pick::Other(id.clone())
                    });
                }
            }
            Item::Broken(why) => {
                ui.add_enabled(false, egui::Button::new(label(name)))
                    .on_disabled_hover_text(format!("Can't be used:\n{why}"));
            }
            Item::Skipped => {
                ui.add_enabled(false, egui::Button::new(label(name)))
                    .on_disabled_hover_text("A link, which is never followed");
            }
        }
    }
}

/// A file's name, as a label.
fn label(name: &str) -> String {
    let mut letters = name.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

/// A template being looked at before it's added.
pub struct Preview {
    pub id: String,
    pub template: Template,
    summary: Option<Summary>,
    /// Offered for turns where the preset has no calibration.
    pub units: f64,
    pub error: Option<String>,
}

pub enum PreviewAnswer {
    Add,
    UseAsNew,
    Cancel,
}

impl Preview {
    pub fn load(root: &Path, id: &str) -> Result<Preview, String> {
        let store = TemplateStore::new(root);
        let parsed = Id::parse(id).map_err(|e| format!("{e:#}"))?;
        let installed = store.load(&parsed).map_err(|e| format!("{e:#}"))?;
        let summary = summary(&installed.template).ok();
        Ok(Preview {
            id: installed.id.as_str().to_string(),
            units: installed.template.units_per_degree.unwrap_or(6.667),
            template: installed.template,
            summary,
            error: None,
        })
    }

    /// The calibration to add it with, where the preset hasn't its own.
    pub fn units_for(&self, preset: &Preset) -> Option<f64> {
        (self.template.turns() && preset.units_per_degree.is_none()).then_some(self.units)
    }
}

/// Everything a template will do, before it's added. It never says a template
/// is safe: that's for whoever reads it.
pub fn preview_window(
    ctx: &egui::Context,
    preview: &mut Preview,
    preset: Option<&Preset>,
) -> Option<PreviewAnswer> {
    let mut answer = None;
    let mut open = true;
    egui::Window::new(format!("Template: {}", shown(&preview.id)))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(460.0)
        .show(ctx, |ui| {
            if !preview.template.description.is_empty() {
                ui.label(shown(&preview.template.description));
            }
            match &preview.summary {
                Some(s) => {
                    ui.label(format!(
                        "Takes {:.2} s, {}.",
                        s.duration_us as f64 / 1e6,
                        if s.positioned {
                            "at screen positions"
                        } else {
                            "starting wherever the pointer is"
                        }
                    ));
                    ui.add_space(4.0);
                    ui.label(RichText::new("What it does, in order:").strong());
                    egui::ScrollArea::vertical()
                        .max_height(180.0)
                        .show(ui, |ui| {
                            for line in &s.inputs {
                                ui.monospace(shown(line));
                            }
                            for text in &s.typed {
                                ui.label(format!("Types (with a US layout): {}", shown(text)));
                            }
                        });
                    for warning in &s.warnings {
                        ui.colored_label(AMBER, shown(warning));
                    }
                    if s.positioned && !follow_backend::supports_absolute() {
                        ui.colored_label(AMBER, "Screen positions can't be played on this system.");
                    }
                }
                None => {
                    ui.colored_label(RED, "It can't be summarised, so it can't be added.");
                }
            }
            if preview.template.turns() && preset.is_none_or(|p| p.units_per_degree.is_none()) {
                ui.horizontal(|ui| {
                    ui.label("Mouse counts per degree");
                    ui.add(
                        egui::DragValue::new(&mut preview.units)
                            .range(0.001..=1000.0)
                            .speed(0.01)
                            .max_decimals(3),
                    );
                })
                .response
                .on_hover_text("Measured on the author's setup. Turn steps need your game's value");
            }
            if let Some(e) = &preview.error {
                ui.colored_label(RED, e);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ok = preview.summary.is_some();
                let add = ui.add_enabled(ok && preset.is_some(), egui::Button::new("Add"));
                if add.clicked() || ok && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    answer = Some(PreviewAnswer::Add);
                }
                if ui
                    .add_enabled(ok, egui::Button::new("Use as new preset"))
                    .on_hover_text("Makes a preset that plays only this. It isn't played")
                    .clicked()
                {
                    answer = Some(PreviewAnswer::UseAsNew);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(PreviewAnswer::Cancel);
                }
            });
        });
    if !open {
        answer = Some(PreviewAnswer::Cancel);
    }
    answer
}

/// "Save steps as template…".
pub struct SaveForm {
    pub name: String,
    pub folder: String,
    pub description: String,
    pub chosen: Vec<bool>,
    /// In an absolute preset, start where the steps before left the pointer.
    pub same_place: bool,
    pub error: Option<String>,
    /// The name's taken, so Replace is offered.
    pub taken: bool,
}

pub enum SaveAnswer {
    Save { replace: bool },
    Cancel,
}

impl SaveForm {
    pub fn new(preset_name: &str, steps: usize) -> SaveForm {
        SaveForm {
            name: preset_name.to_string(),
            folder: String::new(),
            description: String::new(),
            chosen: vec![true; steps],
            same_place: true,
            error: None,
            taken: false,
        }
    }

    pub fn id(&self) -> String {
        let folder = self.folder.trim().trim_matches('/');
        if folder.is_empty() {
            self.name.trim().to_string()
        } else {
            format!("{folder}/{}", self.name.trim())
        }
    }
}

/// The chosen steps as a template. In an absolute preset whose chosen steps
/// have no screen position of their own, `same_place` starts them where the
/// steps before left the pointer.
pub fn chosen_template(preset: &Preset, form: &SaveForm) -> anyhow::Result<Template> {
    let mut template = Template::from_preset(preset, |n| form.chosen.get(n - 1) == Some(&true))?;
    template.description = form.description.trim().to_string();
    if template.steps.is_empty() {
        anyhow::bail!("choose at least one step");
    }
    let first = form.chosen.iter().position(|c| *c).unwrap_or(0);
    let absolute = preset.mouse_mode == MouseMode::Absolute;
    if absolute && !math::has_move_to(&template.steps) && template.moves() {
        if !form.same_place {
            anyhow::bail!(
                "these steps move from a screen position set by a step that isn't chosen: choose it, or keep Same screen position"
            );
        }
        let before = math::compile_with(&preset.steps[..first], preset.units_per_degree, true)?;
        let at = before.events.iter().rev().find_map(|e| match e.event {
            follow_core::event::InputEvent::MoveAbs { x, y } => Some((x, y)),
            _ => None,
        });
        let Some((x, y)) = at else {
            anyhow::bail!("no step before these sets a screen position to start from");
        };
        template.steps.insert(0, Step::MoveTo { x, y });
    }
    Ok(template)
}

pub fn save_window(
    ctx: &egui::Context,
    form: &mut SaveForm,
    preset: &Preset,
) -> Option<SaveAnswer> {
    let mut answer = None;
    let mut open = true;
    egui::Window::new("Save steps as template")
        .open(&mut open)
        .collapsible(false)
        .default_width(420.0)
        .show(ctx, |ui| {
            egui::Grid::new("save-template")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut form.name);
                    ui.end_row();
                    ui.label("Folder");
                    ui.text_edit_singleline(&mut form.folder)
                        .on_hover_text("Such as my_game/combat. Empty for the top");
                    ui.end_row();
                    ui.label("Description");
                    ui.text_edit_singleline(&mut form.description);
                    ui.end_row();
                });
            ui.label("Steps to save:");
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, |ui| {
                    for (i, step) in preset.steps.iter().enumerate() {
                        if let Some(chosen) = form.chosen.get_mut(i) {
                            ui.checkbox(chosen, format!("{}. {}", i + 1, crate::steps::kind(step)));
                        }
                    }
                });
            if preset.mouse_mode == MouseMode::Absolute {
                ui.checkbox(&mut form.same_place, "Same screen position")
                    .on_hover_text(
                    "Starts where the steps before left the pointer, if the chosen ones don't say",
                );
            }
            if let Some(e) = &form.error {
                ui.colored_label(RED, e);
            }
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    answer = Some(SaveAnswer::Save { replace: false });
                }
                if form.taken
                    && ui
                        .button("Replace")
                        .on_hover_text(
                            "The one there goes to Removed, from where it can be restored",
                        )
                        .clicked()
                {
                    answer = Some(SaveAnswer::Save { replace: true });
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(SaveAnswer::Cancel);
                }
            });
        });
    if !open {
        answer = Some(SaveAnswer::Cancel);
    }
    answer
}

/// Saves the form's template. Nothing changes in the preset.
pub fn save(
    root: &Path,
    preset: &Preset,
    form: &mut SaveForm,
    replace: bool,
) -> Result<String, String> {
    let template = chosen_template(preset, form).map_err(|e| format!("{e:#}"))?;
    let text = template.to_toml().map_err(|e| format!("{e:#}"))?;
    let id = Id::parse(&form.id()).map_err(|e| format!("{e:#}"))?;
    // What's saved must read back, as a preset allows more than a template.
    templates::parse(id.as_str(), text.as_bytes()).map_err(|problems| describe(&problems))?;
    let store = TemplateStore::new(root);
    if !replace && store.find(&id).map_err(|e| format!("{e:#}"))?.is_some() {
        form.taken = true;
        return Err(format!(
            "{} is already a template: Replace it, or choose another name",
            id.as_str()
        ));
    }
    let added = store
        .add(&id, text.as_bytes(), replace)
        .map_err(|e| format!("{e:#}"))?;
    Ok(added.id.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(dx: f64) -> Step {
        Step::Line {
            dx,
            dy: 0.0,
            duration: "100ms".into(),
        }
    }

    #[test]
    fn the_middle_of_an_absolute_script_keeps_its_place() {
        let preset = Preset {
            mouse_mode: MouseMode::Absolute,
            steps: vec![Step::MoveTo { x: 100, y: 50 }, line(30.0), line(20.0)],
            ..Preset::default()
        };
        let mut form = SaveForm::new("mid", 3);
        form.chosen = vec![false, false, true];
        let template = chosen_template(&preset, &form).unwrap();
        assert_eq!(
            template.steps,
            vec![Step::MoveTo { x: 130, y: 50 }, line(20.0)]
        );
        let ends = |steps: &[Step]| {
            let r = math::compile_with(steps, None, true).unwrap();
            r.events.iter().rev().find_map(|e| match e.event {
                follow_core::event::InputEvent::MoveAbs { x, y } => Some((x, y)),
                _ => None,
            })
        };
        assert_eq!(ends(&template.steps), ends(&preset.steps));
        form.same_place = false;
        assert!(chosen_template(&preset, &form).is_err());
    }

    #[test]
    fn saved_steps_read_back_the_same_and_a_taken_name_offers_replace() {
        let root =
            std::env::temp_dir().join(format!("follow-me-save-template-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let preset = Preset {
            steps: vec![line(10.0), line(-10.0)],
            ..Preset::default()
        };
        let mut form = SaveForm::new("zig", 2);
        form.folder = "my_game/moves".into();
        form.description = "Left and back".into();
        assert_eq!(
            save(&root, &preset, &mut form, false).unwrap(),
            "my_game/moves/zig"
        );
        let store = TemplateStore::new(&root);
        let back = store
            .load(&Id::parse("my_game/moves/zig").unwrap())
            .unwrap();
        assert_eq!(back.template.steps, preset.steps);
        assert_eq!(back.template.description, "Left and back");
        assert!(save(&root, &preset, &mut form, false).is_err());
        assert!(form.taken);
        form.chosen = vec![true, false];
        save(&root, &preset, &mut form, true).unwrap();
        let back = store
            .load(&Id::parse("my_game/moves/zig").unwrap())
            .unwrap();
        assert_eq!(back.template.steps, vec![line(10.0)]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
