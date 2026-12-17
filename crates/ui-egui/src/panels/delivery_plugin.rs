use super::{
    export_mode::{CUSTOM, ExportUi, are_settings_locked},
    plugin_library::{self, Ticket},
};
use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::{
    delivery_plugin::{self, Consent, Edit, Package, Preview, Target},
    export::ExportSettings,
    library::Route,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    mpsc::{Receiver, TryRecvError, channel},
};

const KEY: &str = "plugin.delivery";
const STALE: &str = "Export settings changed or locked. Reopen Delivery Settings.";

#[derive(Clone)]
struct Fields {
    preset: String,
    settings: ExportSettings,
    range: String,
    start: f64,
    end: f64,
    marks: Option<(u64, Option<i64>, Option<i64>)>,
}

impl Fields {
    fn capture(ex: &ExportUi) -> Self {
        Self {
            preset: ex.preset.clone(),
            settings: ex.settings.clone(),
            range: ex.range.clone(),
            start: ex.custom_start,
            end: ex.custom_end,
            marks: ex.range_for,
        }
    }
    fn stamp(ex: &ExportUi) -> Value {
        json!([ex.preset, ex.settings, ex.range, ex.custom_start, ex.custom_end, ex.range_for])
    }
    fn write(self, ex: &mut ExportUi) {
        ex.preset = self.preset;
        ex.settings = self.settings;
        ex.range = self.range;
        ex.custom_start = self.start;
        ex.custom_end = self.end;
        ex.range_for = self.marks;
    }
    fn adopt(edit: Edit, marks: (u64, Option<i64>, Option<i64>)) -> Self {
        Self { preset: CUSTOM.into(), settings: edit.settings, range: "custom".into(), start: edit.start, end: edit.end, marks: Some(marks) }
    }
}

struct Restore {
    target: Target,
    before: Fields,
    applied: Value,
}

struct Scope {
    target: Target,
    stamp: Value,
}

impl Scope {
    fn check(&self, app: &FilmcraftApp) -> Result<(), String> {
        delivery_plugin::check(&app.session, &self.target)?;
        if are_settings_locked(app) || self.stamp != Fields::stamp(&app.ui.export) {
            return Err(STALE.into());
        }
        Ok(())
    }
}

enum Step {
    Choose,
    Picking(Receiver<Picked>),
    Review(Box<Consent>),
    Ready(Box<Preview>),
    Restore(Arc<Restore>),
    Stale,
}

enum Action {
    Choose,
    Browse,
    Allow,
    Restore,
}
struct Dialog {
    scope: Scope,
    step: Step,
    browser: Option<Ticket>,
    action: Option<Action>,
    error: Option<String>,
    undo: Option<Arc<Restore>>,
}

fn undo_key() -> egui::Id {
    egui::Id::new("plugin.delivery.undo")
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    if app.synthetic_pass || are_settings_locked(app) {
        return Err(tl!("Open Delivery Settings in the editor while export is idle.").into());
    }
    let target = Target::capture(&app.session)?;
    let stamp = Fields::stamp(&app.ui.export);
    let undo = ctx.data(|data| data.get_temp::<Arc<Restore>>(undo_key())).filter(|r| r.target == target && r.applied == stamp);
    plugin_library::begin(app, ctx);
    super::dialogs::host(ctx).with(|h| h.open(Dialog { scope: Scope { target, stamp }, step: Step::Choose, browser: None, action: None, error: None, undo }));
    Ok(json!({"dialog":KEY}))
}

impl Dialog {
    fn ready(&self) -> bool {
        matches!(self.step, Step::Ready(_) | Step::Restore(_)) && self.action.is_none()
    }
    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(448.);
        ui.strong(self.scope.target.name());
        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
        match &self.step {
            Step::Stale => return,
            Step::Picking(_) => {
                ui.label(tl!("Choose one local package…"));
                return;
            }
            Step::Choose => {
                ui.label(tl!("Review an MP4 delivery package for this sequence."));
                if self.undo.is_some() && ui.button(tl!("Review previous settings…")).clicked() {
                    self.action = Some(Action::Restore);
                }
            }
            Step::Review(c) => {
                let o = c.package();
                let [a, b, patch] = o.status.version;
                ui.strong(format!("{} · {} {a}.{b}.{patch}", o.tool.title, o.status.id));
                ui.label(o.status.digest.as_str());
                ui.label(o.tool.command.permission());
                ui.label(c.description());
                ui.label(tl!("Check the sequence range, output signal and encoder locally. No frames will be rendered."));
                if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(p) => {
                ui.label(p.summary());
                ui.label(tl!("Replace Export settings with native defaults for this plan. Scale to fit, square pixels, progressive, VBR one pass at 20,000 kb/s, AAC audio on, export effects and caption output off."));
                ui.label(tl!("Reopen Delivery Settings to restore the last edit before changing settings or sequence."));
            }
            Step::Restore(r) => {
                ui.label(tl!("Restore the previous Export settings and range."));
                let f = &r.before;
                ui.label(format!("{} · {:?} · {}", f.preset, f.settings.format, f.range));
                if f.range == "custom" {
                    ui.label(format!("{}–{} s", f.start, f.end));
                }
            }
        }
        ui.label(tl!("File name and folder stay unchanged. Choose a destination and use Export or Send to Queue separately."));
        if ui.button(tl!("Choose delivery package…")).clicked() {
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
        if let Err(e) = self.scope.check(app) {
            self.step = Step::Stale;
            return Err(e);
        }
        if app.synthetic_pass {
            self.action = None;
            return Ok(());
        }
        if let Some(entry) = Ticket::take(&mut self.browser) {
            self.step = Step::Review(Box::new(delivery_plugin::open(&mut app.session, &self.scope.target, Package::Library(&entry))?));
            ctx.request_repaint();
        }
        if let Some(action) = self.action.take() {
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let prior = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Allow => {
                    if let Step::Review(c) = prior {
                        self.step = Step::Ready(Box::new(c.preview(&app.session)?));
                    }
                }
                Action::Restore => {
                    if let Some(r) = self.undo.clone() {
                        self.step = Step::Restore(r)
                    }
                }
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(Ticket::open(app, Route::Delivery));
                }
                Action::Choose => {
                    app.session.clear_plugin_review();
                    let request = PickRequest::open(KEY).title(tl!("Choose delivery package")).filter(tl!("Plug-in"), &["craftplugin"]);
                    let (tx, rx) = channel();
                    let wake = ctx.clone();
                    app.pick(request, move |_, answer| {
                        let _ = tx.send(answer);
                        wake.request_repaint();
                    })?;
                    self.step = Step::Picking(rx);
                }
            }
        }
        if let Step::Picking(rx) = &self.step {
            let answer = match rx.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => Picked::Cancelled,
            };
            ctx.request_repaint();
            self.step = match answer {
                Picked::Paths(paths) if paths.len() == 1 => {
                    Step::Review(Box::new(delivery_plugin::open(&mut app.session, &self.scope.target, Package::File(&paths[0]))?))
                }
                Picked::Cancelled => Step::Choose,
                Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                _ => return Err(tl!("Choose one local package.").into()),
            }
        }
        Ok(())
    }
}

impl StackDialog for Dialog {
    type Result = (Target, Value, Step);
    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }
    fn key(&self) -> Option<&str> {
        Some(KEY)
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Self::Result>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable()
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Delivery Settings"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply settings"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Review settings first."))
            .show(ui, |ui, _, value| {
                self.body(ui);
                *value = self.ready();
                *value
            });
        if synthetic {
            self.action = None;
            return None;
        }
        if result.accepted.is_some() && self.ready() {
            return Some(DialogResult::Ok((self.scope.target.clone(), self.scope.stamp.take(), std::mem::replace(&mut self.step, Step::Choose))));
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

fn apply(app: &mut FilmcraftApp, ctx: &egui::Context, scope: Scope, step: Step) -> Result<String, String> {
    if app.synthetic_pass {
        return Err(tl!("Apply settings in the editor window.").into());
    }
    scope.check(app)?;
    match step {
        Step::Ready(p) => {
            let id = app.session.state.active_sequence.ok_or(STALE)?;
            let q = app.session.active_sequence().ok_or(STALE)?;
            let marks = (id.0, q.mark_in.map(|t| t.0), q.mark_out.map(|t| t.0));
            let ex = &mut app.ui.export;
            let before = Fields::capture(ex);
            Fields::adopt(p.finish(&app.session)?, marks).write(ex);
            let undo = Restore { target: scope.target, before, applied: Fields::stamp(ex) };
            ctx.data_mut(|data| data.insert_temp(undo_key(), Arc::new(undo)));
            Ok(tl!("Delivery settings applied. Check File Name and Location in Export before sending to the queue.").into())
        }
        Step::Restore(r) if r.target == scope.target && r.applied == scope.stamp => {
            r.before.clone().write(&mut app.ui.export);
            ctx.data_mut(|data| data.remove::<Arc<Restore>>(undo_key()));
            Ok(tl!("Previous export settings restored.").into())
        }
        _ => Err(STALE.into()),
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<Dialog>()) {
        if let DialogResult::Ok((target, stamp, step)) = result {
            app.ui.status = apply(app, ctx, Scope { target, stamp }, step).unwrap_or_else(|e| e);
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(d) = h.get_mut::<Dialog>()
            && let Err(e) = d.update(app, ctx)
        {
            app.session.clear_plugin_review();
            d.browser = None;
            d.action = None;
            if !matches!(d.step, Step::Stale) {
                d.step = Step::Choose
            }
            d.error = Some(e);
            ctx.request_repaint();
        }
    });
}

pub(super) fn forget_restore(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<Arc<Restore>>(undo_key()));
}

pub(super) fn dismiss(ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|h| {
        h.cancel_by_id(ctx, dialog_id(KEY));
        let _ = h.take::<Dialog>();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_reverts_only_the_applied_fields() {
        let mut ex = ExportUi::default();
        ex.file_name = "Chosen".into();
        ex.location = "Exports".into();
        ex.range = "inOut".into();
        let before = Fields::capture(&ex);
        let original = Fields::stamp(&ex);
        let edit = Edit { settings: ExportSettings { frame_size: Some((640, 360)), ..Default::default() }, start: 1., end: 2. };
        Fields::adopt(edit, (7, None, None)).write(&mut ex);
        let applied = Fields::stamp(&ex);
        assert_ne!(applied, original);
        assert_eq!(ex.range, "custom");
        assert_eq!(ex.range_for, Some((7, None, None)));
        assert_eq!(ex.file_name, "Chosen");
        assert_eq!(ex.location, "Exports");
        ex.file_name = "Another".into();
        assert_eq!(Fields::stamp(&ex), applied);
        ex.custom_end = 3.;
        assert_ne!(Fields::stamp(&ex), applied);
        before.write(&mut ex);
        assert_eq!(Fields::stamp(&ex), original);
        assert_eq!(ex.file_name, "Another");
    }
}
