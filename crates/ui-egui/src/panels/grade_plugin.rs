mod presets;
mod strip;

use std::collections::BTreeMap;
use std::sync::{
    Arc,
    mpsc::{Receiver, TryRecvError, channel},
};

use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::grade_plugin::{
    Channel, Consent, Enabled, GPU_SDR_SAMPLE_ENABLED, MAX_STRENGTH_KEYS, OpticalRange, Preview, PreviewTask, PreviewView, PulseAccess, PulseEdit, PulseRange,
    SampleBackend, Settings, Target,
};
use serde_json::{Value, json};

use crate::FilmcraftApp;

enum Action {
    Browse,
    File,
    Bundled,
    Pulse,
    Enable,
    Preview,
}

struct GradeDialog {
    target: Target,
    pick: Option<Receiver<Picked>>,
    browser: Option<super::plugin_library::Ticket>,
    consent: Option<Consent>,
    enabled: Option<Enabled>,
    presets: presets::Review,
    allow_preset_files: bool,
    values: Vec<f32>,
    strength: f32,
    strength_keys: BTreeMap<i64, f64>,
    channel: Channel,
    review_frame: i64,
    exposure: Option<PulseEdit>,
    reviewed: Option<PulseEdit>,
    compare_sdr: bool,
    compare_optics: bool,
    pulse_access: PulseAccess,
    task: Option<PreviewTask<Preview>>,
    discard_preview: bool,
    preview: Option<Preview>,
    image: Option<PreviewTexture>,
    comparison: Vec<ComparisonTextures>,
    sdr_sample: Option<SdrTextures>,
    action: Option<Action>,
    error: Option<String>,
}

struct ComparisonTextures {
    frame: i64,
    original: PreviewTexture,
    proposed: PreviewTexture,
    difference: Option<PreviewTexture>,
}

struct PreviewTexture {
    rgba: Arc<[u8]>,
    handle: egui::TextureHandle,
}

impl PreviewTexture {
    fn load(
        ctx: &egui::Context,
        name: &'static str,
        size: [usize; 2],
        rgba: Arc<[u8]>,
        convert: fn([usize; 2], &[u8]) -> egui::ColorImage,
        previous: Option<Self>,
    ) -> Self {
        if let Some(previous) = previous.filter(|texture| Arc::ptr_eq(&texture.rgba, &rgba)) {
            return previous;
        }
        let handle = ctx.load_texture(name, convert(size, &rgba), egui::TextureOptions::LINEAR);
        Self { rgba, handle }
    }
}

struct SdrTextures {
    original: egui::TextureHandle,
    proposed: egui::TextureHandle,
    backend: SampleBackend,
}

fn show_sdr_sample(ui: &mut egui::Ui, sample: &SdrTextures) {
    ui.label(match sample.backend {
        SampleBackend::Cpu => tl!("SDR reference sample · CPU"),
        SampleBackend::Gpu => tl!("SDR reference sample · GPU"),
    });
    ui.columns(2, |columns| {
        for (ui, (texture, label, alt)) in columns.iter_mut().zip([
            (&sample.original, tl!("Original"), tl!("Original SDR reference ramps")),
            (&sample.proposed, tl!("Proposed"), tl!("Graded SDR reference ramps")),
        ]) {
            ui.label(label);
            ui.add(egui::Image::from_texture(texture).max_size(egui::vec2(ui.available_width(), 64.0)).alt_text(alt));
        }
    });
}

fn show_comparison(ui: &mut egui::Ui, comparison: &[ComparisonTextures]) {
    ui.label(tl!("Within this shot · differences compare the proposed frames to the review frame"));
    for row in comparison.chunks(3) {
        ui.columns(comparison.len().min(3), |columns| {
            for (ui, pair) in columns.iter_mut().zip(row) {
                let frame = pair.frame;
                let width = ui.available_width().clamp(1.0, 144.0);
                ui.label(tlf!("Frame {frame}", frame));
                for (texture, label, alt) in [
                    (&pair.original.handle, tl!("Original"), tlf!("Original frame {frame}", frame)),
                    (&pair.proposed.handle, tl!("Proposed"), tlf!("Proposed grade, frame {frame}", frame)),
                ] {
                    ui.label(label);
                    ui.add(egui::Image::from_texture(texture).max_size(egui::vec2(width, 144.0)).alt_text(alt));
                }
                if let Some(delta) = &pair.difference {
                    ui.label(tl!("Difference ×4"));
                    ui.add(
                        egui::Image::from_texture(&delta.handle)
                            .max_size(egui::vec2(width, 144.0))
                            .alt_text(tlf!("Absolute RGB difference from review frame to frame {frame}, amplified four times", frame)),
                    );
                }
            }
        });
    }
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session)?;
    let dialog = GradeDialog {
        target,
        pick: None,
        browser: None,
        consent: None,
        enabled: None,
        presets: presets::Review::default(),
        allow_preset_files: false,
        values: Vec::new(),
        strength: 1.0,
        strength_keys: BTreeMap::new(),
        channel: Channel::Exposure,
        review_frame: 0,
        exposure: None,
        reviewed: None,
        compare_sdr: false,
        compare_optics: false,
        pulse_access: PulseAccess::default(),
        task: None,
        discard_preview: false,
        preview: None,
        image: None,
        comparison: Vec::new(),
        sdr_sample: None,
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
    fn clear_images(&mut self) {
        self.image = None;
        self.comparison.clear();
        self.sdr_sample = None;
    }

    fn ready(&self) -> bool {
        self.task.is_none()
            && self.action.is_none()
            && !self.presets.pending()
            && self.exposure == self.reviewed
            && self.preview.as_ref().is_some_and(|preview| preview.has_changes() && preview.sequence_frame.is_none_or(|frame| frame == self.review_frame))
    }

    fn body(&mut self, ui: &mut egui::Ui, synthetic: bool) {
        ui.set_width(448.0);
        ui.label(self.target.label.as_str());
        if let Some(enabled) = &self.enabled {
            ui.label(enabled.package().status.id.as_str());
            if let Some(range) = enabled.pulse_range() {
                ui.label(frame_range(range));
            } else {
                ui.label(tl!("Enabled for this clip and frame"));
            }
            if self.task.is_some() {
                ui.spinner();
                if enabled.is_pulse() {
                    ui.label(tl!("Preparing the private Pulse preview… Cancel to discard."));
                } else {
                    ui.label(if enabled.is_optics() { tl!("Rendering the private clip frame…") } else { tl!("Rendering the private program frame…") });
                }
                if ui.button(tl!("Stop preview and keep settings")).clicked() {
                    self.task = None;
                    self.action = None;
                    self.discard_preview = false;
                    self.preview = None;
                    self.error = Some(tl!("Preview stopped. Preview again before applying.").to_owned());
                    ui.ctx().request_repaint();
                    return;
                }
            }
            if self.task.is_none() || enabled.is_optics() {
                let mut dirty = if let Some(range) = enabled.optical_range() {
                    let sampled = self.preview.as_ref().filter(|p| p.sequence_frame == Some(self.review_frame)).and_then(|p| p.optical_strength);
                    let edit = optical_envelope(ui, range, &mut self.review_frame, &mut self.strength, &mut self.strength_keys, sampled);
                    if edit.seek {
                        self.action = Some(Action::Preview);
                    }
                    edit.changed
                } else {
                    ui.add(egui::Slider::new(&mut self.strength, 0.0..=1.0).text(tl!("Strength"))).on_hover_text(tl!("Scales the grading output.")).changed()
                };
                if !self.values.is_empty() && ui.button(tl!("Reset package controls")).clicked() {
                    self.compare_optics = false;
                    self.values = enabled.package().defaults();
                    dirty = true;
                }
                if !enabled.package().variations.is_empty() {
                    egui::ScrollArea::vertical().max_height(80.0).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tl!("Variations"));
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
                let status = &enabled.package().status;
                dirty |= filmcraft_engine::grade_plugin::control_panel!(
                    ui,
                    ("filmcraft.grade", status.id.as_str(), status.digest.as_str()),
                    enabled.controls(),
                    self.values.as_mut_slice()
                );
                dirty |= filmcraft_engine::grade_plugin::preference_panel!(ui, status, enabled.controls(), self.values.as_mut_slice());
                if self.allow_preset_files && !synthetic {
                    dirty |= self.presets.show(ui, enabled, &mut self.values);
                }
                if enabled.is_optics() && GPU_SDR_SAMPLE_ENABLED {
                    dirty |= ui.checkbox(&mut self.compare_optics, tl!("Compare GPU with CPU on this preview")).changed();
                }
                if !enabled.is_pulse() && !enabled.is_optics() {
                    let label = if GPU_SDR_SAMPLE_ENABLED { tl!("Compare SDR sample (try GPU)") } else { tl!("Compare SDR sample") };
                    dirty |= ui.checkbox(&mut self.compare_sdr, label).on_hover_text(tl!("Compare the look on 8-bit reference ramps.")).changed();
                }
                if dirty {
                    self.preview = None;
                    self.discard_preview |= self.task.is_some();
                }
                if let Some(report) = self.preview.as_ref().and_then(|p| p.gpu_report.as_deref()) {
                    ui.weak(report);
                }
                if let Some(preview) = &self.preview
                    && let Some(range) = enabled.pulse_range()
                {
                    if strip::show(ui, preview, &mut self.channel, range, &mut self.review_frame, enabled.package().required.neighbors) {
                        self.action = Some(Action::Preview);
                    }
                    if !preview.has_changes() {
                        ui.label(tl!("No grading change. Adjust the controls or cancel."));
                    }
                }
                if let (Some(range), Some(edit)) = (enabled.pulse_range(), &mut self.exposure) {
                    let shot = self.preview.as_ref().and_then(Preview::curve).map(|curve| range.shot_at(self.review_frame, curve).1);
                    strip::edit_range(ui, range, self.review_frame, edit, shot, self.pulse_access);
                    if self.exposure != self.reviewed {
                        ui.label(tl!("Review settings changed. Preview again to update the graph and enable Apply."));
                    }
                }
                let preview_label = if enabled.is_pulse() || enabled.is_optics() { tl!("Preview review frame") } else { tl!("Preview") };
                if ui.button(preview_label).clicked() {
                    self.action = Some(Action::Preview);
                    self.preview = None;
                    self.discard_preview |= self.task.is_some();
                }
                if let Some(preview) = &self.preview
                    && self.exposure == self.reviewed
                    && preview.sequence_frame.is_none_or(|frame| frame == self.review_frame)
                    && let Some(image) = &self.image
                {
                    if let Some(frame) = preview.sequence_frame.filter(|_| enabled.is_optics()) {
                        ui.label(tlf!("Private clip preview · frame {frame} · SDR", frame));
                    } else if let Some(frame) = preview.sequence_frame {
                        ui.label(tlf!("Private clip preview · frame {frame}", frame));
                    } else {
                        ui.label(tl!("Program-frame grade · native float rendering"));
                    }
                    if self.comparison.is_empty() {
                        let alt = if enabled.is_optics() { tl!("Selected clip with the proposed optical stack") } else { tl!("Frame with the proposed grade") };
                        ui.add(egui::Image::from_texture(&image.handle).max_size(egui::vec2(448.0, 260.0)).alt_text(alt));
                    } else {
                        show_comparison(ui, &self.comparison);
                        egui::CollapsingHeader::new(tl!("Larger view of the graded frame")).show(ui, |ui| {
                            ui.add(egui::Image::from_texture(&image.handle).max_size(egui::vec2(448.0, 260.0)).alt_text(tl!("Frame with the proposed grade")));
                        });
                    }
                    if let Some(sample) = &self.sdr_sample {
                        show_sdr_sample(ui, sample);
                    }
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
                if ui.button(tl!("Browse local plug-ins…")).clicked() {
                    self.action = Some(Action::Browse);
                }
                if ui.button(tl!("Import bundled Pulse")).clicked() {
                    self.action = Some(Action::Pulse);
                }
                if ui.button(tl!("Import bundled Grade")).clicked() {
                    self.action = Some(Action::Bundled);
                }
            });
            ui.label(tl!(
                "Use Pulse to correct flicker or protect a flash in 3–360 frames. For microphone levels and Volume keys, open Clip → Multi-Camera → Dialogue…"
            ));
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
                    ui.checkbox(&mut self.pulse_access.measure, tl!("Allow brightness measurements of this clip"));
                    ui.label(format!("{} ±{} · {} ±{:.2} EV", tl!("Window in frames"), radius, tl!("Exposure limit"), max_stops));
                    if package.required.frame_signals || package.required.neighbors {
                        ui.checkbox(&mut self.pulse_access.signals, tl!("Allow color, tonal range and shot measurements"));
                    }
                    ui.checkbox(&mut self.pulse_access.neighbors, tl!("Allow adjacent frame measurements"));
                    ui.label(tl!("FilmCraft can filter exposure corrections up to 12 frames each way within a shot."));
                    if package.required.neighbors {
                        ui.label(tl!("Pulse receives measurements from adjacent frames within the selected trim and the same detected shot."));
                    }
                    if package.required.outputs {
                        ui.label(tl!("Review the seven grading tracks before applying. Constant settings stay editable without extra keys."));
                    } else {
                        ui.label(tl!("Checks the full clip for flicker. Review the curve before adding exposure keys."));
                    }
                    ui.checkbox(&mut self.pulse_access.filmstrip, tl!("Allow a private before-and-after filmstrip"));
                    ui.label(tl!(
                        "Compare one frame each way within the shot and trim, or up to four each way with adjacent access. Images and differences stay in FilmCraft."
                    ));
                } else if package.required.optics {
                    ui.label(tl!("Review Strength keyframes on this clip before applying one Optical Stack."));
                } else {
                    ui.label(tl!("Apply embeds a color table and adds Color Grading to this clip. Audio remains unchanged."));
                }
                let can_enable = consent.check_access(self.pulse_access).is_ok();
                if ui.add_enabled(can_enable, egui::Button::new(tl!("Enable for this clip"))).clicked() {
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
            self.presets.pump(app, ctx);
        }
        if let Some(entry) = super::plugin_library::Ticket::take(&mut self.browser) {
            self.consent = Some(self.target.import_entry(&mut app.session, &entry)?);
            ctx.request_repaint();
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
                _ => return Err(tl!("Choose one local color package.").into()),
            }
        }
        if let Some(task) = &self.task {
            let Some(result) = task.poll() else { return Ok(()) };
            self.task = None;
            ctx.request_repaint();
            if !std::mem::take(&mut self.discard_preview) {
                self.finish_preview(app, ctx, result?)?;
            }
        }
        let Some(action) = self.action.take() else { return Ok(()) };
        if app.synthetic_pass {
            return Err(tl!("Choose and enable a package in the editor window.").into());
        }
        self.error = None;
        ctx.request_repaint();
        if matches!(action, Action::File | Action::Pulse | Action::Bundled | Action::Browse) {
            self.browser = None;
            self.consent = None;
            self.pulse_access = PulseAccess::default();
            app.session.clear_plugin_review();
        }
        match action {
            Action::Browse => {
                self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Clip));
            }
            Action::File => {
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
                self.consent = Some(self.target.import_pulse(&mut app.session)?);
            }
            Action::Bundled => {
                self.consent = Some(self.target.import(&mut app.session, None)?);
            }
            Action::Enable => {
                let consent = self.consent.take().ok_or("Review a package first.")?;
                let strength = match consent.package().settings {
                    Settings::Grade { strength, .. } | Settings::Pulse { strength, .. } => strength,
                    _ => return Err("Choose a Grade or Pulse package.".into()),
                };
                let enabled = consent.enable(&app.session, self.pulse_access)?;
                self.compare_optics = false;
                self.values = enabled.package().defaults();
                self.strength = strength;
                self.strength_keys.clear();
                self.review_frame =
                    enabled.optical_range().map(|range| range.playhead).or_else(|| enabled.pulse_range().map(|range| range.playhead)).unwrap_or(0);
                self.exposure = enabled.pulse_range().map(|range| PulseEdit {
                    first: range.first,
                    last: range.last,
                    radius: 0,
                    median_radius: 0,
                    comparison_radius: 1,
                    fade: 0,
                    protect: false,
                });
                self.reviewed = None;
                self.enabled = Some(enabled);
                self.action = Some(Action::Preview);
            }
            Action::Preview => {
                self.preview = None;
                let enabled = self.enabled.as_mut().ok_or("Enable this package first.")?;
                let view = if enabled.is_optics() {
                    PreviewView::Optics { frame: self.review_frame, keys: self.strength_keys.clone(), compare_gpu: self.compare_optics }
                } else if enabled.is_pulse() {
                    PreviewView::ExposureRange { frame: self.review_frame, edit: self.exposure.ok_or("Missing exposure range.")? }
                } else {
                    PreviewView::Program { compare_sdr: self.compare_sdr }
                };
                let wake = ctx.clone();
                self.task = Some(enabled.preview(&app.session, &self.values, self.strength, view, move || wake.request_repaint())?);
            }
        }
        Ok(())
    }

    fn finish_preview(&mut self, app: &FilmcraftApp, ctx: &egui::Context, mut preview: Preview) -> Result<(), String> {
        if preview.sequence_frame.is_some_and(|frame| frame != self.review_frame) {
            return Err(tl!("Preview the current grade first.").into());
        }
        self.enabled.as_mut().ok_or("Enable this package first.")?.accept_preview(&app.session, &mut preview)?;
        self.image = Some(PreviewTexture::load(
            ctx,
            "grade-preview",
            preview.size,
            std::mem::take(&mut preview.rgba),
            egui::ColorImage::from_rgba_premultiplied,
            self.image.take(),
        ));
        let mut previous = std::mem::take(&mut self.comparison);
        self.comparison = std::mem::take(&mut preview.comparison)
            .into_iter()
            .map(|pair| {
                let (original, proposed) = previous
                    .iter()
                    .position(|textures| textures.frame == pair.frame)
                    .map(|index| previous.swap_remove(index))
                    .map_or((None, None), |textures| (Some(textures.original), Some(textures.proposed)));
                ComparisonTextures {
                    frame: pair.frame,
                    difference: pair
                        .difference
                        .map(|delta| PreviewTexture::load(ctx, "pulse-difference", pair.size, delta, egui::ColorImage::from_rgba_unmultiplied, None)),
                    original: PreviewTexture::load(ctx, "pulse-original", pair.size, pair.original, egui::ColorImage::from_rgba_unmultiplied, original),
                    proposed: PreviewTexture::load(ctx, "pulse-proposed", pair.size, pair.proposed, egui::ColorImage::from_rgba_unmultiplied, proposed),
                }
            })
            .collect();
        self.sdr_sample = preview.sdr_sample.take().map(|sample| {
            let load = |name: &'static str, rgba: &[u8]| {
                let image = egui::ColorImage::from_rgba_unmultiplied(sample.size, rgba);
                ctx.load_texture(name, image, egui::TextureOptions::LINEAR)
            };
            SdrTextures {
                original: load("grade-sdr-original", sample.original.as_flattened()),
                proposed: load("grade-sdr-proposed", &sample.proposed),
                backend: sample.backend,
            }
        });
        self.reviewed = self.exposure;
        self.preview = Some(preview);
        Ok(())
    }
}

struct EnvelopeEdit {
    changed: bool,
    seek: bool,
}

fn optical_envelope(
    ui: &mut egui::Ui,
    range: OpticalRange,
    frame: &mut i64,
    strength: &mut f32,
    keys: &mut BTreeMap<i64, f64>,
    sampled: Option<f64>,
) -> EnvelopeEdit {
    let before = *frame;
    let scrub = ui.add(egui::Slider::new(frame, range.first..=range.last).text(tl!("Review sequence frame")).step_by(1.0));
    let mut seek = scrub.drag_stopped() || (scrub.changed() && !scrub.dragged());
    let mut changed = *frame != before;
    let sampled = sampled.filter(|_| !changed);
    let mut percent = f64::from(*strength) * 100.0;
    if keys.is_empty() && ui.add(egui::Slider::new(&mut percent, 0.0..=100.0).text(tl!("Strength")).suffix("%").fixed_decimals(1)).changed() {
        *strength = (percent / 100.0) as f32;
        changed = true;
    }
    ui.horizontal(|ui| {
        let can_add = keys.len() < MAX_STRENGTH_KEYS && !keys.contains_key(frame);
        if ui.add_enabled(can_add, egui::Button::new(tl!("Add Strength keyframe here"))).clicked() {
            keys.insert(*frame, sampled.unwrap_or(percent));
            changed = true;
        }
        if keys.len() == MAX_STRENGTH_KEYS {
            ui.label(tlf!("{limit} keyframe limit", limit = MAX_STRENGTH_KEYS));
        } else if !keys.is_empty()
            && let Some(value) = sampled
        {
            let value = format!("{value:.1}");
            ui.label(tlf!("Strength at review frame · {value}%", value));
        }
    });
    if !keys.is_empty() {
        let mut remove = None;
        egui::ScrollArea::vertical().id_salt("optical-strength-keys").max_height(110.0).show(ui, |ui| {
            for (&at, value) in keys.iter_mut() {
                ui.push_id(at, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.selectable_label(*frame == at, tlf!("Frame {at}", at)).clicked() && *frame != at {
                            *frame = at;
                            seek = true;
                            changed = true;
                        }
                        changed |=
                            ui.add(egui::Slider::new(value, 0.0..=100.0).text(tlf!("Strength at frame {at}", at)).suffix("%").fixed_decimals(1)).changed();
                        if ui.button(tlf!("Remove key at {at}", at)).clicked() {
                            remove = Some(at);
                        }
                    });
                });
            }
        });
        if let Some(at) = remove {
            keys.remove(&at);
            changed = true;
        }
    }
    EnvelopeEdit { changed, seek }
}

fn frame_range(range: PulseRange) -> String {
    tlf!("Sequence frames {first}–{last} (inclusive)", first = range.first, last = range.last)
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
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Color Grade Plugin"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(if self.presets.pending() { tl!("Finish or cancel the preset first.") } else { tl!("Preview the current clip first.") })
            .show(ui, |ui, _, value| {
                self.body(ui, synthetic);
                *value = self.ready();
                *value
            });
        if synthetic {
            self.action = None;
            return None;
        }
        if result.accepted.is_some() && self.ready() {
            return self.enabled.take().zip(self.preview.take()).map(DialogResult::Ok);
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<GradeDialog>()) {
        if let DialogResult::Ok((enabled, preview)) = result {
            let optics = enabled.is_optics();
            app.ui.status = if app.synthetic_pass {
                tl!("Apply the grade yourself in the editor window.").to_owned()
            } else {
                match enabled.apply(&mut app.session, preview) {
                    Ok(()) if optics => {
                        app.show_panel(crate::dock::PanelKind::EffectControls);
                        tl!("Added Optical Stack. Undo removes the effect and its Strength keyframes.").to_owned()
                    }
                    Ok(()) => tl!("Added Color Grading. Undo removes the edit.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        let Some(dialog) = h.get_mut::<GradeDialog>() else { return };
        dialog.allow_preset_files = !app.synthetic_pass && !app.control_input_only;
        if let Err(error) = dialog.update(app, ctx) {
            app.session.clear_plugin_review();
            dialog.presets.retire(app, ctx);
            dialog.browser = None;
            dialog.pulse_access = PulseAccess::default();
            dialog.enabled = None;
            dialog.consent = None;
            dialog.pick = None;
            dialog.preview = None;
            dialog.clear_images();
            dialog.task = None;
            dialog.discard_preview = false;
            dialog.action = None;
            if dialog.error.as_ref() != Some(&error) {
                dialog.error = Some(error);
                ctx.request_repaint();
            }
        }
    });
}

pub(super) fn dismiss(ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|host| {
        host.cancel_by_id(ctx, dialog_id("plugin.grade"));
        let _ = host.take::<GradeDialog>();
    });
}
