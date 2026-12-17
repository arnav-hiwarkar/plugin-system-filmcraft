use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::wipe_plugin::{Consent, Job, Package, Preview, Target};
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
    Stop,
}

struct WipeDialog {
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
        if host.get::<WipeDialog>().is_none() {
            host.open(WipeDialog { target, browser: None, step: Step::Choose, action: None, error: None });
        }
    });
    Ok(json!({"dialog":"plugin.wipe"}))
}

impl WipeDialog {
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
            Step::Rendering(job) => {
                let done = job.completed();
                ui.label(tlf!("Preparing wipe · {done} of 3 frames", done));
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
                ui.label(tl!("Read both clips including six frames of each handle. Preview three frames of this track over black. Apply adds a centered 12-frame video transition."));
                if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(_, textures) => {
                ui.columns(3, |columns| {
                    for ((col, texture), percent) in columns.iter_mut().zip(textures.iter()).zip([25, 50, 75]) {
                        col.label(format!("{percent}%"));
                        col.add(
                            egui::Image::from_texture(texture).max_size(egui::vec2(col.available_width(), 150.0)).alt_text(tlf!("Wipe at {percent}%", percent)),
                        );
                    }
                });
                ui.label(tl!("Apply adds this 12-frame wipe in one undo step. Audio stays unchanged."));
            }
            Step::Choose => {
                ui.label(tl!("Choose a Wipe package for this edit."));
            }
        }
        if ui.button(tl!("Choose wipe package…")).clicked() {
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
                return Err(tl!("Review this wipe in the editor window.").into());
            }
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Transition));
                }
                Action::Choose => {
                    app.session.clear_plugin_review();
                    let request = PickRequest::open("plugin.wipe").title(tl!("Choose wipe package")).filter(tl!("Plug-in"), &["craftplugin"]);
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
                    let textures = preview
                        .samples()
                        .iter()
                        .map(|(size, rgba)| {
                            ctx.load_texture("wipe sample", egui::ColorImage::from_rgba_unmultiplied(*size, rgba), egui::TextureOptions::LINEAR)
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

impl StackDialog for WipeDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id("plugin.wipe")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.wipe")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Package Wipe"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Review the proposed wipe first."))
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
    if let Some(result) = host.with(|h| h.take::<WipeDialog>()) {
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply this wipe in the editor window.").to_owned()
            } else {
                match preview.apply(&mut app.session) {
                    Ok(()) => tl!("Added Package Wipe. Undo removes the transition.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<WipeDialog>()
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
        host.close_by_id(dialog_id("plugin.wipe"));
        let _ = host.take::<WipeDialog>();
    });
}
