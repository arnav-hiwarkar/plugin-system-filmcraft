use filmcraft_media::MediaKind;
use filmcraft_project::{FileStamp, ItemId, MediaRef};

use crate::{Services, Session, media_pool::MediaPool};

use super::{STALE, Target};

#[derive(Clone)]
pub(super) struct Source {
    item: ItemId,
    stored_path: String,
    path: String,
    stamp: FileStamp,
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
        let clip = s.project.sequence(target.sequence).and_then(|q| q.find_item(target.clip)).map(|(_, clip)| clip).ok_or(STALE)?;
        if !clip.effects.iter().all(filmcraft_render::optics::can_preview_with) {
            return Err("Turn off effects that read other frames or tracks before reviewing optics.".into());
        }
        let path = s.media.follow(stored_path).map_err(|_| "Relink the selected clip before reviewing optics.")?;
        let stamp = s.services.file_stamp(&path).ok().flatten().ok_or("The selected media could not be identified. Relink the clip and review again.")?;
        Ok(Self { item, stored_path: stored_path.clone(), path, stamp })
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
