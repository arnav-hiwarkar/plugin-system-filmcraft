pub use crate::plugin_review::Package;
use crate::{
    EngineError, Session,
    library::{Host, Route},
};
pub use craft_plugin_review::tool::Command;
use craft_plugin_review::{
    inspection::{Item, MAX_ITEMS, MAX_LABEL_BYTES, Report, Rules},
    tool::ToolOffer,
};
use filmcraft_project::{ItemId, Marker, MarkerId, MarkerKind, Project, Sequence, bounded_time_range};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

const STALE: &str = "Sequence, selection or review changed. Reopen Inspect Sequence.";
const WRONG: &str = "Choose a sequence inspection package.";

#[derive(Clone)]
pub struct Target {
    document: Arc<()>,
    selection: Arc<()>,
    snapshot: Weak<Project>,
    revision: u64,
    sequence: ItemId,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.document, &other.document)
            && Arc::ptr_eq(&self.selection, &other.selection)
            && self.snapshot.ptr_eq(&other.snapshot)
            && self.revision == other.revision
            && self.sequence == other.sequence
    }
}

impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        let sequence = s.state.active_sequence.ok_or("Open a sequence.")?;
        if s.mcrec.active() || s.mcrec.held() || s.trim_play.active() || s.active_sequence().is_none() {
            return Err("Open a sequence outside recording and trim playback.".into());
        }
        Ok(Self {
            document: s.project_instance.clone(),
            selection: s.plugin_selection.clone(),
            snapshot: Arc::downgrade(&s.project),
            revision: s.revision,
            sequence,
        })
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        if self != &Self::capture(s)? {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn label(&self, s: &Session) -> Result<String, String> {
        self.check(s)?;
        let name = &s.project.item(self.sequence).ok_or(STALE)?.name;
        Ok(format!("{} · #{}", display_name(name), self.sequence.0))
    }

    pub fn open(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s)?;
        match package {
            Package::File(path) => s.plugin_review.import_file(path)?,
            Package::Library(entry) => s.import_library_entry(entry, Route::Inspection)?,
        };
        let result = (|| {
            let offer = s.plugin_review.tool_offer(Host::FilmCraft)?;
            match &offer.tool.command {
                Command::Inspect(rules) => rules.validate()?,
                Command::RemoveMarker { prefix } if !prefix.trim().is_empty() && prefix.chars().count() <= 32 => {}
                _ => return Err(WRONG.to_owned()),
            }
            Ok(Consent { target: self.clone(), offer })
        })();
        result.inspect_err(|_| s.clear_plugin_review())
    }
}

fn display_name(name: &str) -> String {
    let mut chars = name.chars();
    let mut label: String = chars.by_ref().take(96).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

pub struct Consent {
    target: Target,
    offer: ToolOffer,
}

impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }

    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.target.check(s)?;
        if !self.offer.is_current(&s.plugin_review) {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn inspect(self, s: &Session) -> Result<Results, String> {
        self.check(s)?;
        let Command::Inspect(rules) = &self.offer.tool.command else { return Err(WRONG.into()) };
        let current = Target::capture(s)?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.target.clone())?;
        let ticket = grant.begin(&s.plugin_review, &current)?;
        let sequence = s.active_sequence().ok_or(STALE)?;
        let report = inspect(sequence, rules, || ticket.is_cancelled())?;
        grant.finish(&s.plugin_review, &Target::capture(s)?, &ticket)?;
        Ok(Results { consent: self, report })
    }

    pub fn cleanup(self, s: &Session) -> Result<Cleanup, String> {
        self.check(s)?;
        let Command::RemoveMarker { prefix } = &self.offer.tool.command else { return Err(WRONG.into()) };
        let grant = s.plugin_review.enable_tool(&self.offer, self.target.clone())?;
        let ticket = grant.begin(&s.plugin_review, &Target::capture(s)?)?;
        let choices = candidates(s, prefix)?;
        grant.finish(&s.plugin_review, &Target::capture(s)?, &ticket)?;
        Ok(Cleanup { consent: self, choices, selected: None })
    }
}

fn candidates(s: &Session, prefix: &str) -> Result<Vec<Marker>, String> {
    let sequence = s.state.active_sequence.ok_or(STALE)?;
    if s.project.item(sequence).ok_or(STALE)?.id != sequence {
        return Err(STALE.into());
    }
    let q = s.active_sequence().ok_or(STALE)?;
    if q.markers.len() > MAX_ITEMS {
        return Err(format!("Review at most {MAX_ITEMS} sequence markers."));
    }
    q.check().map_err(|_| "Repair the sequence before removing markers.")?;
    let mut remaining = MAX_LABEL_BYTES;
    let mut ids = HashMap::new();
    for m in &q.markers {
        for field in [&m.name, &m.comment, &m.author, &m.url] {
            if field.len() > 65536 {
                return Err("A marker field exceeds 64 KiB.".into());
            }
            remaining = remaining.checked_sub(field.len()).ok_or("Marker text exceeds 4 MiB.")?;
        }
        if m.id.0 == 0 || ids.insert(m.id.0, 0usize).is_some() || m.duration.0 < 0 || !bounded_time_range(m.start, m.duration) {
            return Err("Repair invalid marker IDs or times before cleanup.".into());
        }
    }
    let mut invalid = s.project.next_id > Project::MAX_NEXT_ID;
    s.project.visit_ids(|id| {
        invalid |= id >= s.project.next_id;
        if let Some(count) = ids.get_mut(&id) {
            *count += 1;
        }
    });
    if invalid {
        return Err("Repair project IDs before cleanup.".into());
    }
    Ok(q.markers
        .iter()
        .filter(|m| {
            m.kind == MarkerKind::Comment
                && m.duration.0 == 0
                && m.start.0 >= 0
                && m.url.is_empty()
                && m.name.starts_with(prefix)
                && ids.get(&m.id.0) == Some(&1)
                && !s.project.saved_media_paths.contains_key(&ItemId(m.id.0))
        })
        .cloned()
        .collect())
}

pub struct Cleanup {
    consent: Consent,
    choices: Vec<Marker>,
    selected: Option<usize>,
}

impl Cleanup {
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.consent.check(s)
    }

    pub fn package(&self) -> &ToolOffer {
        self.consent.package()
    }

    pub fn choices(&self) -> &[Marker] {
        &self.choices
    }

    pub fn select(&mut self, id: MarkerId) -> Result<(), String> {
        self.selected = self.choices.iter().position(|m| m.id == id);
        self.selected.ok_or(STALE)?;
        Ok(())
    }

    pub fn selected(&self) -> Option<&Marker> {
        self.choices.get(self.selected?)
    }

    pub fn confirm(self, s: &mut Session) -> Result<(), String> {
        self.check(s)?;
        let marker = self.selected().ok_or("Choose one marker first.")?;
        if s.history.limit == 0 || s.history.one_step_from.is_some() {
            return Err("Enable Undo and finish the current edit first.".into());
        }
        let grant = s.plugin_review.enable_tool(&self.consent.offer, (self.consent.target.clone(), marker.id))?;
        let current = (Target::capture(s)?, marker.id);
        let ticket = grant.begin(&s.plugin_review, &current)?;
        let sequence = current.0.sequence;
        grant.finish(&s.plugin_review, &current, &ticket)?;
        s.edit_with_display_flag("Remove Sequence Comment", |project, _| {
            let q = project.sequence_mut(sequence).ok_or(EngineError::NoSequence)?;
            let index = q.markers.iter().position(|m| m == marker).ok_or_else(|| EngineError::Other(STALE.into()))?;
            q.markers.remove(index);
            Ok(((), true))
        })
        .map_err(|_| "Could not remove the reviewed marker.".to_owned())
    }
}

fn inspect(sequence: &Sequence, rules: &Rules, mut cancelled: impl FnMut() -> bool) -> Result<Report, String> {
    let count = sequence.video_tracks.len().saturating_add(sequence.audio_tracks.len());
    if count > MAX_ITEMS {
        return Err(format!("Inspection supports at most {MAX_ITEMS} video and audio tracks combined."));
    }
    let mut remaining = MAX_LABEL_BYTES;
    let mut items = Vec::with_capacity(count);
    for track in sequence.video_tracks.iter().chain(&sequence.audio_tracks) {
        if cancelled() {
            return Err("Inspection cancelled.".into());
        }
        remaining = remaining.checked_sub(track.name.len()).ok_or("Track names exceed the 4 MiB inspection limit.")?;
        items.push(Item { label: &track.name, visible: track.enabled && !track.muted, locked: track.locked });
    }
    rules.inspect([sequence.settings.width, sequence.settings.height], &items, cancelled)
}

pub struct Results {
    consent: Consent,
    report: Report,
}

pub struct Row<'a> {
    pub message: &'a str,
    pub track: Option<TrackLabel>,
}

pub struct TrackLabel {
    pub audio: bool,
    pub number: usize,
    pub name: String,
}

impl Results {
    pub fn report(&self, s: &Session) -> Result<&Report, String> {
        self.consent.check(s)?;
        Ok(&self.report)
    }

    // Resolve only the displayed name locally. Never copy a track name into a diagnostic.
    pub fn row(&self, s: &Session, position: usize) -> Result<Row<'_>, String> {
        let finding = self.report(s)?.findings.get(position).ok_or(STALE)?;
        let track = if let Some(index) = finding.index {
            let sequence = s.active_sequence().ok_or(STALE)?;
            let (audio, offset, tracks) = match index.checked_sub(sequence.video_tracks.len()) {
                Some(offset) => (true, offset, &sequence.audio_tracks),
                None => (false, index, &sequence.video_tracks),
            };
            let track = tracks.get(offset).ok_or(STALE)?;
            Some(TrackLabel { audio, number: offset + 1, name: display_name(&track.name) })
        } else {
            None
        };
        Ok(Row { message: &finding.message, track })
    }
}
