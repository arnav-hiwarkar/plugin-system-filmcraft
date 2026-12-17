//! One approved source, one immutable proposal and one sequence edit.
pub use crate::plugin_review::Package;
use crate::{EngineError, Session, audio_chain::Target as Audio};
use craft_field::cues::{Captions, MAX_SRT_BYTES, Onsets};
pub use craft_plugin_review::PreviewTask;
use craft_plugin_review::tool::{Command, Ticket, ToolGrant, ToolOffer};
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
        let offer = s.open_tool(package)?;
        let result = (|| {
            let input = match &offer.tool.command {
                Command::Captions { .. } => Input::Srt(None),
                Command::Markers(_) => Input::audio(s)?,
                Command::Audio(_) => return Err("Open this package with Clip → Audio Chain.".into()),
                _ => return Err("Choose a caption or transient marker package.".into()),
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
            Input::Srt(file) => file.as_ref().map(|f| f.path.display().to_string()),
            Input::Audio(audio, _) => Some(format!("{} · {:.3}–{:.3} s", audio.label(), audio.clip.start.seconds(), audio.clip.end().seconds())),
        }
    }
    pub fn settings(&self) -> String {
        match &self.offer.tool.command {
            Command::Captions { max_lines, offset_ms } => format!("Up to {max_lines} captions · {offset_ms:+} ms from sequence zero"),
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
        PreviewTask::start_interruptible(
            move |stop| {
                let signal = ticket.cancellation();
                let cancelled = || stop.load(Ordering::Acquire) || signal.is_cancelled();
                if cancelled() {
                    return Err("Cancelled.".into());
                }
                let (rows, bytes) = match (&scope.input, self.offer.tool.command) {
                    (Input::Srt(Some(file)), Command::Captions { max_lines, offset_ms }) => {
                        let bytes = file.read()?;
                        (captions(&bytes, max_lines, offset_ms)?, Some(bytes))
                    }
                    (Input::Audio(audio, _), Command::Markers(controls)) => {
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
                        if markers.samples().is_empty() {
                            return Err("No attacks found at this threshold.".into());
                        }
                        if markers.samples().len() > LIMIT {
                            return Err("Too many markers. Select a shorter clip.".into());
                        }
                        let rows = markers
                            .samples()
                            .iter()
                            .enumerate()
                            .map(|(i, &sample)| {
                                let time = Tick::from_units(start + sample as i64, sr).max(clip.start);
                                Row { start: time, duration: Tick::ZERO, text: format!("Transient {}", i + 1) }
                            })
                            .collect();
                        (rows, None)
                    }
                    _ => return Err(STALE.into()),
                };
                conflicts(project.sequence(scope.target.sequence).ok_or(STALE)?, &rows, bytes.is_some())?;
                if cancelled() {
                    return Err("Cancelled.".into());
                }
                Ok(Preview { grant, ticket, scope, rows, bytes })
            },
            wake,
        )
    }
}

pub struct Row {
    pub start: Tick,
    pub duration: Tick,
    pub text: String,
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
            Ok(Row { start, duration, text: cue.text().into() })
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
            let index = rows.partition_point(|r| r.start < marker.start);
            if rows.get(index).is_some_and(|r| r.start == marker.start || r.start < marker.start + marker.duration) {
                return Err(format!("Marker conflict at {:.3} s. Existing markers are kept.", marker.start.seconds()));
            }
        }
    }
    Ok(())
}

pub struct Preview {
    grant: ToolGrant<Scope>,
    ticket: Ticket,
    scope: Scope,
    rows: Vec<Row>,
    bytes: Option<Vec<u8>>,
}

impl Preview {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub fn captions(&self) -> bool {
        self.bytes.is_some()
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.grant.check(&s.plugin_review, &self.scope.current(s)?)
    }
    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        let current = self.scope.current(s)?;
        let subtitles = self.captions();
        if let Input::Srt(Some(file)) = &self.scope.input
            && file.read()?.as_slice() != self.bytes.as_deref().ok_or(STALE)?
        {
            return Err(STALE.into());
        }
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        let label = if subtitles { "Add SRT Captions" } else { "Add Transient Markers" };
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
                    duration: Tick::ZERO,
                    name: r.text,
                    comment: String::new(),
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
