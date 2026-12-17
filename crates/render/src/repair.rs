//! A native, source-space pass before Motion. No recursive evaluation or frame history.
use crate::{Image, SourceProvider};
use craft_field::{
    flow::{self, Flow},
    frames::{self, Frame, Grid, Read, Restore, Slot},
};
use filmcraft_project::{
    EffectInstance, ItemId, MediaRef, Param, ParamValue, Project, Sequence, TimeInterpolation, TrackItem,
    effect::{self, PACKAGE_FLOW},
};
use filmcraft_time::Tick;

#[derive(Clone, Copy)]
pub enum Settings {
    Restore(Restore),
    Flow(Flow),
}

impl From<Restore> for Settings {
    fn from(value: Restore) -> Self {
        Self::Restore(value)
    }
}

impl Settings {
    pub fn effect(self, shot: Shot) -> EffectInstance {
        let (mut effect, values) = match self {
            Self::Restore(r) => (effect::package_repair_def().instance(), [("threshold", r.threshold), ("tolerance", r.tolerance), ("strength", r.strength)]),
            Self::Flow(f) => {
                let mut effect = effect::package_flow_def().instance();
                effect.params.insert("radius".into(), Param::new(ParamValue::Choice(u32::from(f.radius).wrapping_sub(1))));
                (effect, [("time", f.time), ("shutter", f.shutter), ("min_speed", f.min_speed)])
            }
        };
        effect.params.insert("shot".into(), Param::new(ParamValue::Text(shot.0)));
        for (key, value) in values {
            effect.params.insert(key.into(), Param::new(ParamValue::Float(value.into())));
        }
        effect
    }
}

#[derive(Clone, PartialEq)]
pub struct Shot(String);

fn reviewed_origin(project: &Project, id: ItemId) -> Result<filmcraft_media::ReaderOrigin, String> {
    let record =
        project.item(id).and_then(|item| item.as_media()).filter(|m| !m.offline && matches!(m.media, MediaRef::File { .. })).and_then(|m| m.last_read.as_ref());
    let Some((id, stamp)) = record.and_then(|r| r.identity.zip(r.stamp)).filter(|(id, stamp)| id.size == stamp.size) else {
        return Err("Refresh or relink the movie to verify its identity before Temporal Repair.".into());
    };
    Ok(filmcraft_media::ReaderOrigin { size: id.size, fingerprint: id.fingerprint, modified: stamp.modified })
}

pub(crate) fn matches_reader(project: &Project, id: ItemId, source: &filmcraft_media::SharedSource) -> bool {
    !source.is_offline_slate() && reviewed_origin(project, id).is_ok_and(|origin| source.video_origin() == Some(origin))
}

impl Shot {
    pub fn capture(project: &Project, clip: &TrackItem) -> Result<Self, String> {
        let origin = reviewed_origin(project, clip.item)?;
        Ok(Self(format!("v2:{}:{}:{}:{}:{:016x}:{}", clip.item.0, clip.source_in.0, clip.duration.0, origin.size, origin.fingerprint, origin.modified)))
    }
}

pub enum Window {
    Restore(frames::Plan),
    Flow(flow::Plan, Vec<Read>),
}

impl Window {
    pub fn reads(&self) -> &[Read] {
        match self {
            Self::Restore(plan) => plan.reads(),
            Self::Flow(_, reads) => reads,
        }
    }

    fn live_bytes(&self) -> usize {
        match self {
            Self::Restore(plan) => plan.live_bytes(),
            Self::Flow(plan, _) => plan.output_bytes() * 3 + plan.scratch_bytes(),
        }
    }

    fn render(&self, inputs: &[Frame<'_>], stop: &dyn Fn() -> bool) -> Result<Vec<flow::Pixel>, String> {
        match (self, inputs) {
            (Self::Restore(plan), _) => plan.render(inputs, None, stop).map_err(|e| format!("Repair failed · {e:?}")),
            (Self::Flow(plan, ..), [a, b]) => {
                let pair = plan.estimate(a.pixels, b.pixels, stop)?;
                if !pair.is_cut() {
                    return Ok(pair.render(stop)?);
                }
                hold(a.pixels, stop)
            }
            (Self::Flow(..), [a]) => hold(a.pixels, stop),
            _ => Err("Missing flow frames.".into()),
        }
    }
}

fn hold(current: &[flow::Pixel], stop: &dyn Fn() -> bool) -> Result<Vec<flow::Pixel>, String> {
    let mut out = Vec::new();
    out.try_reserve_exact(current.len()).map_err(|_| "Cannot allocate held frame.")?;
    for chunk in current.chunks(1024) {
        if stop() {
            return Err("Repair cancelled.".into());
        }
        out.extend_from_slice(chunk);
    }
    Ok(out)
}

pub fn plan(project: &Project, seq: &Sequence, clip: &TrackItem, time: Tick, repair: impl Into<Settings>) -> Result<Window, String> {
    let track = seq.video_tracks.iter().find(|t| t.item(clip.id).is_some()).ok_or("Missing repair track.")?;
    if track.transitions.iter().any(|tr| tr.from == Some(clip.id) || tr.to == Some(clip.id) || (tr.start < clip.end() && clip.start < tr.end())) {
        return Err("Remove attached or overlapping transitions before repair.".into());
    }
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
        || rate.tick_of(1).0 != step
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
    let last = end / step - 1;
    match repair.into() {
        Settings::Restore(r) => {
            r.plan(grid, current, first, last).map(Window::Restore).map_err(|e| format!("Repair needs valid settings and at most 4096 × 2160 pixels · {e:?}"))
        }
        Settings::Flow(f) => {
            if project.source_par(clip.item) != Some((1, 1)) || grid.width.saturating_mul(grid.height) > 4096 * 2160 {
                return Err("Flow needs square pixels and at most 8,847,360 source pixels.".into());
            }
            let plan = f.plan(grid.width, grid.height)?;
            let read = |index| Read { slot: Slot::Shot, index };
            let mut reads = vec![read(current)];
            if current < last {
                reads.push(read(current + 1));
            }
            Ok(Window::Flow(plan, reads))
        }
    }
}

pub fn frame(
    project: &Project,
    seq: &Sequence,
    clip: &TrackItem,
    time: Tick,
    repair: impl Into<Settings>,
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
    if !matches_reader(project, clip.item, &source) {
        return Err("Cannot verify the opened movie against the reviewed shot. Relink the original or remove the effect and review again.".into());
    }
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
    let pixels = plan.render(&frames, stop)?;
    if stop() {
        return Err("Repair cancelled.".into());
    }
    let before = images.into_iter().next().ok_or("Missing current frame.")?;
    Ok((before, Image { w: w as usize, h: h as usize, px: pixels.into_flattened() }))
}

pub(crate) fn enabled(clip: &TrackItem) -> Option<&EffectInstance> {
    clip.effects.iter().find(|e| e.enabled && effect::is_repair(&e.effect))
}

pub(crate) fn settings(project: &Project, clip: &TrackItem, e: &EffectInstance) -> Result<Settings, String> {
    if clip.effects.iter().filter(|fx| fx.enabled && fx.def().is_some_and(|d| !d.intrinsic)).count() != 1 || !e.masks.is_empty() {
        return Err("Use Repair alone, without effect masks or other effects.".into());
    }
    let value = |key: &str| match e.params.get(key) {
        Some(p) if !p.is_animated() => match &p.value {
            ParamValue::Float(v) => Ok(*v as f32),
            _ => Err("Invalid repair setting."),
        },
        _ => Err("Repair needs constant settings."),
    };
    let constant = |key: &str| e.params.get(key).filter(|p| !p.is_animated()).map(|p| &p.value);
    let shot = Shot::capture(project, clip)?;
    if !matches!(constant("shot"), Some(ParamValue::Text(binding)) if *binding == shot.0) {
        let label = if e.effect == PACKAGE_FLOW { "flow" } else { "repair" };
        return Err(format!(
            "The approved {label} shot changed or cannot be verified. Undo the change or remove the effect and review the movie and trim again."
        ));
    }
    if e.effect == PACKAGE_FLOW {
        let radius = match constant("radius") {
            Some(ParamValue::Choice(index)) if *index < 8 => *index as u8 + 1,
            _ => return Err("Invalid flow search radius.".into()),
        };
        return Ok(Settings::Flow(Flow { radius, time: value("time")?, shutter: value("shutter")?, min_speed: value("min_speed")? }));
    }
    Ok(Settings::Restore(Restore { threshold: value("threshold")?, tolerance: value("tolerance")?, strength: value("strength")? }))
}
