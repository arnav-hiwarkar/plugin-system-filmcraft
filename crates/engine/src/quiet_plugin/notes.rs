//! Local sequence markers only. Each choice belongs to one exact cut mask.
use super::{Preview, Ripple, STALE, Tick};
use filmcraft_project::{Label, Marker, MarkerId, MarkerKind, Project};
use std::collections::{HashMap, HashSet};

pub(super) struct Notes {
    prefix: String,
    original: Vec<Marker>,
    mask: Vec<bool>,
    choices: Vec<(MarkerEdit, bool)>,
}

/// Original removed interval for a join, or original marker bounds for a move.
pub struct MarkerEdit {
    pub existing: Option<MarkerId>,
    pub name: String,
    pub start: Tick,
    pub end: Tick,
    pub to: Tick,
}

impl Preview {
    /// Refresh all proposals together so an earlier cut cannot silently move
    /// a previously approved destination. Only the checkbox is writable.
    pub fn marker_rows(&mut self) -> Option<impl Iterator<Item = (&MarkerEdit, &mut bool)>> {
        if self.notes.as_ref()?.mask != self.included {
            let ripple = self.ripple();
            let notes = self.notes.as_mut()?;
            notes.mask.clone_from(&self.included);
            notes.refresh(&ripple, self.target.picture.start, self.target.picture.end(), self.target.rate);
        }
        Some(self.notes.as_mut()?.choices.iter_mut().map(|(edit, yes)| (&*edit, yes)))
    }

    pub fn marker_check(&self) -> Result<(), String> {
        if let Some(notes) = &self.notes {
            notes.check(&self.included)?;
        }
        Ok(())
    }
}

impl Notes {
    pub(super) fn new(prefix: &str, markers: &[Marker]) -> Self {
        Self { prefix: prefix.into(), original: markers.to_vec(), mask: Vec::new(), choices: Vec::new() }
    }

    fn refresh(&mut self, ripple: &Ripple, left: Tick, right: Tick, rate: super::FrameRate) {
        self.choices.clear();
        // Adjacent removed ranges yield a single join. Both sides must be
        // retained material from the selected pair, even with zero handles.
        let mut cuts = ripple.0.iter().copied().peekable();
        while let Some((mut cut, before)) = cuts.next() {
            while let Some((next, _)) = cuts.next_if(|(next, _)| next.start == cut.end) {
                cut.end = next.end;
            }
            let (start, end) = (Tick(cut.start), Tick(cut.end));
            if start <= left || end >= right {
                continue;
            }
            let name = format!("{} · Pause cut · frames [{}, {})", self.prefix, rate.frame_at(start), rate.frame_at(end));
            self.choices.push((MarkerEdit { existing: None, name, start, end, to: Tick(cut.start - before) }, false));
        }
        for m in &self.original {
            let to = ripple.map(m.start);
            if to != m.start {
                let end = Tick(m.start.0.saturating_add(m.duration.0));
                self.choices.push((MarkerEdit { existing: Some(m.id), name: m.name.clone(), start: m.start, end, to }, false));
            }
        }
    }

    fn approved(&self) -> impl Iterator<Item = &MarkerEdit> {
        self.choices.iter().filter_map(|(edit, yes)| yes.then_some(edit))
    }

    fn moves(&self) -> HashMap<MarkerId, Tick> {
        self.approved().filter_map(|edit| Some((edit.existing?, edit.to))).collect()
    }

    fn check(&self, mask: &[bool]) -> Result<(), String> {
        if self.approved().next().is_none() {
            return Ok(());
        }
        if mask != self.mask {
            return Err("Review marker destinations again after changing cuts.".into());
        }
        let moves = self.moves();
        let mut ids = HashSet::new();
        let mut spans = Vec::new();
        for m in &self.original {
            if !ids.insert(m.id) || m.duration.0 < 0 || m.start.0.checked_add(m.duration.0).is_none() {
                return Err("Repair duplicate marker IDs or invalid marker durations before editing markers.".into());
            }
            let start = moves.get(&m.id).copied().unwrap_or(m.start);
            spans.push((start.0, m.duration.0, start != m.start));
        }
        spans.extend(self.approved().filter(|e| e.existing.is_none()).map(|e| (e.to.0, 0, true)));
        spans.sort_unstable();
        // A point occupies one tick. Ignore overlaps solely between untouched
        // markers, including pre-existing stacks of comments.
        let mut all_end = i128::MIN;
        let mut changed_end = i128::MIN;
        for (start, duration, changed) in spans {
            let at = i128::from(start);
            if at < changed_end || (changed && at < all_end) {
                return Err(format!("Marker conflict at tick {start}. Uncheck a move or join note, or move the existing marker first."));
            }
            let end = at + i128::from(duration.max(1));
            all_end = all_end.max(end);
            if changed {
                changed_end = end;
            }
        }
        Ok(())
    }

    pub(super) fn stage(&self, mask: &[bool], markers: &mut Vec<Marker>, next: &mut u64, project: &Project) -> Result<(), String> {
        if *markers != self.original {
            return Err(STALE.into());
        }
        self.check(mask)?;
        if self.approved().next().is_none() {
            return Ok(());
        }
        if project.next_id <= project.max_id() {
            return Err("Repair project IDs before adding markers.".into());
        }
        let moves = self.moves();
        for m in markers.iter_mut() {
            if let Some(&start) = moves.get(&m.id) {
                m.start = start;
            }
        }
        for edit in self.approved().filter(|e| e.existing.is_none()) {
            let id = MarkerId(*next);
            *next = next.checked_add(1).filter(|&n| n <= Project::MAX_NEXT_ID).ok_or(STALE)?;
            markers.push(Marker {
                id,
                start: edit.to,
                duration: Tick::ZERO,
                name: edit.name.clone(),
                comment: format!("Removed original sequence ticks [{}, {}).", edit.start.0, edit.end.0),
                kind: MarkerKind::Comment,
                color: Label::Green,
                custom_color: None,
                author: String::new(),
                url: String::new(),
            });
        }
        markers.sort_by_key(|m| m.start);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Command, FrameRate, Span, settings};
    use super::*;

    #[test]
    fn adjacent_cuts_share_one_join_and_edges_have_no_join() {
        let mut notes = Notes::new("Join", &[]);
        let cuts = Ripple(vec![
            (Span { start: 0, end: 10 }, 0),
            (Span { start: 20, end: 30 }, 10),
            (Span { start: 30, end: 40 }, 20),
            (Span { start: 50, end: 60 }, 30),
        ]);
        notes.refresh(&cuts, Tick(0), Tick(60), FrameRate::from_f64(25.0));
        assert_eq!(notes.choices.len(), 1);
        let edit = &notes.choices[0].0;
        assert_eq!((edit.start, edit.end, edit.to), (Tick(20), Tick(40), Tick(10)));
    }

    #[test]
    fn prefix_is_nonblank_bounded_and_control_free() {
        for (prefix, valid) in [(" ".into(), false), ("A\nB".into(), false), ("🎬".repeat(32), true), ("x".repeat(33), false)] {
            assert_eq!(settings(&Command::CutNotes { quiet: Default::default(), prefix }).is_ok(), valid);
        }
    }
}
