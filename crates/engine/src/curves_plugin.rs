//! Approve native curve points and an optional copy of the selected clip mask.
pub use crate::plugin_review::Package;
use crate::{EffectSel, EngineError, Session, cue_plugin::Target as SequenceTarget, masks::MaskSel};
pub use craft_field::adjust::{Channel, Curves};
use craft_field::matching::Shot;
use craft_plugin_review::{
    PreviewTask,
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_media::MediaKind;
use filmcraft_project::{ClipId, EffectInstance, FileStamp, ItemId, MaskMode, MediaRef, ParamValue, Project, TrackItem, find_effect};
use filmcraft_render::{RenderOptions, SourceProvider, optics::checked_frame};
use filmcraft_time::Tick;
use std::sync::atomic::Ordering;

const STALE: &str = "The clip, mask, frame or source changed. Reopen Curve Adjustment.";
const SELECT: &str = "Select one enabled movie or still on a visible, unlocked track and park on it.";

#[derive(Clone, PartialEq)]
pub struct Target {
    session: SequenceTarget,
    sequence: ItemId,
    selection: Vec<ClipId>,
    clip: ClipId,
    mask: Option<MaskSel>,
    item: ItemId,
    path: String,
    stamp: FileStamp,
    media: u64,
    frame_epoch: u64,
    time: Tick,
    label: String,
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        Self::capture_at(s, None)
    }
    fn capture_at(s: &Session, reference: Option<i64>) -> Result<Self, String> {
        let session = SequenceTarget::capture(s)?;
        let q = s.active_sequence().ok_or(SELECT)?;
        q.check()?;
        let rate = q.settings.frame_rate;
        let time = match reference {
            Some(frame) if (0..=rate.frame_at(Tick::MAX)).contains(&frame) => rate.tick_of(frame),
            Some(_) => return Err("Enter a valid sequence frame.".into()),
            None => rate.snap(s.playhead()),
        };
        let mut selected = q.video_tracks.iter().flat_map(|track| {
            track
                .items
                .iter()
                .filter(move |c| if reference.is_some() { track.enabled && c.enabled && c.range().contains(time) } else { s.state.selection.contains(&c.id) })
                .map(move |c| (track, c))
        });
        let selection_error = if reference.is_some() { "Choose a reference frame with one visible clip on an unlocked track." } else { SELECT };
        let (track, clip) = selected.next().ok_or(selection_error)?;
        if selected.next().is_some() || track.locked || !track.enabled || !clip.enabled || !clip.range().contains(time) {
            return Err(selection_error.into());
        }
        if reference.is_none() && clip.effect("lumetri").is_some() {
            return Err("This clip already has Color Grading. Edit its existing curves in Effect Controls.".into());
        }
        if q.video_tracks.iter().filter(|t| t.enabled).any(|t| {
            t.items.iter().any(|c| c.enabled && c.id != clip.id && c.range().contains(time))
                || t.transitions.iter().any(|tr| tr.start <= time && time < tr.end())
        }) || !clip.effects.iter().all(filmcraft_render::optics::can_preview_with)
        {
            return Err("Choose a frame with only this clip visible, outside transitions and effects that read other frames or tracks.".into());
        }
        let media = s.project.item(clip.item).and_then(|i| i.as_media()).ok_or(SELECT)?;
        let MediaRef::File { path } = &media.media else { return Err(SELECT.into()) };
        if !matches!(media.info.kind, MediaKind::Movie | MediaKind::Still)
            || media.info.video.is_none()
            || media.offline
            || s.media.offline_status(clip.item).is_some()
        {
            return Err("Choose an online movie or still.".into());
        }
        let path = s.media.follow(path).map_err(|_| STALE)?;
        let stamp = s.services.file_stamp(&path).ok().flatten().ok_or(STALE)?;
        if media.last_read.as_ref().and_then(|r| r.stamp).is_some_and(|old| old != stamp) {
            return Err("Refresh or relink the changed file before reviewing curves.".into());
        }
        if media.info.kind == MediaKind::Still && stamp.size > crate::media_pool::PROBE_WHOLE_FILE_MAX {
            return Err("Choose a still of at most 64 MiB for private review.".into());
        }
        let mask = if reference.is_none() { s.state.selected_mask } else { None };
        let area = if reference.is_some() {
            "Visible pixels · read only".into()
        } else if let Some(sel) = mask {
            let m = selected_mask(clip, sel)?;
            let path = m.path_at(clip.effect_time_at(time));
            if m.mode == MaskMode::None || m.color.is_some() || !path.closed || path.vertices.len() < 3 {
                return Err("Choose a closed, active shape mask without a color range.".into());
            }
            format!("Copy mask {} from effect {} · {}", sel.mask + 1, sel.effect + 1, m.name)
        } else {
            "Whole clip · no effect mask".into()
        };
        let label = format!("{} · {} · {} (#{}), frame {}\n{area}", session.name(), track.name, clip.name, clip.id.0, rate.frame_at(time));
        Ok(Self {
            session,
            sequence: s.renderable_sequence(1.0).map_err(|e| e.to_string())?,
            selection: s.state.selection.clone(),
            clip: clip.id,
            mask,
            item: clip.item,
            path,
            stamp,
            media: s.media.last_change(),
            frame_epoch: s.plugin_frame_epoch,
            time,
            label,
        })
    }
    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        if self != &Self::capture(s)? {
            return Err(STALE.into());
        }
        Ok(())
    }
    pub fn open(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        let offer = s.open_tool(package)?;
        let points = match &offer.tool.command {
            Command::Curves(points) => points.clone(),
            Command::Match(transfer) => {
                transfer.validate().inspect_err(|_| s.clear_plugin_review())?;
                if let Err(e) = self.matchable(s) {
                    s.clear_plugin_review();
                    return Err(e);
                }
                Curves::default()
            }
            _ => {
                s.clear_plugin_review();
                return Err("Choose a curve adjustment package.".into());
            }
        };
        points.validate().inspect_err(|_| s.clear_plugin_review())?;
        Ok(Consent { scope: Scope { target: self.clone(), points, reference: None }, offer, measurements: None })
    }
    fn matchable(&self, s: &Session) -> Result<(), String> {
        let q = s.active_sequence().ok_or(STALE)?;
        let (_, clip) = q.find_item(self.clip).ok_or(STALE)?;
        if clip.time_interpolation != filmcraft_project::TimeInterpolation::FrameSampling {
            return Err("Choose Frame Sampling on both clips to avoid reading adjacent frames.".into());
        }
        let media = s.project.item(self.item).and_then(|i| i.as_media()).ok_or(STALE)?;
        let video = media.info.video.as_ref().ok_or(STALE)?;
        let space = media.interpret.color_space.unwrap_or_else(|| filmcraft_color::ColorSpace::from_info(&video.color));
        if space.is_hdr() {
            return Err("Choose SDR clips. HDR and log footage cannot be measured here.".into());
        }
        if !q.settings.color.is_plain() {
            return Err("Use a standard Rec. 709 sequence for sRGB SDR curve matching.".into());
        }
        Ok(())
    }
}

fn selected_mask(clip: &TrackItem, sel: MaskSel) -> Result<&filmcraft_project::Mask, &'static str> {
    clip.effects
        .get(sel.effect)
        .filter(|_| sel.clip == clip.id)
        .and_then(|e| e.masks.get(sel.mask))
        .ok_or("Select a mask on the target clip or clear the mask selection.")
}

#[derive(Clone, PartialEq)]
struct Scope {
    target: Target,
    points: Curves,
    reference: Option<(i64, Box<Target>)>,
}

impl Scope {
    fn check(&self, s: &Session) -> Result<(), String> {
        self.target.check(s)?;
        if let Some((frame, source)) = &self.reference
            && **source != Target::capture_at(s, Some(*frame))?
        {
            return Err(STALE.into());
        }
        Ok(())
    }
    fn inputs(&self) -> impl Iterator<Item = &Target> {
        std::iter::once(&self.target).chain(self.reference.iter().map(|(_, r)| r.as_ref()))
    }
    fn stage(&self, points: &Curves, project: &mut Project) -> Result<EffectInstance, String> {
        points.validate()?;
        let (_, clip) = project.sequence_mut(self.target.sequence).and_then(|q| q.find_item_mut(self.target.clip)).ok_or(STALE)?;
        let mut effect = find_effect("lumetri").ok_or("Color Grading is unavailable.")?.instance();
        effect.param_mut("curves_on").ok_or(STALE)?.value = ParamValue::Bool(true);
        for (channel, id) in Channel::ALL.into_iter().zip(["curve_luma", "curve_red", "curve_green", "curve_blue"]) {
            effect.param_mut(id).ok_or(STALE)?.value = ParamValue::Curve(points.normalized(channel)?);
        }
        if let Some(sel) = self.target.mask {
            effect.masks.push(selected_mask(clip, sel)?.clone());
        }
        clip.effects.push(effect.clone());
        Ok(effect)
    }
}

#[derive(Clone, Copy)]
pub struct Measurements {
    pub reference_rgb: [u8; 3],
    pub target_rgb: [u8; 3],
    pub confidence: f32,
}

fn mean(shot: Shot<'_>, cancelled: impl Fn() -> bool) -> Result<[u8; 3], String> {
    let mut sums = [0u64; 3];
    let mut weight = 0;
    for (i, pixel) in shot.rgba.chunks_exact(4).enumerate() {
        if i % 4096 == 0 && cancelled() {
            return Err("Preview cancelled.".into());
        }
        let alpha = u64::from(pixel[3]);
        weight += alpha;
        for (sum, &v) in sums.iter_mut().zip(pixel) {
            *sum += u64::from(v) * alpha;
        }
    }
    if weight == 0 {
        return Err("No visible pixels.".into());
    }
    Ok(sums.map(|v| ((v + weight / 2) / weight) as u8))
}

pub struct Consent {
    measurements: Option<Measurements>,
    scope: Scope,
    offer: ToolOffer,
}
impl Consent {
    pub fn match_strength(&self) -> Option<f32> {
        if let Command::Match(t) = &self.offer.tool.command { Some(t.strength) } else { None }
    }
    pub fn reference(&self) -> Option<&str> {
        self.scope.reference.as_ref().map(|(_, r)| r.label())
    }
    pub fn measurements(&self) -> Option<Measurements> {
        self.measurements
    }
    pub fn clear_reference(&mut self) {
        if self.match_strength().is_some() {
            self.scope.reference = None;
            self.measurements = None;
            self.scope.points = Curves::default();
        }
    }
    pub fn select_reference(&mut self, s: &Session, frame: i64) -> Result<(), String> {
        if self.match_strength().is_none() {
            return Err("This package takes no reference.".into());
        }
        self.clear_reference();
        self.scope.target.check(s)?;
        let source = Target::capture_at(s, Some(frame))?;
        if source.clip == self.scope.target.clip {
            return Err("Choose a different clip as the reference.".into());
        }
        source.matchable(s)?;
        self.scope.reference = Some((frame, Box::new(source)));
        Ok(())
    }
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn points(&self) -> &Curves {
        &self.scope.points
    }
    pub fn set_control(&mut self, channel: Channel, index: usize, point: [u8; 2]) -> Result<(), &'static str> {
        if self.match_strength().is_some() && self.measurements.is_none() {
            return Err("Measure both frames first.");
        }
        self.scope.points.set_control(channel, index, point)
    }
    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<Job, String> {
        self.scope.check(s)?;
        if self.match_strength().is_some() && self.reference().is_none() {
            return Err("Choose a reference frame first.".into());
        }
        self.scope.points.validate()?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.scope.clone())?;
        let ticket = grant.begin(&s.plugin_review, &self.scope)?;
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources(self.scope.inputs().map(|t| t.item)).recording();
        let digest = self.offer.status.digest.clone();
        PreviewTask::start_reviewed(
            &digest,
            move |interrupt| {
                let _request = grant.cancellation().for_request(interrupt.clone())?;
                filmcraft_media::cancel::with_cancel(&interrupt, || {
                    let t = &self.scope.target;
                    let cancelled = || interrupt.load(Ordering::Acquire) || ticket.is_cancelled();
                    let check = || -> Result<(), String> {
                        if cancelled() {
                            return Err("Preview cancelled.".into());
                        }
                        if provider.pool.last_change() != t.media
                            || self.scope.inputs().any(|input| provider.services.file_stamp(&input.path).ok().flatten() != Some(input.stamp))
                        {
                            return Err(STALE.into());
                        }
                        Ok(())
                    };
                    check()?;
                    provider.source(t.item).ok_or("Cannot open a private copy of the clip.")?;
                    let render = |project: &Project, input: &Target| -> Result<filmcraft_render::Image, String> {
                        check()?;
                        let image = checked_frame(&provider, |sources| {
                            filmcraft_render::render_sequence(
                                project,
                                t.sequence,
                                input.time,
                                RenderOptions { scale: 1.0, captions: self.scope.reference.is_none(), ..Default::default() },
                                sources,
                            )
                        })?;
                        check()?;
                        let q = project.sequence(t.sequence).ok_or(STALE)?;
                        if (image.w, image.h) != filmcraft_render::output_size(q, 1.0) || !provider.offline_used().is_empty() {
                            return Err("The clip could not be rendered online.".to_owned());
                        }
                        Ok(image)
                    };
                    let sample = |mut image: filmcraft_render::Image| -> Result<Sample, String> {
                        while image.w.max(image.h) > 512 {
                            check()?;
                            image = image.downsample2();
                        }
                        if image.w == 0 || image.h == 0 {
                            return Err("Cannot allocate preview.".into());
                        }
                        Ok(([image.w, image.h], image.over_black_rgba8()))
                    };
                    let original = render(&provider.project, t)?;
                    let mut points = self.scope.points.clone();
                    let mut measurements = self.measurements;
                    let before = if let (Command::Match(transfer), Some((_, reference)), None) = (&self.offer.tool.command, &self.scope.reference, measurements)
                    {
                        check()?;
                        let target_pixels = original.to_rgba8();
                        let before = sample(original)?;
                        check()?;
                        provider.source(reference.item).ok_or("Cannot open the private reference clip.")?;
                        let image = render(&provider.project, reference)?;
                        let pixels = image.to_rgba8();
                        let source = Shot { width: image.w as u32, height: image.h as u32, rgba: &pixels, mask: None };
                        let target = Shot { rgba: &target_pixels, ..source };
                        drop(image);
                        let estimate = transfer.estimate(source, target, cancelled)?;
                        measurements = Some(Measurements {
                            reference_rgb: mean(source, cancelled)?,
                            target_rgb: mean(target, cancelled)?,
                            confidence: estimate.confidence,
                        });
                        points = estimate.curves;
                        before
                    } else {
                        sample(original)?
                    };
                    check()?;
                    let mut draft = (*provider.project).clone();
                    let effect = self.scope.stage(&points, &mut draft)?;
                    let after = sample(render(&draft, t)?)?;
                    check()?;
                    Ok(Preview { consent: self, grant, ticket, effect, points, measurements, samples: [before, after] })
                })
            },
            wake,
        )
    }
}

pub type Job = PreviewTask<Preview>;
type Sample = ([usize; 2], Vec<u8>);
pub struct Preview {
    consent: Consent,
    points: Curves,
    measurements: Option<Measurements>,
    grant: ToolGrant<Scope>,
    ticket: Ticket,
    effect: EffectInstance,
    samples: [Sample; 2],
}
impl Preview {
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }
    pub fn points(&self) -> &Curves {
        &self.points
    }
    pub fn measurements(&self) -> Option<Measurements> {
        self.measurements
    }
    pub fn reference(&self) -> Option<&str> {
        self.consent.reference()
    }
    pub fn revise(mut self) -> Consent {
        self.consent.scope.points = self.points;
        self.consent.measurements = self.measurements;
        self.consent
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.consent.scope.check(s)?;
        self.grant.check(&s.plugin_review, &self.consent.scope)
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        let current = self.consent.scope;
        current.check(s)?;
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        let t = &current.target;
        let media = s.media.clone();
        let services = s.services.clone();
        s.edit_sequence("Apply Curve Adjustment", |q, _, state| {
            if media.last_change() != t.media || current.inputs().any(|input| services.file_stamp(&input.path).ok().flatten() != Some(input.stamp)) {
                return Err(EngineError::Other(STALE.into()));
            }
            let (_, clip) = q.find_item_mut(t.clip).ok_or_else(|| EngineError::Other(STALE.into()))?;
            let index = clip.effects.len();
            clip.effects.push(self.effect);
            state.selected_effect = EffectSel::of(t.clip, &clip.effects, index);
            state.selected_mask = t.mask.map(|_| MaskSel { clip: t.clip, effect: index, mask: 0 });
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}
