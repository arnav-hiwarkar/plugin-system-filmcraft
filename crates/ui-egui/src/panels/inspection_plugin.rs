//! Private, desktop-only results. Navigation changes only the dialog cursor.
use super::plugin_library::{self, Ticket};
use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::{
    Session,
    inspection_plugin::{Command, Consent, Package, Results, Target},
    library::Route,
};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

const KEY: &str = "plugin.inspection";

enum Step {
    Choose,
    Picking(Receiver<Picked>),
    Review(Box<Consent>),
    Done(Box<Results>, Page),
    Failed(String),
}

enum Action {
    Browse,
    File,
    Inspect,
    Go(usize),
}

struct Dialog {
    target: Target,
    label: String,
    step: Step,
    browser: Option<Ticket>,
    action: Option<Action>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    if app.synthetic_pass {
        return Err(tl!("Open Inspect Sequence in the editor window.").into());
    }
    let target = Target::capture(&app.session)?;
    let label = target.label(&app.session)?;
    plugin_library::begin(app, ctx);
    super::dialogs::host(ctx).with(|h| h.open(Dialog { target, label, step: Step::Choose, browser: None, action: None }));
    Ok(json!({"dialog":KEY}))
}

struct Page {
    checked: usize,
    count: usize,
    index: usize,
    location: String,
    issue: String,
}

impl Page {
    fn read(results: &Results, s: &Session, index: usize) -> Result<Self, String> {
        let report = results.report(s)?;
        let count = report.findings.len();
        let mut page = Self { checked: report.checked, count, index, location: String::new(), issue: String::new() };
        if count > 0 {
            let row = results.row(s, index)?;
            page.location = if let Some(track) = row.track {
                let number = track.number;
                let name = if track.name.trim().is_empty() { tl!("Unnamed track").to_owned() } else { track.name };
                if track.audio { tlf!("Audio {number} · {name}", number, name) } else { tlf!("Video {number} · {name}", number, name) }
            } else {
                tl!("Sequence").to_owned()
            };
            page.issue = row.message.to_owned();
        }
        Ok(page)
    }

    fn show(&self, ui: &mut egui::Ui) -> Option<Action> {
        let checked = self.checked;
        ui.label(tlf!("Tracks checked · {checked}", checked));
        if self.count == 0 {
            ui.strong(tl!("No issues found for these checks."));
            return None;
        }
        let position = self.index + 1;
        let count = self.count;
        ui.label(tlf!("Finding {position} of {count}", position, count));
        ui.strong(&self.location);
        ui.label(&self.issue);
        ui.horizontal(|ui| {
            if ui.add_enabled(self.index > 0, egui::Button::new(tl!("Previous finding"))).clicked() {
                return Some(Action::Go(self.index.saturating_sub(1)));
            }
            if ui.add_enabled(position < count, egui::Button::new(tl!("Next finding"))).clicked() {
                return Some(Action::Go(position));
            }
            None
        })
        .inner
    }
}

impl Dialog {
    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_width(448.);
        ui.strong(&self.label);
        match &self.step {
            Step::Failed(message) => {
                ui.label(message);
                return;
            }
            Step::Picking(_) => {
                ui.label(tl!("Choose one local inspection package…"));
                return;
            }
            Step::Choose => {
                ui.label(tl!("Choose a plug-in to check this sequence’s video and audio tracks."));
            }
            Step::Review(consent) => {
                let offer = consent.package();
                let [a, b, c] = offer.status.version;
                ui.strong(format!("{} · {} {a}.{b}.{c}", offer.tool.title, offer.status.id));
                ui.label(offer.status.digest.as_str());
                ui.label(tl!("Inspect once reads track names, output and mute states, locks, track count and canvas dimensions. No clip or media access. No edits or saved report."));
                if let Command::Inspect(rules) = &offer.tool.command {
                    let mut checks = Vec::new();
                    if rules.duplicate_names {
                        checks.push(tl!("Duplicate names"));
                    }
                    if rules.empty_names {
                        checks.push(tl!("Empty names"));
                    }
                    if rules.hidden {
                        checks.push(tl!("Hidden or muted tracks"));
                    }
                    if rules.locked {
                        checks.push(tl!("Locked tracks"));
                    }
                    if !checks.is_empty() {
                        ui.label(checks.join(" · "));
                    }
                    let tracks = rules.max_items;
                    let pixels = rules.max_pixels;
                    if tracks > 0 {
                        ui.label(tlf!("Track limit · {tracks}", tracks));
                    }
                    if pixels > 0 {
                        ui.label(tlf!("Canvas pixel limit · {pixels}", pixels));
                    }
                    if ui.button(tl!("Inspect once")).clicked() {
                        self.action = Some(Action::Inspect);
                    }
                }
                ui.separator();
            }
            Step::Done(_, page) => {
                self.action = page.show(ui);
                ui.separator();
                ui.label(tl!("Results stay in this window. Closing it discards them."));
                return;
            }
        }
        if ui.button(tl!("Choose inspection package…")).clicked() {
            self.action = Some(Action::File);
        }
        if ui.button(tl!("Browse local plug-ins…")).clicked() {
            self.action = Some(Action::Browse);
        }
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if matches!(self.step, Step::Failed(_)) {
            return Ok(());
        }
        self.target.check(&app.session)?;
        match &self.step {
            Step::Review(c) => c.check(&app.session)?,
            Step::Done(results, _) => {
                results.report(&app.session)?;
            }
            _ if app.session.plugin_review_status().is_some() => return Err(tl!("Review changed. Reopen Inspect Sequence.").into()),
            _ => {}
        }
        if app.synthetic_pass {
            return Ok(());
        }
        if let Some(entry) = Ticket::take(&mut self.browser) {
            self.step = Step::Review(Box::new(self.target.open(&mut app.session, Package::Library(&entry))?));
            ctx.request_repaint();
            return Ok(());
        }
        if let Step::Picking(rx) = &self.step {
            self.step = match rx.try_recv() {
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) | Ok(Picked::Cancelled) => Step::Choose,
                Ok(Picked::Paths(paths)) if paths.len() == 1 => Step::Review(Box::new(self.target.open(&mut app.session, Package::File(&paths[0]))?)),
                Ok(Picked::Failed(_) | Picked::Unavailable(_)) => return Err(tl!("Could not choose a local package.").into()),
                _ => return Err(tl!("Choose one inspection package.").into()),
            };
            ctx.request_repaint();
            return Ok(());
        }
        let Some(action) = self.action.take() else { return Ok(()) };
        ctx.request_repaint();
        match action {
            Action::Browse | Action::File => {
                app.session.clear_plugin_review();
                self.browser = None;
                self.step = Step::Choose;
                if matches!(action, Action::Browse) {
                    self.browser = Some(Ticket::open(app, Route::Inspection));
                } else {
                    let (tx, rx) = channel();
                    let wake = ctx.clone();
                    let request = PickRequest::open(KEY).title(tl!("Choose inspection package")).filter(tl!("Craft plug-in"), &["craftplugin"]);
                    app.pick(request, move |_, picked| {
                        let _ = tx.send(picked);
                        wake.request_repaint();
                    })?;
                    self.step = Step::Picking(rx);
                }
            }
            Action::Inspect => {
                if let Step::Review(consent) = std::mem::replace(&mut self.step, Step::Choose) {
                    let results = consent.inspect(&app.session)?;
                    let page = Page::read(&results, &app.session, 0)?;
                    self.step = Step::Done(Box::new(results), page);
                }
            }
            Action::Go(index) => {
                if let Step::Done(results, page) = &mut self.step {
                    *page = Page::read(results, &app.session, index)?;
                }
            }
        }
        Ok(())
    }
}

impl StackDialog for Dialog {
    type Result = ();
    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }
    fn key(&self) -> Option<&str> {
        Some(KEY)
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        if craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass() {
            ui.label(tl!("Inspect Sequence is private to the editor window."));
            return None;
        }
        let mut close = false;
        let result = FormDialog::new(tl!("Inspect Sequence"), Bind::bound(&mut close)).alt_resets(false).ok_label(tl!("Close")).show(ui, |ui, _, _| {
            egui::ScrollArea::vertical().max_height(480.).show(ui, |ui| self.body(ui));
            true
        });
        (result.accepted.is_some() || result.closed.is_some()).then_some(DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|host| {
        if host.take::<Dialog>().is_some() {
            app.session.clear_plugin_review();
            ctx.request_repaint();
        } else if let Some(dialog) = host.get_mut::<Dialog>()
            && let Err(error) = dialog.update(app, ctx)
        {
            dialog.action = None;
            dialog.browser = None;
            dialog.step = Step::Failed(error);
            dialog.label.clear();
            app.session.clear_plugin_review();
            ctx.request_repaint();
        }
    });
}

pub(super) fn dismiss(ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|host| {
        host.cancel_by_id(ctx, dialog_id(KEY));
        let _ = host.take::<Dialog>();
    });
}
