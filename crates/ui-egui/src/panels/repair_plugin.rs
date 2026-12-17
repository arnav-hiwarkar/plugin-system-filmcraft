use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::repair_plugin::{Consent, Job, Package, Preview, Target};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

enum Step {
    Choose,
    Picking(Receiver<Picked>),
    Review(Box<Consent>),
    Rendering(Job),
    Ready(Box<Preview>, Vec<egui::TextureHandle>),
    Stale,
}

enum Action {
    Choose,
    Browse,
    Allow,
    Revise,
    Stop,
}

struct RepairDialog {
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
        if host.get::<RepairDialog>().is_none() {
            host.open(RepairDialog { target, browser: None, step: Step::Choose, action: None, error: None });
        }
    });
    Ok(json!({"dialog":"plugin.repair"}))
}

impl RepairDialog {
    fn ready(&self) -> bool {
        matches!(&self.step, Step::Ready(..)) && self.action.is_none()
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(480.);
        ui.strong(self.target.label());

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
                ui.label(tl!("Preparing before and after…"));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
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
                let mut frame = consent.frame();
                ui.add(egui::Slider::new(&mut frame, consent.range()).text(tl!("Preview source frame")));
                consent.scrub(frame);
                ui.label(format!("{} {}", tl!("Read source frames"), consent.reads()));
                if consent.is_flow() {
                    ui.label(tl!("Read current and next in this shot. Hold current at the last frame and detected cuts. Split at cuts first. Apply uses this pair throughout the clip during playback and export."));
                } else {
                    ui.label(tl!("Read the current, previous and next source frames of this shot only. First and last frames read just themselves and stay unchanged. Apply uses this window throughout the clip during playback and export."));
                }
                if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(preview, textures) => {
                ui.label(format!("{} {}", tl!("Preview source frame"), preview.frame()));
                if ui.button(tl!("Review another frame")).clicked() {
                    self.action = Some(Action::Revise);
                }
                ui.columns(2, |columns| {
                    for ((col, texture), name) in columns.iter_mut().zip(textures.iter()).zip([tl!("Before"), tl!("After")]) {
                        col.label(name);
                        col.add(egui::Image::from_texture(texture).max_size(egui::vec2(col.available_width(), 180.0)).alt_text(name));
                    }
                });
                ui.label(tl!("Source over black before Motion and Opacity. Apply repairs the whole clip in one undo step. Audio stays unchanged."));
            }
            Step::Choose => {
                ui.label(tl!("Choose a Temporal Repair package for this edit."));
            }
        }
        if ui.button(tl!("Choose repair package…")).clicked() {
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
                return Err(tl!("Review this repair in the editor window.").into());
            }
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Repair));
                }
                Action::Choose => {
                    app.session.clear_plugin_review();
                    let request = PickRequest::open("plugin.repair").title(tl!("Choose repair package")).filter(tl!("Plug-in"), &["craftplugin"]);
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
                Action::Revise => {
                    if let Step::Ready(preview, _) = previous {
                        self.step = Step::Review(Box::new(preview.revise()));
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
                    let textures = preview
                        .samples()
                        .iter()
                        .map(|(size, rgba)| {
                            ctx.load_texture("repair sample", egui::ColorImage::from_rgba_unmultiplied(*size, rgba), egui::TextureOptions::LINEAR)
                        })
                        .collect();
                    self.step = Step::Ready(Box::new(preview), textures);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl StackDialog for RepairDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id("plugin.repair")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.repair")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Temporal Repair"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Review the proposed repair first."))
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
            && let Step::Ready(preview, _) = std::mem::replace(&mut self.step, Step::Choose)
        {
            return Some(DialogResult::Ok(*preview));
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<RepairDialog>()) {
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply this repair in the editor window.").to_owned()
            } else {
                match preview.apply(&mut app.session) {
                    Ok(()) => tl!("Added Temporal Repair. Undo removes the effect.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<RepairDialog>()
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
        host.cancel_by_id(ctx, dialog_id("plugin.repair"));
        let _ = host.take::<RepairDialog>();
    });
}
