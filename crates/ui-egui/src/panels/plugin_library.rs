//! Only one native review owns the session. A child browser returns metadata to
//! its initiating dialog, which checks its target again before opening the entry.
use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::{
    audio_chain::Recovery,
    library::{Action, Entry, Host, Library, Route},
    library_panel,
};
use std::sync::{Arc, Mutex, Weak, mpsc::TryRecvError};

const KEY: &str = "plugin.library";

/// A native Save dialog can return either a settled filename or a single
/// path. Only a Save request can accept the former. This grants no write.
pub(super) fn local_file(answer: Picked, saving: bool) -> Result<Option<std::path::PathBuf>, String> {
    match answer {
        Picked::Saved { path, .. } if saving => Ok(Some(path)),
        Picked::Paths(mut paths) if paths.len() == 1 => Ok(paths.pop()),
        Picked::Cancelled => Ok(None),
        Picked::Failed(error) | Picked::Unavailable(error) => Err(error),
        _ => Err(tl!("Choose one local file.").into()),
    }
}

pub(super) fn begin(app: &mut FilmcraftApp, ctx: &egui::Context) {
    sync_document(app);
    app.session.clear_plugin_review();
    dismiss(app, ctx);
    app.plugin_window = Some((app.session.document_epoch, ctx.clone()));
}

/// Run outside the dialog host lock, before any owner can consume an answer.
/// A new review opened in the same pass gets its own epoch in begin().
pub(crate) fn sync_document(app: &mut FilmcraftApp) {
    app.forget_abandoned_pick();
    if let Some((_, ctx)) = app.plugin_window.take_if(|(epoch, _)| app.quit_confirmed || *epoch != app.session.document_epoch) {
        if app.quit_confirmed {
            app.session.clear_plugin_review();
        }
        dismiss(app, &ctx);
        super::delivery_plugin::forget_restore(&ctx);
        ctx.request_repaint();
    }
}

// Cancel synchronously and drain each typed answer. A deferred close
// needs another paint and can otherwise hit a newly opened dialog.
fn dismiss(app: &mut FilmcraftApp, ctx: &egui::Context) {
    // Publication lives outside the hosted dialog. Never poll it to dispose
    // of a stage: polling a current result can perform the final link.
    if let Some(job) = app.picture_write.take() {
        job.cancel();
    }
    // Session::begin_document already revoked the outgoing import. The new
    // document may have imported its own package before this UI pass.
    app.forget_plugin_pick(ctx);
    app.plugin_browser = None;
    super::dialogs::host(ctx).with(|host| {
        host.cancel_by_id(ctx, dialog_id(KEY));
        let _ = host.take::<Browser>();
    });
    super::command_forms::close_dialogue(app, ctx);
    super::audio_chain::dismiss(app, ctx);
    super::cue_plugin::dismiss(ctx);
    super::curves_plugin::dismiss(ctx);
    super::repair_plugin::dismiss(ctx);
    super::delivery_plugin::dismiss(ctx);
    super::loop_plugin::dismiss(ctx);
    super::wipe_plugin::dismiss(ctx);
    super::quiet_plugin::dismiss(app, ctx);
    super::card_plugin::dismiss(ctx);
    super::inspection_plugin::dismiss(ctx);
    super::grade_plugin::dismiss(ctx);
    super::picture_plugin::dismiss(ctx);
}

pub(crate) struct Browser {
    route: Route,
    library: Library,
    saved_audio: Option<filmcraft_engine::audio_chain::Saved>,
    owner: Weak<Mutex<Option<Entry>>>,
    choose: bool,
    picker: Option<crate::native_dialogs::PluginPick>,
    error: Option<String>,
}

// The owner dropping its ticket also cancels any outstanding folder answer.
pub(super) struct Ticket(Arc<Mutex<Option<Entry>>>);

impl Ticket {
    pub(super) fn open(app: &mut FilmcraftApp, route: Route) -> Self {
        let slot = Arc::new(Mutex::new(None));
        // The caller holds the dialog host lock. Open after all owners have pumped.
        app.plugin_browser =
            Some(Browser { saved_audio: None, route, library: Library::default(), owner: Arc::downgrade(&slot), choose: false, picker: None, error: None });
        Self(slot)
    }

    pub(super) fn audio(app: &mut FilmcraftApp, saved: Option<filmcraft_engine::audio_chain::Saved>) -> Self {
        let ticket = Self::open(app, Route::Audio);
        if let Some(browser) = &mut app.plugin_browser {
            browser.saved_audio = saved;
        }
        ticket
    }

    pub(super) fn take(ticket: &mut Option<Self>) -> Option<Entry> {
        let entry = ticket.as_ref()?.0.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        *ticket = None;
        Some(entry)
    }
}

impl StackDialog for Browser {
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
            ui.disable();
        }
        let mut close = false;
        let mut action = None;
        let result = FormDialog::new(tl!("Local plug-ins"), Bind::bound(&mut close)).alt_resets(false).ok_label(tl!("Close")).show(ui, |ui, _, _| {
            ui.set_width(448.0);
            if let Some(error) = &self.error {
                ui.label(error);
            }
            if self.picker.is_some() {
                ui.label(tl!("Choose a local folder…"));
            } else {
                action = library_panel!(ui, &mut self.library, Host::FilmCraft, &[self.route]);
                if let Some(saved) = &self.saved_audio
                    && !self.library.busy()
                    && let Some(report) = self.library.report()
                {
                    match saved.resolve(report) {
                        Recovery::Current(entry) if entry.panel_eligibility(Host::FilmCraft, &[Route::Audio]).is_ok() => {
                            if ui.button(tl!("Review exact match for saved Audio Chain")).clicked() {
                                action = Some(Action::Review(Box::new(entry.clone())));
                            }
                        }
                        Recovery::Conflict => {
                            ui.label(tl!("Multiple or conflicting copies found. Locate the original file directly."));
                        }
                        Recovery::Changed => {
                            ui.label(tl!("Package version or digest changed. Locate the original or review a replacement."));
                        }
                        Recovery::Missing => {
                            ui.label(tl!("Original package missing from this scan. Choose another folder or locate the file directly."));
                        }
                        _ => {
                            ui.label(tl!("Original package unavailable here. Locate the file directly."));
                        }
                    }
                }
            }
            true
        });
        if synthetic {
            return None;
        }
        if let Some(Action::Review(entry)) = action {
            if let Some(owner) = self.owner.upgrade() {
                *owner.lock().unwrap_or_else(|e| e.into_inner()) = Some(*entry);
                ui.ctx().request_repaint();
            }
            return Some(DialogResult::Ok(()));
        }
        self.choose = matches!(action, Some(Action::ChooseFolder));
        (result.accepted.is_some() || result.closed.is_some()).then_some(DialogResult::Cancel)
    }
}

impl Browser {
    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if std::mem::take(&mut self.choose) && !app.synthetic_pass {
            self.error = None;
            self.picker = Some(app.pick_plugin(ctx, PickRequest::folder(KEY).title(tl!("Choose a local plug-in folder")))?);
        }
        if let Some(rx) = &self.picker {
            let picked = match rx.try_recv() {
                Ok(picked) => picked,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => Picked::Cancelled,
            };
            self.picker = None;
            ctx.request_repaint();
            match picked {
                Picked::Paths(paths) if paths.len() == 1 => self.library.start(paths[0].clone())?,
                Picked::Cancelled => {}
                Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                _ => return Err(tl!("Choose one local folder.").into()),
            }
        }
        Ok(())
    }
}

pub(super) fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|host| {
        let _ = host.take::<Browser>();
        if let Some(browser) = app.plugin_browser.take() {
            host.cancel_by_id(ctx, dialog_id(KEY));
            let _ = host.take::<Browser>();
            host.open(browser);
            ctx.request_repaint();
        }
        if let Some(browser) = host.get_mut::<Browser>() {
            if browser.owner.upgrade().is_none() {
                host.cancel_by_id(ctx, dialog_id(KEY));
                let _ = host.take::<Browser>();
            } else if let Err(error) = browser.update(app, ctx) {
                browser.error = Some(error);
                ctx.request_repaint();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_engine::{Session, multicam::dialogue};

    #[test]
    fn accept_native_save_answers_only_for_output_choices() {
        for name in ["Frame.qoi", "Review.craftnotes", "preset.json"] {
            let path = std::path::PathBuf::from(name);
            let saved = Picked::Saved { path: path.clone(), file_type: Some(0) };
            assert!(local_file(saved.clone(), false).is_err());
            assert_eq!(local_file(saved, true).unwrap(), Some(path.clone()));
            for saving in [true, false] {
                assert_eq!(local_file(Picked::Paths(vec![path.clone()]), saving).unwrap(), Some(path.clone()));
                assert_eq!(local_file(Picked::Cancelled, saving).unwrap(), None);
                assert!(local_file(Picked::Paths(vec![path.clone(), path.clone()]), saving).is_err());
                assert!(local_file(Picked::Failed("Picker failed".into()), saving).is_err());
            }
        }
    }

    #[test]
    fn retiring_old_windows_preserves_import_in_replacement_document() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = FilmcraftApp::new(Session::default(), &ctx);
        begin(&mut app, &ctx);
        dialogue::import_bundled(&mut app.session).unwrap();
        app.session.execute("file.newProject", serde_json::json!({"force":true})).unwrap();
        assert!(app.session.plugin_review_status().is_none());
        dialogue::import_bundled(&mut app.session).unwrap();
        sync_document(&mut app);
        assert!(app.plugin_window.is_none());
        assert!(app.session.plugin_review_status().is_some());
        begin(&mut app, &ctx);
        assert!(app.session.plugin_review_status().is_none());
    }
}
