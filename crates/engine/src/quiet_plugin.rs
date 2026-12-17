//! Native linked pause review. The package supplies settings only.
pub use crate::plugin_review::Package;
use crate::{Session, audio_chain::Target as Audio};
pub use craft_plugin_review::PreviewTask;
use craft_plugin_review::{
    field::quiet::{Input, Span, TICKS_PER_SECOND},
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{ClipId, FileStamp, MediaRef, ParamValue, Sequence, TrackId, TrackItem};
use filmcraft_render::SourceProvider;
use filmcraft_time::{FrameRate, Tick, TimeRange};
use std::{
    collections::HashSet,
    sync::{Arc, atomic::Ordering},
};

mod notes;
pub use notes::MarkerEdit;

const STALE: &str = "The linked clips, media or sequence changed. Reopen Shorten Pauses.";
const PAIR: &str = "Select exactly one linked picture and audio pair with matching sequence bounds.";
const COLLATERAL: &str = "This ripple would affect another track, caption, link or transition. Isolate the linked pair first.";

#[derive(Clone, PartialEq)]
pub struct Target {
    sequence: String,
    audio: Audio,
    picture: TrackItem,
    tracks: [TrackId; 2],
    files: [(String, FileStamp); 2],
    rate: FrameRate,
    affected: Vec<Affected>,
    captions: Vec<CaptionLane>,
}

#[derive(Clone, PartialEq)]
pub struct Affected {
    pub label: String,
    pub start: Tick,
    pub end: Tick,
    pub downstream: bool,
}

fn normal(clip: &TrackItem) -> bool {
    clip.enabled
        && clip.group.is_none()
        && clip.speed == 1.0
        && !clip.reverse
        && clip.frame_hold.is_none()
        && clip.multicam.is_none()
        && clip.graphic.is_none()
        && clip.source_in >= Tick::ZERO
        && clip
            .effect("time_remap")
            .is_none_or(|e| e.params.get("speed").is_some_and(|p| !p.is_animated() && matches!(&p.value, ParamValue::Float(v) if *v == 100.0)))
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        let target = Self::capture_for_review(s)?;
        if target.captions.iter().any(|t| t.editable() && !t.cues.is_empty()) {
            return Err(COLLATERAL.into());
        }
        Ok(target)
    }

    /// The desktop review can request a separate caption decision. Legacy
    /// callers that never display that decision continue to fail closed.
    pub fn capture_for_review(s: &Session) -> Result<Self, String> {
        let audio = Audio::capture(s)?;
        let a = &audio.clip;
        let q = s.active_sequence().ok_or(PAIR)?;
        q.check()?;
        let (video, p) = q.video_tracks.iter().find_map(|t| t.items.iter().find(|i| s.state.selection.contains(&i.id)).map(|i| (t, i))).ok_or(PAIR)?;
        if s.state.selection.len() != 2
            || p.id == a.id
            || p.link.is_none()
            || p.link != a.link
            || a.start != p.start
            || a.duration != p.duration
            || a.start < Tick::ZERO
            || !video.enabled
            || video.locked
            || q.all_tracks().flat_map(|t| &t.items).filter(|i| i.link == a.link).count() != 2
        {
            return Err(PAIR.into());
        }
        if filmcraft_render::audio_fx::spectrum::attached(a, true) {
            return Err("Shortening pauses changes the reviewed trim. Remove Spectrum from the audio first, then review each retained clip.".into());
        }
        if p.effects.iter().any(|e| filmcraft_project::effect::is_repair(&e.effect)) {
            return Err(
                "Shortening pauses changes the reviewed trim. Remove Flow or Temporal Repair from the picture first, then review each retained shot.".into()
            );
        }
        let rate = q.settings.frame_rate;
        if [p.start, p.end()].into_iter().any(|time| rate.tick_of(rate.frame_at(time)) != time) {
            return Err("Align both ends of the linked pair to sequence frames before shortening pauses.".into());
        }
        if !normal(p) || !normal(a) || a.audio_stream != 0 || !a.source_channels.is_empty() {
            return Err("Choose ungrouped, normal-speed clips with the original first audio stream.".into());
        }
        let mut files = Vec::new();
        for clip in [p, a] {
            let media = s.project.item(clip.item).and_then(|it| it.as_media()).ok_or("Choose online file-backed clips.")?;
            let MediaRef::File { path } = &media.media else {
                return Err("Choose file-backed media.".into());
            };
            if media.offline
                || s.media.offline_status(clip.item).is_some()
                || media.info.kind == filmcraft_media::MediaKind::ImageSequence
                || media.interpret.frame_rate.is_some()
                || (clip.id == a.id && media.interpret.audio_channels.is_some())
                || (clip.id == p.id && media.info.video.is_none())
                || clip.source_in.0.checked_add(clip.duration.0).is_none_or(|end| end > media.info.duration.0)
            {
                return Err("Check source coverage, interpretation and offline media.".into());
            }
            let file = s.media.follow(path).map_err(|_| STALE)?;
            let stamp = s.services.file_stamp(&file).map_err(|_| STALE)?.ok_or(STALE)?;
            files.push((file, stamp));
        }
        let tracks = [video.id, q.find_item(a.id).ok_or(PAIR)?.0];
        let affected = affected(q, tracks, p, a)?;
        let mut track_ids: HashSet<_> = q.all_tracks().map(|t| t.id).collect();
        let mut ids: HashSet<_> = q.all_tracks().flat_map(|t| t.items.iter().map(|i| i.id)).collect();
        let mut captions = Vec::new();
        for t in &q.caption_tracks {
            t.check()?;
            if !track_ids.insert(t.id) || t.captions.iter().any(|c| !ids.insert(c.id)) {
                return Err(COLLATERAL.into());
            }
            captions.push(CaptionLane {
                id: t.id,
                name: t.name.clone(),
                locked: t.locked,
                sync_lock: t.sync_lock,
                cues: t.captions.iter().filter(|c| c.end() > a.start).map(|c| (c.id, c.start, c.end())).collect(),
            });
        }
        Ok(Self {
            sequence: s.project.item(s.state.active_sequence.ok_or(PAIR)?).ok_or(PAIR)?.name.clone(),
            picture: p.clone(),
            audio,
            tracks,
            files: files.try_into().map_err(|_| PAIR)?,
            rate: q.settings.frame_rate,
            affected,
            captions,
        })
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.audio.check(s)?;
        if s.state.selection.len() != 2 || !s.state.selection.contains(&self.picture.id) {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn current(&self, s: &Session) -> Result<Self, String> {
        let live = Self::capture_for_review(s)?;
        if *self != live {
            return Err(STALE.into());
        }
        Ok(live)
    }

    pub fn captions(&self) -> &[CaptionLane] {
        &self.captions
    }

    pub fn sequence(&self) -> &str {
        &self.sequence
    }

    pub fn range_label(&self, start: i64, end: i64) -> String {
        format!("Frames [{}, {}) · ticks [{start}, {end})", self.rate.frame_at(Tick(start)), self.rate.frame_at(Tick(end)))
    }

    pub fn affected(&self) -> &[Affected] {
        &self.affected
    }

    pub fn open(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        s.clear_plugin_review();
        let target = self.current(s)?;
        let offer = s.open_tool(package)?;
        if let Err(error) = settings(&offer.tool.command) {
            s.clear_plugin_review();
            return Err(error);
        }
        Ok(Consent { target, offer })
    }
}

fn affected(q: &Sequence, tracks: [TrackId; 2], p: &TrackItem, a: &TrackItem) -> Result<Vec<Affected>, String> {
    let mut ids = HashSet::new();
    let mut track_ids = HashSet::new();
    let mut shifted = HashSet::new();
    let mut stationary = HashSet::new();
    let mut rows = Vec::new();
    if tracks[0] == tracks[1] {
        return Err(COLLATERAL.into());
    }
    for t in q.all_tracks() {
        let target = tracks.contains(&t.id);
        if !track_ids.insert(t.id) {
            return Err(PAIR.into());
        }
        // Session::edit also cleans orphan transitions on untouched tracks.
        if !t.transitions.is_empty() {
            let mut checked = t.clone();
            filmcraft_edit::remove_orphan_transitions(&mut checked);
            if checked.transitions.len() != t.transitions.len()
                || ((target || (t.sync_lock && !t.locked))
                    && t.transitions.iter().any(|tr| tr.end() > a.start || [tr.from, tr.to].into_iter().flatten().any(|id| id == p.id || id == a.id)))
            {
                return Err(COLLATERAL.into());
            }
        }
        for i in &t.items {
            if !ids.insert(i.id) {
                return Err(PAIR.into());
            }
            if !target || i.end() <= a.start {
                if !target && t.sync_lock && !t.locked && i.end() > a.start {
                    return Err(COLLATERAL.into());
                }
                stationary.extend(i.link);
                continue;
            }
            let downstream = i.id != p.id && i.id != a.id;
            if downstream {
                if i.start < a.end() || i.group.is_some() {
                    return Err(COLLATERAL.into());
                }
                shifted.extend(i.link);
            }
            rows.push(Affected { label: format!("{} #{} · {} #{}", t.name, t.id.0, i.name, i.id.0), start: i.start, end: i.end(), downstream });
        }
    }
    if !shifted.is_disjoint(&stationary) {
        return Err(COLLATERAL.into());
    }
    Ok(rows)
}

pub struct Consent {
    target: Target,
    offer: ToolOffer,
}

fn settings(command: &Command) -> Result<(&craft_plugin_review::field::quiet::Quiet, Option<&str>), String> {
    match command {
        Command::Quiet(q) => Ok((q, None)),
        Command::CutNotes { quiet, prefix } => {
            if prefix.trim().is_empty() || prefix.chars().count() > 32 || prefix.chars().any(char::is_control) {
                return Err("Choose a nonblank marker prefix of 1–32 characters without controls.".into());
            }
            Ok((quiet, Some(prefix)))
        }
        _ => Err("Choose a Quiet edits or Cut Notes package.".into()),
    }
}

impl Consent {
    pub fn marker_prefix(&self) -> Option<&str> {
        settings(&self.offer.tool.command).ok()?.1
    }
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn source(&self) -> String {
        let t = &self.target;
        format!("{} · {} · source ticks [{}, {})", t.audio.label(), t.files[1].0, t.audio.clip.source_in.0, (t.audio.clip.source_in + t.audio.clip.duration).0)
    }
    pub fn settings(&self) -> String {
        let Ok((q, _)) = settings(&self.offer.tool.command) else {
            return String::new();
        };
        format!(
            "Enter {} · leave {} · {} ms windows · minimum {} ms · keep {} ms after and {} ms before speech",
            q.enter, q.leave, q.window_ms, q.min_pause_ms, q.after_ms, q.before_ms
        )
    }
    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Preview>, String> {
        let target = self.target.current(s)?;
        let (settings, prefix) = settings(&self.offer.tool.command)?;
        let settings = settings.clone();
        let sequence = s.active_sequence().ok_or(STALE)?;
        let notes = prefix.map(|prefix| notes::Notes::new(prefix, &sequence.markers));
        settings.validate()?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.target)?;
        let ticket = grant.begin(&s.plugin_review, &target)?;
        let expected = s.project.item(target.audio.clip.item).and_then(|it| it.as_media()).and_then(|m| m.info.audio_streams.first()).ok_or(STALE)?.clone();
        let services = s.services.clone();
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([target.audio.clip.item]);
        PreviewTask::start_reviewed(
            &self.offer.status.digest,
            move |stop| {
                let cancelled = || stop.load(Ordering::Acquire) || ticket.is_cancelled();
                if cancelled() {
                    return Err("Cancelled.".into());
                }
                let a = &target.audio.clip;
                let (path, stamp) = &target.files[1];
                if services.file_stamp(path).ok().flatten().as_ref() != Some(stamp) {
                    return Err(STALE.into());
                }
                let src = provider.source(a.item).ok_or("Cannot read the audio source.")?;
                if src.is_offline_slate() || a.source_in + a.duration > src.info().duration {
                    return Err("Missing or incomplete source audio.".into());
                }
                let info = src.audio_info().ok_or("Missing audio stream.")?;
                if info.sample_rate != expected.sample_rate || info.channels != expected.channels {
                    return Err(STALE.into());
                }
                let rate = info.sample_rate;
                let channels = info.channels as usize;
                let mut planner = settings.start(Input {
                    span: Span { start: a.start.0, end: a.end().0 },
                    fps_num: target.rate.num,
                    fps_den: target.rate.den,
                    sample_rate: rate,
                    channels,
                })?;
                let samples = i128::from(a.source_in.0) * i128::from(rate);
                if samples % i128::from(TICKS_PER_SECOND) != 0 {
                    return Err("Align the audio source in point to a sample boundary.".into());
                }
                let first = (samples / i128::from(TICKS_PER_SECOND)) as i64;
                let frames = planner.expected_frames();
                for offset in (0..frames).step_by(8192) {
                    if cancelled() {
                        return Err("Cancelled.".into());
                    }
                    let n = (frames - offset).min(8192) as usize;
                    let block = src.audio(first + offset as i64, n, rate).map_err(|e| e.to_string())?;
                    if block.sample_rate != rate || block.channels.len() != channels || block.channels.iter().any(|c| c.len() != n) {
                        return Err("Incomplete source audio.".into());
                    }
                    let planes: Vec<_> = block.channels.iter().map(Vec::as_slice).collect();
                    planner.push(&planes, cancelled)?;
                }
                let cuts = planner.finish(cancelled)?;
                if cuts.is_empty() {
                    return Err("No qualifying pauses. Nothing changed.".into());
                }
                let included = vec![true; cuts.len()];
                Ok(Preview { notes, target, grant, ticket: Arc::new(ticket), cuts, included, decisions: Default::default(), rate, channels })
            },
            wake,
        )
    }
}

pub struct Preview {
    notes: Option<notes::Notes>,
    target: Target,
    grant: ToolGrant<Target>,
    ticket: Arc<Ticket>,
    rate: u32,
    channels: usize,
    decisions: std::collections::HashMap<TrackId, (Vec<bool>, bool)>,
    cuts: Vec<Span>,
    included: Vec<bool>,
}

impl Preview {
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.grant.check(&s.plugin_review, &self.target.current(s)?)
    }
    pub fn rows(&mut self) -> impl Iterator<Item = (Span, &mut bool)> {
        self.cuts.iter().copied().zip(&mut self.included)
    }
    fn selected(&self) -> impl DoubleEndedIterator<Item = Span> + '_ {
        self.cuts.iter().copied().zip(&self.included).filter_map(|(span, &yes)| yes.then_some(span))
    }
    pub fn shift(&self) -> Tick {
        Tick(self.selected().map(|c| c.end - c.start).sum())
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        self.check(s)?;
        let shift = self.shift();
        if shift == Tick::ZERO {
            return Err("Include at least one pause.".into());
        }
        if !self.captions_reviewed() {
            return Err("Review each affected caption track for these cuts.".into());
        }
        let original = s.active_sequence().ok_or(STALE)?;
        let mut staged = original.clone();
        // Extract normally ripples every sync-locked caption lane. Isolate
        // lanes kept at their original times without changing any lock.
        let mut captions = std::mem::take(&mut staged.caption_tracks);
        let mut next = s.project.next_id;
        next.checked_add(6 * self.cuts.len() as u64).ok_or(STALE)?;
        let mut ctx = filmcraft_edit::EditCtx {
            next_id: &mut next,
            media_duration: &|id| crate::media_duration(&s.project, &s.media, id),
            media_start: &|id| crate::media_start(&s.project, id),
            min_duration: self.target.rate.frame_duration(),
        };
        for span in self.selected().rev() {
            if self.ticket.is_cancelled() {
                return Err(STALE.into());
            }
            let range = TimeRange::from_bounds(Tick(span.start), Tick(span.end));
            if filmcraft_edit::extract(&mut staged, &self.target.tracks, range, &mut ctx).len() != 2 {
                return Err(COLLATERAL.into());
            }
        }
        for track in &mut captions {
            if self.decision(track.id) == Some(true) {
                if track.locked || !track.sync_lock {
                    return Err(COLLATERAL.into());
                }
                for span in self.selected().rev() {
                    if self.ticket.is_cancelled() {
                        return Err(STALE.into());
                    }
                    filmcraft_edit::captions::extract_range(track, TimeRange::from_bounds(Tick(span.start), Tick(span.end)));
                }
                track.check()?;
            }
        }
        staged.caption_tracks = captions;
        for track in staged.all_tracks_mut().filter(|t| !t.transitions.is_empty()) {
            filmcraft_edit::remove_orphan_transitions(track);
        }
        staged.check()?;
        self.verify(original, &staged, shift)?;
        // Extract must leave markers untouched. Only now stage reviewed edits.
        if let Some(notes) = &self.notes {
            notes.stage(&self.included, &mut staged.markers, &mut next, &s.project)?;
            staged.check()?;
        }
        if next > filmcraft_project::Project::MAX_NEXT_ID {
            return Err("Shortening these pauses would exceed the project ID limit.".into());
        }
        let current = self.target.current(s)?;
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        s.edit_sequence("Shorten Pauses", move |q, ctx, state| {
            *q = staged;
            *ctx.next_id = next;
            state.selection.clear();
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }

    // Reconstruct the retained source intervals independently of extract. Only
    // fresh piece IDs and paired link IDs may differ from the originals.
    fn verify(&self, original: &Sequence, staged: &Sequence, shift: Tick) -> Result<(), String> {
        let mut expected = original.clone();
        let ripple = self.ripple();
        for t in &mut expected.caption_tracks {
            if self.decision(t.id) == Some(true) {
                t.captions.retain_mut(|c| {
                    let end = ripple.map(c.end());
                    c.start = ripple.map(c.start);
                    c.duration = end - c.start;
                    c.duration > Tick::ZERO
                });
            }
        }
        let mut links = Vec::new();
        let mut ids = HashSet::<ClipId>::new();
        let mut seen = HashSet::new();
        for t in staged.all_tracks() {
            for i in &t.items {
                if !ids.insert(i.id) {
                    return Err(COLLATERAL.into());
                }
            }
        }
        for (side, clip) in [&self.target.picture, &self.target.audio.clip].into_iter().enumerate() {
            let track = self.target.tracks[side];
            let items = &mut expected.track_mut(track).ok_or(STALE)?.items;
            let at = items.iter().position(|i| i.id == clip.id).ok_or(STALE)?;
            for item in items.iter_mut().skip(at + 1) {
                item.start -= shift
            }
            let mut pieces = Vec::<TrackItem>::new();
            let mut start = clip.start;
            let mut cursor = start;
            for cut in self.selected().chain([Span { start: clip.end().0, end: clip.end().0 }]) {
                if Tick(cut.start) > start {
                    let actual = staged.track(track).and_then(|t| t.items.get(at + pieces.len())).ok_or(COLLATERAL)?;
                    let link = actual.link.ok_or(COLLATERAL)?;
                    if side == 0 {
                        if !seen.insert(link) {
                            return Err(COLLATERAL.into());
                        }
                        links.push(link);
                    } else if links.get(pieces.len()) != Some(&link) {
                        return Err(COLLATERAL.into());
                    }
                    let mut piece = clip.clone();
                    piece.id = actual.id;
                    piece.link = Some(link);
                    piece.source_in += start - clip.start;
                    piece.start = cursor;
                    piece.duration = Tick(cut.start) - start;
                    cursor = piece.end();
                    pieces.push(piece);
                }
                start = Tick(cut.end);
            }
            items.splice(at..=at, pieces);
        }
        if expected != *staged || staged.all_tracks().flat_map(|t| &t.items).filter(|i| i.link.is_some_and(|l| seen.contains(&l))).count() != 2 * links.len() {
            return Err(COLLATERAL.into());
        }
        Ok(())
    }
}

/// Only timing and identity are needed for review. No caption text goes to the detector.
#[derive(Clone, PartialEq)]
pub struct CaptionLane {
    pub id: TrackId,
    pub name: String,
    pub locked: bool,
    pub sync_lock: bool,
    cues: Vec<(ClipId, Tick, Tick)>,
}

impl CaptionLane {
    pub fn editable(&self) -> bool {
        self.sync_lock && !self.locked
    }
    pub fn count(&self) -> usize {
        self.cues.len()
    }
}

/// Sorted input spans and cumulative removed time before each span.
pub struct Ripple(Vec<(Span, i64)>);

impl Ripple {
    fn map(&self, time: Tick) -> Tick {
        let n = self.0.partition_point(|(cut, _)| cut.start < time.0);
        if n == 0 {
            return time;
        }
        let (cut, before) = self.0[n - 1];
        Tick(time.0 - before - (time.0.min(cut.end) - cut.start))
    }
    pub fn changes<'a>(&'a self, lane: &'a CaptionLane) -> impl Iterator<Item = CaptionChange> + 'a {
        lane.cues.iter().filter_map(move |&(id, start, end)| {
            let to = (self.map(start), self.map(end));
            (to != (start, end)).then_some(CaptionChange { id, start, end, to })
        })
    }
}

pub struct CaptionChange {
    pub id: ClipId,
    pub start: Tick,
    pub end: Tick,
    pub to: (Tick, Tick),
}

impl CaptionChange {
    pub fn crosses(&self) -> bool {
        self.to.1 - self.to.0 < self.end - self.start
    }
}

impl Preview {
    pub fn ripple(&self) -> Ripple {
        let mut sum = 0;
        Ripple(
            self.selected()
                .map(|cut| {
                    let before = sum;
                    sum += cut.end - cut.start;
                    (cut, before)
                })
                .collect(),
        )
    }
    pub fn decision(&self, id: TrackId) -> Option<bool> {
        self.decisions.get(&id).filter(|(mask, _)| *mask == self.included).map(|(_, move_cues)| *move_cues)
    }
    /// Bind an explicit keep/remap decision to exactly the displayed cut mask.
    pub fn review_captions(&mut self, id: TrackId, remap: bool) -> Result<(), String> {
        let lane = self.target.captions.iter().find(|t| t.id == id).ok_or(STALE)?;
        if !lane.editable() || self.ripple().changes(lane).next().is_none() {
            return Err(COLLATERAL.into());
        }
        self.decisions.insert(id, (self.included.clone(), remap));
        Ok(())
    }
    pub fn captions_reviewed(&self) -> bool {
        let ripple = self.ripple();
        self.target.captions.iter().all(|lane| !lane.editable() || ripple.changes(lane).next().is_none() || self.decision(lane.id).is_some())
    }
}

/// One local comparison, in device-rate stereo. The output callback never
/// opens media or consults project playback, proxies, effects or the mixer.
pub struct Audition {
    pub original: [Vec<f32>; 2],
    pub shortened: [Vec<f32>; 2],
    pub rate: u32,
    ticket: Arc<Ticket>,
}

impl Audition {
    pub fn cancelled(&self) -> bool {
        self.ticket.is_cancelled()
    }
}

impl Preview {
    pub fn audition(&self, s: &Session, index: usize, device_rate: u32, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Audition>, String> {
        self.check(s)?;
        if self.included.get(index) != Some(&true) || self.ticket.is_cancelled() {
            return Err("Choose a checked pause.".into());
        }
        if !(8000..=192000).contains(&device_rate) || !(8000..=192000).contains(&self.rate) || !(1..=2).contains(&self.channels) {
            return Err("Audition requires mono or stereo and supported sample rates.".into());
        }
        let a = &self.target.audio.clip;
        let cut = self.cuts[index];
        let previous = self.selected().take_while(|c| c.end <= cut.start).last().map_or(a.start.0, |c| c.end);
        let next = self.selected().find(|c| c.start >= cut.end).map_or(a.end().0, |c| c.start);
        let second = filmcraft_time::Tick::from_units(1, 1).0;
        let start = previous.max(cut.start.saturating_sub(second));
        let end = next.min(cut.end.saturating_add(second));
        if end - start > 30 * second {
            return Err("This pause and its handles exceed the 30-second audition limit.".into());
        }
        let rate = self.rate;
        let channels = self.channels;
        let sample = |tick| (a.source_in + (Tick(tick) - a.start)).to_units_floor(i64::from(rate));
        let first = sample(start);
        let frames = (sample(end) - first) as usize;
        let left = (sample(cut.start) - first) as usize;
        let right = (sample(cut.end) - first) as usize;
        if left >= right || right > frames || (left == 0 && right == frames) {
            return Err("There is no retained audio to compare at this cut.".into());
        }
        let item = a.item;
        let (path, stamp) = self.target.files[1].clone();
        let services = s.services.clone();
        let provider = s.media.full_res_provider(s.project.clone(), services.clone()).private_sources([item]);
        let ticket = self.ticket.clone();
        let source_end = a.source_in + a.duration;
        PreviewTask::start_interruptible(
            move |stop| {
                let check = || {
                    if stop.load(Ordering::Acquire) || ticket.is_cancelled() || services.file_stamp(&path).ok().flatten().as_ref() != Some(&stamp) {
                        Err(STALE.to_owned())
                    } else {
                        Ok(())
                    }
                };
                check()?;
                let src = provider.source(item).ok_or(STALE)?;
                let info = src.audio_info().ok_or(STALE)?;
                if src.is_offline_slate() || src.info().duration < source_end || info.sample_rate != rate || info.channels as usize != channels {
                    return Err(STALE.into());
                }
                let mut pcm = [Vec::with_capacity(frames), Vec::with_capacity(frames)];
                for offset in (0..frames).step_by(8192) {
                    check()?;
                    let n = (frames - offset).min(8192);
                    let block = src.audio(first + offset as i64, n, rate).map_err(|e| e.to_string())?;
                    if block.sample_rate != rate
                        || block.channels.len() != channels
                        || block.channels.iter().any(|plane| plane.len() != n || plane.iter().any(|x| !x.is_finite()))
                    {
                        return Err("Invalid or incomplete audition audio.".into());
                    }
                    for (i, out) in pcm.iter_mut().enumerate() {
                        out.extend_from_slice(&block.channels[i.min(channels - 1)]);
                    }
                }
                // Render both versions from the very same approved samples. Use
                // integer phase so rounding cannot accumulate across the splice.
                let render = |skip: usize| -> Result<[Vec<f32>; 2], String> {
                    let len = frames - skip;
                    let count = (len as u64 * u64::from(device_rate) / u64::from(rate)) as usize;
                    if count == 0 {
                        return Err("Audition is shorter than one output sample.".into());
                    }
                    let mut out = [Vec::with_capacity(count), Vec::with_capacity(count)];
                    let at = |i: usize| if i < left { i } else { i + skip };
                    for i in 0..count {
                        if i % 8192 == 0 && (stop.load(Ordering::Acquire) || ticket.is_cancelled()) {
                            return Err(STALE.into());
                        }
                        let phase = i as u64 * u64::from(rate);
                        let j = (phase / u64::from(device_rate)) as usize;
                        let f = (phase % u64::from(device_rate)) as f32 / device_rate as f32;
                        for (dst, src) in out.iter_mut().zip(&pcm) {
                            let a = src[at(j)];
                            let b = src[at((j + 1).min(len - 1))];
                            dst.push(a * (1.0 - f) + b * f);
                        }
                    }
                    Ok(out)
                };
                let original = render(0)?;
                let shortened = render(right - left)?;
                check()?;
                Ok(Audition { original, shortened, rate: device_rate, ticket })
            },
            wake,
        )
    }
}
