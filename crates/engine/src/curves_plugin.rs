//! Approve native curve points and an optional copy of the selected clip mask.
pub use crate::plugin_review::Package;
use crate::{EffectSel, EngineError, Session, cue_plugin::Target as SequenceTarget, masks::MaskSel};
pub use craft_field::adjust::{Channel, Curves};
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
        let session = SequenceTarget::capture(s)?;
        let q = s.active_sequence().ok_or(SELECT)?;
        q.check()?;
        let mut selected = q.video_tracks.iter().flat_map(|track| track.items.iter().filter(|c| s.state.selection.contains(&c.id)).map(move |c| (track, c)));
        let (track, clip) = selected.next().ok_or(SELECT)?;
        let time = q.settings.frame_rate.snap(s.playhead());
        if selected.next().is_some() || track.locked || !track.enabled || !clip.enabled || !clip.range().contains(time) {
            return Err(SELECT.into());
        }
        if clip.effect("lumetri").is_some() {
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
        let mask = s.state.selected_mask;
        let area = if let Some(sel) = mask {
            let m = selected_mask(clip, sel)?;
            let path = m.path_at(clip.effect_time_at(time));
            if m.mode == MaskMode::None || m.color.is_some() || !path.closed || path.vertices.len() < 3 {
                return Err("Choose a closed, active shape mask without a color range.".into());
            }
            format!("Copy mask {} from effect {} · {}", sel.mask + 1, sel.effect + 1, m.name)
        } else {
            "Whole clip · no effect mask".into()
        };
        let label = format!("{} · {} · {} · frame {}\n{area}", session.name(), track.name, clip.name, q.settings.frame_rate.frame_at(time));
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
        let Command::Curves(points) = &offer.tool.command else {
            s.clear_plugin_review();
            return Err("Choose a curve adjustment package.".into());
        };
        points.validate().inspect_err(|_| s.clear_plugin_review())?;
        Ok(Consent { scope: Scope { target: self.clone(), points: points.clone() }, offer })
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
}

impl Scope {
    fn stage(&self, project: &mut Project) -> Result<EffectInstance, String> {
        self.points.validate()?;
        let (_, clip) = project.sequence_mut(self.target.sequence).and_then(|q| q.find_item_mut(self.target.clip)).ok_or(STALE)?;
        let mut effect = find_effect("lumetri").ok_or("Color Grading is unavailable.")?.instance();
        effect.param_mut("curves_on").ok_or(STALE)?.value = ParamValue::Bool(true);
        for (channel, id) in Channel::ALL.into_iter().zip(["curve_luma", "curve_red", "curve_green", "curve_blue"]) {
            effect.param_mut(id).ok_or(STALE)?.value = ParamValue::Curve(self.points.normalized(channel)?);
        }
        if let Some(sel) = self.target.mask {
            effect.masks.push(selected_mask(clip, sel)?.clone());
        }
        clip.effects.push(effect.clone());
        Ok(effect)
    }
}

pub struct Consent {
    scope: Scope,
    offer: ToolOffer,
}
impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn points(&self) -> &Curves {
        &self.scope.points
    }
    pub fn set_control(&mut self, channel: Channel, index: usize, point: [u8; 2]) -> Result<(), &'static str> {
        self.scope.points.set_control(channel, index, point)
    }
    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<Job, String> {
        self.scope.target.check(s)?;
        self.scope.points.validate()?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.scope.clone())?;
        let ticket = grant.begin(&s.plugin_review, &self.scope)?;
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([self.scope.target.item]).recording();
        PreviewTask::start_interruptible(
            move |interrupt| {
                let _request = grant.cancellation().for_request(interrupt.clone())?;
                filmcraft_media::cancel::with_cancel(&interrupt, || {
                    let t = &self.scope.target;
                    let check = || -> Result<(), String> {
                        if interrupt.load(Ordering::Acquire) || ticket.is_cancelled() {
                            return Err("Preview cancelled.".into());
                        }
                        if provider.pool.last_change() != t.media || provider.services.file_stamp(&t.path).ok().flatten() != Some(t.stamp) {
                            return Err(STALE.into());
                        }
                        Ok(())
                    };
                    check()?;
                    provider.source(t.item).ok_or("Cannot open a private copy of the clip.")?;
                    let render = |project: &Project| -> Result<Sample, String> {
                        check()?;
                        let mut image = checked_frame(&provider, |sources| {
                            filmcraft_render::render_sequence(
                                project,
                                t.sequence,
                                t.time,
                                RenderOptions { scale: 1.0, captions: true, ..Default::default() },
                                sources,
                            )
                        })?;
                        check()?;
                        let q = project.sequence(t.sequence).ok_or(STALE)?;
                        if (image.w, image.h) != filmcraft_render::output_size(q, 1.0) || !provider.offline_used().is_empty() {
                            return Err("The clip could not be rendered online.".to_owned());
                        }
                        while image.w.max(image.h) > 512 {
                            check()?;
                            image = image.downsample2();
                        }
                        if image.w == 0 || image.h == 0 {
                            return Err("Cannot allocate preview.".into());
                        }
                        Ok(([image.w, image.h], image.over_black_rgba8()))
                    };
                    let before = render(&provider.project)?;
                    let mut draft = (*provider.project).clone();
                    let effect = self.scope.stage(&mut draft)?;
                    let after = render(&draft)?;
                    check()?;
                    Ok(Preview { consent: self, grant, ticket, effect, samples: [before, after] })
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
    grant: ToolGrant<Scope>,
    ticket: Ticket,
    effect: EffectInstance,
    samples: [Sample; 2],
}
impl Preview {
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }
    pub fn revise(self) -> Consent {
        self.consent
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.consent.scope.target.check(s)?;
        self.grant.check(&s.plugin_review, &self.consent.scope)
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        let current = Scope { target: Target::capture(s)?, points: self.consent.scope.points };
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        let t = current.target;
        let media = s.media.clone();
        let services = s.services.clone();
        s.edit_sequence("Apply Curve Adjustment", |q, _, state| {
            if media.last_change() != t.media || services.file_stamp(&t.path).ok().flatten() != Some(t.stamp) {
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
