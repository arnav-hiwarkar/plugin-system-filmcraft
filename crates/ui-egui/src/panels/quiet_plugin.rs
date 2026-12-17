use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::quiet_plugin::{Audition, Consent, Package, Preview, PreviewTask, Target};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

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
    Listen(usize, bool),
    Silence,
}

struct QuietDialog {
    target: Target,
    listening: Option<Listening>,
    cached: Option<(usize, Arc<Audition>)>,
    step: Step,
    browser: Option<super::plugin_library::Ticket>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture_for_review(&app.session)?;
    super::dialogs::host(ctx).with(|host| {
        if host.get::<QuietDialog>().is_none() {
            host.open(QuietDialog { target, listening: None, cached: None, browser: None, step: Step::Choose, action: None, error: None });
        }
    });
    Ok(json!({"dialog":"plugin.quiet"}))
}

impl QuietDialog {
    fn ready(&self) -> bool {
        matches!(&self.step, Step::Ready(p) if p.shift().0 > 0 && p.captions_reviewed() && p.marker_check().is_ok())
            && self.action.is_none()
            && self.listening.is_none()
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
                if let Some(prefix) = consent.marker_prefix() {
                    ui.label(tlf!("Cut Notes · prefix “{prefix}”. Only checked joins get sequence comments. Existing markers move only if checked.", prefix));
                }
                ui.label(consent.source());
                ui.label(tl!("Read original audio before effects and gain. Apply trims the linked pair and moves every listed later clip earlier by the same amount. Quiet speech may be cut."));
                affected(ui, &self.target, None);
                ui.label(tl!("Audition reads only this same source range. Review caption timing separately before applying."));
                captions(ui, &self.target, None);
                if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(preview) => {
                ui.label(tl!("Checked ranges will be removed from both tracks. Sequence frames and ticks exclude the end point."));
                egui::ScrollArea::vertical().id_salt("cuts").max_height(165.).show(ui, |ui| {
                    for (index, (range, include)) in preview.rows().enumerate() {
                        if ui.checkbox(include, self.target.range_label(range.start, range.end)).changed() {
                            self.action = Some(Action::Silence);
                        }
                        if *include {
                            ui.push_id(index, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.button(tl!("Play original")).clicked() {
                                        self.action = Some(Action::Listen(index, false));
                                    }
                                    if ui.button(tl!("Play cut")).clicked() {
                                        self.action = Some(Action::Listen(index, true));
                                    }
                                })
                            });
                        }
                    }
                });
                if let Some(listening) = &self.listening {
                    let (index, cut) = match listening {
                        Listening::Loading(index, cut, _) | Listening::Playing(index, cut, _, _) => (*index + 1, *cut),
                    };
                    let mode = if cut { tl!("Cut") } else { tl!("Original") };
                    ui.label(tlf!("Audition {index} · {mode}", index, mode));
                    if ui.button(tl!("Stop audition")).clicked() {
                        self.action = Some(Action::Silence);
                    }
                }
                markers(ui, preview);
                captions(ui, &self.target, Some(preview));
                let shift = preview.shift().0;
                ui.strong(tlf!("Remove {shift} ticks in one undo step", shift));
                affected(ui, &self.target, Some(shift));
            }
            Step::Choose => {
                ui.label(tl!("Choose a Quiet edits or Cut Notes package for the selected linked picture and audio clips."));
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
        if self.cached.as_ref().is_some_and(|(_, a)| a.cancelled()) {
            return Err(tl!("Audio approval expired. Reopen Shorten Pauses.").into());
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
            self.listening = None;
            stop_output(app, ctx);
            match action {
                Action::Listen(index, cut) => {
                    let Step::Ready(p) = &self.step else {
                        return Ok(());
                    };
                    p.check(&app.session)?;
                    let answer = self.listen(app, ctx, index, cut);
                    if let Err(error) = answer {
                        self.error = Some(error);
                    }
                    return Ok(());
                }
                Action::Silence => {
                    self.cached = None;
                    return Ok(());
                }
                _ => self.cached = None,
            }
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
                Action::Listen(..) | Action::Silence => return Ok(()),
                Action::Stop => app.session.clear_plugin_review(),
            }
        }
        match &mut self.step {
            Step::Ready(p) if self.listening.is_some() => {
                p.check(&app.session)?;
                if let Err(error) = self.poll_audio(app, ctx) {
                    self.listening = None;
                    self.cached = None;
                    stop_output(app, ctx);
                    self.error = Some(error);
                    ctx.request_repaint();
                }
            }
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
            .ok_reason(tl!("Stop audition, resolve marker conflicts and review cuts and affected caption tracks."))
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
        stop_output(app, ctx);
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply these edits in the editor window.").to_owned()
            } else {
                match preview.apply(&mut app.session) {
                    Ok(()) => tl!("Shortened pauses. Undo restores clips and captions.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        let Some(dialog) = h.get_mut::<QuietDialog>() else {
            stop_output(app, ctx);
            return;
        };
        if let Err(e) = dialog.update(app, ctx) {
            app.session.clear_plugin_review();
            stop_output(app, ctx);
            dialog.listening = None;
            dialog.cached = None;
            dialog.browser = None;
            if !matches!(dialog.step, Step::Stale) {
                dialog.step = Step::Choose;
            }
            dialog.error = Some(e);
            ctx.request_repaint();
        }
    });
}

pub(super) fn dismiss(app: &mut FilmcraftApp, ctx: &egui::Context) {
    stop_output(app, ctx);
    super::dialogs::host(ctx).with(|host| {
        host.cancel_by_id(ctx, dialog_id("plugin.quiet"));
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

fn markers(ui: &mut egui::Ui, preview: &mut Preview) {
    let Some(rows) = preview.marker_rows() else {
        return;
    };
    ui.strong(tl!("Sequence markers · optional"));
    ui.label(tl!("Changing cuts clears marker choices. Moves preserve duration. Unchecked markers stay in place."));
    egui::ScrollArea::vertical().id_salt("quiet-markers").max_height(128.).show(ui, |ui| {
        for (edit, checked) in rows {
            let name = &edit.name;
            let (a, b, to) = (edit.start.0, edit.end.0, edit.to.0);
            let label = if let Some(id) = edit.existing {
                let id = id.0;
                let duration = b.saturating_sub(a);
                tlf!("Move #{id} “{name}” · {a} → {to} ticks · duration {duration} ticks", id, name, a, to, duration)
            } else {
                tlf!("Add “{name}” at tick {to} · remove [{a}, {b}) ticks", name, to, a, b)
            };
            ui.checkbox(checked, label);
        }
    });
    if let Err(error) = preview.marker_check() {
        ui.label(error);
    }
}

fn captions(ui: &mut egui::Ui, target: &Target, mut preview: Option<&mut Preview>) {
    if target.captions().is_empty() {
        return;
    }
    ui.strong(tl!("Caption tracks"));
    let ripple = preview.as_ref().map(|p| p.ripple());
    egui::ScrollArea::vertical().id_salt("quiet-captions").max_height(148.).show(ui, |ui| {
        for lane in target.captions() {
            ui.push_id(lane.id.0, |ui| {
                let name = &lane.name;
                let id = lane.id.0;
                let count = lane.count();
                ui.strong(tlf!("{name} #{id} · {count} cues after selection start or overlapping", name, id, count));
                if !lane.editable() {
                    ui.label(if lane.locked { tl!("Locked · unchanged") } else { tl!("Sync lock off · unchanged") });
                    if let Some(ripple) = &ripple {
                        let crossings = ripple.changes(lane).filter(|c| c.crosses()).count();
                        if crossings > 0 {
                            ui.label(tlf!("{crossings} cues cross cuts and will stay at their original times", crossings));
                        }
                    }
                    return;
                }
                let (Some(p), Some(ripple)) = (preview.as_deref_mut(), ripple.as_ref()) else {
                    ui.label(tl!("Sync lock on · choose whether to remap after detection"));
                    return;
                };
                if ripple.changes(lane).next().is_none() {
                    ui.label(tl!("No timing changes"));
                    return;
                }
                for change in ripple.changes(lane) {
                    let cue = change.id.0;
                    let (a, b) = (change.start.0, change.end.0);
                    let (start, end) = change.to;
                    let (x, y) = (start.0, end.0);
                    let kind = if x == y {
                        tl!("Crosses cut · delete")
                    } else if change.crosses() {
                        tl!("Crosses cut · shorten")
                    } else {
                        tl!("Shift")
                    };
                    ui.label(tlf!("{kind} #{cue} · [{a}, {b}) → [{x}, {y}) ticks", kind, cue, a, b, x, y));
                }
                let choice = p.decision(lane.id);
                ui.label(tl!("Keeping original times may put captions out of sync."));
                for (remap, label) in [(false, tl!("Keep original times")), (true, tl!("Accept listed caption edits"))] {
                    if ui.radio(choice == Some(remap), label).clicked()
                        && let Err(e) = p.review_captions(lane.id, remap)
                    {
                        ui.label(e);
                    }
                }
            });
        }
    });
}

enum Listening {
    Loading(usize, bool, PreviewTask<Audition>),
    Playing(usize, bool, Arc<AtomicBool>, f64),
}

// Only stop a stream whose callback still holds our token. A transport
// replacing it drops the token and owns its own output from then on.
fn output_id() -> egui::Id {
    egui::Id::new("quiet-output")
}
fn stop_output(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let owner = ctx.data_mut(|d| {
        let token = d.get_temp::<Weak<()>>(output_id());
        d.remove::<Weak<()>>(output_id());
        token
    });
    if owner.and_then(|w| w.upgrade()).is_some()
        && let Some(out) = app.audio.as_mut()
    {
        out.stop();
    }
}

impl QuietDialog {
    fn listen(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, index: usize, cut: bool) -> Result<(), String> {
        if app.transport_running() || app.playback.tts_preview || app.synthetic_pass {
            return Err(tl!("Stop playback or recording before auditioning.").into());
        }
        let out = app.audio.as_ref().ok_or(tl!("Audio output is unavailable."))?;
        let rate = out.sample_rate();
        if out.channels() == 0 {
            return Err(tl!("Audio output has no channels.").into());
        }
        let Some((_, pcm)) = self.cached.as_ref().filter(|(i, a)| *i == index && a.rate == rate && !a.cancelled()) else {
            self.cached = None;
            let Step::Ready(p) = &self.step else {
                return Ok(());
            };
            let wake = ctx.clone();
            self.listening = Some(Listening::Loading(index, cut, p.audition(&app.session, index, rate, move || wake.request_repaint())?));
            return Ok(());
        };
        let duration = if cut { pcm.shortened[0].len() } else { pcm.original[0].len() } as f64 / f64::from(rate);
        let weak = Arc::downgrade(pcm);
        let prefs = &app.session.prefs.audio_hardware;
        let map = [prefs.map_left, prefs.map_right];
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let mut cursor = 0usize;
        app.release_scrub_output();
        let out = app.audio.as_mut().ok_or(tl!("Audio output is unavailable."))?;
        let started = out.start(Box::new(move |buf, ch| {
            let _lease = &owner;
            buf.fill(0.);
            let Some(audio) = weak.upgrade().filter(|a| !a.cancelled()) else {
                finished.store(true, Ordering::Release);
                return;
            };
            let [l, r] = if cut { &audio.shortened } else { &audio.original };
            if cursor >= l.len() || ch == 0 {
                finished.store(true, Ordering::Release);
                return;
            }
            filmcraft_engine::settings::map_output(&l[cursor..], &r[cursor..], buf, ch, map);
            cursor += (buf.len() / ch).min(l.len() - cursor);
        }));
        match started {
            Ok(actual) if actual == rate => {}
            other => {
                out.stop();
                return Err(other.err().unwrap_or_else(|| tl!("Audio output rate changed. Try again.").to_owned()));
            }
        }
        ctx.data_mut(|d| d.insert_temp(output_id(), token));
        self.listening = Some(Listening::Playing(index, cut, done, app.now() + duration + 2.0));
        ctx.request_repaint();
        Ok(())
    }

    fn poll_audio(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if app.transport_running() || app.playback.tts_preview {
            return Err(tl!("Playback interrupted audition.").into());
        }
        match &self.listening {
            Some(Listening::Loading(index, cut, task)) => {
                if let Some(result) = task.poll() {
                    let (index, cut) = (*index, *cut);
                    self.cached = Some((index, Arc::new(result?)));
                    self.listening = None;
                    self.listen(app, ctx, index, cut)?;
                }
            }
            Some(Listening::Playing(_, _, done, deadline)) => {
                if done.load(Ordering::Acquire) {
                    stop_output(app, ctx);
                    self.listening = None;
                    ctx.request_repaint();
                } else if app.now() > *deadline {
                    return Err(tl!("Audio output stopped responding.").into());
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(40));
                }
            }
            None => {}
        }
        Ok(())
    }
}
