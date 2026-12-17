use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::curves_plugin::{Channel, Consent, Job, Measurements, Package, Preview, Target};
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
    Reference,
    Allow,
    Revise,
    Stop,
}

struct CurvesDialog {
    target: Target,
    frame: String,
    step: Step,
    browser: Option<super::plugin_library::Ticket>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session)?;
    super::dialogs::host(ctx).with(|host| {
        if host.get::<CurvesDialog>().is_none() {
            host.open(CurvesDialog { target, frame: String::new(), browser: None, step: Step::Choose, action: None, error: None });
        }
    });
    Ok(json!({"dialog":"plugin.curves"}))
}

fn measured(ui: &mut egui::Ui, m: Measurements) {
    ui.label(format!("{} {:?} · {} {:?}", tl!("Reference mean RGB"), m.reference_rgb, tl!("Target mean RGB"), m.target_rgb));
    ui.label(format!("{} {:.0}% · {}", tl!("Confidence"), 100.0 * m.confidence, tl!("Based on visible pixels and channel spread.")));
}

impl CurvesDialog {
    fn ready(&self) -> bool {
        matches!(&self.step, Step::Ready(..)) && self.action.is_none()
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(480.);
        ui.label(tl!("Target"));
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
                if let Some(strength) = consent.match_strength() {
                    ui.label(format!("{} {:.0}%", tl!("Match strength"), 100.0 * strength));
                    ui.label(tl!("Measure both visible frames in sRGB SDR without captions. Only the target receives Color Grading. A selected mask limits the effect, not the measurement."));
                    ui.horizontal(|ui| {
                        let label = ui.label(tl!("Reference sequence frame"));
                        if ui.add(egui::TextEdit::singleline(&mut self.frame).desired_width(85.)).labelled_by(label.id).changed() {
                            consent.clear_reference();
                            self.error = None;
                        }
                        if ui.button(tl!("Select reference")).clicked() {
                            self.action = Some(Action::Reference);
                        }
                    });
                    if let Some(reference) = consent.reference() {
                        ui.strong(format!("{} · {}", tl!("Reference"), reference));
                    }
                    if let Some(m) = consent.measurements() {
                        measured(ui, m);
                    }
                } else {
                    ui.label(tl!(
                        "Preview the current sequence frame with a private copy of this clip. Add one Color Grading effect at the end of the clip’s effects."
                    ));
                }
                if consent.match_strength().is_none() || consent.measurements().is_some() {
                    ui.label(tl!("Input and output levels in the range 0–255"));
                    egui::ScrollArea::vertical().max_height(210.0).show(ui, |ui| {
                        for (channel, label) in Channel::ALL.into_iter().zip([tl!("Luma"), tl!("Red"), tl!("Green"), tl!("Blue")]) {
                            ui.strong(label);
                            let row = consent.points().points(channel).to_vec();
                            for (i, &[mut x, mut y]) in row.iter().enumerate() {
                                let min = i.checked_sub(1).and_then(|j| row.get(j)).map_or(0, |p| p[0].saturating_add(1));
                                let max = row.get(i + 1).map_or(255, |p| p[0].saturating_sub(1));
                                ui.vertical(|ui| {
                                    let input = ui.add(egui::Slider::new(&mut x, min..=max).text(format!("{} {} {}", label, i + 1, tl!("input"))));
                                    let output = ui.add(egui::Slider::new(&mut y, 0..=255).text(format!("{} {} {}", label, i + 1, tl!("output"))));
                                    if (input.changed() || output.changed())
                                        && let Err(e) = consent.set_control(channel, i, [x, y])
                                    {
                                        self.error = Some(e.into());
                                    }
                                });
                            }
                        }
                    });
                }
                if consent.match_strength().is_some() {
                    if consent.reference().is_some() && self.action.is_none() && ui.button(tl!("Approve both listed frames and preview")).clicked() {
                        self.action = Some(Action::Allow);
                    }
                } else if ui.button(tl!("Allow once and preview")).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(preview, textures) => {
                if let (Some(reference), Some(m)) = (preview.reference(), preview.measurements()) {
                    ui.strong(format!("{} · {}", tl!("Reference"), reference));
                    measured(ui, m);
                    egui::ScrollArea::vertical().max_height(95.).show(ui, |ui| {
                        for (channel, label) in Channel::ALL.into_iter().zip([tl!("Luma"), tl!("Red"), tl!("Green"), tl!("Blue")]) {
                            let levels = preview.points().points(channel).iter().map(|[x, y]| format!("{x}→{y}")).collect::<Vec<_>>().join("  ");
                            ui.label(format!("{label}  {levels}"));
                        }
                    });
                }
                if ui.button(tl!("Edit points and review again")).clicked() {
                    self.action = Some(Action::Revise);
                }
                ui.columns(2, |columns| {
                    for ((col, texture), name) in columns.iter_mut().zip(textures.iter()).zip([tl!("Before"), tl!("After")]) {
                        col.label(name);
                        col.add(egui::Image::from_texture(texture).max_size(egui::vec2(col.available_width(), 180.0)).alt_text(name));
                    }
                });
                ui.label(tl!("Apply adds these editable curves for the duration of the clip in one undo step. Audio stays unchanged."));
            }
            Step::Choose => {
                ui.label(tl!("Choose a Curve Adjustment package for this edit."));
            }
        }
        if ui.button(tl!("Choose curve package…")).clicked() {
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
        if let Step::Ready(preview, _) = &self.step {
            preview.check(&app.session)?;
        }
        if let Some(entry) = super::plugin_library::Ticket::take(&mut self.browser) {
            self.step = Step::Review(Box::new(self.target.open(&mut app.session, Package::Library(&entry))?));
            ctx.request_repaint();
        }
        if let Some(action) = self.action.take() {
            if app.synthetic_pass {
                return Err(tl!("Review these curves in the editor window.").into());
            }
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Curves));
                }
                Action::Choose => {
                    app.session.clear_plugin_review();
                    let request = PickRequest::open("plugin.curves").title(tl!("Choose curve package")).filter(tl!("Plug-in"), &["craftplugin"]);
                    let (tx, rx) = channel();
                    let wake = ctx.clone();
                    app.pick(request, move |_, answer| {
                        let _ = tx.send(answer);
                        wake.request_repaint();
                    })?;
                    self.step = Step::Picking(rx);
                }
                Action::Reference => {
                    if let Step::Review(mut consent) = previous {
                        let result = self
                            .frame
                            .trim()
                            .parse::<i64>()
                            .map_err(|_| tl!("Enter a whole sequence frame.").to_owned())
                            .and_then(|frame| consent.select_reference(&app.session, frame));
                        self.error = result.err();
                        self.step = Step::Review(consent);
                    }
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
                            ctx.load_texture("curve sample", egui::ColorImage::from_rgba_unmultiplied(*size, rgba), egui::TextureOptions::LINEAR)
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

impl StackDialog for CurvesDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id("plugin.curves")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.curves")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Curve Adjustment"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Review the proposed curves first."))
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
    if let Some(result) = host.with(|h| h.take::<CurvesDialog>()) {
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply these curves in the editor window.").to_owned()
            } else {
                match preview.apply(&mut app.session) {
                    Ok(()) => tl!("Added Color Grading. Edit the curves in Effect Controls.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<CurvesDialog>()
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
        host.cancel_by_id(ctx, dialog_id("plugin.curves"));
        let _ = host.take::<CurvesDialog>();
    });
}
