use super::{Channel, Curve, FrameComparison, Proposal, PulseRange, STALE, Target, attach};
use crate::{MediaPool, Services, media_pool::PoolProvider};
use craft_plugin_lab::pulse::{MAX_FRAMES, MAX_SIDE, Reading};
use craft_plugin_review::Cancellation;
use filmcraft_project::{FileStamp, ItemKind, MediaRef, ParamValue, Project};
use filmcraft_time::{FrameRate, Tick};
use std::{collections::VecDeque, sync::Arc};

const THUMBNAIL_SIDE: f32 = 144.0;
const CACHED_THUMBNAILS: usize = 9;
const CACHED_PREVIEWS: usize = 3;
const IMAGE_SEQUENCE_DECODE_CANDIDATES: usize = 8;

#[derive(Clone)]
pub(super) struct Image {
    pub size: [usize; 2],
    pub rgba: Arc<[u8]>,
}

#[derive(Clone, Default)]
pub(super) struct Cache {
    pub readings: Option<Arc<[Reading]>>,
    original: VecDeque<(i64, Image)>,
    proposed: VecDeque<(i64, Image)>,
    larger: VecDeque<(i64, Image)>,
    rendered_curve: Option<Arc<Curve>>,
    controls: Option<(Vec<u32>, Arc<Curve>)>,
    pub media: Option<Arc<MediaSnapshot>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PulseEdit {
    pub first: i64,
    pub last: i64,
    pub radius: u32,
    pub median_radius: u32,
    pub comparison_radius: u32,
    pub fade: u32,
    pub protect: bool,
}

impl PulseEdit {
    pub(super) fn validate(self, range: PulseRange) -> Result<(), &'static str> {
        if self.median_radius > 12 || !(1..=4).contains(&self.comparison_radius) {
            return Err("Choose a median radius of 0–12 frames and a filmstrip radius of 1–4 frames.");
        }
        if self.first < range.first || self.last > range.last || self.first > self.last || self.radius > 12 || self.fade > 60 {
            return Err("Choose an ordered exposure range inside this clip, smoothing up to 12 frames and fades up to 60 frames.");
        }
        Ok(())
    }

    pub(super) fn shape(self, range: PulseRange, curve: &mut Curve, stop: &impl Fn() -> bool) -> Result<(), &'static str> {
        let mut input = curve.stops.clone();
        let active = |frame: i64| {
            if (self.first..=self.last).contains(&frame) == self.protect {
                None
            } else if !self.protect {
                Some((self.first, self.last, (frame - self.first).min(self.last - frame)))
            } else if frame < self.first {
                Some((range.first, self.first - 1, self.first - frame))
            } else {
                Some((self.last + 1, range.last, frame - self.last))
            }
        };
        let window = |frame: i64, radius: i64, curve: &Curve| {
            let (left, right, distance) = active(frame)?;
            let (_, shot) = range.shot_at(frame, curve);
            let start = frame.saturating_sub(radius).max(left).max(*shot.start());
            let end = frame.saturating_add(radius).min(right).min(*shot.end());
            Some((start, end, distance))
        };
        if self.median_radius > 0 {
            let mut samples = Vec::with_capacity(25);
            for (index, value) in input.iter_mut().enumerate() {
                if stop() {
                    return Err("Preview cancelled.");
                }
                let Some((start, end, _)) = window(range.first + index as i64, i64::from(self.median_radius), curve) else { continue };
                samples.clear();
                samples.extend_from_slice(&curve.stops[(start - range.first) as usize..=(end - range.first) as usize]);
                samples.sort_unstable_by(f32::total_cmp);
                *value = samples[(samples.len() - 1) / 2].midpoint(samples[samples.len() / 2]);
            }
        }
        for (index, value) in input.iter().enumerate() {
            if stop() {
                return Err("Preview cancelled.");
            }
            let frame = range.first + index as i64;
            let radius = i64::from(self.radius);
            let Some((start, end, distance)) = window(frame, radius, curve) else {
                curve.stops[index] = 0.0;
                continue;
            };
            let mut weighted = 0.0;
            let mut total = 0.0;
            for neighbor in start..=end {
                let weight = (radius + 1 - (neighbor - frame).abs()) as f32;
                weighted += (input[(neighbor - range.first) as usize] - value) * weight;
                total += weight;
            }
            let mix = if self.fade == 0 { 1.0 } else { (distance as f32 / self.fade as f32).min(1.0) };
            curve.stops[index] = (value + weighted / total) * mix;
        }
        Ok(())
    }
}

pub(super) struct ReviewFrame {
    pub range: PulseRange,
    pub frame: i64,
    pub comparison_radius: u32,
}

impl Cache {
    pub fn prepare(&mut self, provider: &PoolProvider, target: &Target, cancelled: &Cancellation, signals: bool) -> Result<Arc<[Reading]>, String> {
        let snapshot = MediaSnapshot::read(&provider.project, &provider.pool, &*provider.services, target, &|| stopped(cancelled)).inspect_err(|_| {
            if !stopped(cancelled) {
                cancelled.cancel();
            }
        })?;
        if self.media.as_deref().is_some_and(|previous| Some(previous) != snapshot.as_ref()) {
            cancelled.cancel();
            return Err(STALE.into());
        }
        let readings = match &self.readings {
            Some(readings) => readings.clone(),
            None => Arc::from(measure(provider, target, cancelled, signals)?),
        };
        self.readings = Some(readings.clone());
        self.media = snapshot.map(Arc::new);
        Ok(readings)
    }

    pub fn correction(&mut self, key: Vec<u32>, calculate: impl FnOnce() -> Result<Curve, &'static str>) -> Result<Arc<Curve>, String> {
        if let Some((old, curve)) = &self.controls
            && *old == key
        {
            return Ok(curve.clone());
        }
        let curve = Arc::new(calculate()?);
        self.controls = Some((key, curve.clone()));
        Ok(curve)
    }

    pub fn render(
        &mut self,
        provider: &mut PoolProvider,
        target: &Target,
        review: ReviewFrame,
        curve: &Arc<Curve>,
        name: &str,
        cancelled: &Cancellation,
    ) -> Result<(Image, Vec<FrameComparison>), String> {
        self.use_curve(review.range, curve);
        let sequence = provider.project.sequence(target.sequence).ok_or(STALE)?;
        let rate = sequence.settings.frame_rate;
        let scale = (THUMBNAIL_SIDE / sequence.settings.width.max(sequence.settings.height).max(1) as f32).min(1.0);
        let frame = review.frame;
        let mut originals = Vec::new();
        if review.comparison_radius > 0 {
            let radius = i64::from(review.comparison_radius);
            let (_, shot) = review.range.shot_at(frame, curve);
            let first = frame.saturating_sub(radius).max(*shot.start());
            let last = frame.saturating_add(radius).min(*shot.end());
            self.prioritize_window(first, last);
            for neighbor in first..=last {
                if stopped(cancelled) {
                    return Err("Preview cancelled.".into());
                }
                let image =
                    cached_image::<CACHED_THUMBNAILS>(&mut self.original, neighbor, || clip_image(provider, target, rate.tick_of(neighbor), scale, cancelled))?;
                originals.push((neighbor, image));
            }
        }
        let mut attached = false;
        let mut render_proposed = |frame, scale| {
            if !attached {
                if stopped(cancelled) {
                    return Err("Preview cancelled.".into());
                }
                let proposal = Proposal::Exposure(curve.clone());
                attach(Arc::make_mut(&mut provider.project), target, name, &proposal).map_err(|e| e.to_string())?;
                attached = true;
            }
            clip_image(provider, target, rate.tick_of(frame), scale, cancelled)
        };
        let image = self.proposed(frame, scale == target.scale, || render_proposed(frame, target.scale))?;
        let mut comparison = Vec::with_capacity(originals.len());
        for (frame, original) in originals {
            if stopped(cancelled) {
                return Err("Preview cancelled.".into());
            }
            let proposed = self.proposed(frame, true, || render_proposed(frame, scale))?;
            if original.size != proposed.size {
                return Err("The Pulse comparison frames have different sizes.".into());
            }
            comparison.push(FrameComparison { frame, difference: None, size: original.size, original: original.rgba, proposed: proposed.rgba });
        }
        if let Some(center) = comparison.iter().find(|pair| pair.frame == frame).map(|pair| pair.proposed.clone()) {
            for pair in comparison.iter_mut().filter(|pair| pair.frame != frame) {
                if stopped(cancelled) {
                    return Err("Preview cancelled.".into());
                }
                if pair.proposed.len() != center.len() {
                    return Err("The Pulse comparison frames have different sizes.".into());
                }
                let mut delta = Vec::with_capacity(center.len());
                for (a, b) in center.chunks_exact(4).zip(pair.proposed.chunks_exact(4)) {
                    for channel in 0..3 {
                        delta.push(a[channel].abs_diff(b[channel]).saturating_mul(4));
                    }
                    delta.push(255);
                }
                pair.difference = Some(delta.into());
            }
        }
        let after = MediaSnapshot::read(&provider.project, &provider.pool, &*provider.services, target, &|| stopped(cancelled));
        if !stopped(cancelled) && !matches!(after, Ok(snapshot) if snapshot.as_ref() == self.media.as_deref()) {
            cancelled.cancel();
            return Err(STALE.into());
        }
        Ok((image, comparison))
    }

    fn prioritize_window(&mut self, first: i64, last: i64) {
        for frames in [&mut self.original, &mut self.proposed] {
            frames.make_contiguous().sort_by_key(|(frame, _)| (first..=last).contains(frame));
        }
    }

    fn use_curve(&mut self, range: PulseRange, curve: &Arc<Curve>) {
        if self.rendered_curve.as_ref().is_some_and(|previous| Arc::ptr_eq(previous, curve)) {
            return;
        }
        let unchanged = |(frame, _): &(i64, Image)| {
            let index = (*frame - range.first) as usize;
            self.rendered_curve.as_ref().is_some_and(|previous| {
                previous.tracks().count() == curve.tracks().count()
                    && previous.tracks().zip(curve.tracks()).all(|((left_channel, left), (right_channel, right))| {
                        left_channel == right_channel && left.get(index).zip(right.get(index)).is_some_and(|(a, b)| a.to_bits() == b.to_bits())
                    })
            })
        };
        self.proposed.retain(unchanged);
        self.larger.retain(unchanged);
        self.rendered_curve = Some(curve.clone());
    }

    fn proposed(&mut self, frame: i64, thumbnail: bool, render: impl FnOnce() -> Result<Image, String>) -> Result<Image, String> {
        if thumbnail {
            cached_image::<CACHED_THUMBNAILS>(&mut self.proposed, frame, render)
        } else {
            cached_image::<CACHED_PREVIEWS>(&mut self.larger, frame, render)
        }
    }
}

fn cached_image<const LIMIT: usize>(frames: &mut VecDeque<(i64, Image)>, frame: i64, render: impl FnOnce() -> Result<Image, String>) -> Result<Image, String> {
    let image = match frames.iter().position(|&(index, _)| index == frame).and_then(|index| frames.remove(index)) {
        Some((_, image)) => image,
        None => render()?,
    };
    if frames.len() == LIMIT {
        frames.pop_front();
    }
    frames.push_back((frame, image.clone()));
    Ok(image)
}

// The decoder sorts and expands the whole sequence. A review only needs the first
// file, the trim and the closest eight present files each side for missing frames.
// Keep directory freshness checks without cloning or sorting unselected filenames.
fn sequence_inputs(
    source: &filmcraft_media::sequence::Numbered,
    names: &[String],
    first: usize,
    last: usize,
    stop: &impl Fn() -> bool,
) -> Result<Vec<String>, String> {
    use std::collections::BTreeMap;
    if first > last || last - first >= MAX_FRAMES || last > 1_000_000 {
        return Err(STALE.into());
    }
    let (mut before, mut trim, mut after) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let mut end = 0;
    for (i, name) in names.iter().enumerate() {
        if i % 128 == 0 && stop() {
            return Err("Preview cancelled.".into());
        }
        let Some(offset) = source.number_of(name).and_then(|n| n.checked_sub(source.number)) else { continue };
        end = end.max(offset);
        if offset == 0 || offset > 1_000_000 {
            continue;
        }
        let index = offset as usize;
        let table = if index < first {
            &mut before
        } else if index > last {
            &mut after
        } else {
            &mut trim
        };
        // A sibling may differ only by extension case. Match the decoder's lexicographic tie break.
        let slot = table.entry(index).or_insert(name);
        if name < *slot {
            *slot = name;
        }
        if before.len() > IMAGE_SEQUENCE_DECODE_CANDIDATES {
            before.pop_first();
        }
        if after.len() > IMAGE_SEQUENCE_DECODE_CANDIDATES {
            after.pop_last();
        }
    }
    if end < last as u64 {
        return Err(STALE.into());
    }
    let mut paths = vec![source.path(source.number)];
    paths.extend(before.values().rev().chain(trim.values()).chain(after.values()).map(|name| format!("{}{name}", source.dir)));
    Ok(paths)
}

#[derive(PartialEq, Eq)]
pub(super) struct MediaSnapshot(Vec<(String, FileStamp)>);

impl MediaSnapshot {
    pub fn read(project: &Project, pool: &MediaPool, services: &dyn Services, target: &Target, stop: &impl Fn() -> bool) -> Result<Option<Self>, String> {
        if stop() {
            return Err("Preview cancelled.".into());
        }
        let sequence = project.sequence(target.sequence).ok_or(STALE)?;
        let (_, clip) = sequence.find_item(target.clip).ok_or(STALE)?;
        let media = project.item(target.source).and_then(|item| item.as_media()).ok_or(STALE)?;
        let MediaRef::File { path } = &media.media else { return Err(STALE.into()) };
        let file = pool.follow(path).map_err(|_| STALE)?;
        let paths = if media.info.kind == filmcraft_media::MediaKind::ImageSequence {
            let numbered = filmcraft_media::sequence::Numbered::parse(&file).ok_or(STALE)?;
            let rate = sequence.settings.frame_rate;
            let first = rate.frame_at(clip.source_time_at(clip.start)).max(0) as usize;
            let last = rate.frame_at(clip.source_time_at(rate.tick_of(rate.frame_at(clip.end()) - 1))).max(0) as usize;
            let directory = numbered.dir.trim_end_matches(['/', '\\']);
            if let Some(names) = services.list_dir(directory) {
                sequence_inputs(&numbered, &names.map_err(|_| STALE)?, first, last, stop)?
            } else {
                // Virtual providers can probe numbered files without enumerating a directory.
                let frames = crate::media_pool::image_sequence_frames(&file, services).map_err(|_| STALE)?;
                if first > last || last >= frames.len() {
                    return Err(STALE.into());
                }
                let before = frames[..first].iter().rev().flatten().take(IMAGE_SEQUENCE_DECODE_CANDIDATES);
                let trim = frames[first..=last].iter().flatten();
                let after = frames[last + 1..].iter().flatten().take(IMAGE_SEQUENCE_DECODE_CANDIDATES);
                std::iter::once(&file).chain(before.chain(trim).chain(after).filter(|s| *s != &file)).cloned().collect()
            }
        } else {
            vec![file]
        };
        let mut stamped = Vec::with_capacity(paths.len());
        for file in paths {
            if stop() {
                return Err("Preview cancelled.".into());
            }
            let Some(stamp) = services.file_stamp(&file).map_err(|_| STALE)? else {
                return Ok(None);
            };
            stamped.push((file, stamp));
        }
        Ok(Some(Self(stamped)))
    }
}

pub(super) struct Plan {
    first: i64,
    count: usize,
    rate: FrameRate,
    scale: f32,
}

impl Plan {
    pub(super) fn range(&self, time: Tick) -> PulseRange {
        PulseRange { first: self.first, last: self.first + self.count as i64 - 1, playhead: self.rate.frame_at(time) }
    }

    fn times(&self) -> impl Iterator<Item = Tick> + '_ {
        (0..self.count).map(|offset| self.rate.tick_of(self.first + offset as i64))
    }
}

pub(super) fn plan(project: &Project, target: &Target) -> Result<Plan, String> {
    let q = project.sequence(target.sequence).ok_or(STALE)?;
    let (track_id, item) = q.find_item(target.clip).ok_or(STALE)?;
    let track = q.track(track_id).ok_or(STALE)?;
    let media = match &project.item(item.item).ok_or(STALE)?.kind {
        ItemKind::Media(media)
            if !media.offline && matches!(media.info.kind, filmcraft_media::MediaKind::Movie | filmcraft_media::MediaKind::ImageSequence) =>
        {
            media
        }
        _ => return Err("Pulse needs an online video file or image sequence.".into()),
    };
    let video = media.info.video.as_ref().ok_or("Choose a clip with video.")?;
    let rate = q.settings.frame_rate;
    let remapped =
        item.effect("time_remap").and_then(|e| e.params.get("speed")).is_some_and(|p| p.is_animated() || !matches!(&p.value,ParamValue::Float(v) if *v==100.0));
    if item.reverse
        || item.speed != 1.0
        || item.frame_hold.is_some()
        || remapped
        || item.multicam.is_some()
        || item.has_standard_effects()
        || track.transitions.iter().any(|t| t.from == Some(item.id) || t.to == Some(item.id))
    {
        return Err("Use an unretimed, single-camera clip without transitions or added effects.".into());
    }
    if media.frame_rate() != rate
        || video.frame_rate != rate
        || rate.snap(item.start) != item.start
        || rate.snap(item.end()) != item.end()
        || rate.snap(item.source_in) != item.source_in
        || item.source_in < Tick::ZERO
        || item.source_out() > media.info.duration
    {
        return Err("Match the source and sequence frame rate and trim to complete source frames.".into());
    }
    let count = rate.frame_at(item.end()).saturating_sub(rate.frame_at(item.start));
    if !(3..=MAX_FRAMES as i64).contains(&count) {
        return Err("Pulse accepts 3–360 frames. Trim the selected clip first.".into());
    }
    let raster = u64::from(video.width) * u64::from(video.height);
    if raster == 0 || raster > 4096 * 4096 || raster.saturating_mul(count as u64) > 2_200_000_000 {
        return Err("Reduce the source resolution or shorten the clip before metering.".into());
    }
    let scale = (MAX_SIDE as f32 / q.settings.width.max(q.settings.height).max(1) as f32).min(1.0);
    Ok(Plan { first: rate.frame_at(item.start), count: count as usize, rate, scale })
}

fn measure(provider: &PoolProvider, target: &Target, cancelled: &Cancellation, signals: bool) -> Result<Vec<Reading>, String> {
    let plan = plan(&provider.project, target)?;
    let mut frames = Vec::with_capacity(plan.count);
    for time in plan.times() {
        if stopped(cancelled) {
            return Err("Preview cancelled.".into());
        }
        if provider.pool.last_change() != target.media {
            return Err(STALE.into());
        }
        let opts = filmcraft_render::RenderOptions { scale: plan.scale, working_output: true, effects: false, ..Default::default() };
        let picture = filmcraft_render::render_clip(&provider.project, target.sequence, target.clip, time, opts, provider)
            .ok_or("A frame could not be read. No exposure keys were prepared.")?;
        let reading = if signals { Reading::measure_signals(picture.w, picture.h, &picture.px)? } else { Reading::measure(picture.w, picture.h, &picture.px)? };
        frames.push(reading);
    }
    if provider.pool.last_change() != target.media || !provider.offline_used().is_empty() {
        return Err("Media changed or is offline. Reopen and review again.".into());
    }
    Ok(frames)
}

pub(super) fn stopped(cancelled: &Cancellation) -> bool {
    cancelled.is_cancelled() || filmcraft_media::cancel::cancelled()
}

fn clip_image(provider: &PoolProvider, target: &Target, time: Tick, scale: f32, cancelled: &Cancellation) -> Result<Image, String> {
    if stopped(cancelled) {
        return Err("Preview cancelled.".into());
    }
    if provider.pool.last_change() != target.media {
        return Err(STALE.into());
    }
    let opts = filmcraft_render::RenderOptions { scale, ..Default::default() };
    let image = filmcraft_render::render_clip(&provider.project, target.sequence, target.clip, time, opts, provider)
        .ok_or("A Pulse preview frame could not be read.")?;
    Ok(Image { size: [image.w, image.h], rgba: image.over_black_rgba8().into() })
}

pub(super) fn keys(project: &Project, target: &Target, curve: &Curve, effect: &mut filmcraft_project::EffectInstance) -> Result<(), String> {
    let plan = plan(project, target)?;
    let (_, clip) = project.sequence(target.sequence).and_then(|q| q.find_item(target.clip)).ok_or(STALE)?;
    let mut times = Vec::new();
    for (channel, values) in curve.tracks() {
        if values.len() != plan.count || values.iter().any(|v| !v.is_finite()) {
            return Err(STALE.into());
        }
        let id = match channel {
            Channel::Exposure => "exposure",
            Channel::Temperature => "temperature",
            Channel::Tint => "tint",
            Channel::Saturation => "saturation",
            Channel::Contrast => "contrast",
            Channel::Highlights => "highlights",
            Channel::Shadows => "shadows",
        };
        let param = effect.params.get_mut(id).ok_or_else(|| format!("Color Grading lacks the {id} control."))?;
        param.value = ParamValue::Float(f64::from(values[0]));
        if values.iter().all(|v| *v == values[0]) {
            continue;
        }
        if times.is_empty() {
            times.reserve_exact(plan.count);
            for frame in plan.times() {
                let time = clip.effect_time_at(frame);
                if times.last().is_some_and(|previous| *previous >= time) {
                    return Err("Use a clip with increasing source frame times.".into());
                }
                times.push(time);
            }
        }
        param.keyframes.reserve_exact(plan.count);
        param.keyframes.extend(times.iter().zip(values).map(|(&time, &value)| filmcraft_project::Keyframe::new(time, ParamValue::Float(f64::from(value)))));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{PreviewView, PulseAccess, Target};
    use crate::{Session, media_test_util::make_movie};
    use craft_plugin_review::{
        Settings,
        recipe::{Field, Node, Recipe},
    };
    use filmcraft_media::DemoScene;
    use serde_json::json;
    use std::sync::{Arc, mpsc};

    #[test]
    fn pulse_review_sparse_files_follow_the_decoder_and_cancel() {
        use filmcraft_media::sequence::{Numbered, sequence_frames};
        let n = Numbered::parse("clip/take0001.png").unwrap();
        let mut names: Vec<_> = (1..=80).rev().filter(|i| i % 5 != 0).map(|i| n.file_name(i)).collect();
        names.extend(["take0023.PNG".into(), "take0001.PNG".into(), "another0100.png".into()]);
        let frames = sequence_frames(&n, &names);
        for (first, last) in [(0, 4), (2, 16), (19, 30), (64, 78)] {
            let mut expected = vec![frames[0].clone().unwrap()];
            for p in
                frames[..first].iter().rev().flatten().take(8).chain(frames[first..=last].iter().flatten()).chain(frames[last + 1..].iter().flatten().take(8))
            {
                if p != &expected[0] {
                    expected.push(p.clone());
                }
            }
            assert_eq!(super::sequence_inputs(&n, &names, first, last, &|| false).unwrap(), expected);
        }
        assert!(super::sequence_inputs(&n, &names, 0, 80, &|| false).is_err());
        assert!(super::sequence_inputs(&n, &names, 0, 5, &|| true).is_err());
        names.push(n.file_name(1_000_001));
        assert!(super::sequence_inputs(&n, &names, 0, 5, &|| false).unwrap().len() <= 14);
    }

    #[test]
    fn pulse_review_limits_smoothing_to_marked_frames_and_detected_shots() {
        use super::{PulseEdit, PulseRange, Reading};
        let meter = Reading::measure(32, 32, &vec![0.5; 32 * 32 * 4]).unwrap();
        let readings = [meter; 8];
        let mut curve = craft_plugin_lab::pulse::Pulse { radius: 2, max_stops: 1.0, cut: 0.65, strength: 1.0 }.correct(&readings, None).unwrap();
        curve.stops = vec![1., 0., 1., 0., -1., -1., -1., 1.];
        curve.boundaries = vec![4];
        let range = PulseRange { first: 10, last: 17, playhead: 11 };
        let edit = PulseEdit { first: 11, last: 16, radius: 1, median_radius: 0, comparison_radius: 1, fade: 1, protect: false };
        assert!(PulseEdit { last: 18, ..edit }.validate(range).is_err());
        assert!(edit.shape(range, &mut curve, &|| true).is_err());
        edit.shape(range, &mut curve, &|| false).unwrap();
        assert_eq!(curve.stops, [0., 0., 0.5, 1. / 3., -1., -1., 0., 0.]);
        curve.stops = vec![1., 1., -1., -1., 1., 1., -1., -1.];
        let protected = PulseEdit { first: 12, last: 15, radius: 4, median_radius: 0, comparison_radius: 1, fade: 2, protect: true };
        protected.shape(range, &mut curve, &|| false).unwrap();
        assert_eq!(curve.stops, [1., 0.5, 0., 0., 0., 0., -0.5, -1.]);
    }

    #[test]
    fn pulse_review_median_clips_at_cuts_and_protected_frames() {
        use super::{PulseEdit, PulseRange, Reading};
        let reading = Reading::measure(32, 32, &vec![0.5; 32 * 32 * 4]).unwrap();
        let mut curve = craft_plugin_lab::pulse::Pulse { radius: 2, max_stops: 1.0, cut: 0.65, strength: 1.0 }.correct(&[reading; 10], None).unwrap();
        let range = PulseRange { first: 40, last: 49, playhead: 40 };
        curve.boundaries = vec![4, 9];
        curve.stops = vec![0., 1., 0., 0., -1., -0.5, 1., 0.25, 0.75, -1.];
        let edit = PulseEdit { first: 46, last: 46, protect: true, median_radius: 12, comparison_radius: 4, radius: 2, fade: 0 };
        assert!(PulseEdit { median_radius: 13, ..edit }.validate(range).is_err());
        assert!(PulseEdit { comparison_radius: 5, ..edit }.validate(range).is_err());
        assert!(edit.shape(range, &mut curve, &|| true).is_err());
        edit.shape(range, &mut curve, &|| false).unwrap();
        assert_eq!(curve.stops, [0., 0., 0., 0., -0.75, -0.75, 0., 0.5, 0.5, -1.]);
        curve.stops = vec![1., 0., 0., 1., 0., 0., 0., 0., 0., 0.];
        PulseEdit { first: 41, last: 42, protect: false, ..edit }.shape(range, &mut curve, &|| false).unwrap();
        assert!(curve.stops.iter().all(|&v| v == 0.));
    }

    #[test]
    fn pulse_review_wide_window_requires_consent_and_persists_one_filtered_grade() {
        use super::PulseEdit;
        use crate::media_test_util::{Signal, movie_fixture};
        let tmp = tempfile::tempdir().unwrap();
        let movie = tmp.path().join("dip.mov");
        movie_fixture(&movie, DemoScene::OceanSunset, (128, 72), filmcraft_time::FrameRate::FPS_24, 18, 0, Signal::ExposureDip(8));
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":128,"height":72,"fps":24})).unwrap();
        let item = s.execute("file.import", json!({"paths":[movie]})).unwrap()["items"][0].as_u64().unwrap();
        s.execute("timeline.place", json!({"item":item,"track":"V1","seconds":0.0})).unwrap();
        let id = s.active_sequence().unwrap().video_tracks[0].items[0].id;
        s.execute("timeline.select", json!({"clips":[id.0]})).unwrap();
        s.set_playhead(filmcraft_time::Tick::ZERO);
        let recipe = Recipe::new("org.example.window", [1, 0, 0], Settings::Pulse { radius: 4, max_stops: 1., cut: 0.65, strength: 1. }).unwrap();
        let path = tmp.path().join("window.craftplugin");
        std::fs::write(&path, recipe.pack().unwrap()).unwrap();
        let effects = |s: &Session| s.active_sequence().unwrap().video_tracks[0].items[0].effects.clone();
        let before = effects(&s);
        let target = Target::capture(&s).unwrap();
        let consent = target.import(&mut s, Some(&path)).unwrap();
        let range = consent.pulse_range().unwrap();
        let frame = range.first + 8;
        let edit = PulseEdit { first: range.first, last: range.last, protect: false, median_radius: 2, comparison_radius: 4, radius: 0, fade: 0 };
        let mut access = PulseAccess { measure: true, signals: false, neighbors: false, filmstrip: true };
        {
            let mut limited = consent.enable(&s, access).unwrap();
            for edit in [PulseEdit { median_radius: 0, ..edit }, PulseEdit { comparison_radius: 1, ..edit }] {
                assert!(limited.preview(&s, &[], 1., PreviewView::ExposureRange { frame, edit }, || {}).is_err());
            }
        }
        access.neighbors = true;
        access.filmstrip = false;
        {
            let mut limited = target.import(&mut s, Some(&path)).unwrap().enable(&s, access).unwrap();
            assert!(limited.preview(&s, &[], 1., PreviewView::ExposureRange { frame, edit }, || {}).is_err());
        }
        access.filmstrip = true;
        let mut enabled = target.import(&mut s, Some(&path)).unwrap().enable(&s, access).unwrap();
        let mut request = |frame, edit| {
            let (tx, rx) = mpsc::channel();
            let job = enabled
                .preview(&s, &[], 1., PreviewView::ExposureRange { frame, edit }, move || {
                    let _ = tx.send(());
                })
                .unwrap();
            rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
            let mut result = job.poll().unwrap().unwrap();
            enabled.accept_preview(&s, &mut result).unwrap();
            result
        };
        let start = request(range.first, edit);
        assert_eq!(start.comparison.first().unwrap().frame, range.first);
        assert!(start.comparison.iter().all(|p| p.frame <= range.first + 4));
        let raw = request(frame, PulseEdit { median_radius: 0, ..edit });
        let narrow = request(frame, PulseEdit { comparison_radius: 1, ..edit });
        let filtered = request(frame, edit);
        assert_ne!(raw.curve().unwrap().stops, filtered.curve().unwrap().stops);
        assert!(std::ptr::eq(narrow.curve().unwrap(), filtered.curve().unwrap()));
        assert_eq!(filtered.comparison.iter().map(|p| p.frame).collect::<Vec<_>>(), (frame - 4..=frame + 4).collect::<Vec<_>>());
        assert!(filtered.comparison.iter().all(|p| p.difference.is_some() == (p.frame != frame)));
        assert_eq!(effects(&s), before);
        let expected = filtered.curve().unwrap().stops.clone();
        enabled.apply(&mut s, filtered).unwrap();
        let applied = effects(&s);
        assert_eq!(applied.len(), before.len() + 1);
        let keys = &applied.last().unwrap().params["exposure"].keyframes;
        assert_eq!(keys.len(), expected.len());
        for (key, value) in keys.iter().zip(expected) {
            assert_eq!(key.value, filmcraft_project::ParamValue::Float(f64::from(value)));
        }
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(effects(&s), before);
        s.execute("edit.redo", json!({})).unwrap();
        let saved = tmp.path().join("filtered.fcproj");
        s.execute("file.saveAs", json!({"path":saved})).unwrap();
        let mut fresh = Session::default();
        fresh.execute("file.open", json!({"path":saved})).unwrap();
        assert_eq!(effects(&fresh), applied);
    }

    #[test]
    fn pulse_review_backward_step_renders_only_the_new_neighbor() {
        use super::{CACHED_THUMBNAILS, Cache, Image, cached_image};
        let mut cache = Cache::default();
        for first in [1, 0] {
            cache.prioritize_window(first, first + 8);
            for frames in [&mut cache.original, &mut cache.proposed] {
                let mut misses = Vec::new();
                for frame in first..=first + 8 {
                    cached_image::<CACHED_THUMBNAILS>(frames, frame, || {
                        misses.push(frame);
                        Ok(Image { size: [1, 1], rgba: Arc::from([0; 4]) })
                    })
                    .unwrap();
                }
                if first == 0 {
                    assert_eq!(misses, [0]);
                }
            }
        }
    }

    #[test]
    fn pulse_review_reuses_only_frames_with_identical_grade_values() {
        use super::{Cache, Image, PulseRange, Reading};
        let meter = Reading::measure(32, 32, &vec![0.5; 32 * 32 * 4]).unwrap();
        let pulse = craft_plugin_lab::pulse::Pulse { radius: 2, max_stops: 1.0, cut: 0.65, strength: 1.0 };
        let range = PulseRange { first: 17, last: 19, playhead: 18 };
        let mut cache = Cache::default();
        cache.use_curve(range, &Arc::new(pulse.correct(&[meter; 3], None).unwrap()));
        let image = Image { size: [1, 1], rgba: Arc::from([0; 4]) };
        for small in [true, false] {
            for frame in 17..=19 {
                cache.proposed(frame, small, || Ok(image.clone())).unwrap();
            }
        }
        let mut changed = pulse.correct(&[meter; 3], None).unwrap();
        changed.stops[1] += 0.5;
        cache.use_curve(range, &Arc::new(changed));
        for small in [true, false] {
            let miss = || Err("needs rendering".to_owned());
            assert!(cache.proposed(17, small, miss).is_ok());
            assert!(cache.proposed(18, small, miss).is_err());
            assert!(cache.proposed(19, small, miss).is_ok());
        }
    }

    #[test]
    fn pulse_review_reuses_only_approved_shot_neighbors_and_expires_on_media_change() {
        let tmp = tempfile::tempdir().unwrap();
        let movie = tmp.path().join("motion.mov");
        make_movie(&movie, DemoScene::OceanSunset, 128, 72, 18);
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":128,"height":72,"fps":24})).unwrap();
        let item = s.execute("file.import", json!({"paths":[movie]})).unwrap()["items"][0].as_u64().unwrap();
        s.execute("timeline.place", json!({"item":item,"track":"V1","seconds":0.0})).unwrap();
        let id = s.active_sequence().unwrap().video_tracks[0].items[0].id;
        s.execute("timeline.select", json!({"clips":[id.0]})).unwrap();
        s.set_playhead(filmcraft_time::Tick::ZERO);

        let mut recipe = Recipe::new("org.example.neighbor", [1, 0, 0], Settings::Pulse { radius: 4, max_stops: 1.0, cut: 0.65, strength: 1.0 }).unwrap();
        recipe.field = Some(Field { version: 10, nodes: vec![Node::Previous, Node::Next, Node::Add(0, 1)] });
        let file = tmp.path().join("neighbor.craftplugin");
        std::fs::write(&file, recipe.pack().unwrap()).unwrap();
        let before = s.project.clone();
        let target = Target::capture(&s).unwrap();
        let consent = target.import(&mut s, Some(&file)).unwrap();
        let mut access = PulseAccess { measure: true, signals: true, neighbors: false, filmstrip: true };
        assert!(consent.check_access(access).is_err());
        access.neighbors = true;
        let mut enabled = consent.enable(&s, access).unwrap();
        let range = enabled.pulse_range().unwrap();
        let (done, ready) = mpsc::channel();
        let interrupted = enabled
            .preview(&s, &[], 1.0, PreviewView::Pulse { frame: range.first }, move || {
                let _ = done.send(());
            })
            .unwrap();
        drop(interrupted);
        ready.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        enabled.check(&s).unwrap();
        assert!(Arc::ptr_eq(&before, &s.project));
        let mut request = |frame, accept| {
            let (done, ready) = mpsc::channel();
            let task = enabled
                .preview(&s, &[], 1.0, PreviewView::Pulse { frame }, move || {
                    let _ = done.send(());
                })
                .unwrap();
            ready.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
            let mut result = task.poll().unwrap().unwrap();
            if accept {
                enabled.accept_preview(&s, &mut result).unwrap();
            }
            let (_, shot) = range.shot_at(frame, result.curve().unwrap());
            assert!((1..=3).contains(&result.comparison.len()));
            assert!(result.comparison.iter().all(|entry| shot.contains(&entry.frame) && entry.frame.abs_diff(frame) <= 1));
            let center = result.comparison.iter().find(|entry| entry.frame == frame).unwrap();
            assert!(center.difference.is_none());
            for entry in result.comparison.iter().filter(|entry| entry.frame != frame) {
                let delta = entry.difference.as_ref().unwrap();
                assert_eq!(delta.len(), center.proposed.len());
                for (i, &byte) in delta.iter().enumerate() {
                    assert_eq!(byte, if i % 4 == 3 { 255 } else { entry.proposed[i].abs_diff(center.proposed[i]).saturating_mul(4) });
                }
            }
            result
        };
        let start = request(range.first, true);
        let repeated = request(range.first, true);
        assert!(Arc::ptr_eq(&start.rgba, &repeated.rgba));
        assert!(Arc::ptr_eq(&start.comparison[0].original, &repeated.comparison[0].original));
        let mut end = request(range.last, false);
        assert_eq!(end.sequence_frame, Some(range.last));
        assert_eq!(s.playhead(), filmcraft_time::Tick::ZERO);
        assert!(Arc::ptr_eq(&before, &s.project));
        std::fs::write(&movie, b"media replaced").unwrap();
        assert!(enabled.accept_preview(&s, &mut end).is_err());
        assert!(enabled.apply(&mut s, end).is_err());
        assert!(Arc::ptr_eq(&before, &s.project));
    }

    #[test]
    fn plugin_review_runs_every_clip_template_on_native_media() {
        use craft_plugin_review::{Template, reference::Reference};
        let tmp = tempfile::tempdir().unwrap();
        let movie = tmp.path().join("motion.mov");
        make_movie(&movie, DemoScene::OceanSunset, 128, 72, 18);
        let dip = tmp.path().join("dip.mov");
        use crate::media_test_util::{Signal, movie_fixture};
        movie_fixture(&dip, DemoScene::OceanSunset, (128, 72), filmcraft_time::FrameRate::FPS_24, 18, 0, Signal::ExposureDip(8));
        let package = tmp.path().join("fixture.craftplugin");
        let mut count = 0;
        // Frozen API 1.36 author output exercises signed filters and multi-tab
        // controls independently of the catalog compiled into the current SDK.
        let authored = [
            ("CrossGrain", Reference::Grade, include_bytes!("fixtures/CrossGrain.craftplugin").to_vec()),
            ("TurningBlur", Reference::Grade, include_bytes!("fixtures/TurningBlur.craftplugin").to_vec()),
        ];
        let catalog = Template::search("", Some("FilmCraft")).filter(|t| t.template.operation != Reference::Dialogue).map(|item| {
            let recipe = item.template.create("org.example.fixture").unwrap().recipe().unwrap();
            (item.template.name, item.template.operation, recipe.pack().unwrap())
        });
        for (name, operation, bytes) in catalog.chain(authored) {
            eprintln!("FilmCraft clip fixture {name}");
            std::fs::write(&package, bytes).unwrap();
            let spike_filter = matches!(name, "Outlier" | "Blink");
            for movie in std::iter::once(&movie).chain(spike_filter.then_some(&dip)) {
                let mut s = Session::default();
                s.execute("file.newSequence", json!({"width":128,"height":72,"fps":24})).unwrap();
                let id = s.execute("file.import", json!({"paths":[movie]})).unwrap()["items"][0].as_u64().unwrap();
                s.execute("timeline.place", json!({"item":id,"track":"V1","seconds":0.0})).unwrap();
                let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
                s.execute("timeline.select", json!({"clips":[clip.0]})).unwrap();
                s.set_playhead(filmcraft_time::Tick::ZERO);
                let before = s.project.clone();
                let effects = |s: &Session| s.active_sequence().unwrap().video_tracks[0].items[0].effects.clone();
                let original = effects(&s);
                let consent = Target::capture(&s).unwrap().import(&mut s, Some(&package)).unwrap();
                let required = &consent.package().required;
                let permissions = PulseAccess {
                    measure: consent.pulse_range().is_some(),
                    signals: required.neighbors || required.frame_signals,
                    neighbors: required.neighbors,
                    filmstrip: false,
                };
                assert!(!consent.package().status.enabled);
                let mut enabled = consent.enable(&s, permissions).unwrap();
                let view = if let Some(range) = enabled.pulse_range() {
                    PreviewView::Pulse { frame: range.first }
                } else if let Some(range) = enabled.optical_range() {
                    PreviewView::Optics { frame: range.first, keys: Default::default(), compare_gpu: false }
                } else {
                    PreviewView::Program { compare_sdr: false }
                };
                let controls = enabled.package().defaults();
                if spike_filter && movie == &dip {
                    let range = enabled.pulse_range().unwrap();
                    let edit =
                        super::PulseEdit { first: range.first, last: range.first, radius: 3, median_radius: 0, comparison_radius: 1, fade: 1, protect: false };
                    let view = PreviewView::ExposureRange { frame: range.first, edit };
                    let (done, ready) = mpsc::channel();
                    let job = enabled
                        .preview(&s, &controls, 1., view, move || {
                            let _ = done.send(());
                        })
                        .unwrap();
                    ready.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
                    let mut masked = job.poll().unwrap().unwrap();
                    enabled.accept_preview(&s, &mut masked).unwrap();
                    assert!(masked.comparison.is_empty());
                    assert!(masked.curve().unwrap().stops.iter().all(|&ev| ev == 0.0));
                    let protected = PreviewView::ExposureRange { frame: range.first, edit: super::PulseEdit { protect: true, ..edit } };
                    let (done, ready) = mpsc::channel();
                    let job = enabled
                        .preview(&s, &controls, 1., protected, move || {
                            let _ = done.send(());
                        })
                        .unwrap();
                    ready.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
                    let mut restored = job.poll().unwrap().unwrap();
                    enabled.accept_preview(&s, &mut restored).unwrap();
                    assert_eq!(restored.curve().unwrap().stops[0], 0.0);
                    assert!(restored.curve().unwrap().stops[1..].iter().any(|ev| ev.abs() > 0.0001));
                    assert!(Arc::ptr_eq(&masked.rgba, &restored.rgba));
                    assert!(Arc::ptr_eq(&s.project, &before));
                }
                let (tx, rx) = mpsc::channel();
                let job = enabled
                    .preview(&s, &controls, 1., view, move || {
                        let _ = tx.send(());
                    })
                    .unwrap();
                rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
                let mut preview = job.poll().unwrap().unwrap_or_else(|e| panic!("{name}: {e}"));
                enabled.accept_preview(&s, &mut preview).unwrap();
                assert!(!preview.rgba.is_empty());
                assert!(Arc::ptr_eq(&s.project, &before));
                if spike_filter {
                    assert_eq!(preview.has_changes(), movie == &dip, "{name} on {movie:?}");
                }
                if !preview.has_changes() {
                    assert_eq!(operation, Reference::Pulse);
                    assert!(enabled.apply(&mut s, preview).is_err());
                    assert!(Arc::ptr_eq(&s.project, &before));
                    eprintln!("{name} kept this shot unchanged");
                } else {
                    enabled.apply(&mut s, preview).unwrap();
                    let applied = effects(&s);
                    assert_ne!(original, applied, "{name}");
                    s.execute("edit.undo", json!({})).unwrap();
                    assert_eq!(effects(&s), original);
                    s.execute("edit.redo", json!({})).unwrap();
                    assert_eq!(effects(&s), applied);
                    let path = tmp.path().join(format!("{name}.fcproj"));
                    s.execute("file.saveAs", json!({"path":path})).unwrap();
                    let mut fresh = Session::default();
                    fresh.execute("file.open", json!({"path":path})).unwrap();
                    assert_eq!(effects(&fresh), applied, "{name}");
                    assert!(fresh.plugin_review_status().is_none());
                }
            }
            count += 1;
        }
        eprintln!("FilmCraft completed {count} clip fixtures");
        assert!(count >= 48);
    }
}
