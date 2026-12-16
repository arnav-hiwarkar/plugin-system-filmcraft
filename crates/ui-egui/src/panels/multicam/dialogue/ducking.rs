use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamKind};
use filmcraft_engine::multicam::dialogue::{Consent, DuckingTuning, Preview};
use filmcraft_time::Tick;

use super::{Owner, PAGE, Review, Stage, ready_note};
use crate::FilmcraftApp;

const SHIFT: &str = "ducking.shift";
const GAIN: &str = "ducking.gain";
const SAMPLE: &str = "ducking.sample";
const DEPTH: &str = "ducking.depth";
const FLOOR: &str = "ducking.floor";
const REDUCTION: &str = "ducking.reduction";
pub(super) const TUNING_FIELDS: [&str; 2] = [FLOOR, REDUCTION];

pub(super) fn consent_rows(rows: &mut Vec<Param>, consent: &Consent, time: &impl Fn(Tick) -> String) {
    for (index, (name, allowed)) in consent.microphones().enumerate() {
        let number = index + 1;
        let action = if allowed { tlf!("Revoke microphone {number}", number) } else { tlf!("Allow microphone {number}", number) };
        let state = if allowed { tl!("Allowed") } else { tl!("Off") };
        rows.push(Param::read_only_text(format!("mic.{index}"), name.to_owned(), state).action(format!("mic.{index}"), action));
    }
    if let Some((label, (start, end), allowed)) = consent.ducking_scope() {
        rows.push(Param::read_only_text("ducking.target", tl!("Audio clip for optional ducking"), scope(label, start, end, time)));
        rows.push(Param::content_line(
            "ducking.permission",
            tl!("FilmCraft can use the measured microphone levels to propose Volume keyframes for this audio clip. Review and apply those keys in one undo step."),
        ));
        let action = if allowed { tl!("Revoke Volume keyframes") } else { tl!("Allow Volume keyframes") };
        let state = if allowed { tl!("Allowed") } else { tl!("Off") };
        rows.push(Param::read_only_text("ducking.access", tl!("Volume keyframes"), state).action("allow.ducking", action));
    } else {
        rows.push(Param::content_line(
            "ducking.unavailable",
            tl!("To allow ducking, reopen Dialogue with one separate overlapping audio clip selected alongside the picture. Use an unlocked track and static, active Volume."),
        ));
    }
}

fn scope(label: &str, start: Tick, end: Tick, time: &impl Fn(Tick) -> String) -> String {
    format!("{label} · {}–{}", time(start), time(end))
}

pub(super) fn tuning(fields: &DialogFields) -> Option<DuckingTuning> {
    Some(DuckingTuning { floor_db: fields.number(FLOOR)? as f32, reduction_db: fields.number(REDUCTION)? })
}

pub(super) fn show(rows: &mut Vec<Param>, preview: &Preview, fields: &DialogFields, page: usize, time: &impl Fn(Tick) -> String) -> bool {
    let Some((label, (start, end))) = preview.ducking_scope() else { return false };
    rows.push(Param::read_only_text("ducking.target", tl!("Audio clip"), scope(label, start, end, time)));
    let fades = if preview.package_ducking() {
        tl!("The package shapes microphone weights, gate, reduction and fade times. Adjust detection to change package controls. Reduction sets the maximum.")
    } else {
        tl!("Uses sustained activity on either microphone with 200 ms fades.")
    };
    rows.push(Param::content_line("ducking.fades", fades));
    rows.push(Param::new(FLOOR, tl!("Activity threshold (dBFS)"), ParamKind::number(Some(-90.0), Some(-6.0), -45.0, 0.5, 1)).not_remembered());
    rows.push(Param::new(REDUCTION, tl!("Volume reduction (dB)"), ParamKind::number(Some(1.0), Some(24.0), 12.0, 0.5, 1)).not_remembered());
    rows.push(Param::read_only_text("ducking.preview", "", "").hide_caption().action("ducking.preview", tl!("Preview Volume keyframes")));
    rows.push(Param::read_only_text("ducking.back", "", "").hide_caption().action("ducking.back", tl!("Back to Camera Shots")));
    let Some(review) = preview.ducking_review().filter(|review| Some(review.tuning) == tuning(fields)) else { return false };
    rows.push(Param::content_line(
        "ducking.adjust",
        tl!("Set a relative change, then choose Adjust beside an interior key. 480 samples = 10 ms. Preview again to reset edits."),
    ));
    rows.push(Param::new(SHIFT, tl!("Shift (samples)"), ParamKind::number(Some(-48000.0), Some(48000.0), 0.0, 1.0, 0)).not_remembered());
    rows.push(Param::new(GAIN, tl!("Level change (dB)"), ParamKind::number(Some(-24.0), Some(24.0), 0.0, 0.1, 1)).not_remembered());
    let span = (end - start).to_units_floor(48000) as f64;
    rows.push(Param::new(SAMPLE, tl!("New key sample from overlap start"), ParamKind::number(Some(0.0), Some(span), 0.0, 1.0, 0)).not_remembered());
    rows.push(Param::new(DEPTH, tl!("New key reduction (dB)"), ParamKind::number(Some(0.0), Some(review.tuning.reduction_db), 0.0, 0.1, 1)).not_remembered());
    rows.push(Param::read_only_text("ducking.insert", "", "").hide_caption().action("ducking.insert", tl!("Insert Volume key")));
    rows.push(Param::content_line(
        "ducking.meters",
        tl!("Mic 1 and 2 show unweighted RMS for the 100 ms window at each key, in the order listed on the permission screen. Silence reads −120 dBFS."),
    ));
    let keys = review.keys();
    let total = keys.len();
    let pages = total.div_ceil(PAGE);
    let page = page.min(pages.saturating_sub(1));
    let page_number = page + 1;
    rows.push(Param::content_line("ducking.page", tlf!("{total} Volume keyframes · Page {page_number} of {pages}", total, page_number, pages)));
    if page > 0 {
        rows.push(Param::read_only_text("ducking.previous", "", "").hide_caption().action("ducking.previous", tl!("Previous page")));
    }
    if page + 1 < pages {
        rows.push(Param::read_only_text("ducking.next", "", "").hide_caption().action("ducking.next", tl!("Next page")));
    }
    for (index, key) in keys.iter().enumerate().skip(page * PAGE).take(PAGE) {
        let sample = (key.time - start).to_units_floor(48000);
        let value = tlf!("{db} dB · sample {sample}", db = format!("{:.2}", key.level_db), sample);
        let row = Param::read_only_text(format!("ducking.key.{index}"), time(key.time), value);
        rows.push(if index > 0 && index + 1 < total {
            row.action(format!("ducking.adjust.{index}"), tlf!("Adjust key {number}", number = index + 1))
        } else {
            row
        });
        if let Some([left, right]) = preview.ducking_meter(index) {
            let levels = tlf!("Mic 1 {a} · Mic 2 {b} dBFS", a = format!("{left:.1}"), b = format!("{right:.1}"));
            let meter = Param::read_only_text(format!("ducking.meter.{index}"), tlf!("Key {number}", number = index + 1), levels);
            rows.push(if index > 0 && index + 1 < total {
                meter.action(format!("ducking.remove.{index}"), tlf!("Remove key {number}", number = index + 1))
            } else {
                meter
            });
        }
    }
    true
}

impl Owner {
    pub(super) fn ducking(&self, app: &FilmcraftApp, form: &mut HostedParamDialog, action: &str) -> Result<String, String> {
        let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        let Stage::Ready { preview, review } = &mut *stage else { return Err(tl!("Analyze microphones before reviewing ducking.").into()) };
        preview.check(&app.session).map_err(|e| e.to_string())?;
        match (action, *review) {
            ("ducking", Review::Shots) if preview.ducking_scope().is_some() => {
                form.set_field(SHIFT, FieldValue::Number(0.0));
                form.set_field(GAIN, FieldValue::Number(0.0));
                form.set_field(SAMPLE, FieldValue::Number(0.0));
                form.set_field(DEPTH, FieldValue::Number(0.0));
                form.set_field(FLOOR, FieldValue::Number(-45.0));
                form.set_field(REDUCTION, FieldValue::Number(12.0));
                *review = Review::Ducking { page: 0 };
                Ok(tl!("Set the threshold and reduction, then preview the Volume keyframes.").into())
            }
            ("ducking.back", Review::Ducking { .. }) => {
                preview.clear_ducking_review();
                *review = Review::Shots;
                Ok(ready_note(preview))
            }
            ("ducking.preview", Review::Ducking { .. }) => {
                let tuning = tuning(form.fields()).ok_or_else(|| tl!("Check the ducking settings.").to_owned())?;
                *review = Review::Ducking { page: 0 };
                preview.review_ducking(&app.session, tuning).map_err(|e| e.to_string())?;
                form.set_field(DEPTH, FieldValue::Number(0.0));
                Ok(tl!("Review the timeline times and levels. Applying these Volume keyframes takes one undo step.").into())
            }
            ("ducking.insert", Review::Ducking { .. }) => {
                let fields = form.fields();
                let current = tuning(fields).ok_or_else(|| tl!("Check the ducking settings.").to_owned())?;
                let sample = fields.number(SAMPLE).filter(|v| v.fract() == 0.0).ok_or_else(|| tl!("Enter a whole number of samples.").to_owned())?;
                let depth = fields.number(DEPTH).ok_or_else(|| tl!("Enter a reduction for the new key.").to_owned())?;
                let index = preview.insert_ducking_key(&app.session, current, sample as i64, depth).map_err(|e| e.to_string())?;
                *review = Review::Ducking { page: index / PAGE };
                Ok(tlf!("Inserted key {number}. Review both adjacent fades before applying.", number = index + 1))
            }
            (action, Review::Ducking { page }) if action.starts_with("ducking.adjust.") || action.starts_with("ducking.remove.") => {
                let index = action
                    .rsplit_once('.')
                    .and_then(|(_, v)| v.parse::<usize>().ok())
                    .filter(|i| *i / PAGE == page)
                    .ok_or_else(|| tl!("Choose a key on this page.").to_owned())?;
                let fields = form.fields();
                let current = tuning(fields).ok_or_else(|| tl!("Check the ducking settings.").to_owned())?;
                if action.starts_with("ducking.remove.") {
                    preview.remove_ducking_key(&app.session, current, index).map_err(|e| e.to_string())?;
                    return Ok(tlf!("Removed key {number}. Review the new fade between its neighbors.", number = index + 1));
                }
                let shift = fields.number(SHIFT).filter(|v| v.fract() == 0.0).ok_or_else(|| tl!("Enter a whole number of samples.").to_owned())?;
                let gain = fields.number(GAIN).ok_or_else(|| tl!("Enter a level change.").to_owned())?;
                preview.adjust_ducking_key(&app.session, current, index, shift as i64, gain).map_err(|e| e.to_string())?;
                Ok(tlf!("Adjusted key {number}. Review the new sample position and level before applying.", number = index + 1))
            }
            ("ducking.previous" | "ducking.next", Review::Ducking { page }) => {
                let last = preview.ducking_review().map_or(0, |proposal| proposal.keys().len().div_ceil(PAGE).saturating_sub(1));
                let direction = if action == "ducking.previous" { -1 } else { 1 };
                *review = Review::Ducking { page: page.saturating_add_signed(direction).min(last) };
                Ok(tl!("Review the proposed Volume keyframes.").into())
            }
            _ => Err(tl!("Choose an action for the current Dialogue stage.").into()),
        }
    }
}
