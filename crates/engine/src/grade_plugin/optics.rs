use std::collections::BTreeMap;

use filmcraft_media::MediaKind;
use filmcraft_project::{EffectInstance, FileStamp, ItemId, MediaRef, ParamValue, Project, effect::OPTICAL_STRENGTH};
use filmcraft_time::Tick;

use crate::{Services, Session, media_pool::MediaPool};

use super::{STALE, Target};

pub const MAX_STRENGTH_KEYS: usize = 64;

#[derive(Clone, Copy)]
pub struct OpticalRange {
    pub first: i64,
    pub last: i64,
    pub playhead: i64,
}

pub(super) struct Proposal {
    pub(super) effect: EffectInstance,
    pub(super) time: Tick,
    pub(super) strength: f64,
}

#[derive(Clone)]
pub(super) struct Source {
    item: ItemId,
    stored_path: String,
    path: String,
    stamp: FileStamp,
    pub(super) range: OpticalRange,
}

impl Source {
    pub(super) fn capture(s: &Session, target: &Target) -> Result<Self, String> {
        let (item, media, _) = s.project.resolve_media(target.source).ok_or("Optics needs a clip with its own media.")?;
        let MediaRef::File { path: stored_path } = &media.media else { return Err("Optics needs a local movie or still.".into()) };
        if !matches!(media.info.kind, MediaKind::Movie | MediaKind::Still) {
            return Err("Optics needs a local movie or still.".into());
        }
        if media.offline || s.media.offline_status(item).is_some() {
            return Err("Relink the selected clip before reviewing optics.".into());
        }
        let video = media.info.video.as_ref().ok_or("Choose a clip with video.")?;
        filmcraft_render::optics::admit(video.width, video.height)?;
        let sequence = s.project.sequence(target.sequence).ok_or(STALE)?;
        let (_, clip) = sequence.find_item(target.clip).ok_or(STALE)?;
        if !clip.effects.iter().all(filmcraft_render::optics::can_preview_with) {
            return Err("Turn off effects that read other frames or tracks before reviewing optics.".into());
        }
        filmcraft_render::optics::check_working_space(&sequence.settings.color)?;
        let rate = sequence.settings.frame_rate;
        let first = rate.frame_at(clip.start);
        let first = if rate.tick_of(first) < clip.start { first.saturating_add(1) } else { first };
        let last = rate.frame_at(clip.end() - Tick(1));
        let playhead = rate.frame_at(target.time);
        if !(first..=last).contains(&playhead) {
            return Err(STALE.into());
        }
        let range = OpticalRange { first, last, playhead };
        let path = s.media.follow(stored_path).map_err(|_| "Relink the selected clip before reviewing optics.")?;
        let stamp = s.services.file_stamp(&path).ok().flatten().ok_or("The selected media could not be identified. Relink the clip and review again.")?;
        if media.info.kind == MediaKind::Still && stamp.size > crate::media_pool::PROBE_WHOLE_FILE_MAX {
            return Err("Choose a still of at most 64 MiB for private optical review.".into());
        }
        Ok(Self { item, stored_path: stored_path.clone(), path, stamp, range })
    }

    pub(super) fn is_offline(&self, pool: &MediaPool) -> bool {
        pool.offline_status(self.item).is_some()
    }

    pub(super) fn check(&self, pool: &MediaPool, services: &dyn Services) -> Result<(), String> {
        if self.is_offline(pool)
            || pool.follow(&self.stored_path).as_ref().ok() != Some(&self.path)
            || services.file_stamp(&self.path).ok().flatten() != Some(self.stamp)
        {
            return Err(STALE.into());
        }
        Ok(())
    }
}

pub(super) fn stage(project: &Project, target: &Target, frame: i64, keys: BTreeMap<i64, f64>, mut effect: EffectInstance) -> Result<Proposal, String> {
    let sequence = project.sequence(target.sequence).ok_or(STALE)?;
    let (_, clip) = sequence.find_item(target.clip).ok_or(STALE)?;
    let rate = sequence.settings.frame_rate;
    let at = |frame| {
        let time = rate.tick_of(frame);
        (clip.range().contains(time) && rate.frame_at(time) == frame).then_some(time).ok_or("Choose a sequence frame inside the approved clip.")
    };
    let time = at(frame)?;
    if keys.len() > MAX_STRENGTH_KEYS {
        return Err(format!("Use at most {MAX_STRENGTH_KEYS} Strength keyframes."));
    }
    let strength = effect.param_mut(OPTICAL_STRENGTH).ok_or("Optical Stack has no Strength control.")?;
    for (frame, percent) in keys {
        if !(0.0..=100.0).contains(&percent) {
            return Err("Strength must be between 0% and 100%.".into());
        }
        let time = clip.effect_time_at(at(frame)?);
        if strength.keyframes.binary_search_by_key(&time, |key| key.time).is_ok() {
            return Err("These frames share the same effect time. Choose different keyframe positions or turn off Hold Filters.".into());
        }
        strength.put_keyframe(time, ParamValue::Float(percent));
    }
    let strength = effect.f64_at(OPTICAL_STRENGTH, clip.effect_time_at(time));
    Ok(Proposal { effect, time, strength })
}
