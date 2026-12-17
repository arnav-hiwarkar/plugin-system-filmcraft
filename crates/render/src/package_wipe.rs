//! The editor review, playback and export share the same two-clock layer evaluation.
use crate::{Image, LayerRequest, LayerWant, RenderOptions, SourceProvider};
use craft_field::frames::{Frame, Grid, Slot, Wipe};
use filmcraft_project::{Project, Sequence, Transition, effect::PACKAGE_WIPE};
use filmcraft_time::{Tick, TimeDisplay, format_time};

pub fn frame(
    project: &Project,
    seq: &Sequence,
    tr: &Transition,
    time: Tick,
    opts: RenderOptions,
    sources: &dyn SourceProvider,
    stop: &dyn Fn() -> bool,
) -> Result<Image, String> {
    if tr.effect.effect != PACKAGE_WIPE || !tr.range().contains(time) {
        return Err("Choose a frame inside the package wipe.".into());
    }
    let side = |id| {
        let (track, item) = seq.find_item(id).ok_or("Missing wipe clip.")?;
        let media = project.item(item.item).and_then(|i| i.as_media()).ok_or("Missing wipe media.")?;
        if !item.enabled || media.offline {
            return Err("Enable and relink both wipe clips.".to_owned());
        }
        let rate = media.info.frame_rate();
        let t = crate::video_source_time(item, time, rate);
        if t < Tick::ZERO || (media.info.kind != filmcraft_media::MediaKind::Still && t >= media.info.duration) {
            return Err("The wipe extends beyond the source handles.".into());
        }
        Ok((track, item, rate.frame_at(t)))
    };
    let mut a = side(tr.from.ok_or("Missing outgoing clip.")?)?;
    let mut b = side(tr.to.ok_or("Missing incoming clip.")?)?;
    if a.0 != b.0 || a.1.end() != b.1.start {
        return Err("The wipe needs a continuous edit.".into());
    }
    let mut progress = tr.progress(time) as f32;
    if tr.reverse {
        std::mem::swap(&mut a, &mut b);
        progress = 1.0 - progress;
    }
    let wipe = Wipe {
        softness: tr.effect.f64_at("softness", Tick::ZERO) as f32,
        slant: tr.effect.f64_at("slant", Tick::ZERO) as f32,
        reverse: tr.effect.f64_at("mirror", Tick::ZERO) != 0.0,
    };
    let (width, height) = crate::output_size(seq, opts.scale);
    let plan = wipe.plan(Grid { width, height, masked: false }, a.2, b.2, progress).map_err(|e| format!("Wipe plan · {e:?}"))?;
    if plan.live_bytes() > 405 * 1024 * 1024 {
        return Err("Wipe exceeds the frame budget.".into());
    }
    let tc = format_time(time, seq.settings.frame_rate, seq.settings.drop_frame, TimeDisplay::Timecode, seq.settings.sample_rate as i64);
    let mut images = Vec::new();
    for read in plan.reads() {
        if stop() {
            return Err("Wipe cancelled.".into());
        }
        let item = match read.slot {
            Slot::Outgoing => a.1,
            Slot::Incoming => b.1,
            Slot::Shot => return Err("Unexpected wipe input.".into()),
        };
        let request = LayerRequest { opts, want: LayerWant { tc: &tc, allow_region: false }, review: None, require_online: true };
        let (mut image, opacity, _) =
            crate::item_layer_with_review(project, seq, item, time, sources, request)?.ok_or("Cannot read a wipe frame.")?.into_full(width, height);
        if (image.w, image.h) != (width, height) || image.px.len() != width * height * 4 {
            return Err("Incomplete wipe frame.".into());
        }
        image.scale_alpha(opacity);
        images.push(image);
    }
    let frames: Vec<_> = plan.reads().iter().zip(&images).map(|(&read, image)| Frame { read, pixels: image.px.as_chunks::<4>().0 }).collect();
    let pixels = plan.render(&frames, None, stop).map_err(|e| format!("Wipe render · {e:?}"))?;
    Ok(Image { w: width, h: height, px: pixels.into_flattened() })
}
