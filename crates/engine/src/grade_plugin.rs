use std::{path::Path, sync::Arc};

use craft_plugin_review::{Capabilities, Grant, Offer, recipe::Grade, reference::Reference};
pub use craft_plugin_review::{Control, PreviewTask, Settings};
use filmcraft_color::WorkingSpace;
use filmcraft_project::{ClipId, ItemId, Param, ParamValue, Project, ProjectLut, find_effect};
use filmcraft_time::Tick;

use crate::{EngineError, Session};

const STALE: &str = "The clip, playhead, project or media changed. Reopen Color Grade and review again.";

#[derive(Clone)]
pub struct Target {
    project: Arc<()>,
    selection: Arc<()>,
    revision: u64,
    media: u64,
    sequence: ItemId,
    clip: ClipId,
    time: Tick,
    scale: f32,
    pub label: String,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.project, &other.project)
            && Arc::ptr_eq(&self.selection, &other.selection)
            && self.revision == other.revision
            && self.media == other.media
            && self.sequence == other.sequence
            && self.clip == other.clip
            && self.time == other.time
    }
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        if s.mcrec.active() || s.trim_play.active() {
            return Err("Finish recording or trimming first.".into());
        }
        let sequence = s.state.active_sequence.ok_or("Open a sequence.")?;
        let q = s.active_sequence().ok_or("Open a sequence.")?;
        if q.settings.color.working != WorkingSpace::Rec709 || q.settings.color.wide_gamut {
            return Err("Color Grade packages require a standard Rec. 709 sequence.".into());
        }
        let mut selected = s.state.selection.iter().filter_map(|id| q.video_tracks.iter().find_map(|track| track.item(*id).map(|item| (track, item))));
        let Some((track, item)) = selected.next().filter(|_| selected.next().is_none()) else {
            return Err("Select one video clip to grade.".into());
        };
        let time = s.sequence_rate().snap(s.playhead());
        if track.locked || !track.enabled || !item.enabled || time < item.start || time >= item.end() {
            return Err("Place the playhead inside one enabled video clip on an unlocked, visible track.".into());
        }
        let scale = (448.0 / q.settings.width.max(q.settings.height).max(1) as f32).min(1.0);
        s.renderable_sequence(scale).map_err(|e| e.to_string())?;
        Ok(Self {
            project: s.project_instance.clone(),
            selection: s.plugin_selection.clone(),
            revision: s.revision,
            media: s.media.last_change(),
            sequence,
            clip: item.id,
            time,
            scale,
            label: format!("{} · {}", track.name, item.name),
        })
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        if self.revision != s.revision
            || self.media != s.media.last_change()
            || !Arc::ptr_eq(&self.project, &s.project_instance)
            || !Arc::ptr_eq(&self.selection, &s.plugin_selection)
            || s.state.active_sequence != Some(self.sequence)
            || !s.state.selection.contains(&self.clip)
            || s.sequence_rate().snap(s.playhead()) != self.time
            || s.mcrec.active()
            || s.trim_play.active()
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn import(&self, s: &mut Session, path: Option<&Path>) -> Result<Consent, String> {
        self.check(s)?;
        match path {
            Some(path) => s.plugin_review.import_file(path)?,
            None => s.plugin_review.import(Reference::Grade.bundled())?,
        };
        let offer = s.plugin_review.offer_with(Reference::Grade, Capabilities { field_v1: true, sliders: true, ..Default::default() })?;
        Ok(Consent { target: self.clone(), offer })
    }
}

pub struct Consent {
    target: Target,
    pub offer: Offer,
}

impl Consent {
    pub fn enable(self, s: &Session) -> Result<Enabled, String> {
        self.target.check(s)?;
        if Target::capture(s)? != self.target {
            return Err(STALE.into());
        }
        let grant = s.plugin_review.enable(&self.offer, self.target.clone())?;
        Ok(Enabled { grant, target: self.target, offer: self.offer, request: None })
    }
}

pub struct Enabled {
    grant: Grant<Target>,
    target: Target,
    offer: Offer,
    request: Option<Arc<()>>,
}

pub struct Preview {
    request: Arc<()>,
    table: Arc<str>,
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

impl Enabled {
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.target.check(s).inspect_err(|_| self.grant.cancel())?;
        self.grant.check(&s.plugin_review, &self.target).map(drop)
    }

    pub fn controls(&self) -> &[Control] {
        &self.offer.controls
    }

    pub fn preview(&mut self, s: &Session, values: &[f32], strength: f32, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Preview>, String> {
        self.request = None;
        self.check(s)?;
        let Settings::Grade { contrast, saturation, .. } = self.offer.settings else { return Err("Choose a grade package.".into()) };
        let field = self.grant.field_with(&s.plugin_review, &self.target, values)?;
        let cancelled = self.grant.cancellation();
        let target = self.target.clone();
        let name = self.offer.status.id.clone();
        let request = Arc::new(());
        self.request = Some(request.clone());
        let mut provider = s.media.full_res_provider(s.project.clone(), s.services.clone()).own_sources().recording();
        PreviewTask::start(
            move || {
                if cancelled.is_cancelled() {
                    return Err("Preview cancelled.".into());
                }
                let table: Arc<str> = Grade::bake(field.as_ref(), contrast, saturation, strength)?.cube().into();
                attach(Arc::make_mut(&mut provider.project), &target, &name, &table).map_err(|e| e.to_string())?;
                if cancelled.is_cancelled() {
                    return Err("Preview cancelled.".into());
                }
                let opts = filmcraft_render::RenderOptions { scale: target.scale, captions: true, ..Default::default() };
                let (w, h, rgba) = filmcraft_render::render_sequence_rgba8(&provider.project, target.sequence, target.time, opts, &provider);
                if cancelled.is_cancelled() || provider.pool.last_change() != target.media {
                    return Err(STALE.into());
                }
                if !provider.offline_used().is_empty() {
                    return Err("Relink offline media before previewing a grade.".into());
                }
                Ok(Preview { request, table, size: [w, h], rgba })
            },
            wake,
        )
    }

    pub fn apply(self, s: &mut Session, preview: Preview) -> Result<(), String> {
        self.check(s)?;
        if !self.request.as_ref().is_some_and(|r| Arc::ptr_eq(r, &preview.request)) {
            return Err("Preview the latest controls first.".into());
        }
        let current = Target::capture(s)?;
        self.grant.finish(&s.plugin_review, &current)?;
        let media = s.media.clone();
        s.edit("Apply Color Grade", |project, _| {
            attach(project, &current, &self.offer.status.id, &preview.table)?;
            if media.last_change() != current.media {
                return Err(EngineError::Other(STALE.into()));
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        s.sync_persistence();
        s.previews.live.publish_project(s.project.clone());
        Ok(())
    }
}

fn attach(project: &mut Project, target: &Target, name: &str, table: &Arc<str>) -> crate::Result<()> {
    let id = if let Some(lut) = project.luts.iter().find(|l| l.format == "cube" && l.text.as_ref() == table.as_ref()) {
        lut.id.clone()
    } else {
        let id = format!("lut{}", project.alloc_id());
        project.luts.push(ProjectLut { id: id.clone(), name: name.into(), source_path: None, format: "cube".into(), text: table.clone() });
        id
    };
    let q = project.sequence_mut(target.sequence).ok_or(EngineError::NoSequence)?;
    let (_, item) = q.find_item_mut(target.clip).ok_or_else(|| EngineError::Other(STALE.into()))?;
    let mut effect = find_effect("lumetri").ok_or_else(|| EngineError::Other("Color Grading is unavailable.".into()))?.instance();
    effect.params.insert("input_lut".into(), Param::new(ParamValue::Text(format!("lib:{id}"))));
    item.effects.push(effect);
    Ok(())
}
