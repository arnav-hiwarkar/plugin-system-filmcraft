use super::{Channel, Curve, PulseRange, STALE, Target};
use crate::media_pool::PoolProvider;
use craft_plugin_lab::pulse::{MAX_FRAMES, MAX_SIDE, Reading};
use craft_plugin_review::Cancellation;
use filmcraft_project::{ItemKind, ParamValue, Project};
use filmcraft_time::{FrameRate, Tick};

const THUMBNAIL_SIDE: f32 = 144.0;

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

pub(super) fn measure(provider: &PoolProvider, target: &Target, cancelled: &Cancellation, signals: bool) -> Result<Vec<Reading>, String> {
    let plan = plan(&provider.project, target)?;
    let mut frames = Vec::with_capacity(plan.count);
    for time in plan.times() {
        if cancelled.is_cancelled() {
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

pub(super) fn clip_image(provider: &PoolProvider, target: &Target, time: Tick, scale: f32, cancelled: &Cancellation) -> Result<([usize; 2], Vec<u8>), String> {
    if cancelled.is_cancelled() {
        return Err("Preview cancelled.".into());
    }
    if provider.pool.last_change() != target.media {
        return Err(STALE.into());
    }
    let opts = filmcraft_render::RenderOptions { scale, ..Default::default() };
    let image = filmcraft_render::render_clip(&provider.project, target.sequence, target.clip, time, opts, provider)
        .ok_or("A Pulse preview frame could not be read.")?;
    Ok(([image.w, image.h], image.over_black_rgba8()))
}

pub(super) fn thumbnail(provider: &PoolProvider, target: &Target, frame: i64, cancelled: &Cancellation) -> Result<([usize; 2], Vec<u8>), String> {
    let sequence = provider.project.sequence(target.sequence).ok_or(STALE)?;
    let scale = (THUMBNAIL_SIDE / sequence.settings.width.max(sequence.settings.height).max(1) as f32).min(1.0);
    clip_image(provider, target, sequence.settings.frame_rate.tick_of(frame), scale, cancelled)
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
