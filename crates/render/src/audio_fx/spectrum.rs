use super::{AudioKey, MAX_CHAIN_BYTES, blend_audio_sample};
use craft_field::spectrum::Spectrum;
use filmcraft_media::{MediaInfo, SharedSource};
use filmcraft_project::{ParamValue, TrackItem};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use std::sync::{Arc, Mutex};

pub(super) const PREFIX: &str = "spectrum.1:";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offline {
    spectrum: Spectrum,
    wet_percent: u8,
    rate: u32,
    channels: u32,
    media: filmcraft_project::ItemId,
    source_in: i64,
    frames: usize,
}

fn sample(t: Tick, rate: u32) -> Result<i64, &'static str> {
    let units = i128::from(t.0) * i128::from(rate);
    let second = i128::from(TICKS_PER_SECOND);
    if units < 0 || units % second != 0 {
        return Err("Align the timeline start, source start and duration to audio samples.");
    }
    i64::try_from(units / second).map_err(|_| "Invalid sample position.")
}

impl Offline {
    pub fn new(spectrum: Spectrum, item: &TrackItem, info: &MediaInfo, rate: u32, wet_percent: u8) -> Result<Self, &'static str> {
        spectrum.validate()?;
        let stream = info.audio_streams.first().ok_or("Missing audio stream.")?;
        if !(8000..=192000).contains(&rate)
            || TICKS_PER_SECOND % i64::from(rate) != 0
            || stream.sample_rate != rate
            || !(1..=2).contains(&stream.channels)
            || item.audio_stream != 0
            || !item.source_channels.is_empty()
            || item.speed != 1.0
            || item.reverse
            || item.frame_hold.is_some()
            || item.multicam.is_some()
            || item.effects.iter().any(|e| e.effect == crate::remix::EFFECT)
            || item
                .effect("time_remap")
                .is_some_and(|e| !e.params.get("speed").is_some_and(|p| !p.is_animated() && matches!(&p.value,ParamValue::Float(v) if *v==100.0)))
        {
            return Err("Use an unmodified mono or stereo first stream at the sequence sample rate.");
        }
        sample(item.start, rate)?;
        let source_in = sample(item.source_in, rate)?;
        let frames = usize::try_from(sample(item.duration, rate)?).map_err(|_| "Invalid clip duration.")?;
        if frames == 0
            || frames > rate as usize * 10
            || item.start.0.checked_add(item.duration.0).is_none()
            || item.source_in.0.checked_add(item.duration.0).is_none_or(|end| end > info.duration.0)
        {
            return Err("Choose up to ten seconds entirely inside the source.");
        }
        if wet_percent > 100 || spectrum.bands.iter().any(|b| b.high_hz > rate as f32 / 2.) {
            return Err("Check the mix and frequency range against the sequence sample rate.");
        }
        if let Some(p) = spectrum.noise_print {
            let at = |ms: u32| u64::from(ms) * u64::from(rate);
            if at(p.end_ms) > frames as u64 * 1000
                || at(p.end_ms).div_ceil(1000) - at(p.start_ms).div_ceil(1000) < u64::from(rate.div_ceil(8).next_power_of_two())
            {
                return Err("Fit at least one full noise analysis window inside the clip.");
            }
        }
        Ok(Self { spectrum, wet_percent, rate, channels: stream.channels, media: item.item, source_in, frames })
    }

    pub fn encode(&self) -> Result<String, String> {
        let text = format!("{PREFIX}{}", serde_json::to_string(self).map_err(|e| e.to_string())?);
        if text.len() > MAX_CHAIN_BYTES {
            return Err("Spectrum settings are too large.".into());
        }
        Ok(text)
    }

    pub fn render(&self, item: &TrackItem, src: &SharedSource, cancelled: impl Fn() -> bool) -> Result<(Vec<f32>, Vec<f32>), &'static str> {
        let live = Self::new(self.spectrum.clone(), item, src.info(), self.rate, self.wet_percent)?;
        if src.is_offline_slate()
            || live.media != self.media
            || live.frames != self.frames
            || live.source_in != self.source_in
            || live.channels != self.channels
        {
            return Err("The audio source or approved clip range changed.");
        }
        let mut dry = Vec::with_capacity(self.frames * 2);
        for offset in (0..self.frames).step_by(4096) {
            if cancelled() {
                return Err("Spectrum cancelled.");
            }
            let len = (self.frames - offset).min(4096);
            let block = src.audio_stream(0, self.source_in + offset as i64, len, self.rate).map_err(|_| "Cannot read the selected audio.")?;
            if block.sample_rate != self.rate || block.channels.len() != self.channels as usize || block.channels.iter().any(|c| c.len() != len) {
                return Err("Incomplete audio block.");
            }
            dry.extend(block.channels[0].iter().zip(&block.channels[self.channels as usize - 1]).flat_map(|(&l, &r)| [l, r]));
        }
        let mut wet = self.spectrum.render(&dry, self.rate, 2, &cancelled)?;
        if wet.len() != dry.len() {
            return Err("Spectrum changed clip length.");
        }
        for (processed, &original) in wet.iter_mut().zip(&dry) {
            *processed = blend_audio_sample(original, *processed, self.wet_percent);
            if !processed.is_finite() {
                return Err("Invalid spectrum output.");
            }
        }
        if cancelled() {
            return Err("Spectrum cancelled.");
        }
        Ok((dry, wet))
    }
}

type Cache = std::collections::VecDeque<(AudioKey, Arc<Vec<f32>>)>;
pub(super) fn playback(item: &TrackItem, text: &str, rate: u32, source: &SharedSource, key: Option<&AudioKey>) -> Option<Arc<Vec<f32>>> {
    static CACHE: Mutex<Cache> = Mutex::new(Cache::new());
    let lock = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(key) = key
        && let Some((_, samples)) = lock().iter().find(|(k, _)| k == key)
    {
        return Some(samples.clone());
    }
    let effect: Offline = serde_json::from_str(text).ok()?;
    if rate != effect.rate {
        return None;
    }
    let (_, wet) = effect.render(item, source, filmcraft_media::cancel::cancelled).ok()?;
    let samples = Arc::new(wet);
    if let Some(key) = key {
        let mut entries = lock();
        entries.retain(|(k, _)| k.source.0.strong_count() > 0 && k != key);
        entries.truncate(3);
        entries.push_front((key.clone(), samples.clone()));
    }
    Some(samples)
}

pub(super) fn slice(samples: &[f32], offset: i64, n: usize) -> Vec<Vec<f32>> {
    let mut out = vec![vec![0.; n]; 2];
    let skip = offset.saturating_neg().max(0) as usize;
    let start = offset.max(0) as usize;
    for (i, pair) in samples.chunks_exact(2).skip(start).take(n.saturating_sub(skip)).enumerate() {
        out[0][skip + i] = pair[0];
        out[1][skip + i] = pair[1];
    }
    out
}
