pub use craft_field::optics::Comparison;
use craft_field::optics::{Primaries, Stack};

#[derive(Clone, Copy)]
pub struct Review<'a> {
    pub effect: &'a EffectInstance,
    pub comparison: Option<&'a Comparison>,
}
use filmcraft_color::{ColorPipeline, Gamut};
use filmcraft_media::cancel::cancelled;
use filmcraft_project::{
    ClipId, EffectInstance, ItemId, Project, TrackItem,
    effect::{OPTICAL_STACK, OPTICAL_STRENGTH},
};
use filmcraft_time::{Tick, TimeDisplay, format_time};
use std::sync::Mutex;

use crate::{Image, LayerRequest, LayerWant, RenderOptions, SourceProvider, effects::FxCtx};

const MAX_STACK_BYTES: usize = 4096;

pub fn admit(width: u32, height: u32) -> Result<(), &'static str> {
    Stack::admit(width as usize, height as usize)
}

pub fn bake_effect(stack: &Stack) -> Result<EffectInstance, String> {
    let strength = f64::from(stack.strength()) * 100.0;
    let plan = stack.clone().with_strength(1.0)?;
    let payload = serde_json::to_string(&plan).map_err(|err| err.to_string())?;
    if payload.len() > MAX_STACK_BYTES {
        return Err("Optical stack exceeds the saved effect limit.".into());
    }
    Ok(EffectInstance::new_optical_stack(payload.into(), strength))
}

pub fn can_preview_with(effect: &EffectInstance) -> bool {
    !effect.enabled || !(crate::vfx::is_temporal(&effect.effect) || matches!(effect.effect.as_str(), "track_matte" | "compound_blur" | "gradient_wipe_legacy"))
}

pub(crate) fn enabled_on(item: &TrackItem) -> bool {
    item.effects.iter().any(|effect| effect.enabled && effect.effect == OPTICAL_STACK)
}

pub fn check_working_space(pipe: &ColorPipeline) -> Result<(), &'static str> {
    primaries(pipe).map(drop)
}

fn primaries(pipe: &ColorPipeline) -> Result<Primaries, &'static str> {
    match pipe.working_gamut() {
        Gamut::Bt709 => Ok(Primaries::Rec709),
        Gamut::Bt2020 => Ok(Primaries::Rec2020),
        _ => Err("Optical stacks require Rec. 709 or Rec. 2020 working primaries."),
    }
}

pub fn preview(
    project: &Project,
    sequence: ItemId,
    clip: ClipId,
    time: Tick,
    scale: f32,
    sources: &dyn SourceProvider,
    review: Review<'_>,
) -> Result<Image, String> {
    let effect = review.effect;
    if effect.effect != OPTICAL_STACK || !effect.enabled {
        return Err("Preview needs an enabled optical stack.".into());
    }
    let seq = project.sequence(sequence).ok_or("The review sequence is gone.")?;
    let (_, item) = seq.find_item(clip).ok_or("The review clip is gone.")?;
    if !item.enabled || !item.range().contains(time) {
        return Err("Choose a frame inside the enabled review clip.".into());
    }
    if !item.effects.iter().all(can_preview_with) {
        return Err("Turn off effects that read other frames or tracks before reviewing optics.".into());
    }
    if cancelled() {
        return Err("Preview cancelled.".into());
    }
    let tc = format_time(time, seq.settings.frame_rate, seq.settings.drop_frame, TimeDisplay::Timecode, seq.settings.sample_rate as i64);
    let opts = RenderOptions { scale, ..Default::default() };
    let (w, h) = crate::output_size(seq, scale);
    let request = LayerRequest { opts, want: LayerWant { tc: &tc, allow_region: false }, review: Some(review), require_online: true };
    let layer = crate::item_layer_with_review(project, seq, item, time, sources, request)?;
    if cancelled() {
        return Err("Preview cancelled.".into());
    }
    let (mut img, opacity, _) = layer.ok_or("The selected clip frame could not be read.")?.into_full(w, h);
    if (img.w, img.h) != (w, h) {
        return Err("Could not allocate the optical review frame.".into());
    }
    img.scale_alpha(opacity);
    crate::colorman::to_display(&mut img, &seq.settings.color);
    Ok(img)
}

pub(crate) fn apply_clip_effect(img: &mut Image, e: &EffectInstance, cx: &FxCtx, pipe: &ColorPipeline) -> Result<(), &'static str> {
    apply_reviewed(img, Review { effect: e, comparison: None }, cx, pipe)
}

pub(crate) fn apply_reviewed(img: &mut Image, review: Review<'_>, cx: &FxCtx, pipe: &ColorPipeline) -> Result<(), &'static str> {
    let e = review.effect;
    if e.effect != OPTICAL_STACK {
        crate::mask::apply_effect(img, e, cx);
        return Ok(());
    }
    if !e.enabled {
        return Ok(());
    }
    let payload = e.optical_stack.as_deref().filter(|s| s.len() <= MAX_STACK_BYTES).ok_or("Missing or oversized saved optical stack.")?;
    let stack: Stack = serde_json::from_str(payload).map_err(|_| "Invalid saved optical stack.")?;
    stack.validate()?;
    Stack::admit(img.w, img.h)?;
    let primaries = primaries(pipe)?;
    let strength = e.f64_at(OPTICAL_STRENGTH, cx.t);
    if !strength.is_finite() {
        return Err("Invalid optical strength.");
    }
    if strength <= 0.0 {
        return Ok(());
    }
    let stack = stack.with_strength((strength.min(100.0) / 100.0) as f32)?;
    let (source, trailing) = img.px.as_chunks::<4>();
    if !trailing.is_empty() || img.w.checked_mul(img.h) != Some(source.len()) {
        return Err("Invalid optical clip buffer.");
    }
    let pixels = stack.render_indexed_checked([img.w, img.h], cx.px_scale, primaries, |i| source[i], cancelled, review.comparison)?;
    let mut proposed = Image { w: img.w, h: img.h, px: pixels.into_flattened() };
    if let Some(cov) = crate::mask::effect_coverage(&e.masks, cx.t, cx.mask_scale, img.w, img.h) {
        crate::mask::mix(&mut proposed, img, &cov);
    }
    if cancelled() {
        return Err("Optics cancelled.");
    }
    *img = proposed;
    Ok(())
}

pub(crate) fn report_failure(sources: &dyn SourceProvider, clip: ClipId, error: &str) {
    if !cancelled() && !filmcraft_media::pending::is_set() {
        sources.optical_failure(clip, error);
    }
}

pub fn checked_frame<T>(sources: &dyn SourceProvider, render: impl FnOnce(&dyn SourceProvider) -> T) -> Result<T, String> {
    struct CheckedSources<'a> {
        original: &'a dyn SourceProvider,
        failure: Mutex<Option<String>>,
    }

    impl SourceProvider for CheckedSources<'_> {
        fn source(&self, item: ItemId) -> Option<filmcraft_media::SharedSource> {
            self.original.source(item)
        }

        fn repair_source(&self, item: ItemId) -> Option<filmcraft_media::SharedSource> {
            self.original.repair_source(item)
        }

        fn frame_failure(&self, reason: &'static str) {
            self.failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| reason.into());
        }

        fn audio_media(&self, item: ItemId) -> Option<&filmcraft_project::MediaClip> {
            self.original.audio_media(item)
        }

        fn spectrum_failure(&self, clip: ClipId, error: &str) {
            self.failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| format!("Spectrum on clip {}: {error}", clip.0));
        }

        fn repair_failure(&self, clip: ClipId, error: &str) {
            self.failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| format!("Temporal Repair on clip {}: {error}", clip.0));
        }

        fn wipe_failure(&self, error: &str) {
            self.failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| format!("Package Wipe: {error}"));
        }

        fn optical_failure(&self, clip: ClipId, error: &str) {
            self.failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(|| format!("Optical Stack on clip {}: {error}", clip.0));
        }
    }

    let checked = CheckedSources { original: sources, failure: Mutex::new(None) };
    let result = render(&checked);
    match checked.failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(error) => Err(error),
        None => Ok(result),
    }
}
