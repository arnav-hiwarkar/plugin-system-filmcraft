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
use std::{collections::HashSet, sync::atomic::Ordering};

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
            let MediaRef::File { path } = &media.media else { return Err("Choose file-backed media.".into()) };
            if media.offline
                || s.media.offline_status(clip.item).is_some()
                || media.info.kind == filmcraft_media::MediaKind::ImageSequence
                || media.interpret.frame_rate.is_some()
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
        Ok(Self {
            sequence: s.project.item(s.state.active_sequence.ok_or(PAIR)?).ok_or(PAIR)?.name.clone(),
            picture: p.clone(),
            audio,
            tracks,
            files: files.try_into().map_err(|_| PAIR)?,
            rate: q.settings.frame_rate,
            affected,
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
        let live = Self::capture(s)?;
        if *self != live {
            return Err(STALE.into());
        }
        Ok(live)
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
        if !matches!(&offer.tool.command, Command::Quiet(_)) {
            s.clear_plugin_review();
            return Err("Choose a Quiet edits package.".into());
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
    if tracks[0] == tracks[1] || q.caption_tracks.iter().any(|t| !t.locked && t.sync_lock && t.captions.iter().any(|c| c.end() > a.start)) {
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

impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn source(&self) -> String {
        let t = &self.target;
        format!("{} · {} · source ticks [{}, {})", t.audio.label(), t.files[1].0, t.audio.clip.source_in.0, (t.audio.clip.source_in + t.audio.clip.duration).0)
    }
    pub fn settings(&self) -> String {
        let Command::Quiet(q) = &self.offer.tool.command else { return String::new() };
        format!(
            "Enter {} · leave {} · {} ms windows · minimum {} ms · keep {} ms after and {} ms before speech",
            q.enter, q.leave, q.window_ms, q.min_pause_ms, q.after_ms, q.before_ms
        )
    }
    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Preview>, String> {
        let target = self.target.current(s)?;
        let Command::Quiet(settings) = self.offer.tool.command.clone() else { return Err(STALE.into()) };
        settings.validate()?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.target)?;
        let ticket = grant.begin(&s.plugin_review, &target)?;
        let expected = s.project.item(target.audio.clip.item).and_then(|it| it.as_media()).and_then(|m| m.info.audio_streams.first()).ok_or(STALE)?.clone();
        let services = s.services.clone();
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([target.audio.clip.item]);
        PreviewTask::start_interruptible(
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
                Ok(Preview { target, grant, ticket, cuts, included })
            },
            wake,
        )
    }
}

pub struct Preview {
    target: Target,
    grant: ToolGrant<Target>,
    ticket: Ticket,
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
        let original = s.active_sequence().ok_or(STALE)?;
        let mut staged = original.clone();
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
        for track in staged.all_tracks_mut().filter(|t| !t.transitions.is_empty()) {
            filmcraft_edit::remove_orphan_transitions(track);
        }
        staged.check()?;
        self.verify(original, &staged, shift)?;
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
