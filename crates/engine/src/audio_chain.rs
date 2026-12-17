use crate::{EngineError, Session};
use craft_field::audio::{Chain, Format, Pcm, Stage};
pub use craft_plugin_review::PreviewTask;
use craft_plugin_review::{
    library::Entry,
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{EffectInstance, FileStamp, ItemId, MediaRef, Project, TrackId, TrackItem};
use filmcraft_render::{
    SourceProvider,
    audio_fx::{AUDIO_CHAIN, MAX_CHAIN_BYTES, blend_audio_sample, encode_audio_chain},
};
use std::{
    io::Read,
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

const STALE: &str = "The selection, clip, project or media changed. Reopen Audio Chain.";

#[derive(Clone)]
pub struct Target {
    project: Arc<()>,
    selection: Arc<()>,
    snapshot: Weak<Project>,
    track: TrackId,
    revision: u64,
    pub(super) media: u64,
    sequence: ItemId,
    pub(super) clip: TrackItem,
    pub(super) format: Format,
    label: String,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.project, &other.project)
            && Arc::ptr_eq(&self.selection, &other.selection)
            && self.snapshot.ptr_eq(&other.snapshot)
            && self.track == other.track
            && self.revision == other.revision
            && self.media == other.media
            && self.sequence == other.sequence
            && self.clip == other.clip
            && self.format == other.format
    }
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        let sequence = s.state.active_sequence.ok_or("Open a sequence.")?;
        let q = s.active_sequence().ok_or(STALE)?;
        let mut selected = s.state.selection.iter().filter_map(|id| q.audio_tracks.iter().find_map(|track| track.item(*id).map(|item| (track, item))));
        let Some((track, clip)) = selected.next().filter(|_| selected.next().is_none()) else {
            return Err("Select one audio clip.".into());
        };
        if q.all_tracks().flat_map(|t| &t.items).filter(|item| item.id == clip.id).count() != 1 {
            return Err("Select an unambiguous audio clip.".into());
        }
        if s.mcrec.active()
            || s.mcrec.held()
            || s.trim_play.active()
            || !track.enabled
            || track.locked
            || !clip.enabled
            || filmcraft_render::mixer::width_of(track.channels) != 2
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
            snapshot: Arc::downgrade(&s.project),
            track: track.id,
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
            || !self.snapshot.ptr_eq(&Arc::downgrade(&s.project))
            || self.revision != s.revision
            || self.media != s.media.last_change()
            || s.state.active_sequence != Some(self.sequence)
            || !s.state.selection.contains(&self.clip.id)
            || s.mcrec.active()
            || s.mcrec.held()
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
        Ok(Consent { requests: Arc::default(), target: self.clone(), chain, offer: None, stamp: self.stamp(s)? })
    }

    pub fn choose(&self, s: &mut Session, path: &Path) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
            return self.import(s, path);
        }
        let offer = s.open_tool(crate::plugin_review::Package::File(path))?;
        self.review_tool(s, offer)
    }

    pub fn from_entry(&self, s: &mut Session, entry: &Entry) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        let offer = s.open_tool(crate::plugin_review::Package::Library(entry))?;
        self.review_tool(s, offer)
    }

    fn review_tool(&self, s: &mut Session, offer: ToolOffer) -> Result<Consent, String> {
        let result = (|| {
            if matches!(&offer.tool.command, Command::Captions { .. } | Command::Markers(_)) {
                return Err("Open this package with Clip → Captions and Markers.".into());
            }
            let Command::Audio(chain) = &offer.tool.command else {
                return Err("Audio Chain accepts only audio processing packages.".into());
            };
            chain.prepare(self.format)?;
            Ok(Consent { requests: Arc::default(), target: self.clone(), chain: chain.clone(), offer: Some(offer), stamp: self.stamp(s)? })
        })();
        if result.is_err() {
            s.clear_plugin_review();
        }
        result
    }

    pub(super) fn stamp(&self, s: &Session) -> Result<(String, FileStamp), String> {
        let media = s.project.item(self.clip.item).and_then(|i| i.as_media()).ok_or(STALE)?;
        let MediaRef::File { path } = &media.media else { return Err(STALE.into()) };
        let file = s.media.follow(path).map_err(|_| STALE)?;
        let stamp = s.services.file_stamp(&file).map_err(|_| STALE)?.ok_or(STALE)?;
        Ok((file, stamp))
    }
}

#[derive(Clone)]
pub struct Consent {
    requests: Arc<AtomicUsize>,
    target: Target,
    chain: Chain,
    offer: Option<ToolOffer>,
    stamp: (String, FileStamp),
}

#[derive(PartialEq)]
struct Scope {
    target: Target,
    stamp: (String, FileStamp),
    wet_percent: u8,
}

struct Approval {
    grant: ToolGrant<Scope>,
    ticket: Ticket,
}

impl Consent {
    pub fn package(&self) -> Option<&ToolOffer> {
        self.offer.as_ref()
    }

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
        self.preview_mix(s, 100, wake)
    }

    /// Call only for the wet level and chain approved in the desktop dialog.
    pub fn preview_mix(self, s: &Session, wet_percent: u8, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Preview>, String> {
        // Even an invalid retry retires the mix previously shown for this consent.
        let requests = self.requests;
        let current = requests.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_add(1)).map_err(|_| "Reopen Audio Chain to continue.")? + 1;
        let target = Target::capture(s)?;
        let stamp = target.stamp(s)?;
        if target != self.target || stamp != self.stamp {
            return Err(STALE.into());
        }
        let text = encode_audio_chain(&self.chain, wet_percent)?;
        let approval = if let Some(offer) = self.offer {
            let scope = Scope { target: target.clone(), stamp: stamp.clone(), wet_percent };
            let grant = s.plugin_review.enable_tool(&offer, Scope { target: self.target, stamp: self.stamp, wet_percent })?;
            let ticket = grant.begin(&s.plugin_review, &scope)?;
            Some(Approval { grant, ticket })
        } else {
            None
        };
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([target.clip.item]);
        PreviewTask::start_interruptible(
            move |stop| {
                let cancellation = approval.as_ref().map(|a| a.grant.cancellation());
                let cancelled =
                    || requests.load(Ordering::Acquire) != current || stop.load(Ordering::Acquire) || cancellation.as_ref().is_some_and(|c| c.is_cancelled());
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
                let dry = (wet_percent != 100).then(|| pcm.clone());
                self.chain.render(&mut Pcm::new(target.format, &mut pcm)?, || !cancelled())?;
                if let Some(dry) = dry {
                    for (sample, original) in pcm.iter_mut().zip(dry) {
                        *sample = blend_audio_sample(original, *sample, wet_percent);
                    }
                }
                if cancelled() {
                    return Err("Preview cancelled.".into());
                }
                Ok(Preview { requests, current, target, stamp, text, wet_percent, approval, before, after: peaks(&pcm), seconds: frames as f32 / rate as f32 })
            },
            wake,
        )
    }
}

fn peaks(samples: &[f32]) -> Vec<f32> {
    samples.chunks(samples.len().div_ceil(128) * 2).map(|chunk| chunk.iter().fold(0.0f32, |peak, x| peak.max(x.abs()))).collect()
}

pub struct Preview {
    requests: Arc<AtomicUsize>,
    current: usize,
    target: Target,
    stamp: (String, FileStamp),
    text: String,
    wet_percent: u8,
    approval: Option<Approval>,
    pub before: Vec<f32>,
    pub after: Vec<f32>,
    pub seconds: f32,
}

impl Preview {
    pub fn check(&self, s: &Session) -> Result<(), String> {
        if self.requests.load(Ordering::Acquire) != self.current {
            return Err("Preview the latest mix before applying.".into());
        }
        self.target.check(s)?;
        if self.target.stamp(s)? != self.stamp {
            return Err(STALE.into());
        }
        if let Some(approval) = &self.approval {
            approval.grant.check(&s.plugin_review, &Scope { target: Target::capture(s)?, stamp: self.stamp.clone(), wet_percent: self.wet_percent })?;
        }
        Ok(())
    }

    pub fn apply(self, s: &mut Session) -> Result<(), String> {
        self.check(s)?;
        let current = Target::capture(s)?;
        if current != self.target {
            return Err(STALE.into());
        }
        if let Some(approval) = self.approval {
            let scope = Scope { target: current.clone(), stamp: self.stamp.clone(), wet_percent: self.wet_percent };
            approval.grant.finish(&s.plugin_review, &scope, &approval.ticket)?;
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
