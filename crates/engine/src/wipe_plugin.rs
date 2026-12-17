//! A grant covers one cut, its reviewed source ranges and an optional selected native wipe.
pub use crate::plugin_review::Package;
use crate::{Session, cue_plugin::Target as SequenceTarget};
mod instance;
use crate::plugin_review::PackageSource as Source;
use craft_field::frames::Grid;
pub use craft_field::frames::Wipe;
use craft_plugin_review::{
    PreviewTask,
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{ClipId, FileStamp, ItemId, MediaRef, Param, ParamValue, TrackId, TrackItem, Transition, TransitionId, effect::package_wipe_def};
use filmcraft_render::{RenderOptions, package_wipe};
use filmcraft_time::Tick;
use instance::{Identity, Record, Timebase};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const STALE: &str = "The edit, selection or source changed. Review the wipe again.";
const PAIR: &str = "Select two adjacent video clips on one visible, unlocked track.";
const HANDLES: &str = "Insufficient source handles. Shorten the wipe or change its alignment.";

#[derive(Clone, PartialEq)]
struct Side {
    input: u64,
    clip: ClipId,
    item: ItemId,
    path: String,
    stamp: FileStamp,
    label: String,
    range: [Tick; 2],
}

impl Side {
    fn capture(s: &Session, clip: &TrackItem, start: Tick, end: Tick) -> Result<Self, String> {
        if !clip.enabled
            || clip.speed != 1.0
            || clip.time_interpolation != filmcraft_project::TimeInterpolation::FrameSampling
            || clip.reverse
            || clip.frame_hold.is_some()
            || clip.multicam.is_some()
            || clip.graphic.is_some()
            || clip.source_in < Tick::ZERO
            || clip.has_standard_effects()
            || clip
                .effect("time_remap")
                .is_some_and(|e| !e.params.get("speed").is_some_and(|p| !p.is_animated() && matches!(&p.value, ParamValue::Float(v) if *v == 100.0)))
        {
            return Err("Choose enabled, normal-speed clips with frame sampling and no added effects.".into());
        }
        let media = s.project.item(clip.item).and_then(|i| i.as_media()).ok_or(PAIR)?;
        let MediaRef::File { path } = &media.media else {
            return Err(PAIR.into());
        };
        use filmcraft_media::MediaKind;
        if !matches!(media.info.kind, MediaKind::Movie | MediaKind::Still)
            || media.offline
            || media.interpret.frame_rate.is_some()
            || s.media.offline_status(clip.item).is_some()
        {
            return Err("Choose online movies or stills at their original rate.".into());
        }
        let video = media.info.video.as_ref().ok_or(PAIR)?;
        filmcraft_render::optics::admit(video.width, video.height)?;
        let path = s.media.follow(path).map_err(|_| STALE)?;
        let stamp = s.services.file_stamp(&path).map_err(|_| STALE)?.ok_or(STALE)?;
        if media.info.kind == MediaKind::Still && stamp.size > crate::media_pool::PROBE_WHOLE_FILE_MAX {
            return Err("Choose stills of at most 64 MiB.".into());
        }
        let movie_end = (media.info.kind == MediaKind::Movie).then_some(media.info.duration);
        let range = source_range(clip.source_in, clip.start, [start, end], movie_end)?;
        let input = instance::fingerprint((clip, &path, stamp, &media.interpret, &media.info, &s.active_sequence().ok_or(STALE)?.settings))?;
        Ok(Self { input, clip: clip.id, item: clip.item, label: clip.name.clone(), range, path, stamp })
    }
}

fn source_range(source_in: Tick, origin: Tick, [start, end]: [Tick; 2], movie_end: Option<Tick>) -> Result<[Tick; 2], String> {
    let source = |t: Tick| t.0.checked_sub(origin.0).and_then(|delta| source_in.0.checked_add(delta)).map(Tick).ok_or(HANDLES);
    let lo = source(start)?;
    let hi = source(end)?;
    if lo < Tick::ZERO || hi <= lo || movie_end.is_some_and(|limit| hi > limit) {
        return Err(HANDLES.into());
    }
    Ok([lo, hi])
}

pub use filmcraft_project::TransitionAlign as Alignment;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    pub frames: i64,
    pub align: Alignment,
}

impl Default for Timing {
    fn default() -> Self {
        Self { frames: 12, align: Alignment::CenterAtCut }
    }
}

impl Timing {
    fn before(self) -> i64 {
        match self.align {
            Alignment::StartAtCut => 0,
            Alignment::CenterAtCut => self.frames / 2,
            Alignment::EndAtCut => self.frames,
        }
    }
    pub fn offsets(self) -> [i64; 3] {
        [1, 2, 3].map(|i| (i128::from(self.frames) * i / 4) as i64)
    }
}

fn range([lo, hi]: [Tick; 2]) -> String {
    format!("[{:.6}, {:.6}) s · [{}, {}) ticks", lo.seconds(), hi.seconds(), lo.0, hi.0)
}

#[derive(Clone, PartialEq)]
pub struct Target {
    session: SequenceTarget,
    timebase: Timebase,
    timing: Timing,
    sequence: ItemId,
    track: TrackId,
    sides: [Side; 2],
    media: u64,
    start: Tick,
    end: Tick,
    existing: Option<Record>,
    scale: f32,
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        Self::with_timing(s, Record::selected(s)?.map(|r| r.timing).unwrap_or_default())
    }

    pub fn with_timing(s: &Session, timing: Timing) -> Result<Self, String> {
        if !(3..=i64::from(i32::MAX)).contains(&timing.frames) {
            return Err("Use at least three frames for three distinct review samples.".into());
        }
        let session = SequenceTarget::capture(s)?;
        let q = s.active_sequence().ok_or(PAIR)?;
        q.check()?;
        let existing = Record::selected(s)?;
        if existing.as_ref().is_some_and(|r| r.legacy() && timing != r.timing) {
            return Err("Migrate the saved wipe record before changing its timing.".into());
        }
        let ids: &[ClipId] = existing.as_ref().map_or(s.state.selection.as_slice(), |r| r.clips());
        let mut selected = q.video_tracks.iter().flat_map(|track| track.items.iter().filter(|c| ids.contains(&c.id)).map(move |c| (track, c)));
        let (track, mut a) = selected.next().ok_or(PAIR)?;
        let (other, mut b) = selected.next().ok_or(PAIR)?;
        if a.start > b.start {
            std::mem::swap(&mut a, &mut b);
        }
        if selected.next().is_some()
            || track.muted
            || q.all_tracks().filter(|t| t.id == track.id).count() != 1
            || [a.id, b.id].iter().any(|id| q.all_tracks().flat_map(|t| &t.items).filter(|c| c.id == *id).count() != 1)
            || track.id != other.id
            || track.locked
            || !track.enabled
            || a.end() != b.start
            || a.id == b.id
        {
            return Err(PAIR.into());
        }
        let rate = q.settings.frame_rate;
        let cut = rate.frame_at(b.start);
        let before = timing.before();
        let after = timing.frames - before;
        if before > cut - rate.frame_at(a.start) || after > rate.frame_at(b.end()) - cut {
            return Err("Shorten the wipe to fit the visible clips or change its alignment.".into());
        }
        let first = cut - before;
        let start = rate.tick_of(first);
        let end = rate.tick_of(first + timing.frames);
        if rate.tick_of(cut) != b.start || start < a.start || end > b.end() {
            return Err("Choose a frame-aligned cut with enough visible frames for this alignment.".into());
        }
        if track.transitions.iter().any(|tr| existing.as_ref().is_none_or(|r| r.id() != tr.id) && tr.from == Some(a.id) && tr.to == Some(b.id)) {
            return Err("This cut already has a transition. Select the transition itself to edit a reviewed wipe.".into());
        }
        if track.transitions.iter().any(|tr| existing.as_ref().is_none_or(|r| r.id() != tr.id) && tr.start < end && start < tr.end()) {
            return Err("Remove or shorten the overlapping transition first.".into());
        }
        if !q.settings.color.is_plain() {
            return Err("Use a standard Rec. 709 sequence.".into());
        }
        let (width, height) = filmcraft_render::output_size(q, 1.0);
        Wipe { softness: 0.15, slant: 0.0, reverse: false }
            .plan(Grid { width, height, masked: false }, 0, 0, 0.5)
            .map_err(|_| "Use a sequence up to 8,847,360 pixels.")?;
        let scale = (384.0 / width.max(height) as f32).min(1.0);
        let sequence = s.renderable_sequence(scale).map_err(|e| e.to_string())?;
        let sides = [Side::capture(s, a, start, end)?, Side::capture(s, b, start, end)?];
        if let Some(record) = &existing {
            let saved_first = cut.checked_sub(record.timing.before()).ok_or(STALE)?;
            let saved_end = saved_first.checked_add(record.timing.frames).ok_or(STALE)?;
            record.check_inputs(track.id, &sides, rate.tick_of(saved_first), rate.tick_of(saved_end))?;
        }
        Ok(Self {
            session,
            timebase: Timebase::capture(rate),
            timing,
            sequence,
            track: track.id,
            sides,
            media: s.media.last_change(),
            start,
            end,
            existing,
            scale,
        })
    }

    pub fn timing(&self) -> Timing {
        self.timing
    }
    pub fn editing(&self) -> bool {
        self.existing.is_some()
    }
    pub fn legacy(&self) -> bool {
        self.existing.as_ref().is_some_and(Record::legacy)
    }
    pub fn original(&self) -> Option<String> {
        self.existing.as_ref().map(|record| {
            let package = &record.package;
            let [a, b, c] = package.version;
            format!("{} {a}.{b}.{c} · {}", package.id, package.digest)
        })
    }

    pub fn label(&self) -> String {
        let [a, b] = &self.sides;
        let before = self.timing.before();
        let after = self.timing.frames - before;
        format!(
            "{} · {} frames · {}\n{}\nA {} · {after} tail frames · source {}\nB {} · {before} head frames · source {}",
            self.session.name(),
            self.timing.frames,
            range([self.start, self.end]),
            self.timebase.label(),
            a.label,
            range(a.range),
            b.label,
            range(b.range)
        )
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        if self != &Self::with_timing(s, self.timing)? {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn open(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        self.review(s, package, ReviewMode::Original)
    }

    pub fn open_update(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        self.review(s, package, ReviewMode::Update)
    }

    pub fn open_migration(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        self.review(s, package, ReviewMode::Migrate)
    }

    fn review(&self, s: &mut Session, package: Package<'_>, mode: ReviewMode) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        match mode {
            ReviewMode::Migrate if !self.legacy() => return Err("Select a saved v1 wipe to migrate.".into()),
            ReviewMode::Update if self.legacy() => return Err("Migrate this v1 wipe separately before updating its package.".into()),
            _ => {}
        }
        let update = mode == ReviewMode::Update;
        let source = match &package {
            Package::File(path) => Source::File(path.to_path_buf()),
            Package::Library(entry) => Source::Library(Box::new((**entry).clone())),
        };
        let offer = s.open_tool(package)?;
        let candidate = Identity::read(&offer.status);
        if update {
            if !self.existing.as_ref().is_some_and(|record| {
                let saved = &record.package;
                record.timing == self.timing
                    && offer.tool.schema == "craft.tool.1"
                    && candidate.id == saved.id
                    && candidate.version > saved.version
                    && saved.version.iter().all(|&part| u32::try_from(part).is_ok())
                    && saved.digest.len() == 64
                    && saved.digest.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                    && candidate.digest != saved.digest
            }) {
                s.clear_plugin_review();
                return Err("Select an unchanged wipe at its saved timing and choose a newer Wipe package with the same ID.".into());
            }
        } else if self.existing.as_ref().is_some_and(|r| r.package != candidate) {
            s.clear_plugin_review();
            return Err("Choose the original package with the same ID, version and digest. The native wipe stays unchanged.".into());
        }
        let Command::Wipe(wipe) = &offer.tool.command else {
            s.clear_plugin_review();
            return Err("Choose a Wipe package.".into());
        };
        wipe.validate().map_err(|_| "Invalid wipe parameters.")?;
        let baseline = self.existing.as_ref().map_or(*wipe, Record::wipe);
        let wipe = if update { *wipe } else { baseline };
        Ok(Consent { target: self.clone(), source, baseline, wipe, offset: self.timing.frames / 2, offer, mode })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReviewMode {
    Original,
    Update,
    Migrate,
}

pub struct Consent {
    mode: ReviewMode,
    target: Target,
    source: Source,
    baseline: Wipe,
    offset: i64,
    wipe: Wipe,
    offer: ToolOffer,
}

impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn settings(&self) -> String {
        if self.mode == ReviewMode::Update {
            let saved = self.baseline;
            return format!(
                "Saved → proposed · Softness {} → {} · Slant {} → {} · Mirror {} → {}",
                saved.softness, self.wipe.softness, saved.slant, self.wipe.slant, saved.reverse, self.wipe.reverse
            );
        }
        format!("Softness {} · Slant {} · Mirror {}", self.wipe.softness, self.wipe.slant, self.wipe.reverse)
    }

    pub fn editing(&self) -> bool {
        self.target.editing()
    }
    pub fn controls(&mut self) -> (&mut Wipe, &mut i64) {
        (&mut self.wipe, &mut self.offset)
    }
    pub fn reset(&mut self) {
        if let Command::Wipe(wipe) = &self.offer.tool.command {
            self.wipe = *wipe;
        }
        self.offset = self.target.timing.frames / 2;
    }
    pub fn offsets(&self) -> [i64; 3] {
        let [a, _, b] = self.target.timing.offsets();
        let offset = self.offset.clamp(1, self.target.timing.frames - 2);
        [a.min(offset - 1), offset, b.max(offset + 1)]
    }
    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<Job, String> {
        let target = &self.target;
        target.check(s)?;
        if !(1..target.timing.frames - 1).contains(&self.offset) {
            return Err("Choose an interior comparison frame.".into());
        }
        let identity = Identity::read(&self.offer.status);
        identity.check(&self.source)?;
        let id = target.existing.as_ref().map_or(TransitionId(0), Record::id);
        let (baseline, transition) = if target.legacy() {
            let saved = target.existing.as_ref().ok_or(STALE)?;
            if self.wipe != saved.wipe() {
                return Err("Preview the saved settings unchanged before migration.".into());
            }
            let original = s.active_sequence().ok_or(STALE)?.all_tracks().flat_map(|track| &track.transitions).find(|tr| tr.id == id).ok_or(STALE)?.clone();
            let mut proposed = original.clone();
            if self.mode == ReviewMode::Migrate {
                saved.migrate(&mut proposed, target.timebase)?;
            }
            (original, proposed)
        } else {
            let transition = Record::new(target, id, identity.clone(), self.wipe).transition()?;
            let baseline = match &target.existing {
                Some(saved) if self.mode == ReviewMode::Update => saved.transition()?,
                _ => Record::new(target, id, identity, self.baseline).transition()?,
            };
            (baseline, transition)
        };
        let rate = s.sequence_rate();
        let first = rate.frame_at(target.start);
        let times = self.offsets().map(|offset| rate.tick_of(first + offset));
        let grant = s.plugin_review.enable_tool(&self.offer, target.clone())?;
        let ticket = grant.begin(&s.plugin_review, target)?;
        let [a, b] = &target.sides;
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([a.item, b.item]);
        let progress = Arc::new(AtomicUsize::new(0));
        let done = progress.clone();
        let digest = self.offer.status.digest.clone();
        let task = PreviewTask::start_reviewed(
            &digest,
            move |interrupt| {
                filmcraft_media::cancel::with_cancel(&interrupt, || {
                    let stop = || interrupt.load(Ordering::Acquire) || ticket.is_cancelled();
                    let target = &self.target;
                    let q = provider.project.sequence(target.sequence).ok_or(STALE)?;
                    let opts = RenderOptions { scale: target.scale, ..Default::default() };
                    let mut samples = Vec::new();
                    let mut comparisons = Vec::new();
                    for time in times {
                        if baseline != transition {
                            let mut before = package_wipe::frame(&provider.project, q, &baseline, time, opts, &provider, &stop)?;
                            filmcraft_render::colorman::to_display(&mut before, &q.settings.color);
                            comparisons.push(([before.w, before.h], before.over_black_rgba8()));
                        }
                        let mut img = package_wipe::frame(&provider.project, q, &transition, time, opts, &provider, &stop)?;
                        filmcraft_render::colorman::to_display(&mut img, &q.settings.color);
                        samples.push(([img.w, img.h], img.over_black_rgba8()));
                        if stop() {
                            return Err("Preview cancelled.".into());
                        }
                        done.store(samples.len(), Ordering::Release);
                    }
                    Ok(Preview { consent: self, grant, ticket, samples, comparisons })
                })
            },
            wake,
        )?;
        Ok(Job { task, progress })
    }
}

pub struct Job {
    task: PreviewTask<Preview>,
    progress: Arc<AtomicUsize>,
}
impl Job {
    pub fn completed(&self) -> usize {
        self.progress.load(Ordering::Acquire)
    }
    pub fn poll(&self) -> Option<Result<Preview, String>> {
        self.task.poll()
    }
}

pub struct Preview {
    consent: Consent,
    comparisons: Vec<([usize; 2], Vec<u8>)>,
    grant: ToolGrant<Target>,
    ticket: Ticket,
    samples: Vec<([usize; 2], Vec<u8>)>,
}
impl Preview {
    pub fn samples(&self) -> &[([usize; 2], Vec<u8>)] {
        &self.samples
    }
    pub fn comparison(&self) -> &[([usize; 2], Vec<u8>)] {
        &self.comparisons
    }
    pub fn consent(&self) -> &Consent {
        &self.consent
    }
    pub fn revise(self) -> Consent {
        self.consent
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.consent.target.check(s)?;
        self.grant.check(&s.plugin_review, &self.consent.target)
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        self.check(s)?;
        if self.consent.target.legacy() && self.consent.mode != ReviewMode::Migrate {
            return Err("This v1 preview is read-only. Choose migration and approve a fresh preview.".into());
        }
        let identity = Identity::read(&self.consent.offer.status);
        identity.check(&self.consent.source)?;
        let current = self.consent.target;
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        let media = s.media.clone();
        let services = s.services.clone();
        let label = if self.consent.mode == ReviewMode::Migrate {
            "Migrate Package Wipe record"
        } else if self.consent.mode == ReviewMode::Update {
            "Update Package Wipe"
        } else if current.editing() {
            "Edit Package Wipe"
        } else {
            "Add Package Wipe"
        };
        s.edit_sequence(label, |q, ctx, _| {
            let stale = || crate::EngineError::Other(STALE.into());
            if media.last_change() != current.media || current.sides.iter().any(|side| services.file_stamp(&side.path).ok().flatten() != Some(side.stamp)) {
                return Err(stale());
            }
            let track = q.track_mut(current.track).ok_or_else(stale)?;
            let make = |id| Record::new(&current, id, identity, self.consent.wipe).transition().map_err(crate::EngineError::Other);
            if let Some(original) = &current.existing {
                let tr = track.transitions.iter_mut().find(|tr| tr.id == original.id()).ok_or_else(stale)?;
                if self.consent.mode == ReviewMode::Migrate {
                    return original.migrate(tr, current.timebase).map_err(crate::EngineError::Other);
                }
                if !original.matches(tr).map_err(crate::EngineError::Other)? {
                    return Err(stale());
                }
                *tr = make(original.id())?;
            } else {
                track.transitions.push(make(TransitionId(ctx.alloc()))?);
            }
            track.sort();
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_handles_include_the_last_available_tick_but_never_extend_it() {
        let range = |start, end| source_range(Tick(9), Tick(30), [Tick(start), Tick(end)], Some(Tick(19)));
        assert_eq!(range(21, 40).unwrap(), [Tick::ZERO, Tick(19)]);
        assert!(range(20, 40).is_err());
        assert!(range(21, 41).is_err());
    }
}
