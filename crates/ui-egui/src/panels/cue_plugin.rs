use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::cue_plugin::{BeatEdit, BeatReview, Consent, Package, Preview, PreviewTask, Target};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

enum Step {
    Choose,
    Picking(Receiver<Picked>, Option<Box<Consent>>),
    Review(Box<Consent>),
    Rendering(PreviewTask<Preview>),
    Ready(Box<Preview>),
    Stale,
}

enum Action {
    Choose,
    Browse,
    Source,
    Edit(BeatEdit),
    Allow,
    Stop,
}

struct CueDialog {
    target: Target,
    insert: u64,
    step: Step,
    browser: Option<super::plugin_library::Ticket>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session)?;
    super::dialogs::host(ctx).with(|host| {
        if host.get::<CueDialog>().is_none() {
            host.open(CueDialog { target, insert: 0, browser: None, step: Step::Choose, action: None, error: None });
        }
    });
    Ok(json!({"dialog":"plugin.cues"}))
}

fn beat_controls(ui: &mut egui::Ui, grid: &BeatReview, insert: &mut u64) -> Option<BeatEdit> {
    ui.label(grid.evidence());
    ui.label(tl!("Changing tempo or phase replaces all local edits. Samples count from clip start."));
    let mut edit = None;
    let mut bpm = grid.bpm();
    let mut anchor = grid.anchor();
    ui.horizontal(|ui| {
        let label = ui.label(tl!("BPM"));
        let tempo = ui.add(egui::DragValue::new(&mut bpm).speed(0.01).range(20.0..=480.0).fixed_decimals(6)).labelled_by(label.id);
        let label = ui.label(tl!("Phase anchor"));
        let phase = ui.add(egui::DragValue::new(&mut anchor).range(0..=grid.frames() - 1)).labelled_by(label.id);
        if tempo.changed() || phase.changed() {
            edit = Some(BeatEdit::Rebuild { bpm, anchor });
        }
    });
    ui.horizontal(|ui| {
        if ui.button(tl!("Half detected")).clicked() {
            edit = Some(BeatEdit::Half);
        }
        if ui.button(tl!("Double detected")).clicked() {
            edit = Some(BeatEdit::Double);
        }
        if ui.button(tl!("Reset grid")).clicked() {
            edit = Some(BeatEdit::Reset);
        }
    });
    ui.horizontal(|ui| {
        let label = ui.label(tl!("New sample"));
        ui.add(egui::DragValue::new(insert).range(0..=grid.frames() - 1)).labelled_by(label.id);
        if ui.button(tl!("Insert beat")).clicked() {
            edit = Some(BeatEdit::Insert(*insert));
        }
    });
    edit
}

impl CueDialog {
    fn ready(&self) -> bool {
        matches!(&self.step, Step::Ready(preview) if preview.problem().is_none()) && self.action.is_none() && self.error.is_none()
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(440.);
        ui.label(self.target.name());
        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
        match &self.step {
            Step::Stale => return,
            Step::Picking(..) => {
                ui.label(tl!("Choose one local file…"));
                return;
            }
            Step::Rendering(_) => {
                ui.label(tl!("Preparing timeline cues…"));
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
                if let Some(export) = consent.notes_export() {
                    let label = if export {
                        ui.label(tl!("Read sequence comments in this range. Apply creates a new file with their times, titles and bodies."));
                        tl!("Choose new review file…")
                    } else {
                        ui.label(tl!("Read one review file up to 1 MiB. Apply adds editable comments inside this range."));
                        tl!("Choose review file…")
                    };
                    ui.label(tl!("Choose a private local folder under your home directory."));
                    if ui.button(label).clicked() {
                        self.action = Some(Action::Source);
                    }
                } else if consent.captions() {
                    ui.label(tl!("Read one numbered UTF-8 SRT file up to 2 MiB. Apply adds a new subtitle track."));
                    if ui.button(tl!("Choose SRT file…")).clicked() {
                        self.action = Some(Action::Source);
                    }
                } else {
                    ui.label(tl!("Analyze the selected audio before effects and gain, up to ten minutes. Apply adds up to 1,024 sequence markers."));
                }
                if let Some(source) = consent.source() {
                    ui.label(source);
                    if ui.button(tl!("Allow once and preview")).clicked() {
                        self.action = Some(Action::Allow);
                    }
                }
            }
            Step::Ready(preview) => {
                let count = preview.rows().len();
                let receipt = preview.receipt();
                let export = receipt.is_some_and(|r| r.export);
                if export {
                    ui.strong(tlf!("Export {count} sequence comments", count));
                } else if preview.captions() {
                    ui.strong(tlf!("Add {count} captions on a new track", count));
                } else {
                    ui.strong(tlf!("Add {count} sequence markers", count));
                }
                if let Some(r) = receipt {
                    ui.label(&r.path);
                    ui.label(format!("{} B · SHA-256 {}", r.bytes, r.digest));
                }
                let beats = preview.beats();
                if let Some(grid) = beats {
                    if let Some(edit) = beat_controls(ui, grid, &mut self.insert) {
                        self.action = Some(Action::Edit(edit));
                    }
                }
                if let Some(problem) = preview.problem() {
                    ui.label(problem);
                }
                egui::ScrollArea::vertical().max_height(if beats.is_some() { 155. } else { 240. }).show(ui, |ui| {
                    for (i, row) in preview.rows().iter().enumerate() {
                        let start = row.start.seconds();
                        if let Some(grid) = beats {
                            ui.push_id(i, |ui| {
                                ui.horizontal(|ui| {
                                    let mut sample = grid.samples()[i];
                                    let label = ui.label(format!("{} · {start:.6} s", row.text));
                                    if ui.add(egui::DragValue::new(&mut sample).range(0..=grid.frames() - 1)).labelled_by(label.id).changed() {
                                        self.action = Some(Action::Edit(BeatEdit::Move(i, sample)));
                                    }
                                    if ui.button(tl!("Remove")).clicked() {
                                        self.action = Some(Action::Edit(BeatEdit::Remove(i)));
                                    }
                                })
                            });
                        } else if receipt.is_some() {
                            ui.label(format!("{start:.6} s · [{}..{}) · {}", row.start.0, (row.start + row.duration).0, row.text));
                            ui.label(&row.comment);
                        } else if preview.captions() {
                            ui.label(format!("{start:.3}–{:.3} s · {}", (row.start + row.duration).seconds(), row.text));
                        } else {
                            ui.label(format!("{start:.6} s · {}", row.text));
                        }
                    }
                });
                if export {
                    ui.label(tl!("Apply creates the listed file once. Export cannot be undone."));
                } else {
                    ui.label(tl!("Apply adds all listed cues in one undo step."));
                }
            }
            Step::Choose => {
                ui.label(tl!(
                    "Choose a review notes package for sequence comments, a caption package for SRT or a beat or transient package for selected audio."
                ));
            }
        }
        if ui.button(tl!("Choose cue package…")).clicked() {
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
                return Err(tl!("Review these cues in the editor window.").into());
            }
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Edit(edit) => {
                    if let Step::Ready(mut preview) = previous {
                        preview.check(&app.session)?;
                        self.error = preview.edit_beats(&app.session, edit).err();
                        self.step = Step::Ready(preview);
                    }
                }
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Cues));
                }
                Action::Choose | Action::Source => {
                    let (request, consent) = if matches!(action, Action::Source) {
                        let Step::Review(consent) = previous else {
                            return Ok(());
                        };
                        let request = match consent.notes_export() {
                            Some(true) => PickRequest::save("plugin.cues.export")
                                .title(tl!("Choose new review file"))
                                .filter(tl!("Review notes"), &["craftnotes", "json"])
                                .file_name("Review.craftnotes".to_owned())
                                .suggested_extension("craftnotes")
                                .save_as(true),
                            Some(false) => {
                                PickRequest::open("plugin.cues.import").title(tl!("Choose review file")).filter(tl!("Review notes"), &["craftnotes", "json"])
                            }
                            None => PickRequest::open("plugin.cues.srt").title(tl!("Choose subtitles")).filter(tl!("Subtitles"), &["srt"]),
                        };
                        (request, Some(consent))
                    } else {
                        app.session.clear_plugin_review();
                        (PickRequest::open("plugin.cues").title(tl!("Choose cue package")).filter(tl!("Plug-in"), &["craftplugin"]), None)
                    };
                    let (tx, rx) = channel();
                    let wake = ctx.clone();
                    app.pick(request, move |_, answer| {
                        let _ = tx.send(answer);
                        wake.request_repaint();
                    })?;
                    self.step = Step::Picking(rx, consent);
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
            Step::Picking(rx, prior) => {
                let answer = match rx.try_recv() {
                    Ok(p) => p,
                    Err(TryRecvError::Empty) => return Ok(()),
                    Err(TryRecvError::Disconnected) => Picked::Cancelled,
                };
                ctx.request_repaint();
                self.step = match (answer, prior.take()) {
                    (Picked::Paths(paths), Some(mut consent)) if paths.len() == 1 => {
                        if consent.notes_export().is_some() {
                            consent.choose_notes(&paths[0])?;
                        } else {
                            consent.choose_srt(&paths[0])?;
                        }
                        Step::Review(consent)
                    }
                    (Picked::Paths(paths), None) if paths.len() == 1 => Step::Review(Box::new(self.target.open(&mut app.session, Package::File(&paths[0]))?)),
                    (Picked::Cancelled, previous) => previous.map_or(Step::Choose, Step::Review),
                    (Picked::Failed(e) | Picked::Unavailable(e), _) => return Err(e),
                    _ => return Err(tl!("Choose one local file.").into()),
                };
            }
            Step::Rendering(task) => {
                if let Some(result) = task.poll() {
                    ctx.request_repaint();
                    let preview = result?;
                    preview.check(&app.session)?;
                    self.insert = 0;
                    self.step = Step::Ready(Box::new(preview));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl StackDialog for CueDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id("plugin.cues")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.cues")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Captions and Markers"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Review the proposed cues first."))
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
    if let Some(result) = host.with(|h| h.take::<CueDialog>()) {
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply these cues in the editor window.").to_owned()
            } else {
                let receipt = preview.receipt().map(|r| {
                    let count = r.count;
                    let action = if r.export { tlf!("Exported {count} comments", count) } else { tlf!("Imported {count} comments", count) };
                    format!("{action} · {} · {} B · SHA-256 {}", r.path, r.bytes, r.digest)
                });
                match preview.apply(&mut app.session) {
                    Ok(()) => receipt.unwrap_or_else(|| tl!("Added timeline cues. Undo removes the batch.").to_owned()),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<CueDialog>()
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
        host.cancel_by_id(ctx, dialog_id("plugin.cues"));
        let _ = host.take::<CueDialog>();
    });
}
