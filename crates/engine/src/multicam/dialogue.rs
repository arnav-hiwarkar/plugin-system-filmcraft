mod ducking;
mod regions;

use std::path::Path;
use std::sync::{Arc, atomic::AtomicBool};

use craft_plugin_lab::dialogue::{self, Angle, WINDOW};
use craft_plugin_review::{Adapter, Grant, Offer, Settings, Status, VariationChoice, recipe::Field, reference::Reference};
pub use craft_plugin_review::{Cancellation, Control, ControlKind, PreviewTask};
use ducking::{AudioTarget, GrantedAudio};
pub use ducking::{DuckingKey, DuckingReview, DuckingTuning};
use filmcraft_frame::AudioBuffer;
use filmcraft_media::SharedSource;
use filmcraft_project::{ClipId, ItemId, Track, TrackItem};
use filmcraft_render::{SourceProvider, audio};
use filmcraft_time::{FrameRate, Tick, TimeRange};
pub use regions::{RegionKind, RegionReview, RegionRow, RegionTuning};

use crate::media_pool::PoolProvider;
use crate::sync::ANALYSIS_RATE;
use crate::{EngineError, Result, Session};

const SR: i64 = ANALYSIS_RATE as i64;
const MAX_SECONDS: i64 = 600;
const MAX_SHOTS: usize = 1200;

#[derive(Clone, Debug)]
struct Instance(Arc<()>);

impl PartialEq for Instance {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    project: Instance,
    selection_epoch: Instance,
    revision: u64,
    media_revision: u64,
    sequence: ItemId,
    selection: Vec<ClipId>,
    clip: ClipId,
    name: String,
    track: String,
    start: Tick,
    end: Tick,
    clip_end: Tick,
    angles: [u32; 2],
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self> {
        Ok(input(s)?.target)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn track(&self) -> &str {
        &self.track
    }

    pub fn overlap(&self) -> (Tick, Tick) {
        (self.start, self.end)
    }

    fn measured_samples(&self) -> usize {
        (self.end - self.start).to_units_floor(SR) as usize / WINDOW * WINDOW
    }

    pub fn check(&self, s: &Session) -> Result<()> {
        if Arc::ptr_eq(&self.project.0, &s.project_instance)
            && Arc::ptr_eq(&self.selection_epoch.0, &s.plugin_selection)
            && self.revision == s.revision
            && self.media_revision == s.media.last_change()
            && Some(self.sequence) == s.state.active_sequence
            && self.selection == s.state.selection
            && !s.mcrec.active()
            && !s.trim_play.active()
        {
            Ok(())
        } else {
            Err(stale())
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Shot {
    pub time: Tick,
    pub angle: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tuning {
    pub hold_windows: usize,
    pub confirm_windows: usize,
    pub margin_db: f32,
    pub custom: Vec<f32>,
}

pub struct Preview {
    digest: String,
    grant: Option<Grant<Target>>,
    target: Target,
    cameras: [String; 2],
    shots: Vec<Shot>,
    rate: FrameRate,
    tracks: Arc<dialogue::Tracks>,
    regions: Option<RegionReview>,
    audio: GrantedAudio,
    ducking: Option<DuckingReview>,
    ducking_levels: Option<ducking::Levels>,
    automation: Option<dialogue::Automation>,
    votes: Arc<dialogue::Votes>,
    region_defaults: RegionTuning,
    controls: Vec<Control>,
    variations: Vec<VariationChoice>,
    tuning: Tuning,
    retune_request: Option<Arc<()>>,
}

pub struct Consent {
    offer: Offer,
    target: Target,
    microphones: [String; 2],
    microphone_access: [bool; 2],
    audio: Option<AudioTarget>,
    allow_ducking: bool,
}

impl Consent {
    pub fn status(&self) -> &Status {
        &self.offer.status
    }

    pub fn field_summary(&self) -> Option<&str> {
        self.offer.field_summary()
    }

    pub fn permission(&self) -> &'static str {
        self.offer.permission
    }

    pub fn controls(&self) -> &[Control] {
        &self.offer.controls
    }

    pub fn microphones(&self) -> impl Iterator<Item = (&str, bool)> {
        self.microphones.iter().map(String::as_str).zip(self.microphone_access)
    }

    pub fn toggle_microphone(&mut self, index: usize) {
        if let Some(allowed) = self.microphone_access.get_mut(index) {
            *allowed = !*allowed;
        }
    }

    pub fn can_enable(&self) -> bool {
        self.microphone_access.into_iter().all(|allowed| allowed)
    }

    pub fn ducking_scope(&self) -> Option<(&str, (Tick, Tick), bool)> {
        self.audio.as_ref().map(|audio| (audio.label(), audio.range(), self.allow_ducking))
    }

    pub fn toggle_ducking(&mut self) {
        if self.audio.is_some() {
            self.allow_ducking = !self.allow_ducking;
        }
    }

    pub fn enable_with(self, s: &Session, values: &[f32]) -> Result<Analysis> {
        if !self.can_enable() {
            return Err(refuse("Review and allow both microphone inputs before enabling."));
        }
        self.target.check(s)?;
        let input = input(s)?;
        if input.target != self.target {
            return Err(stale());
        }
        let audio = if self.allow_ducking {
            let reviewed = self.audio.ok_or_else(stale)?;
            if AudioTarget::capture(s, &self.target).as_ref() != Some(&reviewed) {
                return Err(stale());
            }
            Some(reviewed)
        } else {
            None
        };
        let source_start = input.clip.source_time_at(input.target.start);
        let microphones = input.microphones.map(Clone::clone);
        let (target, cameras) = (input.target, input.cameras);
        let grant = s.plugin_review.enable(&self.offer, target.clone()).map_err(|e| refuse(&e))?;
        let Settings::Dialogue { hold_windows, confirm_windows, margin_db } = grant.check(&s.plugin_review, &target).map_err(|e| refuse(&e))? else {
            return Err(refuse("The package does not provide Dialogue settings."));
        };
        let field = grant.field_with(&s.plugin_review, &target, values).map_err(|e| refuse(&e))?;
        let region_defaults = match self.offer.tool {
            Some(craft_plugin_review::recipe::ToolDefaults::Regions { floor_db, overlap_db, min_windows }) => {
                RegionTuning { floor_db, overlap_db, min_windows }
            }
            _ => RegionTuning::default(),
        };
        let audio = GrantedAudio::capture(s, audio, input.microphones)?;
        Ok(Analysis {
            digest: self.offer.status.digest,
            audio,
            region_defaults,
            field,
            grant,
            controls: self.offer.controls,
            variations: self.offer.variations,
            tuning: Tuning { hold_windows, confirm_windows, margin_db, custom: values.to_vec() },
            provider: s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources(microphones.iter().map(|mic| mic.item)).recording(),
            source_start,
            target,
            cameras,
            microphones,
        })
    }
}

pub fn import_bundled(s: &mut Session) -> std::result::Result<Status, String> {
    s.import_plugin_for_review(Reference::Dialogue.bundled())
}

pub fn import_file(s: &mut Session, path: &Path) -> std::result::Result<Status, String> {
    s.clear_plugin_review();
    s.plugin_review.import_file(path)
}

pub fn offer(s: &Session, target: &Target) -> Result<Consent> {
    target.check(s)?;
    let input = input(s)?;
    if input.target != *target {
        return Err(stale());
    }
    let offer = s.plugin_review.offer_for(Adapter::FilmDialogueV9).map_err(|e| refuse(&e))?;
    let [left, right] = input.microphones;
    let [first, second] = input.cameras;
    Ok(Consent {
        offer,
        target: target.clone(),
        microphones: [format!("{first} · {}", left.name), format!("{second} · {}", right.name)],
        microphone_access: [false; 2],
        audio: AudioTarget::capture(s, target),
        allow_ducking: false,
    })
}

struct Input<'a> {
    target: Target,
    clip: &'a TrackItem,
    track: &'a Track,
    cameras: [String; 2],
    microphones: [&'a TrackItem; 2],
}

fn refuse(reason: &str) -> EngineError {
    EngineError::Other(format!("Dialogue: {reason}"))
}

fn stale() -> EngineError {
    refuse("Selection, media, or project changed. Reopen Dialogue to review the current clip.")
}

fn normal(item: &TrackItem) -> bool {
    item.enabled && item.speed == 1.0 && !item.reverse && item.frame_hold.is_none()
}

fn single(track: Option<&Track>) -> Result<&TrackItem> {
    if let Some(track) = track.filter(|t| t.enabled)
        && let [item] = track.items.as_slice()
        && normal(item)
    {
        return Ok(item);
    }
    Err(refuse("Each camera needs one uninterrupted, normal-speed picture and microphone clip."))
}

fn input(s: &Session) -> Result<Input<'_>> {
    if s.mcrec.active() {
        return Err(refuse("Stop multi-camera recording before reviewing cuts."));
    }
    if s.trim_play.active() {
        return Err(refuse("Finish the active trim before reviewing cuts."));
    }
    let sequence = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if q.settings.sample_rate != ANALYSIS_RATE {
        return Err(refuse("Use a 48 kHz editing sequence."));
    }
    let mut selected = s.state.selection.iter().filter_map(|id| q.video_tracks.iter().find_map(|t| t.item(*id).map(|i| (t, i))));
    let Some((track, clip)) = selected.next().filter(|_| selected.next().is_none()) else {
        return Err(refuse("Select one multi-camera video clip in the timeline."));
    };
    if track.locked || !track.enabled || !normal(clip) || track.transitions.iter().any(|t| t.from == Some(clip.id) || t.to == Some(clip.id)) {
        return Err(refuse("Use an enabled, unlocked, normal-speed clip without video transitions."));
    }
    let nested = s.project.sequence(clip.item).ok_or_else(|| refuse("Select a multi-camera source sequence on the timeline."))?;
    let current = clip.multicam_angle(nested).ok_or_else(|| refuse("Enable Multi-Camera on the selected clip."))?;
    let mc = nested.multicam.as_ref().ok_or_else(|| refuse("Use Create Multi-Camera Source Sequence to pair each picture with its microphone."))?;
    let mut angles = mc.shown_angles();
    if angles.len() != 2 || !angles.contains(&current) {
        return Err(refuse("Show exactly two cameras in Edit Cameras, including the current angle."));
    }
    // The lab opens on Left. Start on the existing picture, even in silence.
    if angles[0] != current {
        angles.swap(0, 1);
    }
    let mut overlap = TimeRange::new(clip.source_in, clip.duration);
    let mut mic = |index: usize| -> Result<&TrackItem> {
        let camera = &mc.cameras[index];
        let [id] = camera.audio_tracks.as_slice() else {
            return Err(refuse("Each shown camera needs one microphone track."));
        };
        let video = single(camera.video_track.and_then(|id| nested.video_tracks.iter().find(|t| t.id == id)))?;
        let sound = single(nested.audio_tracks.iter().find(|t| t.id == *id))?;
        if video.item != sound.item || video.source_in - video.start != sound.source_in - sound.start || filmcraft_render::remix::is_remixed(sound) {
            return Err(refuse("Use synchronized picture and embedded microphone audio from each camera."));
        }
        overlap = overlap.intersect(&video.range()).and_then(|r| r.intersect(&sound.range())).ok_or_else(|| refuse("The cameras do not overlap here."))?;
        Ok(sound)
    };
    let microphones = [mic(angles[0])?, mic(angles[1])?];
    let rate = q.settings.frame_rate;
    let offset = clip.start - clip.source_in;
    let first = overlap.start + offset;
    let start = rate.snap_nearest(first);
    let start = if start < first { rate.tick_of(rate.frame_at(start) + 1) } else { start };
    if rate.as_f64() < 2.0 || rate.snap(clip.start) != clip.start || rate.snap(clip.end()) != clip.end() {
        return Err(refuse("Use frame-aligned video at two or more frames per second."));
    }
    let last = overlap.end() + offset;
    let end = rate.snap_nearest(last);
    let end = if end > last { rate.tick_of(rate.frame_at(end) - 1) } else { end };
    if end - start < Tick::from_units(1, 2) || end - start > Tick::from_units(MAX_SECONDS, 1) {
        return Err(refuse("Trim to between half a second and ten minutes of common camera coverage."));
    }
    Ok(Input {
        target: Target {
            project: Instance(s.project_instance.clone()),
            selection_epoch: Instance(s.plugin_selection.clone()),
            revision: s.revision,
            media_revision: s.media.last_change(),
            sequence,
            selection: s.state.selection.clone(),
            clip: clip.id,
            name: clip.name.clone(),
            track: track.name.clone(),
            start,
            end,
            clip_end: clip.end(),
            angles: [angles[0] as u32, angles[1] as u32],
        },
        clip,
        track,
        cameras: [mc.cameras[angles[0]].name.clone(), mc.cameras[angles[1]].name.clone()],
        microphones,
    })
}

pub struct Analysis {
    digest: String,
    audio: GrantedAudio,
    field: Option<Field>,
    grant: Grant<Target>,
    controls: Vec<Control>,
    variations: Vec<VariationChoice>,
    tuning: Tuning,
    provider: PoolProvider,
    region_defaults: RegionTuning,
    target: Target,
    cameras: [String; 2],
    microphones: [TrackItem; 2],
    source_start: Tick,
}

struct Microphone<'a> {
    item: &'a TrackItem,
    source: SharedSource,
    first: i64,
}

impl<'a> Microphone<'a> {
    fn open(item: &'a TrackItem, provider: &PoolProvider, source_start: Tick) -> Result<Self> {
        let source = provider
            .source(item.item)
            .filter(|src| !src.is_offline_slate() && src.info().has_video() && src.info().has_audio())
            .ok_or_else(|| refuse("Relink both cameras with readable picture and sound."))?;
        let channels = source.info().audio_streams.get(item.audio_stream).map_or(0, |stream| stream.channels);
        if channels == 0
            || (item.source_channels.is_empty() && channels > 2)
            || item.source_channels.len() > 2
            || item.source_channels.iter().any(|&c| u32::from(c) >= channels)
        {
            return Err(refuse("Choose a mono or stereo microphone feed for each camera in Audio Channels."));
        }
        Ok(Self { item, source, first: item.source_time_at(source_start).to_units_floor(SR) })
    }

    fn same_input(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.item.audio_stream == other.item.audio_stream && self.first == other.first
    }

    fn read(&self, offset: usize, count: usize) -> Result<AudioBuffer> {
        let buf = self.source.audio_stream(self.item.audio_stream, self.first + offset as i64, count, ANALYSIS_RATE).map_err(|e| match e {
            filmcraft_media::MediaError::Cancelled => refuse("Analysis cancelled."),
            _ => refuse(&format!("Cannot read {}: {e}", self.item.name)),
        })?;
        if buf.channels.is_empty() || buf.sample_rate != ANALYSIS_RATE {
            return Err(refuse("No 48 kHz microphone signal available."));
        }
        Ok(buf)
    }
}

fn levels(buf: &AudioBuffer, (left, right): (usize, usize), count: usize) -> Result<dialogue::Levels> {
    dialogue::Levels::read([&buf.channels[left], &buf.channels[right]], count)
        .map_err(|_| refuse("The microphone block ended early or contains invalid samples."))
}

impl Analysis {
    pub fn preview(
        self,
        keep_reading: impl Fn(usize) -> bool + Send + 'static,
        wake: impl FnOnce() + Send + 'static,
    ) -> std::result::Result<PreviewTask<Preview>, String> {
        let digest = self.digest.clone();
        PreviewTask::start_reviewed(&digest, move |stop| self.run_interruptible(stop, keep_reading).map_err(|e| e.to_string()), wake)
    }

    pub fn cancellation(&self) -> Cancellation {
        self.grant.cancellation()
    }

    pub fn run(self, keep_reading: impl Fn(usize) -> bool) -> Result<Preview> {
        self.run_interruptible(Arc::new(AtomicBool::new(false)), keep_reading)
    }

    pub fn run_interruptible(self, stop: Arc<AtomicBool>, keep_reading: impl Fn(usize) -> bool) -> Result<Preview> {
        let cancel = self.grant.cancellation().for_request(stop.clone()).map_err(|e| refuse(&e))?;
        filmcraft_media::cancel::with_cancel(&stop, || self.run_with(cancel, keep_reading))
    }

    fn run_with(self, cancel: Cancellation, keep_reading: impl Fn(usize) -> bool) -> Result<Preview> {
        let Self { digest, audio, field, grant, controls, variations, tuning, provider, region_defaults, target, cameras, microphones, source_start } = self;
        let stop = || cancel.is_cancelled() || filmcraft_media::cancel::cancelled();
        if stop() || !keep_reading(0) {
            return Err(refuse("Analysis cancelled."));
        }
        if provider.pool.last_change() != target.media_revision {
            return Err(stale());
        }
        let q = provider.project.sequence(target.sequence).ok_or(EngineError::NoSequence)?;
        // Only complete lab windows vote. The last angle holds through the fractional tail.
        let count = target.measured_samples();
        let mut tracks = dialogue::Tracks::new(count).map_err(refuse)?;
        if count / WINDOW < tuning.hold_windows {
            return Err(refuse("The overlap is shorter than the minimum shot length in this package."));
        }
        let left = Microphone::open(&microphones[0], &provider, source_start)?;
        if stop() {
            return Err(refuse("Analysis cancelled."));
        }
        let right = Microphone::open(&microphones[1], &provider, source_start)?;
        let shared = left.same_input(&right);
        for offset in (0..count).step_by(ANALYSIS_RATE as usize) {
            if stop() || !keep_reading(100 * offset / count) {
                return Err(refuse("Analysis cancelled."));
            }
            if provider.pool.last_change() != target.media_revision {
                return Err(stale());
            }
            let n = (count - offset).min(ANALYSIS_RATE as usize);
            let buf = left.read(offset, n)?;
            let pair = audio::source_pair(left.item, buf.channels.len());
            let a = levels(&buf, pair, n)?;
            if stop() {
                return Err(refuse("Analysis cancelled."));
            }
            let b = if shared {
                let other = audio::source_pair(right.item, buf.channels.len());
                if pair == other { a } else { levels(&buf, other, n)? }
            } else {
                drop(buf);
                let buf = right.read(offset, n)?;
                levels(&buf, audio::source_pair(right.item, buf.channels.len()), n)?
            };
            tracks.append([a, b]).map_err(refuse)?;
        }
        if stop() || !keep_reading(100) {
            return Err(refuse("Analysis cancelled."));
        }
        if !provider.offline_used().is_empty() || provider.pool.last_change() != target.media_revision {
            return Err(refuse("Media is offline or changed. Relink and analyze again."));
        }
        let rate = q.settings.frame_rate;
        let (shots, automation, votes) = propose(&tracks, &target, rate, &tuning, field.as_ref(), audio.target.is_some(), &cancel)?;
        if stop() {
            return Err(refuse("Analysis cancelled."));
        }
        if provider.pool.last_change() != target.media_revision {
            return Err(stale());
        }
        audio.check_files(&*provider.services)?;
        Ok(Preview {
            digest,
            grant: Some(grant),
            target,
            cameras,
            shots,
            rate,
            tracks: Arc::new(tracks),
            regions: None,
            audio,
            ducking: None,
            ducking_levels: None,
            automation,
            votes: Arc::new(votes),
            region_defaults,
            controls,
            variations,
            tuning,
            retune_request: None,
        })
    }
}

fn propose(
    tracks: &dialogue::Tracks,
    target: &Target,
    rate: FrameRate,
    tuning: &Tuning,
    field: Option<&Field>,
    capture_volume: bool,
    cancel: &Cancellation,
) -> Result<(Vec<Shot>, Option<dialogue::Automation>, dialogue::Votes)> {
    let (dialogue::Analysis { cuts: video, automation }, votes) = tracks
        .analyze_for_review(tuning.hold_windows, tuning.confirm_windows, tuning.margin_db, field, capture_volume, || {
            cancel.is_cancelled() || filmcraft_media::cancel::cancelled()
        })
        .map_err(refuse)?;
    Ok((snap_shots(target, rate, tuning, video)?, automation, votes))
}

fn snap_shots(target: &Target, rate: FrameRate, tuning: &Tuning, video: Vec<dialogue::Cut>) -> Result<Vec<Shot>> {
    let minimum = Tick::from_units((WINDOW * tuning.hold_windows) as i64, SR);
    let latest = rate.snap(target.end - minimum);
    let mut current = target.angles[0];
    let mut start = target.start;
    let mut shots = vec![Shot { time: start, angle: current }];
    for cut in video {
        let angle = target.angles[usize::from(cut.angle == Angle::Right)];
        if current == angle {
            continue;
        }
        let threshold = start + minimum;
        let floor = rate.snap(threshold);
        let earliest = if floor < threshold { rate.tick_of(rate.frame_at(floor).saturating_add(1)) } else { floor };
        if earliest > latest {
            break;
        }
        let requested = target.start + Tick::from_units(cut.sample as i64, SR);
        let time = rate.snap_nearest(requested).clamp(earliest, latest);
        if time > rate.tick_of(rate.frame_at(requested).saturating_add(1)) || time < rate.snap(requested) {
            continue;
        }
        shots.push(Shot { time, angle });
        start = time;
        current = angle;
    }
    if shots.len() > MAX_SHOTS {
        return Err(refuse("Too many shots to review. Trim the clip to a shorter range."));
    }
    Ok(shots)
}

enum RetuneInput {
    Votes(Arc<dialogue::Votes>),
    Package { tracks: Arc<dialogue::Tracks>, field: Option<Field>, capture_volume: bool },
}

struct Retune {
    request: Arc<()>,
    input: RetuneInput,
    cancel: Cancellation,
    target: Target,
    rate: FrameRate,
    tuning: Tuning,
}

pub struct Retuned {
    request: Arc<()>,
    shots: Vec<Shot>,
    tuning: Tuning,
    package: Option<(Option<dialogue::Automation>, Arc<dialogue::Votes>)>,
}

impl Retune {
    fn run(self, stop: Option<Arc<AtomicBool>>) -> Result<Retuned> {
        let Self { request, input, cancel, target, rate, tuning } = self;
        let cancel = match stop {
            Some(stop) => cancel.for_request(stop).map_err(|e| refuse(&e))?,
            None => cancel,
        };
        let (shots, package) = match input {
            RetuneInput::Votes(votes) => {
                let video = votes.retune(tuning.hold_windows, tuning.confirm_windows, tuning.margin_db, || cancel.is_cancelled()).map_err(refuse)?;
                (snap_shots(&target, rate, &tuning, video)?, None)
            }
            RetuneInput::Package { tracks, field, capture_volume } => {
                let (shots, automation, votes) = propose(&tracks, &target, rate, &tuning, field.as_ref(), capture_volume, &cancel)?;
                (shots, Some((automation, Arc::new(votes))))
            }
        };
        if cancel.is_cancelled() {
            return Err(refuse("Analysis cancelled."));
        }
        Ok(Retuned { request, shots, tuning, package })
    }
}

impl Preview {
    pub fn region_defaults(&self) -> RegionTuning {
        self.region_defaults
    }

    pub fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    pub fn controls(&self) -> &[Control] {
        &self.controls
    }

    pub fn variations(&self) -> &[VariationChoice] {
        &self.variations
    }

    pub fn retune(&mut self, s: &Session, next: Tuning) -> Result<()> {
        let result = self.prepare_retune(s, next)?.run(None)?;
        self.accept_retune(s, result)
    }

    pub fn preview_retune(&mut self, s: &Session, next: Tuning, wake: impl FnOnce() + Send + 'static) -> std::result::Result<PreviewTask<Retuned>, String> {
        let work = self.prepare_retune(s, next).map_err(|e| e.to_string())?;
        // Reusing cached votes does not run the package again.
        let evaluate = matches!(&work.input, RetuneInput::Package { .. });
        let run = move |stop| work.run(Some(stop)).map_err(|e| e.to_string());
        if evaluate { PreviewTask::start_reviewed(&self.digest, run, wake) } else { PreviewTask::start_interruptible(run, wake) }
    }

    fn prepare_retune(&mut self, s: &Session, next: Tuning) -> Result<Retune> {
        self.retune_request = None;
        self.check_media(s)?;
        let grant = self.grant.as_ref().ok_or_else(stale)?;
        let unchanged = self.tuning.custom.iter().map(|v| v.to_bits()).eq(next.custom.iter().map(|v| v.to_bits()));
        let input = if unchanged {
            RetuneInput::Votes(self.votes.clone())
        } else {
            let field = grant.field_with(&s.plugin_review, &self.target, &next.custom).map_err(|e| refuse(&e))?;
            RetuneInput::Package { tracks: self.tracks.clone(), field, capture_volume: self.audio.target.is_some() }
        };
        let request = Arc::new(());
        self.retune_request = Some(request.clone());
        Ok(Retune { request, input, cancel: grant.cancellation(), target: self.target.clone(), rate: self.rate, tuning: next })
    }

    pub fn accept_retune(&mut self, s: &Session, result: Retuned) -> Result<()> {
        self.check_media(s)?;
        if !self.retune_request.as_ref().is_some_and(|request| Arc::ptr_eq(request, &result.request)) {
            return Err(refuse("Recalculate with the current detection settings."));
        }
        self.retune_request = None;
        self.shots = result.shots;
        if let Some((automation, votes)) = result.package {
            self.automation = automation;
            self.votes = votes;
        }
        self.ducking = None;
        self.tuning = result.tuning;
        Ok(())
    }

    pub fn has_switches(&self) -> bool {
        self.shots.len() > 1
    }

    pub fn shots(&self) -> &[Shot] {
        &self.shots
    }

    pub fn cameras(&self) -> impl Iterator<Item = (u32, &str)> {
        self.target.angles.into_iter().zip(self.cameras.iter().map(String::as_str))
    }

    pub fn resumes_original_camera(&self) -> bool {
        self.target.end < self.target.clip_end
    }

    pub fn check(&self, s: &Session) -> Result<()> {
        self.target.check(s)?;
        self.grant
            .as_ref()
            .ok_or_else(|| refuse("This review has ended. Reopen Dialogue to start again."))?
            .check(&s.plugin_review, &self.target)
            .map_err(|e| refuse(&e))?;
        Ok(())
    }

    /// Check at adoption, retuning and edits. Repainting uses the inexpensive grant check.
    pub fn check_media(&self, s: &Session) -> Result<()> {
        self.check(s)?;
        self.audio.check_files(&*s.services).inspect_err(|_| {
            if let Some(grant) = &self.grant {
                grant.cancel();
            }
        })
    }

    pub fn apply(&mut self, s: &mut Session, angles: &[u32]) -> Result<usize> {
        self.check_media(s)?;
        let input = input(s)?;
        let target = input.target;
        if target != self.target {
            return Err(stale());
        }
        if !self.has_switches() {
            return Err(refuse("No camera switches to apply. Adjust detection and review the result first."));
        }
        if angles.len() != self.shots.len() || angles.iter().any(|angle| !target.angles.contains(angle)) {
            return Err(refuse("Choose one of the reviewed cameras for each shot."));
        }
        let mut current = target.angles[0];
        let mut changes = Vec::new();
        for (shot, &angle) in self.shots.iter().zip(angles) {
            if current != angle {
                changes.push((shot.time, angle));
                current = angle;
            }
        }
        if changes.is_empty() {
            return Err(refuse("All shots keep the existing camera. Nothing to apply."));
        }
        if current != target.angles[0] && target.end < target.clip_end {
            changes.push((target.end, target.angles[0]));
        }
        let (track, clip) = (input.track.id, input.clip.id);
        if changes[0].0 > input.clip.start {
            changes.insert(0, (input.clip.start, target.angles[0]));
        }
        let grant = self.grant.take().ok_or_else(|| refuse("This review has ended. Reopen Dialogue to start again."))?;
        grant.finish(&s.plugin_review, &target).map_err(|e| refuse(&e))?;
        let media = s.media.clone();
        let services = s.services.clone();
        let count = s.edit_sequence("Dialogue", |seq, ctx, _| {
            let video = seq.track_mut(track).ok_or_else(|| refuse("Video track unavailable."))?;
            let index = video.items.iter().position(|item| item.id == clip).ok_or_else(stale)?;
            let original = &video.items[index];
            let end = original.end();
            let mut pieces = Vec::with_capacity(changes.len());
            for (i, &(start, angle)) in changes.iter().enumerate() {
                let stop = changes.get(i + 1).map_or(end, |next| next.0);
                if start < original.start || start >= stop || stop > end {
                    return Err(refuse("A shot is outside the selected clip."));
                }
                let mut piece = original.clone();
                if i != 0 {
                    piece.id = ClipId(ctx.alloc());
                }
                piece.start = start;
                piece.source_in += start - original.start;
                piece.duration = stop - start;
                piece.multicam.as_mut().ok_or_else(stale)?.angle = angle;
                pieces.push(piece);
            }
            video.items.splice(index..=index, pieces);
            if media.last_change() != target.media_revision {
                return Err(stale());
            }
            self.audio.check_files(&*services)?;
            Ok(changes.len())
        })?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(count)
    }
}
