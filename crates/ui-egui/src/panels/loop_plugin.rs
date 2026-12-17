use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::loop_plugin::{Consent, Package, Preview, PreviewTask, Target};
use serde_json::{Value, json};
use std::sync::mpsc::TryRecvError;

const KEY: &str = "plugin.generateLoop";

enum Step {
    Choose,
    Picking(crate::native_dialogs::PluginPick),
    Review(Box<Consent>),
    Rendering(PreviewTask<Preview>),
    Ready(Box<Preview>, egui::TextureHandle),
    Stale,
}

enum Action {
    Choose,
    Browse,
    Allow,
    Seek,
    Stop,
}

struct LoopDialog {
    target: Target,
    step: Step,
    frame: u16,
    frames: u16,
    browser: Option<super::plugin_library::Ticket>,
    action: Option<Action>,
    error: Option<String>,
}

fn destination(app: &FilmcraftApp) -> filmcraft_project::BinId {
    if app.session.state.project_selection.is_empty()
        && let Some(id) = app.ui.project_panel.selected_bin
    {
        return filmcraft_project::BinId(id);
    }
    app.import_bin()
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session, destination(app))?;
    super::dialogs::host(ctx).with(|host| {
        host.open(LoopDialog { target, step: Step::Choose, frame: 0, frames: 0, browser: None, action: None, error: None });
    });
    Ok(json!({"dialog":KEY}))
}

impl LoopDialog {
    fn ready(&self) -> bool {
        matches!(&self.step, Step::Ready(preview, _) if preview.frame() == self.frame) && self.action.is_none()
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(480.);
        ui.strong(self.target.label());
        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
        if matches!(self.step, Step::Rendering(_) | Step::Ready(..)) {
            let changed = ui.add(egui::Slider::new(&mut self.frame, 0..=self.frames - 1).text(tl!("Loop frame"))).changed();
            if changed && matches!(self.step, Step::Ready(..)) {
                self.action = Some(Action::Seek);
                return;
            }
        }
        match &self.step {
            Step::Stale => return,
            Step::Picking(_) => {
                ui.label(tl!("Choose one local file…"));
                return;
            }
            Step::Rendering(_) => {
                ui.label(tl!("Preparing loop preview…"));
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
                let motion = consent.motion();
                let [w, h] = motion.period;
                let [x, y] = motion.travel;
                let frames = motion.frames;
                ui.label(tlf!("{frames} frames · {w} × {h} tile · travel ({x}, {y}) tiles", frames, w, h, x, y));
                ui.label(tl!("Preview privately. Add one silent item to the listed bin. Timeline clips stay unchanged."));
                if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(_, texture) => {
                let frame = self.frame;
                let mut size = texture.size_vec2();
                size.x *= self.target.pixel_aspect();
                ui.add(
                    egui::Image::from_texture((texture.id(), size))
                        .max_size(egui::vec2(ui.available_width(), 250.))
                        .alt_text(tlf!("Loop preview at frame {frame}", frame)),
                );
                ui.label(tl!("Add one generated item to this bin in one undo step."));
            }
            Step::Choose => {
                ui.label(tl!("Choose a loop package to review."));
            }
        }
        if ui.button(tl!("Choose loop package…")).clicked() {
            self.action = Some(Action::Choose);
        }
        if ui.button(tl!("Browse local plug-ins…")).clicked() {
            self.action = Some(Action::Browse);
        }
    }

    fn review(&self, app: &mut FilmcraftApp, package: Package<'_>) -> Result<Step, String> {
        Ok(Step::Review(Box::new(self.target.open(&mut app.session, package)?)))
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if matches!(self.step, Step::Stale) {
            return Ok(());
        }
        let bin = destination(app);
        if let Err(e) = self.target.check(&app.session, bin) {
            self.step = Step::Stale;
            self.action = None;
            return Err(e);
        }
        if let Some(entry) = super::plugin_library::Ticket::take(&mut self.browser) {
            self.step = self.review(app, Package::Library(&entry))?;
            ctx.request_repaint();
        }
        if let Some(action) = self.action.take() {
            if app.synthetic_pass {
                return Err(tl!("Review this loop in the editor window.").into());
            }
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            let wake = ctx.clone();
            match action {
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Generator));
                }
                Action::Choose => {
                    app.session.clear_plugin_review();
                    let request = PickRequest::open(KEY).title(tl!("Choose loop package")).filter(tl!("Plug-in"), &["craftplugin"]);
                    self.step = Step::Picking(app.pick_plugin(ctx, request)?);
                }
                Action::Allow => {
                    if let Step::Review(consent) = previous {
                        self.frame = 0;
                        self.frames = consent.motion().frames;
                        self.step = Step::Rendering(consent.preview(&app.session, move || wake.request_repaint())?);
                    }
                }
                Action::Seek => {
                    if let Step::Ready(preview, _) = previous {
                        self.step = Step::Rendering(preview.seek(&app.session, self.frame, move || wake.request_repaint())?);
                    }
                }
                Action::Stop => app.session.clear_plugin_review(),
            }
        }
        match &self.step {
            Step::Picking(rx) => {
                let answer = match rx.try_recv() {
                    Ok(p) => p,
                    Err(TryRecvError::Empty) => return Ok(()),
                    Err(TryRecvError::Disconnected) => Picked::Cancelled,
                };
                ctx.request_repaint();
                self.step = match answer {
                    Picked::Paths(paths) if paths.len() == 1 => self.review(app, Package::File(&paths[0]))?,
                    Picked::Cancelled => Step::Choose,
                    Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                    _ => return Err(tl!("Choose one local file.").into()),
                };
            }
            Step::Rendering(task) => {
                if let Some(result) = task.poll() {
                    ctx.request_repaint();
                    let preview = result?;
                    preview.check(&app.session, bin)?;
                    if self.frame != preview.frame() {
                        let wake = ctx.clone();
                        self.step = Step::Rendering(preview.seek(&app.session, self.frame, move || wake.request_repaint())?);
                    } else {
                        let (size, rgba) = preview.sample();
                        let texture = ctx.load_texture(KEY, egui::ColorImage::from_rgba_unmultiplied(size, rgba), egui::TextureOptions::LINEAR);
                        self.step = Step::Ready(Box::new(preview), texture);
                    }
                }
            }
            Step::Ready(preview, _) => preview.check(&app.session, bin)?,
            _ => {}
        }
        Ok(())
    }
}

impl StackDialog for LoopDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id(KEY)
    }
    fn key(&self) -> Option<&str> {
        Some(KEY)
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Generate Loop"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Add to Bin"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Preview the loop first."))
            .show(ui, |ui, _, value| {
                egui::ScrollArea::vertical().max_height(ui.available_height().min(520.0)).show(ui, |ui| self.body(ui));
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
    if let Some(result) = host.with(|h| h.take::<LoopDialog>()) {
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply this loop in the editor window.").to_owned()
            } else {
                let bin = destination(app);
                match preview.apply(&mut app.session, bin) {
                    Ok(_) => {
                        app.ui.project_panel.selected_bin = None;
                        tl!("Added the loop to the bin. Undo removes it.").to_owned()
                    }
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<LoopDialog>()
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
        host.cancel_by_id(ctx, dialog_id(KEY));
        let _ = host.take::<LoopDialog>();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framework::{HostServices, install_headless_with};
    use crate::panels::{dialogs, plugin_library};
    use craft::host::ScriptedFiles;
    use craft::window::system::NoWindows;
    use filmcraft_engine::Session;
    use std::sync::Arc;

    fn choosing() -> (egui::Context, FilmcraftApp, Arc<ScriptedFiles>) {
        let ctx = egui::Context::default();
        let files = Arc::new(ScriptedFiles::held());
        let services = HostServices { files: files.clone(), ..HostServices::headless() };
        install_headless_with(&ctx, Arc::new(NoWindows), services);
        let mut session = Session::default();
        session.execute("file.newSequence", json!({"width":320,"height":180,"fps":25,"video":1})).unwrap();
        let mut app = FilmcraftApp::new(session, &ctx);
        open(&mut app, &ctx).unwrap();
        dialogs::host(&ctx).with(|h| h.get_mut::<LoopDialog>().unwrap().action = Some(Action::Choose));
        pump(&mut app, &ctx);
        assert!(app.dialog_holds_input());
        (ctx, app, files)
    }

    #[test]
    fn cancelling_before_submission_leaves_the_next_project_picker_alone() {
        let (ctx, mut app, files) = choosing();
        dialogs::host(&ctx).with(|h| h.cancel_by_id(&ctx, dialog_id(KEY)));
        assert!(!app.dialog_holds_input());
        app.pick(PickRequest::save("project"), |app, _| app.status("answered")).unwrap();
        pump(&mut app, &ctx);
        plugin_library::sync_document(&mut app);
        app.poll_native_dialog(&ctx);
        assert_eq!(files.requests().len(), 1);
        assert_eq!(files.requests()[0].purpose, "project");
        assert!(files.answer(Picked::Cancelled).is_some());
        app.poll_native_dialog(&ctx);
        assert_eq!(app.ui.status, "answered");
    }

    #[test]
    fn stale_loop_target_releases_the_open_picker() {
        let (ctx, mut app, files) = choosing();
        app.poll_native_dialog(&ctx);
        assert_eq!(files.open(), 1);
        app.session.execute("file.newSequence", json!({"width":640,"height":360,"fps":25,"video":1})).unwrap();
        pump(&mut app, &ctx);
        plugin_library::sync_document(&mut app);
        assert!(!app.dialog_holds_input());
        assert_eq!(files.open(), 0);
    }

    #[test]
    fn cancelled_review_does_not_report_an_undelivered_picker_failure() {
        let (ctx, mut app, files) = choosing();
        app.poll_native_dialog(&ctx);
        assert!(files.answer(Picked::Failed("late failure".into())).is_some());
        dialogs::host(&ctx).with(|h| h.cancel_by_id(&ctx, dialog_id(KEY)));
        app.status("current");
        app.poll_native_dialog(&ctx);
        assert_eq!(app.ui.status, "current");
        assert!(!app.pending_pick());
    }
}
