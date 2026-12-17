//! One movie, one reviewed source window, one native clip edit.
mod window;
pub use crate::plugin_review::Package;
use crate::{Session, cue_plugin::Target as SequenceTarget};
use craft_field::frames::Restore;
use craft_plugin_review::{
    PreviewTask,
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{ClipId, FileStamp, ItemId, MediaRef};
use filmcraft_render::repair::{self, Settings};
use filmcraft_time::Tick;
pub(crate) use window::WindowStore;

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
    shot: repair::Shot,
    media: u64,
    frame_epoch: u64,
    time: Tick,
    label: String,
    first: i64,
    last: i64,
    current: i64,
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
        if clip.has_standard_effects() {
            return Err("Remove added effects and attached or overlapping transitions before repair.".into());
        }
        let rate = q.settings.frame_rate;
        if clip.duration < rate.tick_of(2) {
            return Err("Leave at least two frames in this shot.".into());
        }
        repair::plan(&s.project, q, clip, time, Restore { threshold: 1.0, tolerance: 0.0, strength: 1.0 })?;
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
        let shot = repair::Shot::capture(&s.project, clip)?;
        let step = rate.frame_duration().0;
        let first = clip.source_in.0 / step;
        let last = first + clip.duration.0 / step - 1;
        let current = first + (time - clip.start).0 / step;
        let label = format!("{} · {}\nShot {first}–{last} (zero-based source frames)", session.name(), clip.name);
        Ok(Self {
            first,
            last,
            current,
            session,
            frame_epoch: s.plugin_frame_epoch,
            sequence: s.renderable_sequence(1.0).map_err(|e| e.to_string())?,
            clip: clip.id,
            item: clip.item,
            path,
            stamp,
            shot,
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
        let settings = match &offer.tool.command {
            Command::Restore(_) if self.last - self.first < 2 => {
                s.clear_plugin_review();
                return Err("Restore requires at least three frames in this shot.".into());
            }
            Command::Restore(r) if r.strength > 0.0 => Settings::Restore(*r),
            Command::Flow(f) => Settings::Flow(*f),
            other => {
                s.clear_plugin_review();
                return Err(
                    if matches!(other, Command::Restore(_)) { "Choose a repair with positive strength." } else { "Choose a Restore or Flow package." }.into()
                );
            }
        };
        let store = WindowStore::default();
        let window = window::Lease::new(&store);
        s.repair_window = Some(store);
        let consent = Consent { target: self.clone(), settings, offer, frame: self.current, window, grant: None };
        consent.preflight(s).inspect_err(|_| s.clear_plugin_review())?;
        Ok(consent)
    }
}

pub struct Consent {
    target: Target,
    settings: Settings,
    offer: ToolOffer,
    window: window::Lease,
    grant: Option<ToolGrant<Target>>,
    frame: i64,
}
impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn settings(&self) -> String {
        match self.settings {
            Settings::Restore(r) => format!("Threshold {} · Tolerance {} · Strength {}", r.threshold, r.tolerance, r.strength),
            Settings::Flow(f) => format!("Radius {} px · Time {} · Shutter {} · Minimum speed {} px/frame", f.radius, f.time, f.shutter, f.min_speed),
        }
    }
    pub fn is_flow(&self) -> bool {
        matches!(self.settings, Settings::Flow(_))
    }
    pub fn range(&self) -> std::ops::RangeInclusive<i64> {
        self.target.first..=self.target.last
    }
    pub fn frame(&self) -> i64 {
        self.frame
    }
    pub fn scrub(&mut self, frame: i64) {
        self.frame = frame.clamp(self.target.first, self.target.last);
    }
    pub fn reads(&self) -> String {
        let i = self.frame;
        match self.settings {
            Settings::Restore(_) if i > self.target.first && i < self.target.last => format!("{i}, {}, {}", i - 1, i + 1),
            Settings::Flow(_) if i < self.target.last => format!("{i}, {}", i + 1),
            _ => i.to_string(),
        }
    }
    fn preflight(&self, s: &Session) -> Result<Tick, String> {
        let q = s.active_sequence().ok_or(STALE)?;
        let (_, clip) = q.find_item(self.target.clip).ok_or(STALE)?;
        let time = clip.start + q.settings.frame_rate.tick_of(self.frame - self.target.first);
        repair::plan(&s.project, q, clip, time, self.settings)?;
        Ok(time)
    }
    pub fn preview(mut self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<Job, String> {
        self.target.check(s)?;
        let time = self.preflight(s)?;
        let target = self.target.clone();
        let grant = match self.grant.take() {
            Some(grant) => grant,
            None => s.plugin_review.enable_tool(&self.offer, target.clone())?,
        };
        let ticket = grant.begin(&s.plugin_review, &target)?;
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
        let digest = self.offer.status.digest.clone();
        PreviewTask::start_reviewed(
            &digest,
            move |interrupt| {
                let decoder = grant.cancellation().for_request(interrupt.clone())?;
                filmcraft_media::cancel::with_cancel(&interrupt, || {
                    let stop = || decoder.is_cancelled() || ticket.is_cancelled();
                    let unchanged =
                        || provider.pool.last_change() == target.media && provider.services.file_stamp(&target.path).ok().flatten() == Some(target.stamp);
                    if stop() || !unchanged() {
                        return Err(STALE.into());
                    }
                    let q = provider.project.sequence(target.sequence).ok_or(STALE)?;
                    let (_, clip) = q.find_item(target.clip).ok_or(STALE)?;
                    let plan = repair::plan(&provider.project, q, clip, time, self.settings)?;
                    let reads = plan.reads().iter().map(|r| q.settings.frame_rate.tick_of(r.index)).collect();
                    let source = self.window.open(&provider, &target, reads, &stop)?;
                    let (before, after) = repair::frame(&provider.project, q, clip, time, self.settings, &source, &stop)?;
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
                    self.window.publish(source, &stop)?;
                    Ok(Preview { consent: self, grant, ticket, samples })
                })
            },
            wake,
        )
    }
}
pub type Job = PreviewTask<Preview>;
pub struct Preview {
    consent: Consent,
    grant: ToolGrant<Target>,
    ticket: Ticket,
    samples: Vec<([usize; 2], Vec<u8>)>,
}
impl Preview {
    pub fn frame(&self) -> i64 {
        self.consent.frame
    }
    pub fn revise(mut self) -> Consent {
        self.consent.grant = Some(self.grant);
        self.consent
    }
    pub fn samples(&self) -> &[([usize; 2], Vec<u8>)] {
        &self.samples
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.consent.target.check(s)?;
        self.grant.check(&s.plugin_review, &self.consent.target)
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        let current = Target::capture(s)?;
        self.check(s)?;
        let expected = s.project.item(current.item).and_then(|i| i.as_media()).and_then(|m| m.last_read.as_ref()).and_then(|r| r.identity).ok_or(STALE)?;
        let record = crate::media_pool::read_record(&current.path, &*s.services, crate::media_pool::Identify::Required).map_err(|_| STALE)?;
        if record.stamp != Some(current.stamp) || record.identity != Some(expected) {
            return Err(STALE.into());
        }
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        let media = s.media.clone();
        let services = s.services.clone();
        let settings = self.consent.settings;
        s.edit_sequence("Apply Temporal Repair", |q, _, _| {
            if media.last_change() != current.media || services.file_stamp(&current.path).ok().flatten() != Some(current.stamp) {
                return Err(crate::EngineError::Other(STALE.into()));
            }
            let (_, clip) = q.find_item_mut(current.clip).ok_or_else(|| crate::EngineError::Other(STALE.into()))?;
            let effect = settings.effect(current.shot);
            clip.effects.push(effect);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}
