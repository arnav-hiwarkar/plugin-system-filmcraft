//! One approved source, one reviewed proposal and one sequence edit.
mod exchange;
pub use crate::plugin_review::Package;
use crate::{EngineError, Session, audio_chain::Target as Audio};
use craft_field::beats::{Estimate, Grid, Tempo};
use craft_field::cues::{Captions, MAX_SRT_BYTES, Onsets};
pub use craft_plugin_review::PreviewTask;
use craft_plugin_review::tool::{Command, Ticket, ToolGrant, ToolOffer};
use exchange::Exchange;
use filmcraft_project::{
    Caption, CaptionTrack, ClipId, FileStamp, ItemId, Label, Marker, MarkerId, MarkerKind, Project, Sequence, TrackId, bounded_time_range,
};
use filmcraft_render::SourceProvider;
use filmcraft_time::Tick;
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Weak, atomic::Ordering},
    time::SystemTime,
};

const STALE: &str = "The sequence, selection or source changed. Reopen Captions and Markers.";
const LIMIT: usize = 1024;

#[derive(Clone)]
pub struct Target {
    project: Arc<()>,
    selection: Arc<()>,
    snapshot: Weak<Project>,
    revision: u64,
    sequence: ItemId,
    name: String,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.project, &other.project)
            && Arc::ptr_eq(&self.selection, &other.selection)
            && self.snapshot.ptr_eq(&other.snapshot)
            && self.revision == other.revision
            && self.sequence == other.sequence
    }
}

impl Target {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn capture(s: &Session) -> Result<Self, String> {
        let sequence = s.state.active_sequence.ok_or("Open a sequence.")?;
        if s.mcrec.active() || s.mcrec.held() || s.trim_play.active() || s.active_sequence().is_none() {
            return Err("Open a sequence outside recording and trim playback.".into());
        }
        Ok(Self {
            project: s.project_instance.clone(),
            selection: s.plugin_selection.clone(),
            snapshot: Arc::downgrade(&s.project),
            revision: s.revision,
            sequence,
            name: s.project.item(sequence).ok_or(STALE)?.name.clone(),
        })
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
        if let Package::Library(entry) = &package
            && entry.target(crate::library::Host::FilmCraft)?.route != crate::library::Route::Cues
        {
            return Err("Choose a Captions and Markers package.".into());
        }
        let offer = s.open_tool(package)?;
        let result = (|| {
            let input = match &offer.tool.command {
                Command::ReviewNotes { export } => Input::Notes(Exchange::new(s.active_sequence().ok_or(STALE)?, *export)?),
                Command::Captions { .. } => Input::Srt(None),
                Command::Markers(_) | Command::Beats(_) => Input::audio(s)?,
                Command::Audio(_) | Command::Spectrum(_) => {
                    return Err("Open this package with Clip → Audio Chain.".into());
                }
                _ => return Err("Choose a caption, review notes, beat grid or transient marker package.".into()),
            };
            Ok(Consent { offer, scope: Scope { target: self.clone(), input } })
        })();
        result.inspect_err(|_| s.clear_plugin_review())
    }
}

#[derive(Clone, PartialEq)]
struct Subtitle {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl Subtitle {
    fn capture(path: &Path) -> Result<Self, String> {
        let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("srt")) || !meta.is_file() || meta.len() > MAX_SRT_BYTES as u64 {
            return Err("Choose a regular SRT file up to 2 MiB.".into());
        }
        Ok(Self { path: path.to_owned(), size: meta.len(), modified: meta.modified().map_err(|e| e.to_string())? })
    }

    fn read(&self) -> Result<Vec<u8>, String> {
        if self != &Self::capture(&self.path)? {
            return Err(STALE.into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&self.path).and_then(|f| f.take(MAX_SRT_BYTES as u64 + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
        if bytes.len() as u64 != self.size {
            return Err(STALE.into());
        }
        Ok(bytes)
    }
}

#[derive(Clone, PartialEq)]
enum Input {
    Notes(Exchange),
    Srt(Option<Subtitle>),
    Audio(Box<Audio>, (String, FileStamp)),
}

impl Input {
    fn audio(s: &Session) -> Result<Self, String> {
        let target = Audio::capture(s)?;
        let stamp = target.stamp(s)?;
        Ok(Self::Audio(Box::new(target), stamp))
    }
}

#[derive(Clone, PartialEq)]
struct Scope {
    target: Target,
    input: Input,
}

impl Scope {
    fn current(&self, s: &Session) -> Result<Self, String> {
        let target = Target::capture(s)?;
        if target != self.target {
            return Err(STALE.into());
        }
        let input = match &self.input {
            Input::Notes(exchange) => Input::Notes(exchange.current(s.active_sequence().ok_or(STALE)?)?),
            Input::Srt(Some(file)) => Input::Srt(Some(Subtitle::capture(&file.path)?)),
            Input::Audio(..) => Input::audio(s)?,
            Input::Srt(None) => return Err("Choose an SRT file first.".into()),
        };
        if input != self.input {
            return Err(STALE.into());
        }
        Ok(Self { target, input })
    }
}

pub struct Consent {
    offer: ToolOffer,
    scope: Scope,
}

impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn captions(&self) -> bool {
        matches!(self.scope.input, Input::Srt(_))
    }
    pub fn notes_export(&self) -> Option<bool> {
        match &self.scope.input {
            Input::Notes(exchange) => Some(exchange.export),
            _ => None,
        }
    }
    pub fn choose_notes(&mut self, path: &Path) -> Result<(), String> {
        let Input::Notes(exchange) = &mut self.scope.input else {
            return Err(STALE.into());
        };
        exchange.choose(path)
    }
    pub fn choose_srt(&mut self, path: &Path) -> Result<(), String> {
        let Input::Srt(file) = &mut self.scope.input else {
            return Err("Select an audio clip instead.".into());
        };
        *file = None;
        *file = Some(Subtitle::capture(path)?);
        Ok(())
    }
    pub fn source(&self) -> Option<String> {
        match &self.scope.input {
            Input::Notes(exchange) => exchange.path(),
            Input::Srt(file) => file.as_ref().map(|f| f.path.display().to_string()),
            Input::Audio(audio, _) => Some(format!("{} · {:.3}–{:.3} s", audio.label(), audio.clip.start.seconds(), audio.clip.end().seconds())),
        }
    }
    pub fn settings(&self) -> String {
        if let Input::Notes(exchange) = &self.scope.input {
            return exchange.settings();
        }
        match &self.offer.tool.command {
            Command::Captions { max_lines, offset_ms } => format!("Up to {max_lines} captions · {offset_ms:+} ms from sequence zero"),
            Command::Beats(b) => format!("Beat grid · {}–{} BPM · threshold {} · spacing {} ms", b.min_bpm, b.max_bpm, b.onset.threshold, b.onset.spacing_ms),
            Command::Markers(c) => format!("Threshold {} · at least {} ms apart", c.threshold, c.spacing_ms),
            _ => String::new(),
        }
    }

    /// Only after the editor has displayed the package, source and operation.
    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Preview>, String> {
        let scope = self.scope.current(s)?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.scope)?;
        let ticket = grant.begin(&s.plugin_review, &scope)?;
        let provider = match &scope.input {
            Input::Audio(audio, _) => Some(s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([audio.clip.item])),
            _ => None,
        };
        let project = s.project.clone();
        PreviewTask::start_reviewed(
            &self.offer.status.digest,
            move |stop| {
                let signal = ticket.cancellation();
                let cancelled = || stop.load(Ordering::Acquire) || signal.is_cancelled();
                if cancelled() {
                    return Err("Cancelled.".into());
                }
                let q = project.sequence(scope.target.sequence).ok_or(STALE)?;
                let mut beats = None;
                let mut receipt = None;
                let (rows, bytes) = match (&scope.input, self.offer.tool.command) {
                    (Input::Notes(exchange), Command::ReviewNotes { export }) if exchange.export == export => {
                        let (rows, bytes) = exchange.preview(q, cancelled)?;
                        receipt = Some(Receipt {
                            export,
                            path: exchange.path().ok_or(STALE)?,
                            digest: craft_plugin_review::notes::digest(&bytes),
                            count: rows.len(),
                            bytes: bytes.len(),
                        });
                        (rows, Some(bytes))
                    }
                    (Input::Srt(Some(file)), Command::Captions { max_lines, offset_ms }) => {
                        let bytes = file.read()?;
                        (captions(&bytes, max_lines, offset_ms)?, Some(bytes))
                    }
                    (Input::Audio(audio, _), command) => {
                        let (controls, search) = match command {
                            Command::Markers(c) => (c, None),
                            Command::Beats(b) => (b.onset, Some(b)),
                            _ => return Err(STALE.into()),
                        };
                        let rate = audio.format.sample_rate();
                        let sr = i64::from(rate);
                        let clip = &audio.clip;
                        let start = clip.start.to_units_floor(sr);
                        let frames = clip.end().to_units_floor(sr).saturating_sub(start);
                        if start < 0 || !(1..=600 * sr).contains(&frames) {
                            return Err("Choose an audio clip up to ten minutes long.".into());
                        }
                        let src = provider.as_ref().and_then(|p| p.source(clip.item)).ok_or("Cannot read this audio file.")?;
                        let mut scan = Onsets::new(rate, controls).map_err(|e| format!("Marker settings · {e:?}"))?;
                        for offset in (0..frames).step_by(4096) {
                            if cancelled() {
                                return Err("Cancelled.".into());
                            }
                            let block = filmcraft_render::audio::audio_chain_input(clip, &src, start + offset, (frames - offset).min(4096) as usize, rate)?;
                            let mono: Vec<_> = block.chunks_exact(2).map(|pair| (pair[0] + pair[1]) * 0.5).collect();
                            scan.push(&mono, cancelled).map_err(|e| format!("Audio analysis · {e:?}"))?;
                        }
                        let markers = scan.finish(cancelled).map_err(|e| format!("Audio analysis · {e:?}"))?;
                        let samples = if let Some(search) = search {
                            let estimate = search
                                .estimate(&markers, frames as u64, cancelled)
                                .map_err(|e| format!("Beat analysis · {e:?}"))?
                                .ok_or("No steady beat found. Choose a clip with at least six regular attacks or change the search settings.")?;
                            let grid = estimate.tempo.grid(rate, frames as u64, cancelled).map_err(|e| format!("Beat grid · {e:?}"))?;
                            let review = beats.insert(BeatReview { estimate, tempo: estimate.tempo, grid, attacks: markers.samples().len() });
                            review.samples()
                        } else {
                            markers.samples()
                        };
                        let rows = marker_rows(audio, samples, search.is_some())?;
                        (rows, None)
                    }
                    _ => return Err(STALE.into()),
                };
                let problem = if receipt.as_ref().is_some_and(|r| r.export) { None } else { conflicts(q, &rows, matches!(scope.input, Input::Srt(_))).err() };
                if beats.is_none()
                    && let Some(error) = &problem
                {
                    return Err(error.clone());
                }
                if cancelled() {
                    return Err("Cancelled.".into());
                }
                Ok(Preview { grant, ticket, scope, rows, bytes, beats, problem, receipt })
            },
            wake,
        )
    }
}

fn marker_rows(audio: &Audio, samples: &[u64], beat: bool) -> Result<Vec<Row>, String> {
    if samples.is_empty() {
        return Err("No markers. Keep at least one attack or beat.".into());
    }
    if samples.len() > LIMIT {
        return Err("Too many markers. Select a shorter clip.".into());
    }
    let sr = i64::from(audio.format.sample_rate());
    let clip = &audio.clip;
    let start = clip.start.to_units_floor(sr);
    let name = if beat { "Beat" } else { "Transient" };
    let mut previous = None;
    samples
        .iter()
        .enumerate()
        .map(|(i, &sample)| {
            let time = Tick::from_units(start + sample as i64, sr).max(clip.start);
            if time >= clip.end() || previous.is_some_and(|last| time <= last) {
                return Err("Markers must be distinct and inside the approved clip.".into());
            }
            previous = Some(time);
            Ok(Row { comment: String::new(), start: time, duration: Tick::ZERO, text: format!("{name} {}", i + 1) })
        })
        .collect()
}

pub struct BeatReview {
    estimate: Estimate,
    tempo: Tempo,
    grid: Grid,
    attacks: usize,
}

impl BeatReview {
    pub fn samples(&self) -> &[u64] {
        self.grid.samples()
    }
    pub fn frames(&self) -> u64 {
        self.grid.frames()
    }
    pub fn bpm(&self) -> f64 {
        self.tempo.micro_bpm as f64 / 1_000_000.0
    }
    pub fn anchor(&self) -> u64 {
        self.tempo.anchor
    }
    pub fn evidence(&self) -> String {
        format!(
            "Detected {:.6} BPM · anchor {} · {} of {} attacks matched · {:.1}% confidence in original fit · {} Hz",
            self.estimate.tempo.micro_bpm as f64 / 1_000_000.0,
            self.estimate.tempo.anchor,
            self.estimate.matched,
            self.attacks,
            self.estimate.confidence * 100.0,
            self.grid.sample_rate()
        )
    }
}

pub enum BeatEdit {
    Rebuild { bpm: f64, anchor: u64 },
    Half,
    Double,
    Reset,
    Move(usize, u64),
    Insert(u64),
    Remove(usize),
}

impl BeatReview {
    fn edited(&self, edit: BeatEdit, cancelled: impl FnMut() -> bool) -> Result<(Tempo, Grid), String> {
        let samples = self.samples();
        let mut tempo = self.tempo;
        let rebuild = match edit {
            BeatEdit::Rebuild { bpm, anchor } => Some(Tempo { micro_bpm: (bpm * 1_000_000.0).round() as u64, anchor }),
            BeatEdit::Half => Some(self.estimate.alternatives()[0]),
            BeatEdit::Double => Some(self.estimate.alternatives()[1]),
            BeatEdit::Reset => Some(self.estimate.tempo),
            _ => None,
        };
        let grid = if let Some(next) = rebuild {
            tempo = next;
            tempo.grid(self.grid.sample_rate(), self.frames(), cancelled)
        } else {
            match edit {
                BeatEdit::Move(i, sample) if i < samples.len() => self.grid.corrected(i..i + 1, &[sample], cancelled),
                BeatEdit::Insert(sample) => {
                    let i = samples.partition_point(|&s| s < sample);
                    self.grid.corrected(i..i, &[sample], cancelled)
                }
                BeatEdit::Remove(i) if i < samples.len() => self.grid.corrected(i..i + 1, &[], cancelled),
                _ => return Err("Choose a beat in the current grid.".into()),
            }
        }
        .map_err(|e| format!("Check beat order, sample range and tempo · {e:?}"))?;
        Ok((tempo, grid))
    }
}

pub struct Row {
    pub start: Tick,
    pub duration: Tick,
    pub text: String,
    pub comment: String,
}

fn captions(bytes: &[u8], limit: u16, shift: i32) -> Result<Vec<Row>, String> {
    let cues = Captions::parse_srt(bytes).map_err(|e| format!("Check numbered UTF-8 SRT captions · {e:?}"))?;
    if cues.entries().len() > usize::from(limit) {
        return Err(format!("This package accepts up to {limit} captions. Choose a shorter SRT file."));
    }
    cues.entries()
        .iter()
        .map(|cue| {
            let start = Tick::from_units(i64::from(cue.start_ms()) + i64::from(shift), 1000);
            let duration = Tick::from_units(i64::from(cue.end_ms() - cue.start_ms()), 1000);
            if start < Tick::ZERO || !bounded_time_range(start, duration) {
                return Err("A shifted caption falls outside the timeline.".into());
            }
            if cue.text().contains("{\\") {
                return Err("Remove caption override codes before importing.".into());
            }
            Ok(Row { comment: String::new(), start, duration, text: cue.text().into() })
        })
        .collect()
}

// Rows are sorted and disjoint. Inspect even hidden tracks and duration markers.
fn conflicts(q: &Sequence, rows: &[Row], subtitles: bool) -> Result<(), String> {
    if subtitles {
        for existing in q.caption_tracks.iter().flat_map(|t| &t.captions) {
            let index = rows.partition_point(|r| r.start + r.duration <= existing.start);
            if rows.get(index).is_some_and(|r| r.start < existing.end()) {
                return Err(format!("Caption overlap at {:.3} s. Existing captions are kept.", existing.start.seconds()));
            }
        }
    } else {
        for marker in &q.markers {
            let index = rows.partition_point(|r| r.start + r.duration.max(Tick(1)) <= marker.start);
            if rows.get(index).is_some_and(|r| r.start < marker.start + marker.duration.max(Tick(1))) {
                return Err(format!("Marker conflict at {:.3} s. Existing markers are kept.", marker.start.seconds()));
            }
        }
    }
    Ok(())
}

pub struct Receipt {
    pub export: bool,
    pub path: String,
    pub digest: String,
    pub count: usize,
    pub bytes: usize,
}

pub struct Preview {
    receipt: Option<Receipt>,
    grant: ToolGrant<Scope>,
    ticket: Ticket,
    scope: Scope,
    rows: Vec<Row>,
    bytes: Option<Vec<u8>>,
    beats: Option<BeatReview>,
    problem: Option<String>,
}

impl Preview {
    pub fn beats(&self) -> Option<&BeatReview> {
        self.beats.as_ref()
    }
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Only the marker proposal changes. No new media reads are authorized.
    pub fn edit_beats(&mut self, s: &Session, edit: BeatEdit) -> Result<(), String> {
        self.check(s)?;
        let Input::Audio(audio, _) = &self.scope.input else {
            return Err(STALE.into());
        };
        let review = self.beats.as_mut().ok_or(STALE)?;
        let (tempo, grid) = review.edited(edit, || self.ticket.is_cancelled())?;
        let rows = marker_rows(audio, grid.samples(), true)?;
        let problem = conflicts(s.active_sequence().ok_or(STALE)?, &rows, false).err();
        if self.ticket.is_cancelled() {
            return Err(STALE.into());
        }
        review.tempo = tempo;
        review.grid = grid;
        self.rows = rows;
        self.problem = problem;
        Ok(())
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub fn captions(&self) -> bool {
        matches!(self.scope.input, Input::Srt(_))
    }
    pub fn receipt(&self) -> Option<&Receipt> {
        self.receipt.as_ref()
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.grant.check(&s.plugin_review, &self.scope.current(s)?)
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        let current = self.scope.current(s)?;
        self.grant.check(&s.plugin_review, &current)?;
        if self.ticket.is_cancelled() {
            return Err(STALE.into());
        }
        if let Input::Notes(exchange) = &current.input {
            let bytes = self.bytes.as_deref().ok_or(STALE)?;
            exchange.verify(bytes, &self.receipt.as_ref().ok_or(STALE)?.digest)?;
            if exchange.export {
                return exchange.publish(bytes, || self.grant.finish(&s.plugin_review, &current, &self.ticket));
            }
        }
        let subtitles = self.captions();
        if let Input::Srt(Some(file)) = &self.scope.input
            && file.read()?.as_slice() != self.bytes.as_deref().ok_or(STALE)?
        {
            return Err(STALE.into());
        }
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        let label = if subtitles {
            "Add SRT Captions"
        } else if self.receipt.is_some() {
            "Import Review Comments"
        } else if self.beats.is_some() {
            "Add Beat Markers"
        } else {
            "Add Transient Markers"
        };
        let media = s.media.clone();
        let services = s.services.clone();

        s.edit_sequence(label, |q, ctx, _| {
            conflicts(q, &self.rows, subtitles).map_err(EngineError::Other)?;
            if subtitles {
                let mut track = CaptionTrack::new(TrackId(ctx.alloc()), "SRT Captions".into(), Default::default());
                track.language.clear();
                track.captions = self
                    .rows
                    .into_iter()
                    .map(|r| Caption {
                        id: ClipId(ctx.alloc()),
                        start: r.start,
                        duration: r.duration,
                        text: r.text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"),
                        speaker: None,
                        cue_id: None,
                        settings: String::new(),
                    })
                    .collect();
                q.caption_tracks.insert(0, track);
            } else {
                if let Input::Audio(audio, (path, stamp)) = &current.input
                    && (media.last_change() != audio.media || services.file_stamp(path).ok().flatten().as_ref() != Some(stamp))
                {
                    return Err(EngineError::Other(STALE.into()));
                }
                q.markers.extend(self.rows.into_iter().map(|r| Marker {
                    id: MarkerId(ctx.alloc()),
                    start: r.start,
                    duration: r.duration,
                    name: r.text,
                    comment: r.comment,
                    kind: MarkerKind::Comment,
                    color: Label::Green,
                    url: String::new(),
                    author: String::new(),
                    custom_color: None,
                }));
                q.markers.sort_by_key(|marker| marker.start);
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}
