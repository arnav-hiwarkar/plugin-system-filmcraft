mod instance;
pub use crate::plugin_review::Package;
use crate::{EngineError, Session};
use craft_field::audio::{Chain, Format, Stage};
use craft_field::spectrum::Spectrum;
pub use craft_plugin_review::PreviewTask;
use craft_plugin_review::{
    library::Entry,
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{EffectInstance, FileStamp, ItemId, MediaIdentity, MediaRef, Project, TrackId, TrackItem};
use filmcraft_render::audio_fx::spectrum::Offline;
use filmcraft_render::{
    SourceProvider,
    audio_fx::{AUDIO_CHAIN, MAX_CHAIN_BYTES, encode_audio_chain, preview_audio_chain},
};
pub use instance::Saved;
use std::{
    io::Read,
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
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
        Ok(Consent { edit: None, requests: Arc::default(), target: self.clone(), recipe: Recipe::Chain(chain), offer: None, stamp: self.stamp(s)? })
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
            let recipe = match &offer.tool.command {
                Command::Audio(chain) => {
                    chain.prepare(self.format)?;
                    Recipe::Chain(chain.clone())
                }
                Command::Spectrum(settings) => {
                    self.offline(s, settings, 100)?;
                    Recipe::Spectrum(settings.clone())
                }
                _ => return Err("Audio Chain accepts only audio processing packages.".into()),
            };
            Ok(Consent { edit: None, requests: Arc::default(), target: self.clone(), recipe, offer: Some(offer), stamp: self.stamp(s)? })
        })();
        if result.is_err() {
            s.clear_plugin_review();
        }
        result
    }

    fn offline(&self, s: &Session, settings: &Spectrum, wet: u8) -> Result<Offline, String> {
        let clip = &self.clip;
        let track = s.active_sequence().and_then(|q| q.track(self.track)).ok_or(STALE)?;
        let media = s.project.item(clip.item).and_then(|i| i.as_media()).ok_or(STALE)?;
        if s.media.offline_status(clip.item).is_some()
            || media.proxy.is_some()
            || media.interpret.audio_channels.is_some()
            || media.interpret.frame_rate.is_some()
            || track.transitions.iter().any(|t| t.from == Some(clip.id) || t.to == Some(clip.id))
        {
            return Err("Choose online audio without proxies, interpretation or transition handles.".into());
        }
        if media.last_read.as_ref().and_then(|r| r.stamp) != Some(self.stamp(s)?.1) {
            return Err(STALE.into());
        }
        Ok(Offline::new(settings.clone(), clip, media, self.format.sample_rate(), wet)?)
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
enum Recipe {
    Chain(Chain),
    Spectrum(Spectrum),
}

impl Recipe {
    fn encode(&self, target: &Target, s: &Session, wet_percent: u8) -> Result<(String, Option<Offline>), String> {
        Ok(match self {
            Recipe::Chain(chain) => {
                if target.clip.frame_hold.is_some() {
                    return Err("Choose audio without a frame hold.".into());
                }
                (encode_audio_chain(chain, wet_percent)?, None)
            }
            Recipe::Spectrum(settings) => {
                let effect = target.offline(s, settings, wet_percent)?;
                (effect.encode()?, Some(effect))
            }
        })
    }
}

#[derive(Clone)]
pub struct Consent {
    edit: Option<instance::Edit>,
    requests: Arc<AtomicUsize>,
    target: Target,
    recipe: Recipe,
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

    pub fn is_spectrum(&self) -> bool {
        matches!(self.recipe, Recipe::Spectrum(_))
    }

    pub fn stages(&self) -> impl Iterator<Item = String> + '_ {
        match &self.recipe {
            Recipe::Spectrum(settings) => {
                let clip = &self.target.clip;
                let rate = self.target.format.sample_rate();
                let mut lines = vec![format!(
                    "{} frames at {rate} Hz · source starts at sample {}",
                    clip.duration.to_units_floor(i64::from(rate)),
                    clip.source_in.to_units_floor(i64::from(rate))
                )];
                if let Some(h) = settings.hum {
                    lines.push(format!("Hum · {} Hz · {} harmonics · reduce {} dB", h.hz, h.harmonics, h.reduction_db));
                }
                if let Some(p) = settings.noise_print {
                    lines.push(format!("Noise print · clip [{} ms, {} ms) · reduce {} dB", p.start_ms, p.end_ms, p.reduction_db));
                }
                for band in &settings.bands {
                    lines.push(format!("{}–{} Hz · reduce {} dB", band.low_hz, band.high_hz, band.reduction_db));
                }
                lines
            }
            Recipe::Chain(chain) => chain
                .stages
                .iter()
                .map(|stage| match stage {
                    Stage::Gain { db } => format!("Gain · {db} dB"),
                    Stage::Clip { ceiling_db } => format!("Clip · ceiling {ceiling_db} dB"),
                    Stage::HighPass { hz } => format!("High pass · {hz} Hz"),
                    Stage::LowPass { hz } => format!("Low pass · {hz} Hz"),
                    Stage::Echo { delay_ms, feedback, mix } => format!("Echo · {delay_ms} ms · feedback {feedback} · mix {mix}"),
                    Stage::Compressor { threshold_db, ratio, attack_ms, release_ms } => {
                        format!("Compressor · {threshold_db} dB · {ratio}∶1 · attack {attack_ms} ms · release {release_ms} ms")
                    }
                })
                .collect(),
        }
        .into_iter()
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
        let (text, offline) = self.recipe.encode(&target, s, wet_percent)?;
        let mut effect = EffectInstance::new_audio_chain(text.clone());
        if let Some(offer) = &self.offer {
            Saved::attach(&mut effect, &offer.status, wet_percent)?;
        }
        let edit = self.edit;
        if let Some(edit) = &edit {
            edit.check()?;
        }
        let approval = if let Some(offer) = &self.offer {
            let scope = Scope { target: target.clone(), stamp: stamp.clone(), wet_percent };
            let grant = s.plugin_review.enable_tool(offer, Scope { target: self.target, stamp: self.stamp, wet_percent })?;
            let ticket = grant.begin(&s.plugin_review, &scope)?;
            Some(Approval { grant, ticket })
        } else {
            None
        };
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).private_sources([target.clip.item]);
        let work = move |stop: Arc<AtomicBool>| -> Result<Preview, String> {
            let cancellation = approval.as_ref().map(|a| a.grant.cancellation());
            let cancelled =
                || requests.load(Ordering::Acquire) != current || stop.load(Ordering::Acquire) || cancellation.as_ref().is_some_and(|c| c.is_cancelled());
            if cancelled() {
                return Err("Preview cancelled.".into());
            }
            let src = provider.source(target.clip.item).ok_or("Cannot open a private audio reader for this file.")?;
            // Bind the decoder itself, even when the playback pool still holds
            // the original reader and the replacement has an identical stamp.
            let media = provider.audio_media(target.clip.item).ok_or(STALE)?;
            let record = media.last_read.as_ref().ok_or(STALE)?;
            let identity = record.identity.ok_or("Refresh or relink the audio to verify its identity.")?;
            let origin = filmcraft_media::AudioOrigin { size: identity.size, fingerprint: identity.fingerprint, modified: stamp.1.modified };
            if record.stamp != Some(stamp.1) || identity.size != stamp.1.size || src.is_offline_slate() || src.audio_origin() != Some(origin) {
                return Err(STALE.into());
            }
            let rate = target.format.sample_rate();
            let (dry, wet) = if let Some(effect) = offline {
                effect.render(&target.clip, &src, media, cancelled)?
            } else {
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
                let wet = preview_audio_chain(&text, rate, start, &pcm, cancelled)?;
                (pcm, wet)
            };
            if cancelled() {
                return Err("Preview cancelled.".into());
            }
            let before = peaks(&dry);
            let after = peaks(&wet);
            let seconds = (wet.len() / 2) as f32 / rate as f32;
            let lease = Arc::new(());
            let audition = Arc::new(Audition { dry, wet, rate, cancellation, requests: requests.clone(), current, lease: Arc::downgrade(&lease) });
            Ok(Preview { requests, current, target, stamp, identity, effect, edit, wet_percent, approval, before, after, seconds, audition, _lease: lease })
        };
        match self.offer {
            Some(offer) => PreviewTask::start_reviewed(&offer.status.digest, work, wake),
            None => PreviewTask::start_interruptible(work, wake),
        }
    }
}

fn peaks(samples: &[f32]) -> Vec<f32> {
    samples.chunks(samples.len().div_ceil(128) * 2).map(|chunk| chunk.iter().fold(0.0f32, |peak, x| peak.max(x.abs()))).collect()
}

pub struct Audition {
    dry: Vec<f32>,
    wet: Vec<f32>,
    rate: u32,
    cancellation: Option<craft_plugin_review::Cancellation>,
    // Even a callback retaining a strong PCM reference loses permission on close.
    lease: Weak<()>,
    requests: Arc<AtomicUsize>,
    current: usize,
}

impl Audition {
    pub fn fill(&self, processed: bool, device_rate: u32, cursor: &mut u64, output: &mut [f32], channels: usize, map: [u32; 2]) -> bool {
        output.fill(0.);
        if self.lease.strong_count() == 0
            || self.cancellation.as_ref().is_some_and(|c| c.is_cancelled())
            || self.requests.load(Ordering::Acquire) != self.current
            || channels == 0
            || !(8000..=192000).contains(&device_rate)
        {
            return true;
        }
        let samples = if processed { &self.wet } else { &self.dry };
        let count = samples.len() / 2;
        let rate = u64::from(device_rate);
        let total = (count as u64 * rate).div_ceil(u64::from(self.rate));
        for frame in output.chunks_exact_mut(channels) {
            if *cursor >= total {
                return true;
            }
            let phase = *cursor * u64::from(self.rate);
            let index = (phase / rate) as usize;
            let f = (phase % rate) as f32 / device_rate as f32;
            let sample = |c: usize| samples[2 * index + c] * (1. - f) + samples[2 * (index + 1).min(count - 1) + c] * f;
            crate::settings::map_output(&[sample(0)], &[sample(1)], frame, channels, map);
            *cursor += 1;
        }
        *cursor >= total
    }
}

pub struct Preview {
    audition: Arc<Audition>,
    _lease: Arc<()>,
    requests: Arc<AtomicUsize>,
    current: usize,
    target: Target,
    stamp: (String, FileStamp),
    identity: MediaIdentity,
    effect: EffectInstance,
    edit: Option<instance::Edit>,
    wet_percent: u8,
    approval: Option<Approval>,
    pub before: Vec<f32>,
    pub after: Vec<f32>,
    pub seconds: f32,
}

impl Preview {
    pub fn audition(&self, s: &Session) -> Result<Weak<Audition>, String> {
        self.check(s)?;
        Ok(Arc::downgrade(&self.audition))
    }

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
        // Reopen the path once at commit time. The cheap stamp checks used
        // during listening cannot detect a same-size, same-mtime replacement.
        let record = crate::media_pool::read_record(&self.stamp.0, &*s.services, crate::media_pool::Identify::Required).map_err(|_| STALE)?;
        if record.stamp != Some(self.stamp.1) || record.identity != Some(self.identity) {
            return Err(STALE.into());
        }
        if let Some(edit) = &self.edit {
            edit.check()?;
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
            let mut effect = self.effect;
            if self.edit.is_some() {
                let existing = clip.effects.iter_mut().find(|e| e.effect == AUDIO_CHAIN).ok_or_else(|| EngineError::Other(STALE.into()))?;
                effect.enabled = existing.enabled;
                if *existing == effect {
                    return Err(EngineError::Other("This chain is already applied.".into()));
                }
                *existing = effect;
                return Ok(());
            }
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
