mod optics;
mod pulse;
pub use pulse::PulseEdit;
mod sample;
pub use craft_plugin_lab::pulse::{Channel, Curve};
use craft_plugin_lab::pulse::{Pulse, Reading};
use std::{
    collections::BTreeMap,
    ops::RangeInclusive,
    path::Path,
    sync::{Arc, Weak},
};

use craft_plugin_review::{Adapter, Grant, Offer, reference::Reference};
pub use craft_plugin_review::{Control, PreviewTask, Settings, color_panel, control_panel, control_widget, preference_panel};
#[cfg(not(target_arch = "wasm32"))]
pub use craft_plugin_review::{
    preferences::files::{Files as PresetFiles, Picker as PresetPicker},
    preset_files,
};
use filmcraft_project::{ClipId, EffectInstance, ItemId, Param, ParamValue, Project, ProjectLut, find_effect};
use filmcraft_time::Tick;

use crate::{EngineError, Session};
pub use optics::{MAX_STRENGTH_KEYS, OpticalRange};
pub use sample::{SampleBackend, SdrSample};

const STALE: &str = "The clip, playhead, project or media changed. Reopen Color Grade and review again.";
pub const GPU_SDR_SAMPLE_ENABLED: bool = cfg!(all(feature = "gpu-grade-sample", not(target_arch = "wasm32")));

#[derive(Clone)]
pub struct Target {
    project: Arc<()>,
    selection: Arc<()>,
    frame_epoch: u64,
    clips: Vec<ClipId>,
    revision: u64,
    media: u64,
    sequence: ItemId,
    clip: ClipId,
    source: ItemId,
    time: Tick,
    scale: f32,
    pub label: String,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.project, &other.project)
            && Arc::ptr_eq(&self.selection, &other.selection)
            && self.frame_epoch == other.frame_epoch
            && self.clips == other.clips
            && self.revision == other.revision
            && self.media == other.media
            && self.sequence == other.sequence
            && self.clip == other.clip
            && self.source == other.source
            && self.time == other.time
            && self.scale == other.scale
    }
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        if s.mcrec.active() || s.trim_play.active() {
            return Err("Finish recording or trimming first.".into());
        }
        let sequence = s.state.active_sequence.ok_or("Open a sequence.")?;
        let q = s.active_sequence().ok_or("Open a sequence.")?;
        let mut selected = s.state.selection.iter().filter_map(|id| q.video_tracks.iter().find_map(|track| track.item(*id).map(|item| (track, item))));
        let Some((track, item)) = selected.next().filter(|_| selected.next().is_none()) else {
            return Err("Select one video clip to grade.".into());
        };
        let time = s.sequence_rate().snap(s.playhead());
        if track.locked || !track.enabled || !item.enabled || time < item.start || time >= item.end() {
            return Err("Place the playhead inside one enabled video clip on an unlocked, visible track.".into());
        }
        let scale = (448.0 / q.settings.width.max(q.settings.height).max(1) as f32).min(1.0);
        s.renderable_sequence(scale).map_err(|e| e.to_string())?;
        Ok(Self {
            project: s.project_instance.clone(),
            selection: s.plugin_selection.clone(),
            frame_epoch: s.plugin_frame_epoch,
            clips: s.state.selection.clone(),
            revision: s.revision,
            media: s.media.last_change(),
            sequence,
            clip: item.id,
            source: item.item,
            time,
            scale,
            label: format!("{} · {}", track.name, item.name),
        })
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        if self.revision != s.revision
            || self.media != s.media.last_change()
            || !Arc::ptr_eq(&self.project, &s.project_instance)
            || !Arc::ptr_eq(&self.selection, &s.plugin_selection)
            || s.state.active_sequence != Some(self.sequence)
            || self.frame_epoch != s.plugin_frame_epoch
            || self.clips != s.state.selection
            || s.sequence_rate().snap(s.playhead()) != self.time
            || s.mcrec.active()
            || s.trim_play.active()
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn import_pulse(&self, s: &mut Session) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        s.plugin_review.import(Reference::Pulse.bundled())?;
        self.offer(s)
    }

    pub fn import(&self, s: &mut Session, path: Option<&Path>) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        match path {
            Some(path) => s.plugin_review.import_file(path)?,
            None => s.plugin_review.import(Reference::Grade.bundled())?,
        };
        self.offer(s)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn import_entry(&self, s: &mut Session, entry: &crate::library::Entry) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        s.import_library_entry(entry, crate::library::Route::Clip)?;
        self.offer(s)
    }

    fn offer(&self, s: &Session) -> Result<Consent, String> {
        let offer = s.plugin_review.offer_for(Adapter::FilmClipV17)?;
        let sequence = s.project.sequence(self.sequence).ok_or(STALE)?;
        let recipe = if offer.required.optics {
            ClipRecipe::Optics(optics::Source::capture(s, self)?)
        } else {
            if !sequence.settings.color.is_plain() {
                return Err("Color Grade LUT and Pulse packages require a standard Rec. 709 sequence.".into());
            }
            if matches!(offer.settings, Settings::Pulse { .. }) {
                ClipRecipe::Pulse(pulse::plan(&s.project, self)?.range(self.time))
            } else {
                ClipRecipe::Grade
            }
        };
        Ok(Consent { target: self.clone(), offer, recipe })
    }
}

#[derive(Clone, Copy)]
pub struct PulseRange {
    pub first: i64,
    pub last: i64,
    pub playhead: i64,
}

impl PulseRange {
    pub fn shot_at(self, frame: i64, curve: &Curve) -> (usize, RangeInclusive<i64>) {
        let index = (frame.clamp(self.first, self.last) - self.first) as usize;
        let shot = curve.boundaries.partition_point(|&boundary| boundary <= index);
        let first = shot.checked_sub(1).map_or(self.first, |previous| self.first + curve.boundaries[previous] as i64);
        let last = curve.boundaries.get(shot).map_or(self.last, |&end| self.first + end as i64 - 1);
        (shot, first..=last)
    }
}

#[derive(Clone, Copy, Default)]
pub struct PulseAccess {
    pub measure: bool,
    pub signals: bool,
    pub neighbors: bool,
    pub filmstrip: bool,
}

pub struct Consent {
    target: Target,
    offer: Offer,
    recipe: ClipRecipe,
}

#[derive(Clone)]
enum ClipRecipe {
    Grade,
    Pulse(PulseRange),
    Optics(optics::Source),
}

impl ClipRecipe {
    fn pulse_range(&self) -> Option<PulseRange> {
        match self {
            Self::Pulse(range) => Some(*range),
            _ => None,
        }
    }

    fn optical_source(&self) -> Option<&optics::Source> {
        match self {
            Self::Optics(source) => Some(source),
            _ => None,
        }
    }
}

impl Consent {
    pub fn package(&self) -> &Offer {
        &self.offer
    }

    pub fn pulse_range(&self) -> Option<PulseRange> {
        self.recipe.pulse_range()
    }

    pub fn check_access(&self, access: PulseAccess) -> Result<(), &'static str> {
        let pulse = self.pulse_range().is_some();
        if pulse && !access.measure {
            return Err("Allow measurements of this selected clip before enabling Pulse.");
        }
        if pulse && (self.offer.required.frame_signals || self.offer.required.neighbors) && !access.signals {
            return Err("Allow color, tone and shot measurements for this Pulse package before enabling.");
        }
        if self.offer.required.neighbors && (!access.neighbors || !pulse) {
            return Err("Allow adjacent frame measurements for this Pulse package before enabling.");
        }
        Ok(())
    }

    pub fn enable(self, s: &Session, access: PulseAccess) -> Result<Enabled, String> {
        self.target.check(s)?;
        if Target::capture(s)? != self.target {
            return Err(STALE.into());
        }
        self.check_access(access)?;
        if let Some(source) = self.recipe.optical_source() {
            source.check(&s.media, &*s.services)?;
        }
        let grant = s.plugin_review.enable(&self.offer, self.target.clone())?;
        let filmstrip = self.pulse_range().is_some() && access.filmstrip;
        Ok(Enabled {
            grant,
            target: self.target,
            offer: self.offer,
            recipe: self.recipe,
            filmstrip,
            neighbors: access.neighbors,
            request: None,
            pulse_cache: pulse::Cache::default(),
            grade_snapshot: None,
        })
    }
}

pub struct Enabled {
    grant: Grant<Target>,
    target: Target,
    offer: Offer,
    recipe: ClipRecipe,
    filmstrip: bool,
    neighbors: bool,
    request: Option<Arc<()>>,
    pulse_cache: pulse::Cache,
    grade_snapshot: Option<GradeSnapshot>,
}

struct GradeSnapshot {
    base: Weak<Project>,
    project: Project,
    baked: BakedGrade,
}

struct BakedGrade {
    controls: Vec<u32>,
    grade: craft_plugin_review::recipe::Grade,
    table: Arc<str>,
}

enum Proposal {
    Table(Arc<str>),
    Exposure(Arc<Curve>),
    Optics(optics::Proposal),
}

pub struct Preview {
    request: Arc<()>,
    proposal: Proposal,
    pulse_cache: Option<pulse::Cache>,
    grade_snapshot: Option<GradeSnapshot>,
    readings: Option<Arc<[Reading]>>,
    media: Option<Arc<pulse::MediaSnapshot>>,
    pub sequence_frame: Option<i64>,
    pub optical_strength: Option<f64>,
    pub gpu_report: Option<String>,
    pub size: [usize; 2],
    pub rgba: Arc<[u8]>,
    pub comparison: Vec<FrameComparison>,
    pub sdr_sample: Option<SdrSample>,
}

pub enum PreviewView {
    Program { compare_sdr: bool },
    Pulse { frame: i64 },
    ExposureRange { frame: i64, edit: PulseEdit },
    Optics { frame: i64, keys: BTreeMap<i64, f64>, compare_gpu: bool },
}

pub struct FrameComparison {
    pub frame: i64,
    pub size: [usize; 2],
    pub original: Arc<[u8]>,
    pub proposed: Arc<[u8]>,
    pub difference: Option<Arc<[u8]>>,
}

impl Preview {
    pub fn input_exposure(&self, index: usize) -> Option<f32> {
        self.readings.as_ref()?.get(index).map(Reading::exposure)
    }

    pub fn curve(&self) -> Option<&Curve> {
        match &self.proposal {
            Proposal::Exposure(curve) => Some(curve),
            Proposal::Table(_) | Proposal::Optics(_) => None,
        }
    }

    pub fn has_changes(&self) -> bool {
        self.curve().is_none_or(Curve::has_changes)
    }
}

impl Enabled {
    pub fn is_pulse(&self) -> bool {
        matches!(self.recipe, ClipRecipe::Pulse(_))
    }

    pub fn is_optics(&self) -> bool {
        matches!(self.recipe, ClipRecipe::Optics(_))
    }

    pub fn pulse_range(&self) -> Option<PulseRange> {
        self.recipe.pulse_range()
    }

    pub fn optical_range(&self) -> Option<OpticalRange> {
        self.recipe.optical_source().map(|source| source.range)
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.target.check(s).inspect_err(|_| self.grant.cancel())?;
        if (self.is_pulse() && s.media.offline_status(self.target.source).is_some())
            || self.recipe.optical_source().is_some_and(|source| source.is_offline(&s.media))
        {
            self.grant.cancel();
            return Err(STALE.into());
        }
        self.grant.check(&s.plugin_review, &self.target).map(drop)
    }

    fn check_preview(&self, s: &Session, preview: &Preview) -> Result<(), String> {
        self.check(s)?;
        if !self.request.as_ref().is_some_and(|r| Arc::ptr_eq(r, &preview.request)) {
            return Err("Preview the latest controls first.".into());
        }
        if let Some(source) = self.recipe.optical_source() {
            source.check(&s.media, &*s.services).inspect_err(|_| self.grant.cancel())?;
        }
        Ok(())
    }

    pub fn accept_preview(&mut self, s: &Session, preview: &mut Preview) -> Result<(), String> {
        self.check_preview(s, preview)?;
        // A file can change after the worker completes but before the UI shows its frame.
        // Reject the image and its readings together. Apply checks the source again in edit().
        if let Some(snapshot) = &preview.media {
            let now = pulse::MediaSnapshot::read(&s.project, &s.media, &*s.services, &self.target, &|| false);
            if !matches!(now, Ok(Some(current)) if &current == snapshot.as_ref()) {
                self.grant.cancel();
                return Err(STALE.into());
            }
        }
        if let Some(cache) = preview.pulse_cache.take() {
            self.pulse_cache = cache;
        }
        if let Some(snapshot) = preview.grade_snapshot.take() {
            self.grade_snapshot = Some(snapshot);
        }
        Ok(())
    }

    pub fn package(&self) -> &Offer {
        &self.offer
    }

    pub fn controls(&self) -> &[Control] {
        &self.offer.controls
    }

    pub fn preview(
        &mut self,
        s: &Session,
        values: &[f32],
        strength: f32,
        view: PreviewView,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<PreviewTask<Preview>, String> {
        self.request = None;
        self.check(s)?;
        let (view, edit) = match view {
            PreviewView::ExposureRange { frame, edit } => {
                edit.validate(self.pulse_range().ok_or(STALE)?)?;
                if (edit.median_radius > 0 || edit.comparison_radius > 1) && !self.neighbors {
                    return Err("Allow adjacent frame measurements before filtering or widening the filmstrip.".into());
                }
                if edit.comparison_radius > 1 && !self.filmstrip {
                    return Err("Allow a private filmstrip before widening the comparison.".into());
                }
                (PreviewView::Pulse { frame }, Some(edit))
            }
            other => (other, None),
        };
        let compare_gpu = matches!(&view, PreviewView::Optics { compare_gpu: true, .. });
        let (sequence_frame, compare_sdr, optical_keys) = match (&self.recipe, view) {
            (ClipRecipe::Pulse(range), PreviewView::Pulse { frame }) if (range.first..=range.last).contains(&frame) => (Some(frame), false, None),
            (ClipRecipe::Grade, PreviewView::Program { compare_sdr }) => (None, compare_sdr, None),
            (ClipRecipe::Optics(source), PreviewView::Optics { frame, keys, .. }) if (source.range.first..=source.range.last).contains(&frame) => {
                (Some(frame), false, Some(keys))
            }
            _ => return Err("Choose a preview for the enabled package and clip range.".into()),
        };
        let settings = match self.offer.settings {
            Settings::Grade { contrast, saturation, .. } => Settings::Grade { contrast, saturation, strength },
            Settings::Pulse { radius, max_stops, cut, .. } => Settings::Pulse { radius, max_stops, cut, strength },
            _ => return Err("Choose a Grade or Pulse package.".into()),
        };
        let mut pulse_cache = self.pulse_cache.clone();
        let signals = self.offer.required.frame_signals || self.offer.required.neighbors;
        let mut pulse_controls = pulse_control_key(&settings, values);
        if let Some(edit) = edit {
            let range = self.pulse_range().ok_or(STALE)?;
            pulse_controls.extend([
                (edit.first - range.first) as u32,
                (edit.last - range.first) as u32,
                edit.radius,
                edit.median_radius,
                edit.fade,
                u32::from(edit.protect),
            ]);
        }
        let grade_controls = if matches!(self.recipe, ClipRecipe::Grade) {
            std::iter::once(strength.to_bits()).chain(values.iter().map(|v| v.to_bits())).collect()
        } else {
            Vec::new()
        };
        let program = self.grant.program(&s.plugin_review, &self.target, values, settings)?;
        let cancelled = self.grant.cancellation();
        let target = self.target.clone();
        let name = self.offer.status.id.clone();
        let recipe = self.recipe.clone();
        let comparison_radius = if self.filmstrip { edit.map_or(1, |edit| edit.comparison_radius) } else { 0 };
        let request = Arc::new(());
        self.request = Some(request.clone());
        let mut grade_snapshot = self.grade_snapshot.take();
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).recording();
        let mut provider = if matches!(recipe, ClipRecipe::Grade) { provider.own_sources() } else { provider.private_sources([target.source]) };
        PreviewTask::start_reviewed(
            &self.offer.status.digest,
            move |interrupt| {
                let _request = cancelled.for_request(interrupt.clone())?;
                filmcraft_media::cancel::with_cancel(&interrupt, || {
                    let stop = || pulse::stopped(&cancelled);
                    if stop() {
                        return Err("Preview cancelled.".into());
                    }
                    if provider.pool.last_change() != target.media {
                        return Err(STALE.into());
                    }
                    if let Some(source) = recipe.optical_source() {
                        source.check(&provider.pool, &*provider.services).inspect_err(|_| cancelled.cancel())?;
                    }
                    let mut sdr_sample = None;
                    let mut gpu_report = None;
                    let proposal = match (&recipe, settings) {
                        (ClipRecipe::Optics(_), Settings::Grade { .. }) => {
                            let stack = program.optics().ok_or("The enabled package has no optical stack.")?;
                            let effect = filmcraft_render::optics::bake_effect(stack)?;
                            Proposal::Optics(optics::stage(&provider.project, &target, sequence_frame.ok_or(STALE)?, optical_keys.ok_or(STALE)?, effect)?)
                        }
                        (ClipRecipe::Grade, Settings::Grade { .. }) => {
                            let base = Arc::downgrade(&provider.project);
                            if grade_snapshot.as_ref().is_some_and(|snapshot| !Weak::ptr_eq(&snapshot.base, &base)) {
                                grade_snapshot = None;
                            }
                            if grade_snapshot.as_ref().is_none_or(|snapshot| snapshot.baked.controls != grade_controls) {
                                let baked = BakedGrade::new(grade_controls, program.grade()?);
                                if let Some(snapshot) = &mut grade_snapshot {
                                    snapshot.baked = baked;
                                } else {
                                    grade_snapshot = Some(GradeSnapshot { base, project: (*provider.project).clone(), baked });
                                }
                            }
                            let snapshot = grade_snapshot.as_ref().ok_or(STALE)?;
                            let grade = &snapshot.baked.grade;
                            if compare_sdr {
                                sdr_sample = Some(sample::render(
                                    |[r, g, b, a]| {
                                        let [r, g, b] = grade.rgb8([r, g, b]);
                                        [r, g, b, a]
                                    },
                                    |source, stop| {
                                        #[cfg(all(feature = "gpu-grade-sample", not(target_arch = "wasm32")))]
                                        {
                                            use craft_plugin_lab::portrait::{PixelAccelerator, PixelInputs};
                                            let [w, h] = sample::SIZE;
                                            let plan = grade.rgba8_compute(w, h)?;
                                            let selection = vec![255; source.len()];
                                            let input = PixelInputs { source, selection: &selection, brush: None, reference: None, second_reference: None };
                                            craft_pixel_gpu::Gpu.preview(&plan, input, stop)
                                        }
                                        #[cfg(not(all(feature = "gpu-grade-sample", not(target_arch = "wasm32"))))]
                                        {
                                            let _ = (source, stop);
                                            None
                                        }
                                    },
                                    &stop,
                                )?);
                            }
                            Proposal::Table(snapshot.baked.table.clone())
                        }
                        (ClipRecipe::Pulse(_), Settings::Pulse { radius, max_stops, cut, .. }) => {
                            let readings = pulse_cache.prepare(&provider, &target, &cancelled, signals)?;
                            let curve = pulse_cache.correction(pulse_controls, || {
                                let mut curve = Pulse { radius, max_stops, cut, strength }.correct(&readings, program.field())?;
                                if let Some(edit) = edit {
                                    edit.shape(recipe.pulse_range().ok_or("Missing clip range.")?, &mut curve, &stop)?;
                                }
                                Ok(curve)
                            })?;
                            Proposal::Exposure(curve)
                        }
                        _ => return Err("Choose a Grade or Pulse package.".into()),
                    };
                    let (size, rgba, comparison) =
                        if let (Some(range), Some(frame), Proposal::Exposure(curve)) = (recipe.pulse_range(), sequence_frame, &proposal) {
                            let review = pulse::ReviewFrame { range, frame, comparison_radius };
                            let (image, comparison) = pulse_cache.render(&mut provider, &target, review, curve, &name, &cancelled)?;
                            (image.size, image.rgba, comparison)
                        } else if let Proposal::Optics(optical) = &proposal {
                            #[cfg(all(feature = "gpu-grade-sample", not(target_arch = "wasm32")))]
                            let gpu = compare_gpu.then(craft_pixel_gpu::Gpu::comparison);
                            #[cfg(not(all(feature = "gpu-grade-sample", not(target_arch = "wasm32"))))]
                            let gpu: Option<filmcraft_render::optics::Comparison> = {
                                let _ = compare_gpu;
                                None
                            };
                            let img = filmcraft_render::optics::preview(
                                &provider.project,
                                target.sequence,
                                target.clip,
                                optical.time,
                                target.scale,
                                &provider,
                                filmcraft_render::optics::Review { effect: &optical.effect, comparison: gpu.as_ref() },
                            )?;
                            gpu_report = gpu.map(|c| c.report());
                            ([img.w, img.h], img.over_black_rgba8().into(), Vec::new())
                        } else {
                            let snapshot = grade_snapshot.as_mut().ok_or(STALE)?;
                            let opts = filmcraft_render::RenderOptions { scale: target.scale, captions: true, ..Default::default() };
                            let (w, h, rgba) = render_grade(&mut snapshot.project, &target, &name, &proposal, opts, &provider, &stop)?;
                            ([w, h], rgba.into(), Vec::new())
                        };
                    if stop() || provider.pool.last_change() != target.media {
                        return Err(STALE.into());
                    }
                    if let Some(source) = recipe.optical_source() {
                        source.check(&provider.pool, &*provider.services).inspect_err(|_| cancelled.cancel())?;
                    }
                    if !provider.offline_used().is_empty() {
                        return Err("Relink offline media before previewing.".into());
                    }
                    let readings = pulse_cache.readings.clone();
                    let media = pulse_cache.media.clone();
                    let pulse_cache = media.is_some().then_some(pulse_cache);
                    let optical_strength = match &proposal {
                        Proposal::Optics(optical) => Some(optical.strength),
                        _ => None,
                    };
                    Ok(Preview {
                        request,
                        proposal,
                        pulse_cache,
                        grade_snapshot,
                        readings,
                        media,
                        sequence_frame,
                        optical_strength,
                        gpu_report,
                        size,
                        rgba,
                        comparison,
                        sdr_sample,
                    })
                })
            },
            wake,
        )
    }

    pub fn apply(self, s: &mut Session, preview: Preview) -> Result<(), String> {
        self.check_preview(s, &preview)?;
        if !preview.has_changes() {
            return Err("There is no change in the grading tracks.".into());
        }
        let label = match &self.recipe {
            ClipRecipe::Optics(_) => "Apply Optical Stack",
            ClipRecipe::Pulse(_) => "Apply Pulse",
            ClipRecipe::Grade => "Apply Color Grade",
        };
        let current = Target::capture(s)?;
        self.grant.finish(&s.plugin_review, &current)?;
        let media = s.media.clone();
        let services = s.services.clone();
        s.edit(label, |project, state| {
            if let Some(source) = self.recipe.optical_source() {
                source.check(&media, &*services).map_err(EngineError::Other)?;
            }
            if let Some(snapshot) = &preview.media
                && pulse::MediaSnapshot::read(project, &media, &*services, &current, &|| false).map_err(EngineError::Other)?.as_ref() != Some(snapshot.as_ref())
            {
                return Err(EngineError::Other(STALE.into()));
            }
            let selected = attach(project, &current, &self.offer.status.id, &preview.proposal)?;
            if media.last_change() != current.media {
                return Err(EngineError::Other(STALE.into()));
            }
            if selected.is_some() {
                state.selected_effect = selected;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}

impl BakedGrade {
    fn new(controls: Vec<u32>, grade: craft_plugin_review::recipe::Grade) -> Self {
        let table = grade.cube().into();
        Self { controls, grade, table }
    }
}

fn render_grade(
    project: &mut Project,
    target: &Target,
    name: &str,
    proposal: &Proposal,
    opts: filmcraft_render::RenderOptions,
    provider: &crate::media_pool::PoolProvider,
    stop: &impl Fn() -> bool,
) -> Result<(usize, usize, Vec<u8>), String> {
    let lut_count = project.luts.len();
    let next_id = project.next_id;
    attach(project, target, name, proposal).map_err(|e| e.to_string())?;
    let frame = if stop() {
        Ok(None)
    } else {
        filmcraft_render::optics::checked_frame(provider, |sources| filmcraft_render::try_monitor_rgba8(project, target.sequence, target.time, opts, sources))
    };
    let (_, item) = project.sequence_mut(target.sequence).and_then(|q| q.find_item_mut(target.clip)).ok_or(STALE)?;
    item.effects.pop();
    project.luts.truncate(lut_count);
    project.next_id = next_id;
    frame?.ok_or_else(|| "Preview cancelled.".into())
}

fn pulse_control_key(settings: &Settings, values: &[f32]) -> Vec<u32> {
    let Settings::Pulse { radius, max_stops, cut, strength } = *settings else { return Vec::new() };
    [radius as u32, max_stops.to_bits(), cut.to_bits(), strength.to_bits()].into_iter().chain(values.iter().map(|v| v.to_bits())).collect()
}

fn attach(project: &mut Project, target: &Target, name: &str, proposal: &Proposal) -> crate::Result<Option<crate::EffectSel>> {
    let effect = match proposal {
        Proposal::Optics(optical) => optical.effect.clone(),
        Proposal::Table(table) => {
            let mut effect = grading_effect()?;
            let id = if let Some(lut) = project.luts.iter().find(|l| l.format == "cube" && l.text.as_ref() == table.as_ref()) {
                lut.id.clone()
            } else {
                let id = format!("lut{}", project.alloc_id());
                project.luts.push(ProjectLut { id: id.clone(), name: name.into(), source_path: None, format: "cube".into(), text: table.clone() });
                id
            };

            effect.params.insert("input_lut".into(), Param::new(ParamValue::Text(format!("lib:{id}"))));
            effect
        }
        Proposal::Exposure(curve) => {
            let mut effect = grading_effect()?;
            pulse::keys(project, target, curve, &mut effect).map_err(EngineError::Other)?;
            effect
        }
    };
    let q = project.sequence_mut(target.sequence).ok_or(EngineError::NoSequence)?;
    let (_, item) = q.find_item_mut(target.clip).ok_or_else(|| EngineError::Other(STALE.into()))?;
    let index = item.effects.len();
    item.effects.push(effect);
    Ok(if matches!(proposal, Proposal::Optics(_)) { crate::EffectSel::of(item.id, &item.effects, index) } else { None })
}

fn grading_effect() -> crate::Result<EffectInstance> {
    find_effect("lumetri").map(|def| def.instance()).ok_or_else(|| EngineError::Other("Color Grading is unavailable.".into()))
}
