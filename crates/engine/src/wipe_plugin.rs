//! A consent grant covers exactly two selected video clips and their six-frame handles.
pub use crate::plugin_review::Package;
use crate::{Session, cue_plugin::Target as SequenceTarget};
use craft_field::frames::{Grid, Wipe};
use craft_plugin_review::{
    PreviewTask,
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{
    ClipId, FileStamp, ItemId, MediaRef, Param, ParamValue, TrackId, TrackItem, Transition, TransitionAlign, TransitionId, effect::package_wipe_def,
};
use filmcraft_render::{RenderOptions, package_wipe};
use filmcraft_time::Tick;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const STALE: &str = "The edit, selection or source changed. Review the wipe again.";
const PAIR: &str = "Select two adjacent video clips on one visible, unlocked track.";
const HANDLES: &str = "Leave six frames after the outgoing trim and before the incoming trim.";

#[derive(Clone, PartialEq)]
struct Side {
    clip: ClipId,
    item: ItemId,
    path: String,
    stamp: FileStamp,
    label: String,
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
        let MediaRef::File { path } = &media.media else { return Err(PAIR.into()) };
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
        let source = |t: Tick| clip.source_in.0.checked_add((t - clip.start).0).map(Tick).ok_or(HANDLES);
        let lo = source(start)?;
        let hi = source(end)?;
        if lo < Tick::ZERO || hi <= lo || (media.info.kind == MediaKind::Movie && hi > media.info.duration) {
            return Err(HANDLES.into());
        }
        Ok(Self { clip: clip.id, item: clip.item, label: format!("{} · source {:.3}–{:.3} s", clip.name, lo.seconds(), hi.seconds()), path, stamp })
    }
}

#[derive(Clone, PartialEq)]
pub struct Target {
    session: SequenceTarget,
    sequence: ItemId,
    track: TrackId,
    sides: [Side; 2],
    media: u64,
    start: Tick,
    end: Tick,
    samples: [Tick; 3],
    scale: f32,
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        let session = SequenceTarget::capture(s)?;
        let q = s.active_sequence().ok_or(PAIR)?;
        q.check()?;
        let mut selected = q.video_tracks.iter().flat_map(|track| track.items.iter().filter(|c| s.state.selection.contains(&c.id)).map(move |c| (track, c)));
        let (track, mut a) = selected.next().ok_or(PAIR)?;
        let (other, mut b) = selected.next().ok_or(PAIR)?;
        if a.start > b.start {
            std::mem::swap(&mut a, &mut b);
        }
        if selected.next().is_some() || track.id != other.id || track.locked || !track.enabled || a.end() != b.start || a.id == b.id {
            return Err(PAIR.into());
        }
        let rate = q.settings.frame_rate;
        let cut = rate.frame_at(b.start);
        let start = rate.tick_of(cut - 6);
        let end = rate.tick_of(cut + 6);
        if rate.tick_of(cut) != b.start || start < a.start || end > b.end() {
            return Err("Choose a frame-aligned cut with at least six frames on each side.".into());
        }
        if track.transitions.iter().any(|tr| tr.start < end && start < tr.end()) {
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
        Ok(Self {
            session,
            sequence,
            track: track.id,
            sides: [Side::capture(s, a, start, end)?, Side::capture(s, b, start, end)?],
            media: s.media.last_change(),
            start,
            end,
            samples: [rate.tick_of(cut - 3), b.start, rate.tick_of(cut + 3)],
            scale,
        })
    }

    pub fn label(&self) -> String {
        format!("{} · {:.3}–{:.3} s\nA  {}\nB  {}", self.session.name(), self.start.seconds(), self.end.seconds(), self.sides[0].label, self.sides[1].label)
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
        let Command::Wipe(wipe) = &offer.tool.command else {
            s.clear_plugin_review();
            return Err("Choose a Wipe package.".into());
        };
        wipe.validate().map_err(|_| "Invalid wipe parameters.")?;
        Ok(Consent { target: self.clone(), wipe: *wipe, offer })
    }
}

pub struct Consent {
    target: Target,
    wipe: Wipe,
    offer: ToolOffer,
}

impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn settings(&self) -> String {
        format!("Softness {} · Slant {} · Mirror {}", self.wipe.softness, self.wipe.slant, self.wipe.reverse)
    }

    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<Job, String> {
        let target = self.target;
        target.check(s)?;
        let grant = s.plugin_review.enable_tool(&self.offer, target.clone())?;
        let ticket = grant.begin(&s.plugin_review, &target)?;
        let [a, b] = &target.sides;
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([a.item, b.item]);
        let mut effect = package_wipe_def().instance();
        for (key, value) in [
            ("softness", ParamValue::Float(self.wipe.softness.into())),
            ("slant", ParamValue::Float(self.wipe.slant.into())),
            ("mirror", ParamValue::Bool(self.wipe.reverse)),
        ] {
            effect.params.insert(key.into(), Param::new(value));
        }
        let transition = Transition {
            id: TransitionId(0),
            effect,
            start: target.start,
            duration: target.end - target.start,
            from: Some(a.clip),
            to: Some(b.clip),
            align: TransitionAlign::CenterAtCut,
            reverse: false,
        };
        let progress = Arc::new(AtomicUsize::new(0));
        let done = progress.clone();
        let task = PreviewTask::start_interruptible(
            move |interrupt| {
                filmcraft_media::cancel::with_cancel(&interrupt, || {
                    let stop = || interrupt.load(Ordering::Acquire) || ticket.is_cancelled();
                    let q = provider.project.sequence(target.sequence).ok_or(STALE)?;
                    let opts = RenderOptions { scale: target.scale, ..Default::default() };
                    let mut samples = Vec::new();
                    for time in target.samples {
                        let mut img = package_wipe::frame(&provider.project, q, &transition, time, opts, &provider, &stop)?;
                        filmcraft_render::colorman::to_display(&mut img, &q.settings.color);
                        samples.push(([img.w, img.h], img.over_black_rgba8()));
                        if stop() {
                            return Err("Preview cancelled.".into());
                        }
                        done.store(samples.len(), Ordering::Release);
                    }
                    Ok(Preview { target, transition, grant, ticket, samples })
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
    target: Target,
    transition: Transition,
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
        s.edit_sequence("Add Package Wipe", |q, ctx, _| {
            if media.last_change() != current.media || current.sides.iter().any(|side| services.file_stamp(&side.path).ok().flatten() != Some(side.stamp)) {
                return Err(crate::EngineError::Other(STALE.into()));
            }
            filmcraft_edit::add_transition(q, current.track, self.transition, ctx)?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}
