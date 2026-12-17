//! A native, source-space pass before Motion. No recursive evaluation or frame history.
use crate::{Image, SourceProvider};
use craft_field::frames::{Frame, Grid, Plan, Restore};
use filmcraft_project::{EffectInstance, MediaRef, ParamValue, Project, Sequence, TimeInterpolation, TrackItem, effect::PACKAGE_REPAIR};
use filmcraft_time::Tick;

pub fn plan(project: &Project, seq: &Sequence, clip: &TrackItem, time: Tick, repair: Restore) -> Result<Plan, String> {
    let media = project.item(clip.item).and_then(|i| i.as_media()).ok_or("Select a movie, not a nest or subclip.")?;
    if !matches!(media.media, MediaRef::File { .. })
        || media.info.kind != filmcraft_media::MediaKind::Movie
        || media.offline
        || media.interpret.frame_rate.is_some()
    {
        return Err("Use an online local movie at its original frame rate.".into());
    }
    if !clip.enabled
        || clip.speed != 1.0
        || clip.reverse
        || clip.multicam.is_some()
        || clip.graphic.is_some()
        || clip.frame_hold.is_some()
        || clip.time_interpolation != TimeInterpolation::FrameSampling
        || clip
            .effect("time_remap")
            .is_some_and(|e| !e.params.get("speed").is_some_and(|p| !p.is_animated() && matches!(&p.value, ParamValue::Float(v) if *v == 100.0)))
    {
        return Err("Use an enabled normal-speed movie with frame sampling and no retiming.".into());
    }
    let video = media.info.video.as_ref().ok_or("Repair requires video.")?;
    let rate = seq.settings.frame_rate;
    let step = rate.frame_duration().0;
    if !seq.settings.color.is_plain()
        || rate != video.frame_rate
        || step <= 0
        || clip.source_in.0 < 0
        || [clip.start, clip.duration, clip.source_in].iter().any(|t| t.0 % step != 0)
    {
        return Err("Match movie and sequence rates, use Rec. 709 and align trims to frames.".into());
    }
    let end = clip.source_in.0.checked_add(clip.duration.0).ok_or("Invalid repair trim.")?;
    if end > media.info.duration.0 || !clip.range().contains(time) {
        return Err("Keep the playhead and repair window inside the trimmed movie.".into());
    }
    let first = clip.source_in.0 / step;
    let current = first + (time - clip.start).0 / step;
    let grid = Grid { width: video.width as usize, height: video.height as usize, masked: false };
    repair.plan(grid, current, first, end / step - 1).map_err(|e| format!("Repair needs valid settings and at most 4096 × 2160 pixels · {e:?}"))
}

pub fn frame(
    project: &Project,
    seq: &Sequence,
    clip: &TrackItem,
    time: Tick,
    repair: Restore,
    sources: &dyn SourceProvider,
    stop: &dyn Fn() -> bool,
) -> Result<(Image, Image), String> {
    let plan = plan(project, seq, clip, time, repair)?;
    if plan.live_bytes() > 540 * 1024 * 1024 {
        return Err("Repair exceeds the 540 MiB frame budget.".into());
    }
    if stop() {
        return Err("Repair cancelled.".into());
    }
    let source = sources.repair_source(clip.item).ok_or("Cannot open the repair movie.")?;
    let rate = seq.settings.frame_rate;
    let (w, h) = crate::source_size(project, clip.item).ok_or("Missing repair dimensions.")?;
    let actual = source.info();
    if actual.frame_rate() != rate
        || actual.kind != filmcraft_media::MediaKind::Movie
        || actual.video.as_ref().map(|v| (v.width, v.height)) != Some((w, h))
        || clip.source_in + clip.duration > actual.duration
    {
        return Err("Repair source changed. Relink the original movie.".into());
    }
    let mut images = Vec::new();
    for read in plan.reads() {
        if stop() {
            return Err("Repair cancelled.".into());
        }
        let t = rate.tick_of(read.index);

        let frame = crate::decode_frame(&*source, t, 1.0, true).map_err(|e| format!("Repair frame unavailable · {e}"))?;
        if (frame.width, frame.height) != (w, h) {
            return Err("Repair requires original frame dimensions. Disable proxies or relink.".into());
        }
        if stop() {
            return Err("Repair cancelled.".into());
        }
        let image = crate::colorman::decode(project, clip.item, &frame, 1, &seq.settings.color);
        if (image.w, image.h) != (w as usize, h as usize) || image.px.len() != image.w * image.h * 4 {
            return Err("Incomplete repair frame.".into());
        }
        images.push(image);
    }
    let frames: Vec<_> = plan.reads().iter().zip(&images).map(|(&read, image)| Frame { read, pixels: image.px.as_chunks::<4>().0 }).collect();
    let pixels = plan.render(&frames, None, stop).map_err(|e| format!("Repair failed · {e:?}"))?;
    let before = images.into_iter().next().ok_or("Missing current frame.")?;
    Ok((before, Image { w: w as usize, h: h as usize, px: pixels.into_flattened() }))
}

pub(crate) fn enabled(clip: &TrackItem) -> Option<&EffectInstance> {
    clip.effects.iter().find(|e| e.enabled && e.effect == PACKAGE_REPAIR)
}

pub(crate) fn settings(clip: &TrackItem, e: &EffectInstance) -> Result<Restore, String> {
    if clip.effects.iter().filter(|fx| fx.enabled && fx.def().is_some_and(|d| !d.intrinsic)).count() != 1 || !e.masks.is_empty() {
        return Err("Use Repair alone, without effect masks or other effects.".into());
    }
    let value = |key: &str| match e.params.get(key) {
        Some(p) if !p.is_animated() => match &p.value {
            ParamValue::Float(v) => Ok(*v as f32),
            _ => Err("Invalid repair setting."),
        },
        _ => Err("Repair needs three constant settings."),
    };
    Ok(Restore { threshold: value("threshold")?, tolerance: value("tolerance")?, strength: value("strength")? })
}
