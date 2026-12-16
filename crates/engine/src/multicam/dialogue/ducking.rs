use craft_plugin_lab::dialogue::WINDOW;
use filmcraft_audio_dsp::ducking::{activity, duck_keyframes};
use filmcraft_project::{ClipId, FileStamp, ItemId, ItemKind, Keyframe, MediaRef, Param, ParamValue, TrackId, TrackItem};
use filmcraft_time::Tick;

use super::{Preview, SR, Target, normal, refuse, stale};
use crate::{Result, Services, Session};

const FADE_SECONDS: f64 = 0.2;
const WINDOW_SECONDS: f32 = WINDOW as f32 / SR as f32;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct AudioTarget {
    track: TrackId,
    clip: ClipId,
    source: ItemId,
    source_in: Tick,
    label: String,
    start: Tick,
    end: Tick,
    level_db: f64,
}

fn level(clip: &TrackItem) -> Option<&Param> {
    let volume = clip.effect("volume")?;
    if !volume.enabled || volume.param("bypass").is_none_or(|bypass| bypass.is_animated() || bypass.value.as_bool() != Some(false)) {
        return None;
    }
    volume.param("level").filter(|param| !param.is_animated() && param.value.as_f64().is_some_and(|db| (-96.0..=15.0).contains(&db)))
}

impl AudioTarget {
    pub(super) fn capture(s: &Session, target: &Target) -> Option<Self> {
        let sequence = s.project.sequence(target.sequence)?;
        let mut selected = target.selection.iter().filter_map(|id| sequence.audio_tracks.iter().find_map(|track| track.item(*id).map(|clip| (track, clip))));
        let (track, clip) = selected.next().filter(|_| selected.next().is_none())?;
        let ItemKind::Media(media) = &s.project.item(clip.item)?.kind else { return None };
        if !normal(clip)
            || track.locked
            || !track.enabled
            || track.muted
            || media.offline
            || s.media.offline_status(clip.item).is_some()
            || media.info.audio_streams.get(clip.audio_stream).is_none_or(|stream| stream.channels == 0)
            || clip.source_in < Tick::ZERO
            || clip.source_out() > media.info.duration
            || clip.essential.as_ref().is_some_and(|essential| essential.mute)
            || filmcraft_render::remix::is_remixed(clip)
            || track.transitions.iter().any(|edge| edge.from == Some(clip.id) || edge.to == Some(clip.id))
        {
            return None;
        }
        let start = clip.start.max(target.start);
        let end = clip.end().min(target.start + Tick::from_units(target.measured_samples() as i64, SR));
        if (end - start).seconds() <= 2.0 * FADE_SECONDS {
            return None;
        }
        Some(Self {
            track: track.id,
            clip: clip.id,
            source: clip.item,
            source_in: clip.source_in,
            label: format!("{} · {}", track.name, clip.name),
            start,
            end,
            level_db: level(clip)?.value.as_f64()?,
        })
    }

    pub(super) fn label(&self) -> &str {
        &self.label
    }

    pub(super) fn range(&self) -> (Tick, Tick) {
        (self.start, self.end)
    }
}

pub(super) struct GrantedAudio {
    target: AudioTarget,
    files: Vec<(String, FileStamp)>,
}

impl GrantedAudio {
    pub(super) fn capture(s: &Session, target: AudioTarget, microphones: [&TrackItem; 2]) -> Result<Self> {
        let mut files = Vec::new();
        for id in [microphones[0].item, microphones[1].item, target.source] {
            let media = s.project.item(id).and_then(|item| item.as_media()).ok_or_else(stale)?;
            if let MediaRef::File { path } = &media.media {
                let file = s.media.follow(path).map_err(|_| stale())?;
                let stamp = s.services.file_stamp(&file).map_err(|_| stale())?.ok_or_else(|| refuse("Cannot verify the files for Volume editing."))?;
                files.push((file, stamp));
            }
        }
        Ok(Self { target, files })
    }

    fn check_files(&self, services: &dyn Services) -> Result<()> {
        for (file, stamp) in &self.files {
            if services.file_stamp(file).map_err(|_| stale())? != Some(*stamp) {
                return Err(stale());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct DuckingTuning {
    pub floor_db: f32,
    pub reduction_db: f64,
}

pub struct DuckingKey {
    pub time: Tick,
    pub level_db: f64,
}

pub(super) struct Levels {
    microphones: Vec<[f32; 2]>,
    envelope: Vec<f32>,
}

pub struct DuckingReview {
    pub tuning: DuckingTuning,
    keys: Vec<DuckingKey>,
}

impl DuckingReview {
    pub fn keys(&self) -> &[DuckingKey] {
        &self.keys
    }
}

impl Preview {
    pub fn ducking_scope(&self) -> Option<(&str, (Tick, Tick))> {
        self.audio.as_ref().map(|audio| (audio.target.label(), audio.target.range()))
    }

    pub fn package_ducking(&self) -> bool {
        self.automation.is_some()
    }

    pub fn ducking_review(&self) -> Option<&DuckingReview> {
        self.ducking.as_ref()
    }

    pub fn ducking_meter(&self, index: usize) -> Option<[f32; 2]> {
        let key = self.ducking.as_ref()?.keys.get(index)?;
        let sample = usize::try_from((key.time - self.target.start).to_units_floor(SR)).ok()?;
        self.ducking_levels.as_ref()?.microphones.get(sample / WINDOW).copied()
    }

    pub fn clear_ducking_review(&mut self) {
        self.ducking = None;
    }

    fn checked_audio(&self, s: &Session) -> Result<&AudioTarget> {
        self.check(s)?;
        let audio = self.audio.as_ref().ok_or_else(|| refuse("Allow Volume keyframes on a selected audio clip before enabling Dialogue."))?;
        audio.check_files(&*s.services).inspect_err(|_| {
            if let Some(grant) = &self.grant {
                grant.cancel();
            }
        })?;
        if AudioTarget::capture(s, &self.target).as_ref() != Some(&audio.target) {
            return Err(stale());
        }
        Ok(&audio.target)
    }

    pub fn review_ducking(&mut self, s: &Session, tuning: DuckingTuning) -> Result<()> {
        self.clear_ducking_review();
        let audio = self.checked_audio(s)?.clone();
        if !(-90.0..=-6.0).contains(&tuning.floor_db) || !(1.0..=24.0).contains(&tuning.reduction_db) {
            return Err(refuse("Choose a threshold from -90 to -6 dBFS and a reduction from 1 to 24 dB."));
        }
        let cancel = self.grant.as_ref().ok_or_else(stale)?.cancellation();
        if self.ducking_levels.is_none() {
            let count = self.target.measured_samples() / WINDOW;
            let mut microphones = Vec::with_capacity(count);
            let mut envelope = Vec::with_capacity(count);
            for levels in self.tracks.levels() {
                if cancel.is_cancelled() {
                    return Err(refuse("Analysis cancelled."));
                }
                let pair = levels.map(|level| 20.0 * level.max(1e-6).log10());
                envelope.push(pair[0].max(pair[1]));
                microphones.push(pair);
            }
            self.ducking_levels = Some(Levels { microphones, envelope });
        }
        let mut keys: Vec<DuckingKey> = if let Some(curve) = &self.automation {
            let from = audio.start - self.target.start;
            let floor = from.to_units_floor(SR);
            let first = floor + i64::from(Tick::from_units(floor, SR) < from);
            let end = (audio.end - self.target.start).to_units_floor(SR);
            let span = usize::try_from(first).map_err(|_| stale())?..usize::try_from(end).map_err(|_| stale())?;
            curve
                .keys(span, tuning.floor_db, tuning.reduction_db as f32, || cancel.is_cancelled())
                .map_err(refuse)?
                .into_iter()
                .map(|key| DuckingKey {
                    time: self.target.start + Tick::from_units(key.sample as i64, SR),
                    level_db: (audio.level_db - f64::from(key.reduction_db)).max(-96.0),
                })
                .collect()
        } else {
            let offset = (audio.start - self.target.start).seconds();
            let duration = (audio.end - audio.start).seconds();
            let envelope = &self.ducking_levels.as_ref().ok_or_else(stale)?.envelope;
            let regions: Vec<_> = activity(envelope, WINDOW_SECONDS, tuning.floor_db, (WINDOW_SECONDS * 2.0).next_down(), 0.0)
                .into_iter()
                .map(|(first, last)| ((first - offset).max(FADE_SECONDS), (last - offset).min(duration - FADE_SECONDS)))
                .filter(|(first, last)| last - first >= f64::from(WINDOW_SECONDS.next_down()))
                .collect();
            duck_keyframes(&regions, 0.0, duration, audio.level_db, tuning.reduction_db, FADE_SECONDS)
                .into_iter()
                .map(|(seconds, level_db)| DuckingKey {
                    time: (audio.start + Tick::from_seconds_f64(seconds)).min(audio.end - Tick(1)),
                    level_db: level_db.max(-96.0),
                })
                .collect()
        };
        if keys.len() > craft_plugin_lab::dialogue::Automation::MAX_KEYS {
            return Err(refuse("The Volume curve exceeds 2048 keys. Trim the overlap or change the threshold."));
        }
        if cancel.is_cancelled() {
            return Err(refuse("Analysis cancelled."));
        }
        let [first, inner @ .., last] = keys.as_mut_slice() else {
            return Err(refuse("No sustained microphone activity fits this audio clip and its fades at the chosen threshold."));
        };
        first.level_db = audio.level_db;
        last.level_db = audio.level_db;
        if first.time < audio.start || last.time >= audio.end || !inner.iter().any(|k| k.level_db < audio.level_db) {
            return Err(refuse("No reduction fits the authorized audio range. Check the threshold, Volume and package controls."));
        }
        if keys.windows(2).any(|pair| pair[0].time >= pair[1].time) {
            return Err(refuse("The proposed Volume keys could not be kept inside the reviewed range."));
        }
        self.checked_audio(s)?;
        self.ducking = Some(DuckingReview { tuning, keys });
        Ok(())
    }

    fn editable_keys(&mut self, s: &Session, tuning: DuckingTuning) -> Result<(AudioTarget, &mut Vec<DuckingKey>)> {
        let audio = self.checked_audio(s)?.clone();
        let review =
            self.ducking.as_mut().filter(|review| review.tuning == tuning).ok_or_else(|| refuse("Preview the current ducking settings before editing."))?;
        Ok((audio, &mut review.keys))
    }

    pub fn insert_ducking_key(&mut self, s: &Session, tuning: DuckingTuning, sample: i64, reduction_db: f64) -> Result<usize> {
        let (audio, keys) = self.editable_keys(s, tuning)?;
        if keys.len() >= craft_plugin_lab::dialogue::Automation::MAX_KEYS {
            return Err(refuse("Remove a Volume key before adding another. The limit is 2048."));
        }
        if !(0..=(audio.end - audio.start).to_units_floor(SR)).contains(&sample) || !(0.0..=tuning.reduction_db).contains(&reduction_db) {
            return Err(refuse("Choose a sample in the reviewed overlap and a reduction within the preview limit."));
        }
        let time = audio.start + Tick::from_units(sample, SR);
        let index = keys.partition_point(|key| key.time < time);
        let gap = Tick::from_units(1, SR);
        if index == 0 || index == keys.len() || time - keys[index - 1].time < gap || keys[index].time - time < gap {
            return Err(refuse("Insert between the fixed endpoints, at least one sample from each neighbor."));
        }
        keys.insert(index, DuckingKey { time, level_db: (audio.level_db - reduction_db).max(-96.0) });
        Ok(index)
    }

    pub fn remove_ducking_key(&mut self, s: &Session, tuning: DuckingTuning, index: usize) -> Result<()> {
        let (audio, keys) = self.editable_keys(s, tuning)?;
        if index == 0 || index >= keys.len().saturating_sub(1) {
            return Err(refuse("Choose an interior Volume key. The first and last keys are fixed."));
        }
        if !keys.iter().enumerate().any(|(i, key)| i != index && key.level_db < audio.level_db) {
            return Err(refuse("Keep at least one reduced key or cancel ducking."));
        }
        keys.remove(index);
        Ok(())
    }

    pub fn adjust_ducking_key(&mut self, s: &Session, tuning: DuckingTuning, index: usize, samples: i64, gain_db: f64) -> Result<()> {
        let (audio, keys) = self.editable_keys(s, tuning)?;
        let base = audio.level_db;
        if index == 0 || index >= keys.len().saturating_sub(1) {
            return Err(refuse("Choose an interior Volume key. The first and last keys are fixed."));
        }
        if !(-SR..=SR).contains(&samples) || !(-24.0..=24.0).contains(&gain_db) || (samples == 0 && gain_db == 0.0) {
            return Err(refuse("Choose a nonzero adjustment of up to one second and 24 dB."));
        }
        let time = keys[index].time + Tick::from_units(samples, SR);
        if time <= keys[index - 1].time || time >= keys[index + 1].time {
            return Err(refuse("Keep the key between its neighbors. Try a smaller sample shift."));
        }
        let level_db = keys[index].level_db + gain_db;
        if gain_db != 0.0 && !((base - tuning.reduction_db).max(-96.0)..=base).contains(&level_db) {
            return Err(refuse("Keep the level between the reviewed reduction limit and the original Volume."));
        }
        if level_db >= base && !keys.iter().enumerate().any(|(i, key)| i != index && key.level_db < base) {
            return Err(refuse("Keep at least one reduced key or cancel ducking."));
        }
        keys[index] = DuckingKey { time, level_db };
        Ok(())
    }

    pub fn apply_ducking(&mut self, s: &mut Session, tuning: DuckingTuning) -> Result<usize> {
        let audio = self.checked_audio(s)?.clone();
        let review =
            self.ducking.take().filter(|review| review.tuning == tuning).ok_or_else(|| refuse("Preview the current ducking settings before applying."))?;
        let grant = self.grant.take().ok_or_else(stale)?;
        grant.finish(&s.plugin_review, &self.target).map_err(|e| refuse(&e))?;
        let media = s.media.clone();
        let services = s.services.clone();
        let authorized = self.audio.as_ref().ok_or_else(stale)?;
        let count = s.edit_sequence("Apply Dialogue Ducking", |sequence, _, _| {
            if media.last_change() != self.target.media_revision {
                return Err(stale());
            }
            let clip = sequence.audio_tracks.iter_mut().find(|track| track.id == audio.track).and_then(|track| track.item_mut(audio.clip)).ok_or_else(stale)?;
            if clip.item != audio.source || clip.source_in != audio.source_in || level(clip).and_then(|param| param.value.as_f64()) != Some(audio.level_db) {
                return Err(stale());
            }
            let keys: Vec<_> = review.keys.into_iter().map(|key| Keyframe::new(clip.source_time_at(key.time), ParamValue::Float(key.level_db))).collect();
            let count = keys.len();
            clip.effect_mut("volume").and_then(|volume| volume.param_mut("level")).ok_or_else(stale)?.keyframes = keys;
            if media.last_change() != self.target.media_revision {
                return Err(stale());
            }
            authorized.check_files(&*services)?;
            Ok(count)
        })?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(count)
    }
}
