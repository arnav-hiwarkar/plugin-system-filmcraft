//! Consent stays in the desktop dialog. No command takes a path or grant.
use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::{
    contract::Bind,
    dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id},
    patterns::form_dialogs::FormDialog,
};
use filmcraft_engine::picture_plugin::{Offer, PreviewTask, Review, Target};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError, channel},
    time::Duration,
};

const KEY: &str = "plugin.picture";
enum Action {
    Library,
    Package,
    Destination,
    Preview,
    Write,
}
#[derive(Default)]
struct Choices {
    browser: Option<super::plugin_library::Ticket>,
    picker: Option<(bool, Receiver<Picked>)>,
    description: String,
    offer: Option<Offer>,
    path: Option<PathBuf>,
    task: Option<PreviewTask<Review>>,
    ready: Option<(Review, egui::TextureHandle)>,
    action: Option<Action>,
}
struct Dialog {
    target: Target,
    choices: Choices,
    error: Option<String>,
    writing: bool,
}
pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    // A replacement and the next Snapshot command can share a control tick.
    super::plugin_library::sync_document(app);
    if app.synthetic_pass || app.picture_write.is_some() {
        return Err(tl!("Open QOI Snapshot in the editor after the current export finishes.").into());
    }
    let target = Target::capture(&app.session)?;
    super::plugin_library::begin(app, ctx);
    super::dialogs::host(ctx).with(|h| {
        h.open(Dialog { target, choices: Choices::default(), error: None, writing: false });
    });
    Ok(json!({"dialog":KEY}))
}

impl Dialog {
    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_width(460.0);
        ui.label(self.target.label());
        if self.writing {
            ui.label(tl!("Publishing… Cancel requests a stop. A published file will remain."));
            return;
        }
        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
        let c = &mut self.choices;
        if c.picker.is_some() {
            ui.label(tl!("Waiting for your file choice…"));
            return;
        }
        if c.task.is_some() {
            ui.label(tl!("Rendering one private frame…"));
            return;
        }
        if ui.button(tl!("Choose QOI package…")).clicked() {
            c.action = Some(Action::Package)
        }
        if ui.button(tl!("Browse local library…")).clicked() {
            c.action = Some(Action::Library)
        }
        if c.description.is_empty() {
            return;
        }
        ui.strong(c.description.as_str());
        if c.offer.is_some() {
            ui.label(tl!("Choose a new .qoi file in a private local folder under your home directory."));
            if ui.button(tl!("Choose new file…")).clicked() {
                c.action = Some(Action::Destination)
            }
            if let Some(path) = &c.path {
                ui.label(path.display().to_string());
                ui.label(tl!("Allow this package to read one full-resolution Program frame with captions. Preview creates no file."));
                if ui.button(tl!("Allow and preview this frame")).clicked() {
                    c.action = Some(Action::Preview)
                }
            }
        }
        if let Some((review, texture)) = &c.ready {
            let r = review.receipt();
            ui.add(egui::Image::from_texture(texture).max_size(egui::vec2(456.0, 220.0)).alt_text(tl!("Reviewed program frame")));
            ui.label(r.destination.display().to_string());
            ui.label(format!("{} × {} · sRGB RGBA8 · {} bytes", r.width, r.height, r.size));
            ui.label(format!("SHA-256  {}", r.sha256));
            ui.label(tl!("Write these bytes once. The project stays unchanged. Undo cannot remove the file."));
        }
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if self.writing {
            return Ok(());
        }
        self.target.check(&app.session)?;
        let c = &mut self.choices;
        if let Some(entry) = super::plugin_library::Ticket::take(&mut c.browser) {
            let offer = Offer::from_entry(&mut app.session, &self.target, &entry)?;
            c.description = offer.description();
            c.offer = Some(offer);
        }
        if let Some((review, _)) = &c.ready {
            review.check(&app.session)?
        }
        if let Some((dest, rx)) = &c.picker {
            let dest = *dest;
            let answer = match rx.try_recv() {
                Ok(v) => v,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(_) => Picked::Cancelled,
            };
            c.picker = None;
            ctx.request_repaint();
            match answer {
                Picked::Cancelled => return Ok(()),
                Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                Picked::Paths(mut paths) if paths.len() == 1 => {
                    let path = paths.remove(0);
                    if dest {
                        c.path = Some(path)
                    } else {
                        let offer = Offer::open(&mut app.session, &self.target, &path)?;
                        c.description = offer.description();
                        c.offer = Some(offer);
                    }
                }
                _ => return Err(tl!("Choose one local file.").into()),
            }
        }
        if let Some(result) = c.task.as_ref().and_then(PreviewTask::poll) {
            c.task = None;
            let review = result?;
            review.check(&app.session)?;
            let image = egui::ColorImage::from_rgba_unmultiplied(review.thumbnail_size(), review.pixels());
            c.ready = Some((review, ctx.load_texture(KEY, image, egui::TextureOptions::LINEAR)));
            ctx.request_repaint();
        }
        let Some(action) = c.action.take() else {
            return Ok(());
        };
        if app.synthetic_pass {
            return Err(tl!("Use the editor window to approve a snapshot.").into());
        }
        self.error = None;
        let wake = ctx.clone();
        ctx.request_repaint();
        match action {
            Action::Library => {
                *c = Choices::default();
                app.session.clear_plugin_review();
                c.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Snapshot));
            }
            Action::Package | Action::Destination => {
                let dest = matches!(action, Action::Destination);
                let request = if dest {
                    c.path = None;
                    PickRequest::save("plugin.picture.output")
                        .title(tl!("Choose new QOI file"))
                        .filter("QOI", &["qoi"])
                        .file_name("Frame.qoi".to_owned())
                        .suggested_extension("qoi")
                        .save_as(true)
                } else {
                    *c = Choices::default();
                    app.session.clear_plugin_review();
                    PickRequest::open(KEY).title(tl!("Choose QOI package")).filter(tl!("Craft plug-in"), &["craftplugin"])
                };
                let (tx, rx) = channel();
                app.pick(request, move |_, picked| {
                    let _ = tx.send(picked);
                    wake.request_repaint()
                })?;
                c.picker = Some((dest, rx));
            }
            Action::Preview => {
                if let (Some(offer), Some(path)) = (c.offer.take(), c.path.take()) {
                    c.task = Some(offer.preview(&app.session, &path, move || wake.request_repaint())?);
                }
            }
            Action::Write => {
                if let Some((review, _)) = c.ready.take() {
                    app.picture_write = Some(review.publish(&app.session, move || wake.request_repaint())?);
                    self.writing = true;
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
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable()
        }
        let mut ready = self.choices.ready.is_some();
        let can_write = ready;
        let result = FormDialog::new(tl!("QOI Snapshot"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Write new file"))
            .ok_enabled(can_write)
            .ok_reason(tl!("Preview a frame first."))
            .show(ui, |ui, _, value| {
                egui::ScrollArea::vertical().max_height(540.0).show(ui, |ui| self.body(ui));
                *value = self.choices.ready.is_some() && self.choices.action.is_none();
                *value
            });
        if synthetic {
            self.choices.action = None;
            return None;
        }
        if result.accepted.is_some() && ready {
            self.choices.action = Some(Action::Write);
            return None;
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if host.with(|h| h.take::<Dialog>()).is_some() {
        if let Some(job) = &app.picture_write {
            job.cancel()
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
    }
    if let Some(job) = &app.picture_write {
        if let Some(result) = job.poll(&app.session) {
            app.picture_write = None;
            if host.with(|h| h.get::<Dialog>().is_some()) {
                dismiss(ctx);
                app.session.clear_plugin_review();
            }
            app.ui.status = match result {
                Ok(r) => format!("Published {} · {} bytes · SHA-256 {}", r.destination.display(), r.size, r.sha256),
                Err(error) => error,
            };
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(16))
        }
        return;
    }
    host.with(|h| {
        if let Some(d) = h.get_mut::<Dialog>()
            && let Err(e) = d.update(app, ctx)
        {
            d.choices = Choices::default();
            app.session.clear_plugin_review();
            if d.error.as_ref() != Some(&e) {
                d.error = Some(e);
                ctx.request_repaint()
            }
        }
    });
}

pub(super) fn dismiss(ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|h| {
        h.cancel_by_id(ctx, dialog_id(KEY));
        let _ = h.take::<Dialog>();
    });
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::panels::{dialogs, plugin_library, save_prompts};
    use filmcraft_engine::{Session, library::Route};

    #[test]
    fn cancel_quit_keeps_snapshot_and_replacement_closes_it_and_its_browser() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut session = Session::default();
        session.execute("file.newSequence", json!({"width":128,"height":72,"fps":24})).unwrap();
        let mut app = FilmcraftApp::new(session, &ctx);
        let host = dialogs::host(&ctx);
        open(&mut app, &ctx).unwrap();
        assert!(save_prompts::intercept_quit(&mut app, &ctx));
        let prompt = app.save_prompt.as_ref().unwrap().id;
        host.with(|h| h.cancel_by_id(&ctx, prompt));
        save_prompts::pump(&mut app, &ctx);
        assert!(app.save_prompt.is_none() && !app.quit_confirmed);
        pump(&mut app, &ctx);
        assert!(host.with(|h| h.get::<Dialog>().is_some()));
        // Reopening immediately must not inherit the previous owner's Cancel.
        open(&mut app, &ctx).unwrap();
        pump(&mut app, &ctx);
        assert!(host.with(|h| h.get::<Dialog>().is_some()));
        let _ticket = plugin_library::Ticket::open(&mut app, Route::Snapshot);
        plugin_library::pump(&mut app, &ctx);
        assert!(host.with(|h| h.get::<plugin_library::Browser>().is_some()));
        app.pick(PickRequest::folder("plugin.library"), |_, _| panic!("retired picker answered")).unwrap();
        app.session.execute("file.newProject", json!({"force":true})).unwrap();
        plugin_library::sync_document(&mut app);
        assert!(!app.pending_pick());
        host.with(|h| {
            assert!(h.get::<Dialog>().is_none());
            assert!(h.get::<plugin_library::Browser>().is_none());
            assert!(h.take::<Dialog>().is_none());
        });
    }

    #[test]
    fn clean_quit_dismisses_snapshot_without_another_paint() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut session = Session::default();
        session.execute("file.newSequence", json!({"width":128,"height":72,"fps":24})).unwrap();
        session.saved_revision = session.revision;
        let mut app = FilmcraftApp::new(session, &ctx);
        open(&mut app, &ctx).unwrap();
        app.pick(PickRequest::save("export"), |_, _| {}).unwrap();
        assert!(!save_prompts::intercept_quit(&mut app, &ctx));
        assert!(app.pending_pick());
        assert!(dialogs::host(&ctx).with(|h| h.get::<Dialog>().is_none()));
    }
}
