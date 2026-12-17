//! Only one native review owns the session. A child browser returns metadata to
//! its initiating dialog, which checks its target again before opening the entry.
use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::{
    library::{Action, Entry, Host, Library, Route},
    library_panel,
};
use std::sync::{
    Arc, Mutex, Weak,
    mpsc::{Receiver, TryRecvError, channel},
};

const KEY: &str = "plugin.library";

pub(super) fn begin(app: &mut FilmcraftApp, ctx: &egui::Context) {
    app.session.clear_plugin_review();
    app.plugin_browser = None;
    super::dialogs::host(ctx).with(|host| {
        host.close_by_id(dialog_id(KEY));
        let _ = host.take::<Browser>();
    });
    super::command_forms::close_dialogue(app, ctx);
    super::audio_chain::dismiss(app, ctx);
    super::cue_plugin::dismiss(ctx);
    super::curves_plugin::dismiss(ctx);
    super::repair_plugin::dismiss(ctx);
    super::delivery_plugin::dismiss(ctx);
    super::wipe_plugin::dismiss(ctx);
    super::quiet_plugin::dismiss(app, ctx);
    super::card_plugin::dismiss(ctx);
    super::grade_plugin::dismiss(ctx);
    super::picture_plugin::dismiss(ctx);
}

pub(crate) struct Browser {
    route: Route,
    library: Library,
    owner: Weak<Mutex<Option<Entry>>>,
    choose: bool,
    picker: Option<Receiver<Picked>>,
    error: Option<String>,
}

// The owner dropping its ticket also cancels any outstanding folder answer.
pub(super) struct Ticket(Arc<Mutex<Option<Entry>>>);

impl Ticket {
    pub(super) fn open(app: &mut FilmcraftApp, route: Route) -> Self {
        let slot = Arc::new(Mutex::new(None));
        // The caller holds the dialog host lock. Open after all owners have pumped.
        app.plugin_browser = Some(Browser { route, library: Library::default(), owner: Arc::downgrade(&slot), choose: false, picker: None, error: None });
        Self(slot)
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
            }
            true
        });
        if synthetic {
            return None;
        }
        if let Some(Action::Review(entry)) = action {
            if let Some(owner) = self.owner.upgrade() {
                *owner.lock().unwrap_or_else(|e| e.into_inner()) = Some(entry);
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
            let (tx, rx) = channel();
            let wake = ctx.clone();
            app.pick(PickRequest::folder(KEY).title(tl!("Choose a local plug-in folder")), move |_, picked| {
                let _ = tx.send(picked);
                wake.request_repaint();
            })?;
            self.picker = Some(rx);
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
            host.close_by_id(dialog_id(KEY));
            host.open(browser);
            ctx.request_repaint();
        }
        if let Some(browser) = host.get_mut::<Browser>() {
            if browser.owner.upgrade().is_none() {
                host.close_by_id(dialog_id(KEY));
            } else if let Err(error) = browser.update(app, ctx) {
                browser.error = Some(error);
                ctx.request_repaint();
            }
        }
    });
}
