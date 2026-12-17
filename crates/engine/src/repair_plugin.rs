//! One movie, one frozen playhead window, one native clip edit.
pub use crate::plugin_review::Package;
use crate::{Session, cue_plugin::Target as SequenceTarget};
use craft_field::frames::Restore;
use craft_plugin_review::{
    PreviewTask,
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{ClipId, FileStamp, ItemId, MediaRef, Param, ParamValue, effect::package_repair_def};
use filmcraft_render::repair;
use filmcraft_time::Tick;
use std::sync::atomic::Ordering;

const STALE: &str = "The shot, playhead or media changed. Reopen Temporal Repair.";
const SELECT: &str = "Select one enabled movie on a visible, unlocked track and park on it.";

#[derive(Clone, PartialEq)]
pub struct Target {
    session: SequenceTarget,
    sequence: ItemId,
    clip: ClipId,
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
        let time = s.playhead();
        if selected.next().is_some() || track.locked || !track.enabled || !clip.range().contains(time) {
            return Err(SELECT.into());
        }
        if clip.has_standard_effects()
            || track.transitions.iter().any(|tr| tr.from == Some(clip.id) || tr.to == Some(clip.id) || (tr.start < clip.end() && clip.start < tr.end()))
        {
            return Err("Remove added effects and attached or overlapping transitions before repair.".into());
        }
        let rate = q.settings.frame_rate;
        if clip.duration < rate.tick_of(3) {
            return Err("Leave at least three frames in this shot.".into());
        }
        let plan = repair::plan(&s.project, q, clip, time, Restore { threshold: 1.0, tolerance: 0.0, strength: 1.0 })?;
        let movie = s.project.item(clip.item).and_then(|i| i.as_media()).ok_or(SELECT)?;
        let MediaRef::File { path } = &movie.media else { return Err(SELECT.into()) };
        if s.media.offline_status(clip.item).is_some() {
            return Err("Relink this movie first.".into());
        }
        let path = s.media.follow(path).map_err(|_| STALE)?;
        let stamp = s.services.file_stamp(&path).map_err(|_| STALE)?.ok_or(STALE)?;
        if movie.last_read.as_ref().and_then(|r| r.stamp).is_some_and(|old| old != stamp) {
            return Err("The movie changed since import. Refresh or relink it before repair.".into());
        }
        let first = rate.frame_at(clip.source_in);
        let last = first + rate.frame_at(clip.duration) - 1;
        let reads = plan.reads().iter().map(|r| r.index.to_string()).collect::<Vec<_>>().join(", ");
        let label = format!("{} · {}\nShot {}–{} · preview source frames {} (zero-based)", session.name(), clip.name, first, last, reads);
        Ok(Self {
            session,
            frame_epoch: s.plugin_frame_epoch,
            sequence: s.renderable_sequence(1.0).map_err(|e| e.to_string())?,
            clip: clip.id,
            item: clip.item,
            path,
            stamp,
            media: s.media.last_change(),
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
        let Command::Restore(settings) = &offer.tool.command else {
            s.clear_plugin_review();
            return Err("Choose a Temporal Repair package.".into());
        };
        if settings.strength == 0.0 {
            s.clear_plugin_review();
            return Err("Choose a repair with positive strength.".into());
        }
        Ok(Consent { target: self.clone(), settings: *settings, offer })
    }
}

pub struct Consent {
    target: Target,
    settings: Restore,
    offer: ToolOffer,
}
impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn settings(&self) -> String {
        let Restore { threshold, tolerance, strength } = self.settings;
        format!("Threshold {threshold} · Tolerance {tolerance} · Strength {strength}")
    }
    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<Job, String> {
        let Self { target, settings, offer } = self;
        target.check(s)?;
        let grant = s.plugin_review.enable_tool(&offer, target.clone())?;
        let ticket = grant.begin(&s.plugin_review, &target)?;
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([target.item]);
        PreviewTask::start_interruptible(
            move |interrupt| {
                filmcraft_media::cancel::with_cancel(&interrupt, || {
                    let stop = || interrupt.load(Ordering::Acquire) || ticket.is_cancelled();
                    let unchanged =
                        || provider.pool.last_change() == target.media && provider.services.file_stamp(&target.path).ok().flatten() == Some(target.stamp);
                    if !unchanged() {
                        return Err(STALE.into());
                    }
                    let q = provider.project.sequence(target.sequence).ok_or(STALE)?;
                    let (_, clip) = q.find_item(target.clip).ok_or(STALE)?;
                    let (before, after) = repair::frame(&provider.project, q, clip, target.time, settings, &provider, &stop)?;
                    let mut samples = Vec::new();
                    for mut image in [before, after] {
                        while image.w.max(image.h) > 512 {
                            if stop() {
                                return Err("Preview cancelled.".into());
                            }
                            image = image.downsample2();
                        }
                        if image.w == 0 || image.h == 0 {
                            return Err("Cannot allocate the repair preview.".into());
                        }
                        filmcraft_render::colorman::to_display(&mut image, &q.settings.color);
                        samples.push(([image.w, image.h], image.over_black_rgba8()));
                    }
                    if stop() {
                        return Err("Preview cancelled.".into());
                    }
                    if !unchanged() {
                        return Err(STALE.into());
                    }
                    Ok(Preview { target, settings, grant, ticket, samples })
                })
            },
            wake,
        )
    }
}
pub type Job = PreviewTask<Preview>;
pub struct Preview {
    target: Target,
    settings: Restore,
    grant: ToolGrant<Target>,
    ticket: Ticket,
    samples: Vec<([usize; 2], Vec<u8>)>,
}
impl Preview {
    pub fn samples(&self) -> &[([usize; 2], Vec<u8>)] {
        &self.samples
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.target.check(s)?;
        self.grant.check(&s.plugin_review, &self.target)
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        let current = Target::capture(s)?;
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        let media = s.media.clone();
        let services = s.services.clone();
        let Restore { threshold, tolerance, strength } = self.settings;
        let mut effect = package_repair_def().instance();
        for (key, value) in [("threshold", threshold), ("tolerance", tolerance), ("strength", strength)] {
            effect.params.insert(key.into(), Param::new(ParamValue::Float(value.into())));
        }
        s.edit_sequence("Apply Temporal Repair", |q, _, _| {
            if media.last_change() != current.media || services.file_stamp(&current.path).ok().flatten() != Some(current.stamp) {
                return Err(crate::EngineError::Other(STALE.into()));
            }
            let (_, clip) = q.find_item_mut(current.clip).ok_or_else(|| crate::EngineError::Other(STALE.into()))?;
            clip.effects.push(effect);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}
