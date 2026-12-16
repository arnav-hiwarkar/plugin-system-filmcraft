use std::collections::BTreeSet;

pub use craft_plugin_lab::dialogue::RegionKind;
use filmcraft_project::{Label, Marker, MarkerId, MarkerKind};
use filmcraft_time::Tick;

use super::{Preview, SR, refuse, stale};
use crate::{Result, Session};

const MARKER_COMMENT: &str = "FilmCraft Dialogue microphone activity";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegionTuning {
    pub floor_db: f32,
    pub overlap_db: f32,
    pub min_windows: usize,
}

impl Default for RegionTuning {
    fn default() -> Self {
        Self { floor_db: -45.0, overlap_db: 6.0, min_windows: 3 }
    }
}

pub struct RegionRow {
    pub start: Tick,
    pub end: Tick,
    pub name: String,
    pub kind: RegionKind,
    pub peak_db: f32,
}

pub struct RegionReview {
    pub tuning: RegionTuning,
    rows: Vec<RegionRow>,
    selected: BTreeSet<usize>,
}

impl RegionReview {
    pub fn rows(&self) -> &[RegionRow] {
        &self.rows
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.contains(&index)
    }
}

impl Preview {
    pub fn region_review(&self) -> Option<&RegionReview> {
        self.regions.as_ref()
    }

    pub fn clear_region_review(&mut self) {
        self.regions = None;
    }

    pub fn review_regions(&mut self, s: &Session, tuning: RegionTuning) -> Result<()> {
        self.regions = None;
        self.check_media(s)?;
        let cancel = self.grant.as_ref().ok_or_else(stale)?.cancellation();
        let regions = self.tracks.regions(tuning.floor_db, tuning.overlap_db, tuning.min_windows, || cancel.is_cancelled()).map_err(refuse)?;
        let samples = self.target.measured_samples();
        let mut rows = Vec::with_capacity(regions.len());
        let mut previous_end = 0;
        for region in regions {
            if cancel.is_cancelled() {
                return Err(refuse("Analysis cancelled."));
            }
            if region.start < previous_end || region.start >= region.end || region.end > samples {
                return Err(refuse("A microphone region is outside the measured range or overlaps another region."));
            }
            previous_end = region.end;
            let name = match region.kind {
                RegionKind::Quiet => "Quiet".to_owned(),
                RegionKind::Left => format!("Mic · {}", self.cameras[0]),
                RegionKind::Right => format!("Mic · {}", self.cameras[1]),
                RegionKind::Both => "Overlap".to_owned(),
            };
            rows.push(RegionRow {
                start: self.target.start + Tick::from_units(region.start as i64, SR),
                end: self.target.start + Tick::from_units(region.end as i64, SR),
                name,
                kind: region.kind,
                peak_db: region.peak_db,
            });
        }
        self.check_media(s)?;
        self.regions = Some(RegionReview { tuning, rows, selected: BTreeSet::new() });
        Ok(())
    }

    pub fn toggle_region(&mut self, s: &Session, tuning: RegionTuning, index: usize) -> Result<usize> {
        self.check_media(s)?;
        let review = self
            .regions
            .as_mut()
            .filter(|review| review.tuning == tuning && index < review.rows.len())
            .ok_or_else(|| refuse("Choose a region from the current preview."))?;
        if !review.selected.remove(&index) {
            review.selected.insert(index);
        }
        Ok(review.selected_count())
    }

    pub fn apply_region_markers(&mut self, s: &mut Session, tuning: RegionTuning) -> Result<usize> {
        self.check_media(s)?;
        let review = self
            .regions
            .as_ref()
            .filter(|review| review.tuning == tuning)
            .ok_or_else(|| refuse("Review microphone regions with the current settings before adding markers."))?;
        if review.selected.is_empty() {
            return Err(refuse("Choose at least one region to mark."));
        }
        let target = &self.target;
        let sequence = s.active_sequence().ok_or_else(stale)?;
        let existing: BTreeSet<_> = sequence
            .markers
            .iter()
            .filter(|marker| marker.kind == MarkerKind::Comment && marker.comment == MARKER_COMMENT)
            .map(|marker| (marker.start, marker.duration, marker.name.as_str()))
            .collect();
        let pending: Vec<_> = review
            .selected
            .iter()
            .map(|&index| &review.rows[index])
            .map(|row| (row.start, row.end - row.start, format!("Dialogue · {}", row.name)))
            .filter(|(start, duration, name)| !existing.contains(&(*start, *duration, name.as_str())))
            .collect();
        if pending.is_empty() {
            return Err(refuse("All selected regions already have matching Dialogue markers."));
        }
        let grant = self.grant.take().ok_or_else(stale)?;
        grant.finish(&s.plugin_review, target).map_err(|e| refuse(&e))?;
        let media = s.media.clone();
        let services = s.services.clone();
        let count = s.edit_sequence("Add Dialogue Region Markers", |seq, ctx, _| {
            if media.last_change() != target.media_revision {
                return Err(stale());
            }
            let count = pending.len();
            seq.markers.extend(pending.into_iter().map(|(start, duration, name)| Marker {
                id: MarkerId(ctx.alloc()),
                start,
                duration,
                name,
                comment: MARKER_COMMENT.into(),
                kind: MarkerKind::Comment,
                color: Label::Green,
                url: String::new(),
                author: String::new(),
                custom_color: None,
            }));
            seq.markers.sort_by_key(|marker| marker.start);
            if media.last_change() != target.media_revision {
                return Err(stale());
            }
            self.audio.check_files(&*services)?;
            Ok(count)
        })?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(count)
    }
}
