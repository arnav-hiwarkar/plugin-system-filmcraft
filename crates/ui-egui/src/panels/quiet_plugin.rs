use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::quiet_plugin::{Consent, Package, Preview, PreviewTask, Target};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

enum Step {
    Choose,
    Picking(Receiver<Picked>),
    Review(Box<Consent>),
    Rendering(PreviewTask<Preview>),
    Ready(Box<Preview>),
    Stale,
}

enum Action {
    Choose,
    Browse,
    Allow,
    Stop,
}

struct QuietDialog {
    target: Target,
    step: Step,
    browser: Option<super::plugin_library::Ticket>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session)?;
    super::dialogs::host(ctx).with(|host| {
        if host.get::<QuietDialog>().is_none() {
            host.open(QuietDialog { target, browser: None, step: Step::Choose, action: None, error: None });
        }
    });
    Ok(json!({"dialog":"plugin.quiet"}))
}

impl QuietDialog {
    fn ready(&self) -> bool {
        matches!(&self.step, Step::Ready(p) if p.shift().0 > 0) && self.action.is_none()
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(480.);
        ui.strong(self.target.sequence());

        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
        match &mut self.step {
            Step::Stale => return,
            Step::Picking(..) => {
                ui.label(tl!("Choose one local file…"));
                return;
            }
            Step::Rendering(_) => {
                ui.label(tl!("Preparing linked pause cuts…"));
                if ui.button(tl!("Stop preview")).clicked() {
                    self.action = Some(Action::Stop);
                }
                return;
            }
            Step::Review(consent) => {
                let offer = consent.package();
                let [a, b, c] = offer.status.version;
                ui.strong(format!("{} · {} {a}.{b}.{c}", offer.tool.title, offer.status.id));
                ui.label(offer.status.digest.as_str());
                ui.label(offer.tool.command.permission());
                ui.label(consent.settings());
                ui.label(consent.source());
                ui.label(tl!("Read original audio before effects and gain. Apply trims the linked pair and moves every listed later clip earlier by the same amount. Quiet speech may be cut."));
                affected(ui, &self.target, None);
                if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(preview) => {
                ui.label(tl!("Checked ranges will be removed from both tracks. Sequence frames and ticks exclude the end point."));
                egui::ScrollArea::vertical().id_salt("cuts").max_height(165.).show(ui, |ui| {
                    for (range, include) in preview.rows() {
                        ui.checkbox(include, self.target.range_label(range.start, range.end));
                    }
                });
                let shift = preview.shift().0;
                ui.strong(tlf!("Remove {shift} ticks in one undo step", shift));
                affected(ui, &self.target, Some(shift));
            }
            Step::Choose => {
                ui.label(tl!("Choose a Quiet edits package for the selected linked picture and audio clips."));
            }
        }
        if ui.button(tl!("Choose pause package…")).clicked() {
            self.action = Some(Action::Choose);
        }
        if ui.button(tl!("Browse local plug-ins…")).clicked() {
            self.action = Some(Action::Browse);
        }
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if matches!(self.step, Step::Stale) {
            return Ok(());
        }
        if let Err(e) = self.target.check(&app.session) {
            self.step = Step::Stale;
            self.action = None;
            return Err(e);
        }
        if let Some(entry) = super::plugin_library::Ticket::take(&mut self.browser) {
            self.step = Step::Review(Box::new(self.target.open(&mut app.session, Package::Library(&entry))?));
            ctx.request_repaint();
        }
        if let Some(action) = self.action.take() {
            if app.synthetic_pass {
                return Err(tl!("Review these edits in the editor window.").into());
            }
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Pauses));
                }
                Action::Choose => {
                    app.session.clear_plugin_review();
                    let request = PickRequest::open("plugin.quiet").title(tl!("Choose pause package")).filter(tl!("Plug-in"), &["craftplugin"]);
                    let (tx, rx) = channel();
                    let wake = ctx.clone();
                    app.pick(request, move |_, answer| {
                        let _ = tx.send(answer);
                        wake.request_repaint();
                    })?;
                    self.step = Step::Picking(rx);
                }
                Action::Allow => {
                    if let Step::Review(consent) = previous {
                        let wake = ctx.clone();
                        self.step = Step::Rendering(consent.preview(&app.session, move || wake.request_repaint())?);
                    }
                }
                Action::Stop => app.session.clear_plugin_review(),
            }
        }
        match &mut self.step {
            Step::Picking(rx) => {
                let answer = match rx.try_recv() {
                    Ok(p) => p,
                    Err(TryRecvError::Empty) => return Ok(()),
                    Err(TryRecvError::Disconnected) => Picked::Cancelled,
                };
                ctx.request_repaint();
                self.step = match answer {
                    Picked::Paths(paths) if paths.len() == 1 => Step::Review(Box::new(self.target.open(&mut app.session, Package::File(&paths[0]))?)),
                    Picked::Cancelled => Step::Choose,
                    Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                    _ => return Err(tl!("Choose one local file.").into()),
                };
            }
            Step::Rendering(task) => {
                if let Some(result) = task.poll() {
                    ctx.request_repaint();
                    let preview = result?;
                    preview.check(&app.session)?;
                    self.step = Step::Ready(Box::new(preview));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl StackDialog for QuietDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id("plugin.quiet")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.quiet")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Shorten Pauses"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Review the proposed cuts first."))
            .show(ui, |ui, _, value| {
                self.body(ui);
                *value = self.ready();
                *value
            });
        if synthetic {
            self.action = None;
            return None;
        }
        if result.accepted.is_some()
            && self.ready()
            && let Step::Ready(preview) = std::mem::replace(&mut self.step, Step::Choose)
        {
            return Some(DialogResult::Ok(*preview));
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<QuietDialog>()) {
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply these edits in the editor window.").to_owned()
            } else {
                match preview.apply(&mut app.session) {
                    Ok(()) => tl!("Shortened pauses. Undo restores both tracks.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<QuietDialog>()
            && let Err(e) = dialog.update(app, ctx)
        {
            app.session.clear_plugin_review();
            dialog.browser = None;
            if !matches!(dialog.step, Step::Stale) {
                dialog.step = Step::Choose;
            }
            dialog.error = Some(e);
            ctx.request_repaint();
        }
    });
}

pub(super) fn dismiss(ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|host| {
        host.close_by_id(dialog_id("plugin.quiet"));
        let _ = host.take::<QuietDialog>();
    });
}

fn affected(ui: &mut egui::Ui, target: &Target, shift: Option<i64>) {
    egui::ScrollArea::vertical().id_salt("affected").max_height(132.).show(ui, |ui| {
        for row in target.affected() {
            let label = &row.label;
            let start = row.start.0;
            let end = row.end.0;
            if row.downstream {
                let Some(shift) = shift else {
                    ui.label(tlf!("Shift earlier {label} · [{start}, {end}) ticks", label, start, end));
                    continue;
                };
                let new_start = start - shift;
                let new_end = end - shift;
                ui.label(tlf!("Shift {label} · [{start}, {end}) → [{new_start}, {new_end}) ticks", label, start, end, new_start, new_end));
            } else {
                ui.label(tlf!("Trim {label} · [{start}, {end}) ticks", label, start, end));
            }
        }
    });
}
