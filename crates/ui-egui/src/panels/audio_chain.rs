use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::audio_chain::{Consent, Package, Preview, PreviewTask, Target};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

enum Step {
    Choose,
    Picking(Receiver<Picked>),
    Review(Consent),
    Rendering(PreviewTask<Preview>, Consent),
    Ready(Box<Preview>, Consent),
    Removed,
    Stale,
}

enum Action {
    Remove,
    Listen(bool),
    Silence,
    Choose,
    Browse,
    Adjust,
    Allow,
    Stop,
}

struct AudioDialog {
    listening: Option<(Arc<AtomicBool>, f64)>,
    target: Target,
    editing: bool,
    step: Step,
    wet: u8,
    browser: Option<super::plugin_library::Ticket>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session)?;
    super::dialogs::host(ctx).with(|host| {
        if host.get::<AudioDialog>().is_none() {
            host.open(AudioDialog {
                listening: None,
                editing: matches!(target.saved(), Ok(Some(_))),
                target,
                wet: 100,
                browser: None,
                step: Step::Choose,
                action: None,
                error: None,
            });
        }
    });
    Ok(json!({"dialog":"plugin.audioChain"}))
}

fn waveform(ui: &mut egui::Ui, label: &str, peaks: &[f32], scale: f32) {
    let peak = peaks.iter().copied().fold(0.0f32, f32::max);
    ui.label(format!("{label} · {peak:.3}"));
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.), egui::Sense::hover());
    let width = rect.width() / peaks.len().max(1) as f32;
    let stroke = egui::Stroke::new(width.max(1.), ui.visuals().text_color());
    for (i, value) in peaks.iter().enumerate() {
        let x = rect.left() + width * (i as f32 + 0.5);
        let half = rect.height() * 0.5 * (value / scale);
        ui.painter().vline(x, rect.center().y - half..=rect.center().y + half, stroke);
    }
}

impl AudioDialog {
    fn ready(&self) -> bool {
        matches!(self.step, Step::Ready(..)) && self.action.is_none() && self.listening.is_none()
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(440.);
        ui.label(self.target.label());
        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
        match &self.step {
            Step::Stale | Step::Removed => return,
            Step::Picking(_) => {
                ui.label(tl!("Choose one audio package or JSON file."));
                return;
            }
            Step::Rendering(..) => {
                ui.label(tl!("Reading the selected clip privately…"));
                if ui.button(tl!("Stop preview")).clicked() {
                    self.action = Some(Action::Stop);
                }
                return;
            }
            Step::Review(consent) => {
                if let Some(wet) = consent.saved_wet() {
                    ui.label(tlf!("Editing saved Audio Chain · Wet {wet}%", wet));
                }
                if let Some(offer) = consent.package() {
                    let [a, b, c] = offer.status.version;
                    ui.strong(format!("{} · {} {a}.{b}.{c}", offer.tool.title, offer.status.id));
                    ui.label(offer.status.digest.as_str());
                    ui.label(offer.tool.command.permission());
                }
                egui::ScrollArea::vertical().max_height(160.).show(ui, |ui| {
                    for stage in consent.stages() {
                        ui.label(stage);
                    }
                });
                ui.add(egui::Slider::new(&mut self.wet, 0..=100).suffix("%").text(tl!("Wet")));
                if ui.add_enabled(self.wet != 100, egui::Button::new(tl!("Reset Wet to 100%"))).clicked() {
                    self.wet = 100;
                }
                if consent.is_spectrum() {
                    ui.label(tl!(
                        "Read this entire clip privately for spectrum analysis and listening. Apply replaces its audio chain once. No media file is written."
                    ));
                } else {
                    ui.label(tl!("Read the first two seconds or less for private waveforms and listening. Apply replaces the chain on the entire clip. No media file is written."));
                }
                if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(preview, consent) => {
                let wet = self.wet;
                ui.label(tlf!("Wet · {wet}%", wet));
                let seconds = format!("{:.2}", preview.seconds);
                if consent.is_spectrum() {
                    ui.label(tlf!("Entire clip · {seconds} s before effects and gain", seconds));
                } else {
                    ui.label(tlf!("First {seconds} s · linear peaks before clip effects and gain", seconds));
                }
                if self.listening.is_some() {
                    if ui.button(tl!("Stop audition")).clicked() {
                        self.action = Some(Action::Silence);
                    }
                    return;
                }
                ui.horizontal(|ui| {
                    if ui.button(tl!("Listen to source")).clicked() {
                        self.action = Some(Action::Listen(false));
                    }
                    if ui.button(tl!("Listen to mix")).clicked() {
                        self.action = Some(Action::Listen(true));
                    }
                });
                let scale = preview.before.iter().chain(&preview.after).copied().fold(1.0f32, f32::max);
                waveform(ui, tl!("Source"), &preview.before, scale);
                waveform(ui, tl!("With chain"), &preview.after, scale);
                ui.label(tl!("Apply replaces any audio chain on this entire clip for playback and export."));
                if ui.button(tl!("Adjust mix…")).clicked() {
                    self.action = Some(Action::Adjust);
                }
            }
            Step::Choose => {
                match self.target.saved() {
                    Ok(Some(saved)) => {
                        ui.strong(tl!("Saved Audio Chain"));
                        ui.label(saved.label());
                        ui.label(tl!("The saved sound works without the package. Choose the original package to edit Wet."));
                        ui.checkbox(&mut self.editing, tl!("Require the original package and restore saved Wet"));
                        if !self.editing {
                            ui.label(tl!("Reviewing a replacement. Wet starts at 100%."));
                        }
                    }
                    Ok(None) if self.target.has_chain() => {
                        ui.label(tl!("Native chain without package information. Choose a replacement to change it."));
                    }
                    Ok(None) => {
                        ui.label(tl!("Choose a local audio chain. Only built-in processing stages are accepted."));
                    }
                    Err(reason) => {
                        ui.label(reason);
                        if !self.target.has_chain() {
                            return;
                        }
                    }
                }
                if self.target.has_chain() && ui.button(tl!("Remove Audio Chain and close")).clicked() {
                    self.action = Some(Action::Remove);
                }
            }
        }
        let choose = if self.editing { tl!("Locate original audio package…") } else { tl!("Choose audio package or JSON…") };
        if ui.button(choose).clicked() {
            self.action = Some(Action::Choose);
        }
        if ui.button(tl!("Browse local plug-ins…")).clicked() {
            self.action = Some(Action::Browse);
        }
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if matches!(self.step, Step::Stale | Step::Removed) {
            return Ok(());
        }
        if let Err(e) = self.target.check(&app.session) {
            self.step = Step::Stale;
            self.action = None;
            return Err(e);
        }
        if let Some((done, deadline)) = &self.listening {
            if let Step::Ready(preview, _) = &self.step {
                preview.check(&app.session)?;
            }
            if done.load(Ordering::Acquire) || app.now() > *deadline || app.transport_running() || app.playback.tts_preview {
                stop_output(app, ctx);
                self.listening = None;
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(40));
            }
        }
        if let Some(entry) = super::plugin_library::Ticket::take(&mut self.browser) {
            let consent =
                if self.editing { self.target.edit(&mut app.session, Package::Library(&entry))? } else { self.target.from_entry(&mut app.session, &entry)? };
            self.wet = consent.saved_wet().unwrap_or(100);
            self.step = Step::Review(consent);
            ctx.request_repaint();
        }
        if let Some(action) = self.action.take() {
            if app.synthetic_pass {
                return Err(tl!("Review this chain in the editor window.").into());
            }
            self.error = None;
            ctx.request_repaint();
            if let Action::Listen(processed) = action {
                if let Step::Ready(preview, _) = &self.step {
                    let audio = preview.audition(&app.session)?;
                    match listen(app, ctx, audio, preview.seconds, processed) {
                        Ok(state) => self.listening = Some(state),
                        Err(error) => self.error = Some(error),
                    }
                }
                return Ok(());
            }
            if matches!(action, Action::Silence) {
                stop_output(app, ctx);
                self.listening = None;
                return Ok(());
            }
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Listen(_) | Action::Silence => {}
                Action::Remove => {
                    self.target.remove(&mut app.session)?;
                    self.step = Step::Removed;
                    app.ui.status = tl!("Removed Audio Chain. Undo restores the saved sound.").to_owned();
                }
                Action::Adjust => {
                    if let Step::Ready(_, consent) = previous {
                        self.step = Step::Review(consent);
                    }
                }
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.wet = 100;
                    let saved = if self.editing { self.target.saved()? } else { None };
                    self.browser = Some(super::plugin_library::Ticket::audio(app, saved));
                }
                Action::Choose => {
                    self.browser = None;
                    app.session.clear_plugin_review();
                    self.wet = 100;
                    let (tx, rx) = channel();
                    let wake = ctx.clone();
                    let extensions: &[&str] = if self.editing { &["craftplugin"] } else { &["craftplugin", "json"] };
                    app.pick(PickRequest::open("plugin.audioChain").title(tl!("Audio Chain")).filter(tl!("Audio chain"), extensions), move |_, answer| {
                        let _ = tx.send(answer);
                        wake.request_repaint();
                    })?;
                    self.step = Step::Picking(rx);
                }
                Action::Allow => {
                    if let Step::Review(consent) = previous {
                        let wake = ctx.clone();
                        self.step = Step::Rendering(consent.clone().preview_mix(&app.session, self.wet, move || wake.request_repaint())?, consent);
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
                self.step = Step::Choose;
                ctx.request_repaint();
                match answer {
                    Picked::Paths(paths) if paths.len() == 1 => {
                        let consent = if self.editing {
                            self.target.edit(&mut app.session, Package::File(&paths[0]))?
                        } else {
                            self.target.choose(&mut app.session, &paths[0])?
                        };
                        self.wet = consent.saved_wet().unwrap_or(100);
                        self.step = Step::Review(consent);
                    }
                    Picked::Cancelled => {}
                    Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                    _ => return Err(tl!("Choose one local audio chain.").into()),
                }
            }
            Step::Rendering(task, consent) => {
                if let Some(result) = task.poll() {
                    let consent = consent.clone();
                    self.step = Step::Choose;
                    ctx.request_repaint();
                    let preview = result?;
                    preview.check(&app.session)?;
                    self.step = Step::Ready(Box::new(preview), consent);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl StackDialog for AudioDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id("plugin.audioChain")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.audioChain")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        if matches!(self.step, Step::Removed) && !synthetic {
            return Some(DialogResult::Cancel);
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Audio Chain"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Preview the selected clip first."))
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

fn output_id() -> egui::Id {
    egui::Id::new("audio-chain-output")
}

fn stop_output(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let token = ctx.data_mut(|d| {
        let token = d.get_temp::<Weak<()>>(output_id());
        d.remove::<Weak<()>>(output_id());
        token
    });
    if token.and_then(|t| t.upgrade()).is_some()
        && let Some(output) = app.audio.as_mut()
    {
        output.stop();
    }
}

fn listen(
    app: &mut FilmcraftApp,
    ctx: &egui::Context,
    audio: Weak<filmcraft_engine::audio_chain::Audition>,
    seconds: f32,
    processed: bool,
) -> Result<(Arc<AtomicBool>, f64), String> {
    if app.transport_running() || app.playback.tts_preview || app.synthetic_pass {
        return Err(tl!("Stop playback or recording before auditioning.").into());
    }
    let prefs = &app.session.prefs.audio_hardware;
    let map = [prefs.map_left, prefs.map_right];
    app.release_scrub_output();
    let output = app.audio.as_mut().ok_or(tl!("Audio output is unavailable."))?;
    let rate = output.sample_rate();
    if !(8000..=192000).contains(&rate) || output.channels() == 0 {
        return Err(tl!("Unsupported audio output.").into());
    }
    let owner = Arc::new(());
    let token = Arc::downgrade(&owner);
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    let mut cursor = 0;
    let started = output.start(Box::new(move |buf, ch| {
        let _lease = &owner;
        buf.fill(0.);
        if audio.upgrade().is_none_or(|pcm| pcm.fill(processed, rate, &mut cursor, buf, ch, map)) {
            finished.store(true, Ordering::Release);
        }
    }));
    match started {
        Ok(actual) if actual == rate => {}
        other => {
            output.stop();
            return Err(other.err().unwrap_or_else(|| tl!("Audio output rate changed. Try again.").to_owned()));
        }
    }
    ctx.data_mut(|d| d.insert_temp(output_id(), token));
    Ok((done, app.now() + f64::from(seconds) + 2.))
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<AudioDialog>()) {
        stop_output(app, ctx);
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply the audio chain in the editor window.").to_owned()
            } else {
                match preview.apply(&mut app.session) {
                    Ok(()) => tl!("Applied Audio Chain. Undo restores the previous sound.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<AudioDialog>()
            && let Err(e) = dialog.update(app, ctx)
        {
            app.session.clear_plugin_review();
            stop_output(app, ctx);
            dialog.listening = None;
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
        host.cancel_by_id(ctx, dialog_id("plugin.audioChain"));
        let _ = host.take::<AudioDialog>();
    });
}
