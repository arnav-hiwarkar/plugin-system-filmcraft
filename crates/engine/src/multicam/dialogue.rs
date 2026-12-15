//! Bundled Dialogue plug-in. The lab owns speaker decisions. FilmCraft supplies aligned
//! microphone and master samples, then applies only reviewed picture edits.

use craft_plugin_lab::dialogue::{self, Angle, WINDOW};
use filmcraft_audio_dsp::sync::mixdown;
use filmcraft_project::{ItemId, Track, TrackItem};
use filmcraft_render::{SourceProvider, audio};
use filmcraft_time::{Tick, TimeRange};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::media_pool::PoolProvider;
use crate::sync::ANALYSIS_RATE;
use crate::{EngineError, Result, Session};

const SR: i64 = ANALYSIS_RATE as i64;
const MAX_SECONDS: i64 = 600;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    revision: u64,
    media_revision: u64,
    sequence: u64,
    clip: u64,
    pub start: i64,
    pub end: i64,
    pub clip_end: i64,
    pub angles: [u32; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shot {
    pub time: i64,
    pub angle: u32,
}

#[derive(Debug, Serialize)]
pub struct Review {
    pub target: Target,
    pub cameras: [String; 2],
    pub shots: Vec<Shot>,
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
    let start = if rate.snap(first) < first { rate.tick_of(rate.frame_at(first) + 1) } else { first };
    if rate.as_f64() < 2.0 || rate.snap(clip.start) != clip.start || rate.snap(clip.end()) != clip.end() {
        return Err(refuse("Use frame-aligned video at two or more frames per second."));
    }
    let end = rate.snap(overlap.end() + offset);
    if end - start < Tick::from_units(1, 2) || end - start > Tick::from_units(MAX_SECONDS, 1) {
        return Err(refuse("Trim to between half a second and ten minutes of common camera coverage."));
    }
    Ok(Input {
        target: Target {
            revision: s.revision,
            media_revision: s.media.last_change(),
            sequence: sequence.0,
            clip: clip.id.0,
            start: start.0,
            end: end.0,
            clip_end: clip.end().0,
            angles: [angles[0] as u32, angles[1] as u32],
        },
        clip,
        track,
        cameras: [mc.cameras[angles[0]].name.clone(), mc.cameras[angles[1]].name.clone()],
        microphones,
    })
}

/// An immutable snapshot for a cancellable background review or the headless command.
pub struct Analysis {
    provider: PoolProvider,
    target: Target,
    cameras: [String; 2],
    microphones: [TrackItem; 2],
    source_start: Tick,
}

pub fn prepare(s: &Session) -> Result<Analysis> {
    let input = input(s)?;
    Ok(Analysis {
        provider: s.media.full_res_provider(s.project.clone(), s.services.clone()).own_sources().recording(),
        source_start: input.clip.source_time_at(Tick(input.target.start)),
        target: input.target,
        cameras: input.cameras,
        microphones: input.microphones.map(Clone::clone),
    })
}

fn append_mono(samples: &mut Vec<i16>, pair: [&[f32]; 2], frames: usize) -> Result<()> {
    if pair.iter().any(|ch| ch.len() != frames) {
        return Err(refuse("Audio ended before the common camera range."));
    }
    for sample in mixdown(&pair) {
        if !sample.is_finite() {
            return Err(refuse("Invalid audio samples in the selection."));
        }
        samples.push((sample * 32768.0).round() as i16);
    }
    Ok(())
}

impl Analysis {
    /// Report the percentage read before each block. Returning false cancels the analysis.
    pub fn run(self, keep_reading: impl Fn(usize) -> bool) -> Result<Review> {
        let Self { provider, target, cameras, microphones, source_start } = self;
        let q = provider.project.sequence(ItemId(target.sequence)).ok_or(EngineError::NoSequence)?;
        // Only complete lab windows vote. The last angle holds through the fractional tail.
        let count = Tick(target.end - target.start).to_units_floor(SR) as usize / WINDOW * WINDOW;
        let mut signals = [Vec::with_capacity(count), Vec::with_capacity(count)];
        let mut master = Vec::with_capacity(count);
        let mut sources = Vec::new();
        for mic in &microphones {
            let src = provider
                .source(mic.item)
                .filter(|src| !src.is_offline_slate() && src.info().has_video() && src.info().has_audio())
                .ok_or_else(|| refuse("Relink both cameras with readable picture and sound."))?;
            let channels = src.info().audio_streams.get(mic.audio_stream).map_or(0, |stream| stream.channels);
            if channels == 0
                || (mic.source_channels.is_empty() && channels > 2)
                || mic.source_channels.len() > 2
                || mic.source_channels.iter().any(|&c| u32::from(c) >= channels)
            {
                return Err(refuse("Choose a mono or stereo microphone feed for each camera in Audio Channels."));
            }
            sources.push(src);
        }
        while master.len() < count {
            if !keep_reading(100 * master.len() / count) {
                return Err(refuse("Analysis cancelled."));
            }
            let offset = master.len() as i64;
            let n = (count - master.len()).min(ANALYSIS_RATE as usize);
            for ((mic, src), signal) in microphones.iter().zip(&sources).zip(&mut signals) {
                let first = mic.source_time_at(source_start).to_units_floor(SR);
                let buf =
                    src.audio_stream(mic.audio_stream, first + offset, n, ANALYSIS_RATE).map_err(|e| refuse(&format!("Cannot read {}: {e}", mic.name)))?;
                if buf.channels.is_empty() || buf.sample_rate != ANALYSIS_RATE {
                    return Err(refuse("No 48 kHz microphone signal available."));
                }
                let (l, r) = audio::source_pair(mic, buf.channels.len());
                append_mono(signal, [&buf.channels[l], &buf.channels[r]], n)?;
            }
            let mix = audio::mix_sequence(&provider.project, q, Tick(target.start).to_units_floor(SR) + offset, n, &provider);
            let [l, r] = mix.channels.as_slice() else { return Err(refuse("Cannot read the sequence mix.")) };
            append_mono(&mut master, [l, r], n)?;
        }
        if !provider.offline_used().is_empty() || provider.pool.last_change() != target.media_revision {
            return Err(refuse("Media is offline or changed. Relink and analyze again."));
        }
        if master.iter().all(|&s| s == 0) {
            return Err(refuse("The sequence mix is silent. Check the master audio."));
        }
        let [left, right] = signals;
        let proposal = dialogue::propose(&left, &right, &master).map_err(|reason| match reason {
            dialogue::Refusal::Duration => refuse("The camera overlap is outside the supported duration."),
            dialogue::Refusal::Sync => refuse("The microphones and master are out of sync."),
        })?;
        if proposal.video.len() < 2 {
            return Err(refuse("No switches proposed. Check that the two cameras have distinct microphone feeds."));
        }
        let shots = proposal
            .video
            .into_iter()
            .map(|cut| Shot {
                time: q.settings.frame_rate.snap_nearest(Tick(target.start) + Tick::from_units(cut.sample as i64, SR)).0,
                angle: target.angles[usize::from(cut.angle == Angle::Right)],
            })
            .collect();
        Ok(Review { target, cameras, shots })
    }
}

pub(super) fn preview(s: &mut Session, _: &Value) -> Result<Value> {
    Ok(json!(prepare(s)?.run(|_| true)?))
}

pub(super) fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    let input = input(s)?;
    let target = input.target;
    if p.get("target") != Some(&json!(target)) {
        return Err(refuse("Selection, media or project changed. Analyze again."));
    }
    let shots = p["shots"].as_array().filter(|v| !v.is_empty() && v.len() <= 1200).ok_or_else(|| refuse("Missing or oversized shot list."))?;
    let rate = s.sequence_rate();
    let mut previous = None;
    let mut angle = target.angles[0];
    let mut changes = Vec::new();
    for row in shots {
        let shot: Shot = serde_json::from_value(row.clone()).map_err(|_| refuse("Each shot needs a timeline time and angle."))?;
        if !target.angles.contains(&shot.angle)
            || shot.time >= target.end
            || rate.snap(Tick(shot.time)).0 != shot.time
            || previous.map_or(shot.time != target.start, |t| shot.time <= t)
        {
            return Err(refuse("Use the reviewed cameras and increasing frame boundaries within the overlap."));
        }
        previous = Some(shot.time);
        if shot.angle != angle {
            angle = shot.angle;
            changes.push((Tick(shot.time), angle));
        }
    }
    if changes.is_empty() {
        return Err(refuse("All shots keep the existing camera. Nothing to apply."));
    }
    if angle != target.angles[0] && Tick(target.end) < input.clip.end() {
        changes.push((Tick(target.end), target.angles[0]));
    }
    let (track, clip, start, link) = (input.track.id, input.clip.id, input.clip.start, input.clip.link);
    let count = s.edit_sequence("Dialogue", |seq, ctx, _| {
        // Unlike a live recording pass, leave the master completely uncut and don't
        // heal through edits into adjacent clips. Every piece keeps the original link.
        let mut links = link.into_iter().map(|id| (id, id)).collect();
        let mut cuts = 0;
        for (time, angle) in changes.into_iter().rev() {
            let id = if time == start {
                clip
            } else {
                cuts += 1;
                let video = seq.track_mut(track).ok_or_else(|| refuse("Video track unavailable."))?;
                filmcraft_edit::split_track_at(video, time, ctx, &mut links).ok_or_else(|| refuse("Could not split the selected clip."))?
            };
            filmcraft_edit::multicam::set_angle(seq, &[id], angle);
        }
        Ok(cuts)
    })?;
    Ok(json!({"clip": clip.0, "cuts": count, "shots": count + 1}))
}
