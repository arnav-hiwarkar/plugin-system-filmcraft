use std::sync::mpsc::{Receiver, TryRecvError, channel};

use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::grade_plugin::{Channel, Consent, Curve, Enabled, Preview, PreviewTask, PulseRange, Settings, Target};
use serde_json::{Value, json};

use crate::FilmcraftApp;

enum Action {
    File,
    Bundled,
    Pulse,
    Enable,
    Preview,
}

struct GradeDialog {
    target: Target,
    pick: Option<Receiver<Picked>>,
    consent: Option<Consent>,
    enabled: Option<Enabled>,
    values: Vec<f32>,
    strength: f32,
    channel: Channel,
    review_frame: i64,
    allow_neighbors: bool,
    task: Option<PreviewTask<Preview>>,
    preview: Option<Preview>,
    image: Option<egui::TextureHandle>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    let target = Target::capture(&app.session)?;
    let dialog = GradeDialog {
        target,
        pick: None,
        consent: None,
        enabled: None,
        values: Vec::new(),
        strength: 1.0,
        channel: Channel::Exposure,
        review_frame: 0,
        allow_neighbors: false,
        task: None,
        preview: None,
        image: None,
        action: None,
        error: None,
    };
    super::dialogs::host(ctx).with(|host| {
        if host.get::<GradeDialog>().is_none() {
            host.open(dialog);
        }
    });
    Ok(json!({"dialog":"plugin.grade"}))
}

impl GradeDialog {
    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_width(448.0);
        ui.label(self.target.label.as_str());
        if let Some(enabled) = &self.enabled {
            if let Some(range) = enabled.pulse_range() {
                ui.label(frame_range(range));
            } else {
                ui.label(tl!("Enabled for this clip and frame"));
            }
            if self.task.is_some() {
                ui.spinner();
                if enabled.is_pulse() {
                    ui.label(tl!("Measuring exposure and previewing the program frame… Cancel to discard."));
                } else {
                    ui.label(tl!("Rendering the private program frame…"));
                }
            } else {
                let mut dirty = ui.add(egui::Slider::new(&mut self.strength, 0.0..=1.0).text(tl!("Strength"))).changed();
                if !enabled.package().variations.is_empty() {
                    egui::ScrollArea::vertical().max_height(80.0).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tl!("Variations"));
                            if ui.button(tl!("Reset controls")).clicked() {
                                self.values = enabled.package().defaults();
                                dirty = true;
                            }
                            for choice in &enabled.package().variations {
                                if ui.add_enabled(choice.values() != self.values.as_slice(), egui::Button::new(choice.name.as_str())).clicked() {
                                    dirty |= choice.select(&mut self.values);
                                }
                            }
                        });
                    });
                }
                dirty |= enabled.package().edit_srgb(&mut self.values, |label, rgb| {
                    ui.horizontal(|ui| {
                        let changed = ui.color_edit_button_srgb(rgb).changed();
                        ui.label(label);
                        changed
                    })
                    .inner
                });
                for (control, value) in enabled.controls().iter().zip(&mut self.values) {
                    dirty |= filmcraft_engine::grade_plugin::control_widget!(ui, control, value);
                }
                if ui.button(tl!("Preview")).clicked() {
                    self.action = Some(Action::Preview);
                    dirty = true;
                }
                if dirty {
                    self.preview = None;
                    self.image = None;
                }
                if let Some(preview) = &self.preview
                    && let Some(curve) = preview.curve()
                    && let Some(range) = enabled.pulse_range()
                {
                    track_graph(ui, curve, &mut self.channel, range, &mut self.review_frame, enabled.package().required.neighbors);
                    if !preview.has_changes() {
                        ui.label(tl!("No grading change. Adjust the controls or cancel."));
                    }
                }
                if let Some(image) = &self.image {
                    ui.add(egui::Image::from_texture(image).max_size(egui::vec2(448.0, 260.0)).alt_text(tl!("Program frame with the proposed grade")));
                }
            }
        } else if self.pick.is_some() {
            ui.label(tl!("Choose a local package…"));
        } else {
            ui.label(tl!("Off"));
            ui.horizontal_wrapped(|ui| {
                if ui.button(tl!("Import .craftplugin…")).clicked() {
                    self.action = Some(Action::File);
                }
                if ui.button(tl!("Import bundled Pulse")).clicked() {
                    self.action = Some(Action::Pulse);
                }
                if ui.button(tl!("Import bundled Grade")).clicked() {
                    self.action = Some(Action::Bundled);
                }
            });
            if let Some(consent) = &self.consent {
                let package = consent.package();
                let status = &package.status;
                let [a, b, c] = status.version;
                ui.label(format!("{}   {a}.{b}.{c}", status.id));
                ui.label(format!("SHA-256  {}", status.digest));
                ui.label(package.permission);
                if let Some(summary) = package.field_summary() {
                    ui.label(summary);
                }
                if let Settings::Pulse { radius, max_stops, .. } = package.settings {
                    if let Some(range) = consent.pulse_range() {
                        ui.label(frame_range(range));
                    }
                    ui.label(format!("{} ±{} · {} ±{:.2} EV", tl!("Window in frames"), radius, tl!("Exposure limit"), max_stops));
                    if package.required.neighbors {
                        ui.checkbox(&mut self.allow_neighbors, tl!("Allow previous and next frame measurements"));
                        ui.label(tl!("Pulse receives measurements from adjacent frames within the selected trim and the same detected shot."));
                    } else if package.required.frame_signals {
                        ui.label(tl!("Inspect color, tonal range and progress for each frame within its shot."));
                    }
                    if package.required.outputs {
                        ui.label(tl!("Review the seven grading tracks before applying. Constant settings stay editable without extra keys."));
                    } else {
                        ui.label(tl!("Checks the full clip for flicker. Review the curve before adding exposure keys."));
                    }
                } else {
                    ui.label(tl!("Apply embeds a color table and adds Color Grading to this clip. Audio remains unchanged."));
                }
                if ui.add_enabled(!package.required.neighbors || self.allow_neighbors, egui::Button::new(tl!("Enable for this clip"))).clicked() {
                    self.action = Some(Action::Enable);
                }
            }
        }
        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        self.target.check(&app.session)?;
        if let Some(enabled) = &self.enabled {
            enabled.check(&app.session)?;
        }
        if let Some(pick) = &self.pick {
            let answer = match pick.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => Picked::Cancelled,
            };
            self.pick = None;
            ctx.request_repaint();
            match answer {
                Picked::Paths(paths) if paths.len() == 1 => self.consent = Some(self.target.import(&mut app.session, paths.first().map(|p| p.as_path()))?),
                Picked::Cancelled => {}
                Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                _ => return Err(tl!("Choose one local Grade or Pulse package.").into()),
            }
        }
        if let Some(task) = &self.task {
            let Some(result) = task.poll() else { return Ok(()) };
            self.task = None;
            ctx.request_repaint();
            let mut preview = result?;
            let image = egui::ColorImage::from_rgba_premultiplied(preview.size, &preview.rgba);
            preview.rgba = Vec::new();
            self.image = Some(ctx.load_texture("grade-preview", image, egui::TextureOptions::LINEAR));
            self.preview = Some(preview);
        }
        let Some(action) = self.action.take() else { return Ok(()) };
        if app.synthetic_pass {
            return Err(tl!("Choose and enable a package in the editor window.").into());
        }
        self.error = None;
        ctx.request_repaint();
        match action {
            Action::File => {
                self.consent = None;
                self.allow_neighbors = false;
                let (tx, rx) = channel();
                let request = PickRequest::open("plugin.grade").title(tl!("Import Color Package")).filter(tl!("Craft plug-in"), &["craftplugin"]);
                let wake = ctx.clone();
                app.pick(request, move |_, picked| {
                    let _ = tx.send(picked);
                    wake.request_repaint();
                })?;
                self.pick = Some(rx);
            }
            Action::Pulse => {
                self.consent = None;
                self.allow_neighbors = false;
                self.consent = Some(self.target.import_pulse(&mut app.session)?);
            }
            Action::Bundled => {
                self.consent = None;
                self.allow_neighbors = false;
                self.consent = Some(self.target.import(&mut app.session, None)?);
            }
            Action::Enable => {
                let consent = self.consent.take().ok_or("Review a package first.")?;
                let strength = match consent.package().settings {
                    Settings::Grade { strength, .. } | Settings::Pulse { strength, .. } => strength,
                    _ => return Err("Choose a Grade or Pulse package.".into()),
                };
                let enabled = consent.enable(&app.session, self.allow_neighbors)?;
                self.values = enabled.package().defaults();
                self.strength = strength;
                self.review_frame = enabled.pulse_range().map_or(0, |range| range.playhead);
                self.enabled = Some(enabled);
                self.action = Some(Action::Preview);
            }
            Action::Preview => {
                let enabled = self.enabled.as_mut().ok_or("Enable this package first.")?;
                let wake = ctx.clone();
                self.task = Some(enabled.preview(&app.session, &self.values, self.strength, move || wake.request_repaint())?);
            }
        }
        Ok(())
    }
}

fn frame_range(range: PulseRange) -> String {
    tlf!("Sequence frames {first}–{last} (inclusive)", first = range.first, last = range.last)
}

fn track_graph(ui: &mut egui::Ui, curve: &Curve, selected: &mut Channel, range: PulseRange, review_frame: &mut i64, neighbors: bool) {
    if curve.tracks().nth(1).is_some() {
        ui.horizontal_wrapped(|ui| {
            for (channel, _) in curve.tracks() {
                if ui.add_enabled(channel != *selected, egui::Button::new(crate::i18n::t(channel.label()))).clicked() {
                    *selected = channel;
                }
            }
        });
    }
    let Some((channel, values)) = curve.tracks().find(|(channel, _)| *channel == *selected) else { return };
    if values.is_empty() {
        return;
    }
    let unit = match channel {
        Channel::Exposure => " EV",
        Channel::Saturation => "%",
        _ => "",
    };
    let neutral = channel.neutral();
    let (mut low, mut high) = (values[0], values[0]);
    for &v in values {
        low = low.min(v);
        high = high.max(v);
    }
    let peak = (high - neutral).abs().max((low - neutral).abs()).max(0.01);
    ui.label(format!(
        "{} {} · {} {} · {} {low:.2}–{high:.2}{unit}",
        values.len(),
        tl!("frames"),
        curve.boundaries.len(),
        tl!("boundaries"),
        crate::i18n::t(channel.label())
    ));
    ui.add(egui::Slider::new(review_frame, range.first..=range.last).text(tl!("Review sequence frame")));
    let frame = (*review_frame).clamp(range.first, range.last);
    let index = (frame - range.first) as usize;
    if let Some(value) = values.get(index) {
        ui.label(format!("{} {value:.3}{unit}", crate::i18n::t(channel.label())));
    }
    if let Some(summary) = curve.meter_summary(index) {
        ui.label(summary);
    }
    if neighbors {
        egui::CollapsingHeader::new(tl!("Adjacent frame measurements")).show(ui, |ui| {
            let previous = index.checked_sub(1).filter(|_| curve.boundaries.binary_search(&index).is_err());
            let next = Some(index + 1).filter(|&next| next < values.len() && curve.boundaries.binary_search(&next).is_err());
            for (label, neighbor) in [(tl!("Previous frame"), previous), (tl!("Next frame"), next)] {
                ui.label(label);
                if let Some(summary) = neighbor.and_then(|i| curve.meter_summary(i)) {
                    ui.label(summary);
                } else {
                    ui.label(tl!("No adjacent measurement within this shot and trim."));
                }
            }
        });
    }
    let (rect, hover) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(448.0), 68.0), egui::Sense::hover());
    let step = rect.width() / values.len() as f32;
    let base = rect.center().y;
    let ink = ui.visuals().text_color();
    let accent = ui.visuals().selection.stroke.color;
    ui.painter().hline(rect.x_range(), base, (1.0, ink.gamma_multiply(0.45)));
    for (i, value) in values.iter().enumerate() {
        let x = rect.left() + step * (i as f32 + 0.5);
        let end = base - 30.0 * (value - neutral) / peak;
        ui.painter().vline(x, base.min(end)..=base.max(end), (step.clamp(1.0, 3.0), accent));
    }
    for &i in &curve.boundaries {
        ui.painter().vline(rect.left() + step * i as f32, rect.y_range(), (1.0, ink));
    }
    let cursor = rect.left() + step * (index as f32 + 0.5);
    ui.painter().vline(cursor, rect.y_range(), (2.0, accent));
    if let Some(at) = hover.hover_pos() {
        let i = (((at.x - rect.left()) / step.max(0.001)) as usize).min(values.len().saturating_sub(1));
        if let Some(value) = values.get(i) {
            let mut note = format!("{} {} · {} {:.3}{unit}", tl!("Frame"), i + 1, crate::i18n::t(channel.label()), value);
            if let Some(meter) = curve.meter_summary(i) {
                note.push('\n');
                note.push_str(&meter);
            }
            hover.on_hover_text(note);
        }
    }
}

impl StackDialog for GradeDialog {
    type Result = (Enabled, Preview);

    fn id(&self) -> DialogId {
        dialog_id("plugin.grade")
    }

    fn key(&self) -> Option<&str> {
        Some("plugin.grade")
    }

    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Self::Result>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.preview.as_ref().is_some_and(Preview::has_changes);
        let can_apply = ready;
        let result = FormDialog::new(tl!("Color Grade Plugin"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Preview the current grade first."))
            .show(ui, |ui, _, value| {
                self.body(ui);
                *value = self.preview.as_ref().is_some_and(Preview::has_changes);
                *value
            });
        if synthetic {
            self.action = None;
            return None;
        }
        if result.accepted.is_some() && self.preview.as_ref().is_some_and(Preview::has_changes) {
            return self.enabled.take().zip(self.preview.take()).map(DialogResult::Ok);
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<GradeDialog>()) {
        if let DialogResult::Ok((enabled, preview)) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply the grade yourself in the editor window.").to_owned()
            } else {
                match enabled.apply(&mut app.session, preview) {
                    Ok(()) => tl!("Added Color Grading. Undo removes the edit.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        let Some(dialog) = h.get_mut::<GradeDialog>() else { return };
        if let Err(error) = dialog.update(app, ctx) {
            if dialog.target.check(&app.session).is_err() || dialog.enabled.as_ref().is_some_and(|enabled| enabled.check(&app.session).is_err()) {
                dialog.enabled = None;
                dialog.consent = None;
                dialog.pick = None;
                dialog.preview = None;
                dialog.image = None;
                dialog.task = None;
                dialog.action = None;
            }
            if dialog.error.as_ref() != Some(&error) {
                dialog.error = Some(error);
                ctx.request_repaint();
            }
        }
    });
}
