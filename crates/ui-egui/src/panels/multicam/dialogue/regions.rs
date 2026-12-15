use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamKind};
use filmcraft_engine::multicam::dialogue::{Preview, RegionKind, RegionRow, RegionTuning};
use filmcraft_time::Tick;

use super::PAGE;

const FLOOR: &str = "region.floor";
const OVERLAP: &str = "region.overlap";
const MINIMUM: &str = "region.minimum";
pub(super) const FILTER: &str = "region.filter";
pub(super) const TUNING_FIELDS: [&str; 3] = [FLOOR, OVERLAP, MINIMUM];

const KINDS: [(&str, RegionKind); 4] = [("left", RegionKind::Left), ("right", RegionKind::Right), ("both", RegionKind::Both), ("quiet", RegionKind::Quiet)];

pub(super) fn set_tuning(form: &mut HostedParamDialog, tuning: RegionTuning) {
    form.set_field(FLOOR, FieldValue::Number(f64::from(tuning.floor_db)));
    form.set_field(OVERLAP, FieldValue::Number(f64::from(tuning.overlap_db)));
    form.set_field(MINIMUM, FieldValue::Number(tuning.min_windows as f64));
}

pub(super) fn tuning(fields: &DialogFields) -> Option<RegionTuning> {
    let floor = fields.number(FLOOR)?;
    let overlap = fields.number(OVERLAP)?;
    let minimum = fields.number(MINIMUM)?;
    if !(-90.0..=-6.0).contains(&floor) || !(0.0..=24.0).contains(&overlap) || !(1.0..=100.0).contains(&minimum) || minimum.fract() != 0.0 {
        return None;
    }
    Some(RegionTuning { floor_db: floor as f32, overlap_db: overlap as f32, min_windows: minimum as usize })
}

fn filter(fields: &DialogFields) -> Option<RegionKind> {
    let key = fields.text(FILTER)?;
    KINDS.iter().find_map(|&(id, kind)| (id == key).then_some(kind))
}

fn matching(rows: &[RegionRow], kind: Option<RegionKind>) -> impl Iterator<Item = (usize, &RegionRow)> + Clone {
    rows.iter().enumerate().filter(move |(_, row)| kind.is_none_or(|kind| row.kind == kind))
}

pub(super) fn move_page(preview: &Preview, fields: &DialogFields, page: usize, direction: isize) -> usize {
    let Some(review) = preview.region_review().filter(|review| Some(review.tuning) == tuning(fields)) else { return 0 };
    let last = matching(review.rows(), filter(fields)).count().div_ceil(PAGE).saturating_sub(1);
    page.min(last).saturating_add_signed(direction).min(last)
}

pub(super) fn show(rows: &mut Vec<Param>, preview: &Preview, fields: &DialogFields, page: usize, time: &impl Fn(Tick) -> String) -> bool {
    let defaults = preview.region_defaults();
    for (id, label, min, max, default, step, decimals) in [
        (FLOOR, tl!("Quiet threshold (dBFS)"), -90.0, -6.0, f64::from(defaults.floor_db), 0.5, 1),
        (OVERLAP, tl!("Overlap level difference (dB)"), 0.0, 24.0, f64::from(defaults.overlap_db), 0.5, 1),
        (MINIMUM, tl!("Minimum region (100 ms units)"), 1.0, 100.0, defaults.min_windows as f64, 1.0, 0),
    ] {
        rows.push(Param::new(id, label, ParamKind::number(Some(min), Some(max), default, step, decimals)).not_remembered());
    }
    rows.push(Param::read_only_text("scan", "", "").hide_caption().action("scan", tl!("Preview Regions")));
    rows.push(Param::read_only_text("shots", "", "").hide_caption().action("shots", tl!("Back to Camera Shots")));

    let Some(review) = preview.region_review().filter(|review| Some(review.tuning) == tuning(fields)) else {
        rows.push(Param::content_line("region.status", tl!("Preview the current settings to review regions.")));
        return false;
    };
    if review.rows().is_empty() {
        rows.push(Param::content_line("region.status", tl!("No regions match these settings.")));
        return false;
    }

    let mut cameras = preview.cameras().map(|(_, name)| name);
    let mut options = vec![("all".into(), tl!("All regions").into())];
    for (id, kind) in KINDS {
        let label = match kind {
            RegionKind::Left | RegionKind::Right => tlf!("Mic · {camera}", camera = cameras.next().unwrap_or_default()),
            RegionKind::Both => tl!("Overlap").to_owned(),
            RegionKind::Quiet => tl!("Quiet").to_owned(),
        };
        options.push((id.into(), label.into()));
    }
    rows.push(Param::new(FILTER, tl!("Filter regions"), ParamKind::choice(options, Some("all".into()))).choice_submits_on_enter(false).not_remembered());
    let selected = review.selected_count();
    let visible = matching(review.rows(), filter(fields));
    let total = visible.clone().count();
    let pages = total.div_ceil(PAGE);
    let page = page.min(pages.saturating_sub(1));
    let page_number = page + 1;
    rows.push(Param::content_line("region.selected", tlf!("{selected} selected across all filters", selected)));
    if total == 0 {
        rows.push(Param::content_line("region.status", tl!("No regions in this filter.")));
    }
    if pages > 1 {
        rows.push(Param::content_line("region.page", tlf!("Page {page_number} of {pages} · {total} matching regions", page_number, pages, total)));
        if page > 0 {
            rows.push(Param::read_only_text("region.previous", "", "").hide_caption().action("regions.previous", tl!("Previous page")));
        }
        if page + 1 < pages {
            rows.push(Param::read_only_text("region.next", "", "").hide_caption().action("regions.next", tl!("Next page")));
        }
    }
    for (index, region) in visible.skip(page * PAGE).take(PAGE) {
        let number = index + 1;
        let peak = format!("{:.1}", region.peak_db);
        let value = tlf!("{start}–{end} · {peak} dBFS", start = time(region.start), end = time(region.end), peak);
        let action = if review.is_selected(index) { tlf!("Remove region {number}", number) } else { tlf!("Include region {number}", number) };
        rows.push(Param::read_only_text(format!("region.{index}"), region.name.clone(), value).action(format!("regions.pick.{index}"), action));
    }
    selected > 0
}
