//! One desktop review for one existing template instance. Only the host sees the graphic.
use crate::plugin_review::PackageSource;
use crate::{EngineError, Session};
use craft_plugin_review::card::{CardGrant, CardRequest};
pub use craft_plugin_review::card::{CardOffer, Values};
use filmcraft_project::{
    ClipId, ItemId, ItemKind, ParamValue, Project, TrackId, TrackItem, TrackKind, graphic,
    gtemplate::{ControlKind, layer_uid},
};
use filmcraft_render::{Image, graphic_clip};
use filmcraft_time::Tick;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Weak},
};

const STALE: &str = "The graphic, selection, frame or project changed. Reopen the template review.";

#[derive(Clone, PartialEq)]
pub struct Slot {
    pub id: String,
    pub label: String,
    uid: u64,
    index: usize,
}

#[derive(Clone)]
pub struct Target {
    document: Arc<()>,
    selection: Arc<()>,
    snapshot: Weak<Project>,
    revision: u64,
    frame: u64,
    time: Tick,
    sequence: ItemId,
    track: TrackId,
    clip: ClipId,
    canvas: (u32, u32),
    label: String,
    text: Vec<Slot>,
    visibility: Vec<Slot>,
}

impl PartialEq for Target {
    fn eq(&self, b: &Self) -> bool {
        Arc::ptr_eq(&self.document, &b.document)
            && Arc::ptr_eq(&self.selection, &b.selection)
            && self.snapshot.ptr_eq(&b.snapshot)
            && self.revision == b.revision
            && self.frame == b.frame
            && self.time == b.time
            && self.sequence == b.sequence
            && self.track == b.track
            && self.clip == b.clip
            && self.canvas == b.canvas
            && self.text == b.text
            && self.visibility == b.visibility
    }
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        if s.mcrec.active() || s.mcrec.held() || s.trim_play.active() {
            return Err("Finish recording or trimming first.".into());
        }
        let [clip] = s.state.selection.as_slice() else { return Err("Select exactly one template graphic.".into()) };
        let sequence = s.state.active_sequence.ok_or("Open a sequence.")?;
        let q = s.active_sequence().ok_or(STALE)?;
        let mut hits = q.all_tracks().flat_map(|t| t.items.iter().filter(|i| i.id == *clip).map(move |i| (t, i)));
        let (track, item) = hits.next().filter(|_| hits.next().is_none()).ok_or("Missing or ambiguous clip.")?;
        let time = s.playhead();
        if track.kind != TrackKind::Video
            || !q.video_tracks.iter().any(|t| std::ptr::eq(t, track))
            || q.all_tracks().filter(|t| t.id == track.id).count() != 1
            || track.locked
            || !track.enabled
            || track.muted
            || !item.enabled
            || time < item.start
            || time >= item.end()
        {
            return Err("Move the playhead inside one enabled graphic on a visible, unlocked video track.".into());
        }
        let Some(ItemKind::Graphic { width, height, .. }) = s.project.item(item.item).map(|i| &i.kind) else { return Err("Select a graphic clip.".into()) };
        filmcraft_project::validate_frame_size(*width, *height)?;
        if s.project.source_graphics.contains_key(&item.item) {
            return Err("Source graphics can affect other instances. Select an independent graphic.".into());
        }
        let link = item.graphic.as_ref().and_then(|g| g.template.as_ref()).filter(|l| !l.id.trim().is_empty()).ok_or("Select a placed graphics template.")?;
        let mut layers = HashMap::new();
        for (index, e) in item.effects.iter().enumerate().filter(|(_, e)| graphic::is_layer(e)) {
            let uid = layer_uid(e);
            if uid == 0 || layers.insert(uid, (index, e)).is_some() {
                return Err("Missing or duplicate graphic layer ID.".into());
            }
        }
        let mut ids = HashSet::new();
        let mut bindings = HashSet::new();
        let mut text = Vec::new();
        let mut visibility = Vec::new();
        for c in &link.controls {
            if c.id.trim().is_empty() || !ids.insert(&c.id) || !bindings.insert((c.layer, &c.param)) {
                return Err("Ambiguous template controls or repeated destination.".into());
            }
            let &(index, e) = layers.get(&c.layer).ok_or("A template layer is missing.")?;
            let slot = Slot { id: c.id.clone(), label: format!("{} · {} · #{} / {}", c.name, c.id, c.layer, c.param), uid: c.layer, index };
            match c.param.as_str() {
                "text" => {
                    let p = e.params.get("text").ok_or("Missing text parameter.")?;
                    if c.kind != ControlKind::Text || e.effect != graphic::TEXT_LAYER || !matches!(p.value, ParamValue::Text(_)) {
                        return Err("Template text control has the wrong type.".into());
                    }
                    if e.enabled && !p.is_animated() && e.layer.as_ref().is_some_and(|l| l.runs.is_empty()) {
                        text.push(slot)
                    }
                }
                "enabled" if c.kind == ControlKind::Checkbox && !e.params.contains_key("enabled") => visibility.push(slot),
                "enabled" => return Err("Invalid visibility control.".into()),
                key if !e.params.contains_key(key) => return Err("A template parameter is missing.".into()),
                _ => {}
            }
        }
        if !text.iter().any(|t| visibility.iter().any(|v| t.uid != v.uid)) {
            return Err("Publish static, visible text without character overrides and visibility on a separate layer.".into());
        }
        Ok(Self {
            document: s.project_instance.clone(),
            selection: s.plugin_selection.clone(),
            snapshot: Arc::downgrade(&s.project),
            revision: s.revision,
            frame: s.plugin_frame_epoch,
            time,
            sequence,
            track: track.id,
            clip: *clip,
            canvas: (*width, *height),
            label: format!("{} · {} #{} · {} ({})", track.name, item.name, clip.0, link.name, link.id),
            text,
            visibility,
        })
    }

    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn text(&self) -> &[Slot] {
        &self.text
    }
    pub fn visibility(&self) -> &[Slot] {
        &self.visibility
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        // A weak reference makes even Arc::make_mut detach the reviewed snapshot.
        if !self.snapshot.ptr_eq(&Arc::downgrade(&s.project))
            || !Arc::ptr_eq(&self.document, &s.project_instance)
            || !Arc::ptr_eq(&self.selection, &s.plugin_selection)
            || self.revision != s.revision
            || self.frame != s.plugin_frame_epoch
            || self.time != s.playhead()
            || s.state.active_sequence != Some(self.sequence)
            || s.state.selection.as_slice() != [self.clip]
            || s.mcrec.active()
            || s.mcrec.held()
            || s.trim_play.active()
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn bind(&self, s: &Session, text: &str, badge: &str) -> Result<Binding, String> {
        self.check(s)?;
        let t = self.text.iter().find(|v| v.id == text).ok_or("Choose a published text control.")?;
        let b = self.visibility.iter().find(|v| v.id == badge).ok_or("Choose a visibility control.")?;
        if t.uid == b.uid {
            return Err("Choose two different layers.".into());
        }
        Ok(Binding { target: self.clone(), text: t.clone(), badge: b.clone() })
    }

    fn item<'a>(&self, s: &'a Session) -> Result<&'a TrackItem, String> {
        s.active_sequence().and_then(|q| q.find_item(self.clip)).map(|(_, i)| i).ok_or_else(|| STALE.into())
    }
}

#[derive(PartialEq, Clone)]
struct Binding {
    target: Target,
    text: Slot,
    badge: Slot,
}

pub struct Package {
    source: PackageSource,
    offer: CardOffer,
}

impl Package {
    pub fn load(s: &mut Session, path: &Path) -> Result<Self, String> {
        s.clear_plugin_review();
        s.plugin_review.import_file(path)?;
        Ok(Self { source: PackageSource::File(path.to_owned()), offer: s.plugin_review.card_offer()? })
    }

    pub fn from_entry(s: &mut Session, entry: &crate::library::Entry) -> Result<Self, String> {
        s.import_library_entry(entry, crate::library::Route::Card)?;
        Ok(Self { source: PackageSource::Library(Box::new(entry.clone())), offer: s.plugin_review.card_offer()? })
    }
    pub fn offer(&self) -> &CardOffer {
        &self.offer
    }

    pub fn enable(self, s: &Session, target: &Target, text: &str, badge: &str) -> Result<Enabled, String> {
        let binding = target.bind(s, text, badge)?;
        if self.source.current()?.digest != self.offer.status.digest {
            return Err("Package changed. Choose it again and review the new digest.".into());
        }
        let grant = s.plugin_review.enable_card(&self.offer, binding.clone())?;
        let item = target.item(s)?;
        let Some(ParamValue::Text(headline)) = item.effects.get(binding.text.index).and_then(|e| e.params.get("text")).map(|p| &p.value) else {
            return Err(STALE.into());
        };
        let original = Values { headline: headline.clone(), badge: item.effects.get(binding.badge.index).ok_or(STALE)?.enabled };
        Ok(Enabled { package: self, binding, grant, original, preview: None })
    }
}

pub struct Enabled {
    package: Package,
    binding: Binding,
    grant: CardGrant<Binding>,
    original: Values,
    preview: Option<(CardRequest, u64)>,
}

pub struct Frame {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

impl Enabled {
    pub fn original(&self) -> &Values {
        &self.original
    }
    pub fn offer(&self) -> &CardOffer {
        self.package.offer()
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.binding.target.check(s)?;
        self.grant.check(&s.plugin_review, &self.binding)?;
        Ok(())
    }

    fn current(&self, s: &Session) -> Result<Binding, String> {
        let b = &self.binding;
        let live = Target::capture(s)?.bind(s, &b.text.id, &b.badge.id)?;
        self.grant.check(&s.plugin_review, &live)?;
        Ok(live)
    }

    pub fn preview(&mut self, s: &Session, values: &Values) -> Result<Frame, String> {
        self.preview = None;
        self.grant.invalidate_preview();
        let live = self.current(s)?;
        let proposal = self.grant.begin_preview(&s.plugin_review, &live, values)?;
        if proposal.values() == &self.original {
            return Err("No properties would change.".into());
        }
        let mut item = live.target.item(s)?.clone();
        live.write(&mut item, proposal.values())?;
        let canvas = live.target.canvas;
        let mt = item.effect_time_at(live.target.time);
        for (_, spec) in graphic_clip::item_layer_specs(&item, mt, canvas) {
            if spec.enabled
                && let graphic::LayerContent::Text(t) = &spec.content
            {
                let layout = graphic_clip::text_layout(t);
                if layout.missing_font || layout.glyphs.iter().any(|g| g.id == 0) {
                    return Err("A graphic font or glyph is unavailable.".into());
                }
                if layout.overflow {
                    return Err("Text overflows the native paragraph box.".into());
                }
            }
        }
        let fonts = filmcraft_text::fonts::generation();
        let scale = (448.0 / f64::from(canvas.0.max(canvas.1))).min(1.0);
        let size = [canvas.0, canvas.1].map(|n| (f64::from(n) * scale).ceil() as usize);
        let mut image = Image::new(size[0], size[1]);
        if [image.w, image.h] != size {
            return Err("Cannot allocate the graphic preview.".into());
        }
        graphic_clip::render_graphic(&item, mt, canvas, &filmcraft_geom::Affine::scale(scale, scale), &mut image);
        if fonts != filmcraft_text::fonts::generation() {
            return Err("Fonts changed. Preview again.".into());
        }
        self.preview = Some((proposal, fonts));
        Ok(Frame { size, rgba: image.to_rgba8() })
    }

    pub fn apply(mut self, s: &mut Session, values: &Values) -> Result<(), String> {
        let (proposal, fonts) = self.preview.take().ok_or("Preview first.")?;
        if proposal.values() != values || fonts != filmcraft_text::fonts::generation() {
            return Err("Values or fonts changed. Preview again.".into());
        }
        let live = self.current(s)?;
        self.grant.finish_request(&s.plugin_review, &live, &proposal)?;
        s.edit_sequence("Fill Template", move |q, _, _| {
            let (_, item) = q.find_item_mut(live.target.clip).ok_or_else(|| EngineError::Other(STALE.into()))?;
            live.write(item, proposal.values()).map_err(EngineError::Other)?;
            // Session::edit cleans orphan transitions on every touched sequence.
            // Refuse any such incidental deletion before publishing the copy.
            for track in q.all_tracks_mut().filter(|t| !t.transitions.is_empty()) {
                let count = track.transitions.len();
                filmcraft_edit::remove_orphan_transitions(track);
                if track.transitions.len() != count {
                    return Err(EngineError::Other("Repair orphan transitions before filling this template.".into()));
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
    }
}

impl Binding {
    fn write(&self, item: &mut TrackItem, values: &Values) -> Result<(), String> {
        let text = item.effects.get_mut(self.text.index).and_then(|e| e.params.get_mut("text")).ok_or(STALE)?;
        text.value = ParamValue::Text(values.headline.clone());
        item.effects.get_mut(self.badge.index).ok_or(STALE)?.enabled = values.badge;
        Ok(())
    }
}
