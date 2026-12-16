use crate::{EngineError, Session};
use craft_field::audio::{Chain, Format, Pcm, Stage};
pub use craft_plugin_review::PreviewTask;
use filmcraft_project::{EffectInstance, FileStamp, ItemId, MediaRef, TrackItem};
use filmcraft_render::{
    SourceProvider,
    audio_fx::{AUDIO_CHAIN, MAX_CHAIN_BYTES},
};
use std::{
    io::Read,
    path::Path,
    sync::{Arc, atomic::Ordering},
};

const STALE: &str = "The selection, clip, project or media changed. Reopen Audio Chain.";

#[derive(Clone)]
pub struct Target {
    project: Arc<()>,
    selection: Arc<()>,
    revision: u64,
    media: u64,
    sequence: ItemId,
    clip: TrackItem,
    format: Format,
    label: String,
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        let sequence = s.state.active_sequence.ok_or("Open a sequence.")?;
        let q = s.active_sequence().ok_or(STALE)?;
        let mut selected = s.state.selection.iter().filter_map(|id| q.audio_tracks.iter().find_map(|track| track.item(*id).map(|item| (track, item))));
        let Some((track, clip)) = selected.next().filter(|_| selected.next().is_none()) else {
            return Err("Select one audio clip.".into());
        };
        if s.mcrec.active() || s.trim_play.active() || !track.enabled || track.locked || !clip.enabled || filmcraft_render::mixer::width_of(track.channels) != 2
        {
            return Err("Use an enabled clip on an unlocked mono or stereo track outside recording and trim playback.".into());
        }
        if clip.speed != 1.0 || clip.reverse || clip.effects.iter().any(|e| e.effect == filmcraft_render::remix::EFFECT) {
            return Err("Choose a normal-speed clip without Remix.".into());
        }
        let media = s.project.item(clip.item).and_then(|i| i.as_media()).ok_or("Select file-backed audio.")?;
        if media.offline || !matches!(&media.media, MediaRef::File { .. }) || media.info.audio_streams.get(clip.audio_stream).is_none() {
            return Err("Choose a clip with an online audio file.".into());
        }
        Ok(Self {
            project: s.project_instance.clone(),
            selection: s.plugin_selection.clone(),
            revision: s.revision,
            media: s.media.last_change(),
            sequence,
            clip: clip.clone(),
            format: Format::new(q.settings.sample_rate, 2)?,
            label: format!("{} · {}", track.name, clip.name),
        })
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        if !Arc::ptr_eq(&self.project, &s.project_instance)
            || !Arc::ptr_eq(&self.selection, &s.plugin_selection)
            || self.revision != s.revision
            || self.media != s.media.last_change()
            || s.state.active_sequence != Some(self.sequence)
            || !s.state.selection.contains(&self.clip.id)
            || s.mcrec.active()
            || s.trim_play.active()
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn import(&self, s: &Session, path: &Path) -> Result<Consent, String> {
        self.check(s)?;
        if !path.is_file() {
            return Err("Choose a regular audio chain JSON file.".into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path).and_then(|file| file.take(MAX_CHAIN_BYTES as u64 + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_CHAIN_BYTES {
            return Err("Choose a chain of at most 16 KiB.".into());
        }
        let chain: Chain = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        chain.prepare(self.format)?;
        let text = serde_json::to_string(&chain).map_err(|e| e.to_string())?;
        Ok(Consent { target: self.clone(), chain, text })
    }

    fn stamp(&self, s: &Session) -> Result<(String, FileStamp), String> {
        let media = s.project.item(self.clip.item).and_then(|i| i.as_media()).ok_or(STALE)?;
        let MediaRef::File { path } = &media.media else { return Err(STALE.into()) };
        let file = s.media.follow(path).map_err(|_| STALE)?;
        let stamp = s.services.file_stamp(&file).map_err(|_| STALE)?.ok_or(STALE)?;
        Ok((file, stamp))
    }
}

pub struct Consent {
    target: Target,
    chain: Chain,
    text: String,
}

impl Consent {
    pub fn stages(&self) -> impl Iterator<Item = String> + '_ {
        self.chain.stages.iter().map(|stage| match stage {
            Stage::Gain { db } => format!("Gain · {db} dB"),
            Stage::Clip { ceiling_db } => format!("Clip · ceiling {ceiling_db} dB"),
            Stage::HighPass { hz } => format!("High pass · {hz} Hz"),
            Stage::LowPass { hz } => format!("Low pass · {hz} Hz"),
            Stage::Echo { delay_ms, feedback, mix } => format!("Echo · {delay_ms} ms · feedback {feedback} · mix {mix}"),
            Stage::Compressor { threshold_db, ratio, attack_ms, release_ms } => {
                format!("Compressor · {threshold_db} dB · {ratio}∶1 · attack {attack_ms} ms · release {release_ms} ms")
            }
        })
    }

    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Preview>, String> {
        let target = self.target;
        target.check(s)?;
        let stamp = target.stamp(s)?;
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([target.clip.item]);
        PreviewTask::start_interruptible(
            move |stop| {
                let cancelled = || stop.load(Ordering::Acquire);
                if cancelled() {
                    return Err("Preview cancelled.".into());
                }
                let src = provider.source(target.clip.item).ok_or("Cannot open a private audio reader for this file.")?;
                let rate = target.format.sample_rate();
                let start = target.clip.start.to_units_floor(rate as i64);
                let frames = target.clip.end().to_units_floor(rate as i64).saturating_sub(start).clamp(0, 2 * rate as i64) as usize;
                if frames == 0 {
                    return Err("The selected clip is shorter than one sample.".into());
                }
                let mut pcm = Vec::with_capacity(frames * 2);
                for offset in (0..frames).step_by(4096) {
                    if cancelled() {
                        return Err("Preview cancelled.".into());
                    }
                    pcm.extend(filmcraft_render::audio::audio_chain_input(&target.clip, &src, start + offset as i64, (frames - offset).min(4096), rate)?);
                }
                let before = peaks(&pcm);
                self.chain.render(&mut Pcm::new(target.format, &mut pcm)?, || !cancelled())?;
                Ok(Preview { target, stamp, text: self.text, before, after: peaks(&pcm), seconds: frames as f32 / rate as f32 })
            },
            wake,
        )
    }
}

fn peaks(samples: &[f32]) -> Vec<f32> {
    samples.chunks(samples.len().div_ceil(128) * 2).map(|chunk| chunk.iter().fold(0.0f32, |peak, x| peak.max(x.abs()))).collect()
}

pub struct Preview {
    target: Target,
    stamp: (String, FileStamp),
    text: String,
    pub before: Vec<f32>,
    pub after: Vec<f32>,
    pub seconds: f32,
}

impl Preview {
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.target.check(s)?;
        if self.target.stamp(s)? != self.stamp {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        self.check(s)?;
        let current = Target::capture(s)?;
        if current.clip != self.target.clip || current.format != self.target.format {
            return Err(STALE.into());
        }
        let media = s.media.clone();
        let services = s.services.clone();
        s.edit("Apply Audio Chain", |project, _| {
            let (_, clip) =
                project.sequence_mut(current.sequence).and_then(|q| q.find_item_mut(current.clip.id)).ok_or_else(|| EngineError::Other(STALE.into()))?;
            if media.last_change() != current.media || services.file_stamp(&self.stamp.0).ok().flatten().as_ref() != Some(&self.stamp.1) {
                return Err(EngineError::Other(STALE.into()));
            }
            let effect = EffectInstance::new_audio_chain(self.text);
            if clip.effects.iter().filter(|e| e.effect == AUDIO_CHAIN).eq([&effect]) {
                return Err(EngineError::Other("This chain is already applied.".into()));
            }
            clip.effects.retain(|e| e.effect != AUDIO_CHAIN);
            clip.effects.push(effect);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}
