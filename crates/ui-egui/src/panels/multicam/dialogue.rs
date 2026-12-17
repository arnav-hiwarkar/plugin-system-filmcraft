mod ducking;
mod regions;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use craft::host::{PickRequest, Picked};
use craft::ui::contract::{Bind, Politeness, announce};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use filmcraft_engine::PluginReviewStatus;
use filmcraft_engine::multicam::dialogue::{self, Cancellation, Consent, Control, ControlKind, Preview, PreviewTask, Retuned, Target, Tuning};
use filmcraft_time::{Tick, format_timecode_frames};
use serde_json::Value;

use crate::FilmcraftApp;
use crate::panels::command_forms::{self, Accepted, ActionDone, FormOwner};
use crate::panels::plugin_library::{self, Ticket};

const PAGE: usize = 8;

enum Stage {
    Off,
    Imported(PluginReviewStatus),
    Offered(Consent),
    Analyzing,
    Ready { preview: Box<Preview>, review: Review },
    Ended,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Review {
    Shots,
    Detection,
    Recalculating,
    Regions { page: usize },
    Ducking { page: usize },
}

impl Stage {
    fn can_import(&self) -> bool {
        matches!(self, Self::Off | Self::Imported(_) | Self::Offered(_))
    }
}

struct Owner {
    epoch: u64,
    ctx: egui::Context,
    target: Target,
    stage: Arc<Mutex<Stage>>,
    pick: Option<Receiver<Picked>>,
    browser: Option<Ticket>,
    task: Option<PreviewTask<Preview>>,
    retune: Option<PreviewTask<Retuned>>,
    cancel: Option<Cancellation>,
    progress: Arc<AtomicUsize>,
    shown: usize,
}

pub(super) fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session).map_err(|e| e.to_string())?;
    let sequence = app.session.active_sequence().ok_or(tl!("No active sequence"))?;
    let (rate, drop, origin) = (sequence.settings.frame_rate, sequence.settings.drop_frame, sequence.start_timecode);
    let tc = move |t| format_timecode_frames(origin.saturating_add(rate.frame_at(t)), rate, drop);
    let region_time = move |t| {
        let ms = (t - rate.tick_of(rate.frame_at(t))).to_units_floor(1000);
        let timecode = tc(t);
        if ms > 0 { tlf!("{timecode} + {ms} ms", timecode, ms) } else { timecode }
    };
    let (start, end) = target.overlap();
    let target_label = format!("{} · {} · {}–{}", target.name(), target.track(), tc(start), tc(end));
    let stage = Arc::new(Mutex::new(Stage::Off));
    let view = stage.clone();
    let can_pick = craft::host::Host::try_of_ctx(ctx).is_some_and(|host| host.files().can_pick());
    let mut form = HostedParamDialog::command(ctx, "dialogue", DialogFields::new(), move |fields| {
        let view = view.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = vec![Param::read_only_text("target", tl!("Selected clip"), target_label.clone())];
        if view.can_import() {
            rows.push(Param::read_only_text("state", tl!("Plug-in"), tl!("Off")).action("bundled", tl!("Import bundled Dialogue")));
            if can_pick {
                rows.push(Param::read_only_text("library", "", "").hide_caption().action("browse", tl!("Browse local plug-ins…")));
                rows.push(Param::read_only_text("file", "", "").hide_caption().action("import", tl!("Import .craftplugin…")));
            }
        }
        let status = match &*view {
            Stage::Imported(status) => Some(status),
            Stage::Offered(consent) => Some(consent.status()),
            _ => None,
        };
        if let Some(status) = status {
            rows.extend([
                Param::read_only_text("package", tl!("Package ID"), status.id.to_string()),
                Param::read_only_text("digest", tl!("Digest"), status.digest.to_string()),
                Param::read_only_text("version", tl!("Version"), format!("{}.{}.{}", status.version[0], status.version[1], status.version[2])),
            ]);
        }
        if let Stage::Offered(consent) = &*view {
            control_rows(&mut rows, consent.controls(), fields);
            if let Some(summary) = consent.field_summary() {
                rows.push(Param::read_only_text("program", tl!("Program"), summary.to_owned()));
            }
            rows.push(Param::read_only_text("permission", tl!("Package permission"), consent.permission()));
            ducking::consent_rows(&mut rows, consent, &region_time);
            if consent.can_enable() {
                rows.push(Param::read_only_text("enable", "", "").hide_caption().action("enable", tl!("Enable for this clip")));
            }
        }
        let (ok_label, can_apply) = match &*view {
            Stage::Analyzing => {
                rows.push(Param::read_only_text("analysis.stop", "", "").hide_caption().action("analysis.stop", tl!("Stop analysis and turn off")));
                (tl!("Apply"), false)
            }
            Stage::Ready { preview, review: Review::Shots } => {
                rows.push(Param::read_only_text("detection", "", "").hide_caption().action("tune", tl!("Adjust detection…")));
                rows.push(Param::read_only_text("regions", "", "").hide_caption().action("regions", tl!("Review microphone regions…")));
                if preview.ducking_scope().is_some() {
                    rows.push(Param::read_only_text("ducking", "", "").hide_caption().action("ducking", tl!("Review audio ducking…")));
                }
                if preview.has_switches() {
                    rows.extend(shot_rows(preview, fields, &tc, end));
                }
                (tl!("Apply Camera Cuts"), preview.has_switches())
            }
            Stage::Ready { preview, review: Review::Detection } => {
                tune_rows(&mut rows, preview, fields);
                (tl!("Apply Camera Cuts"), false)
            }
            Stage::Ready { review: Review::Recalculating, .. } => {
                rows.push(Param::read_only_text("recalculating", "", "").hide_caption().action("keep", tl!("Keep existing shots")));
                (tl!("Apply Camera Cuts"), false)
            }
            Stage::Ready { preview, review: Review::Regions { page } } => {
                let can_apply = regions::show(&mut rows, preview, fields, *page, &region_time);
                (tl!("Add Region Markers"), can_apply)
            }
            Stage::Ready { preview, review: Review::Ducking { page } } => {
                (tl!("Apply Audio Ducking"), ducking::show(&mut rows, preview, fields, *page, &region_time))
            }
            _ => (tl!("Apply"), false),
        };
        ParamDialog::command("dialogue", tl!("Dialogue"), rows)
            .ok_label(ok_label.into())
            .ok_enabled(can_apply)
            .values(Bind::bound(fields))
            .shaped(command_forms::width(command_forms::MENU_DIALOG))
    });
    form.set_notes(vec![tl!("Import a Dialogue package to review its identity and permission.").into()]);
    let owner = Owner {
        epoch: app.session.document_epoch,
        ctx: ctx.clone(),
        target,
        stage,
        pick: None,
        browser: None,
        task: None,
        retune: None,
        cancel: None,
        progress: Arc::new(AtomicUsize::new(0)),
        shown: 0,
    };
    command_forms::open(app, ctx, form, Box::new(owner))
}

fn display_values(fields: &DialogFields, controls: &[Control]) -> Vec<f32> {
    controls.iter().enumerate().map(|(i, c)| fields.text(&format!("custom.{i}")).and_then(|v| v.parse::<f32>().ok()).unwrap_or(c.default)).collect()
}

fn panel_buttons(rows: &mut Vec<Param>, index: usize, control: &Control) {
    use craft::ui::buttons::Button;
    use craft::ui::contract::{Props as _, Show as _};
    let mut actions = Vec::new();
    if let Some(step) = control.style.nudge {
        let unit = &control.style.unit;
        actions.push((format!("− {step}{unit}"), Some(false), 0.0));
        actions.push((format!("+ {step}{unit}"), Some(true), 0.0));
    }
    for stop in &control.style.stops {
        actions.push((stop.label.clone(), None, stop.value));
    }
    let binding = Arc::new(control.clone());
    for (i, (title, direction, fixed)) in actions.into_iter().enumerate() {
        let field = format!("custom.{index}");
        let key = format!("custom.button.{index}.{i}");
        let part = key.clone();
        let companion = field.clone();
        let binding = Arc::clone(&binding);
        let row = Param::custom(key, "", move |ui, fields, context| {
            let mut button = Button::new(title.clone());
            if let Some(key) = context.part_key(&part) {
                button = button.automation_key(key);
            }
            let out = button.show(ui);
            if out.clicked() {
                let next = match direction {
                    Some(increase) => fields.number(&field).and_then(|v| binding.nudged(v as f32, increase)),
                    None => Some(fixed),
                };
                if let Some(v) = next {
                    fields.set(field.clone(), FieldValue::Number(f64::from(v)));
                }
            }
            out.response
        })
        .hide_caption()
        .not_remembered()
        .companions([companion]);
        rows.push(if i % 2 == 1 { row.beside_previous() } else { row });
    }
}

fn control_rows(rows: &mut Vec<Param>, controls: &[Control], fields: &DialogFields) {
    let values = display_values(fields, controls);
    let mut section = "";
    for (i, control) in controls.iter().enumerate() {
        if !Control::visible(controls, i, &values) {
            continue;
        }
        let next = control.style.section.as_str();
        if next != section {
            if next.is_empty() {
                rows.push(Param::section_end(format!("custom.section.end.{i}")));
            } else {
                rows.push(Param::new(format!("custom.section.{i}"), next.to_owned(), ParamKind::Section));
            }
            section = next;
        }
        let (min, max, v) = (f64::from(control.min), f64::from(control.max), f64::from(control.default));
        let kind = match &control.kind {
            ControlKind::Continuous => ParamKind::number(Some(min), Some(max), v, (max - min) / 100.0, 4),
            ControlKind::Integer => ParamKind::number(Some(min), Some(max), v, 1.0, 0),
            ControlKind::Choice(names) => {
                let options = names.iter().enumerate().map(|(i, name)| (i.to_string(), name.clone().into())).collect();
                if control.style.inline { ParamKind::radio(options, Some(v.to_string())) } else { ParamKind::choice(options, Some(v.to_string())) }
            }
            ControlKind::Toggle => ParamKind::choice(vec![("0".into(), tl!("Off").into()), ("1".into(), tl!("On").into())], Some(v.to_string())),
        };
        let row = Param::new(format!("custom.{i}"), control.label.clone(), kind).choice_submits_on_enter(false).not_remembered();
        let row = if control.style.unit.is_empty() { row } else { row.unit_label(control.style.unit.clone()) };
        rows.push(if control.style.hint.is_empty() { row } else { row.tooltip(control.style.hint.clone()) });
        if control.style.nudge.is_some() || !control.style.stops.is_empty() {
            panel_buttons(rows, i, control);
        }
    }
    if !section.is_empty() {
        rows.push(Param::section_end("custom.section.end"));
    }
}

fn set_custom(form: &mut HostedParamDialog, i: usize, control: &Control, value: f32) {
    let field = match &control.kind {
        ControlKind::Toggle | ControlKind::Choice(_) => FieldValue::Text((value as usize).to_string()),
        _ => FieldValue::Number(f64::from(value)),
    };
    form.set_field(format!("custom.{i}"), field);
}

fn custom_values(fields: &DialogFields, controls: &[Control]) -> Result<Vec<f32>, String> {
    let drivers = display_values(fields, controls);
    controls
        .iter()
        .enumerate()
        .map(|(i, control)| {
            let key = format!("custom.{i}");
            let value = match &control.kind {
                ControlKind::Toggle | ControlKind::Choice(_) => fields.text(&key).and_then(|s| s.parse().ok()),
                _ => fields.number(&key).map(|v| v as f32),
            };
            if value.is_none() && !Control::visible(controls, i, &drivers) {
                return Ok(control.default);
            }
            value.filter(|&v| control.kind.accepts(control.min, control.max, v)).ok_or_else(|| tlf!("Check the value for {name}.", name = control.label))
        })
        .collect()
}

fn tune_rows(rows: &mut Vec<Param>, preview: &Preview, fields: &DialogFields) {
    let p = preview.tuning();
    for (key, label, value, min, max, step, decimals) in [
        ("hold", tl!("Minimum shot (100 ms units)"), p.hold_windows as f64, 5.0, 100.0, 1.0, 0),
        ("confirm", tl!("Confirmation (100 ms units)"), p.confirm_windows as f64, 1.0, 100.0, 1.0, 0),
        ("margin", tl!("Switch margin (dB)"), f64::from(p.margin_db), 0.0, 24.0, 0.1, 2),
    ] {
        rows.push(Param::new(key, label, ParamKind::number(Some(min), Some(max), value, step, decimals)).not_remembered());
    }
    for (i, v) in preview.variations().iter().enumerate() {
        rows.push(Param::read_only_text(format!("variation.{i}"), tl!("Variation"), v.name.clone()).action(format!("choose.{i}"), tl!("Use")));
    }
    control_rows(rows, preview.controls(), fields);
    rows.push(Param::read_only_text("reset", "", "").hide_caption().action("recalculate", tl!("Recalculate and reset cameras")));
    rows.push(Param::read_only_text("back", "", "").hide_caption().action("keep", tl!("Keep existing shots")));
}

fn ready_note(preview: &Preview) -> String {
    if !preview.has_switches() {
        return tl!("No switches proposed. Adjust detection or check that the cameras have distinct microphones.").to_owned();
    }
    let n = preview.shots().len();
    tlf!("Review {n} shots by start time. Adjacent shots with the same camera merge. Audio stays intact.", n)
}

fn set_shots(form: &mut HostedParamDialog, preview: &Preview) {
    form.set_field("page", FieldValue::Text("0".into()));
    for (i, shot) in preview.shots().iter().enumerate() {
        form.set_field(format!("shot.{i}"), FieldValue::Text(shot.angle.to_string()));
    }
}

fn shot_rows(preview: &Preview, fields: &DialogFields, tc: &impl Fn(Tick) -> String, end: Tick) -> Vec<Param> {
    let mut rows = Vec::new();
    let shots = preview.shots();
    let page = fields.text("page").and_then(|p| p.parse::<usize>().ok()).unwrap_or(0);
    let pages = shots.len().div_ceil(PAGE);
    if pages > 1 {
        let ranges = shots
            .chunks(PAGE)
            .enumerate()
            .map(|(i, shots)| (i.to_string(), format!("{}–{}   ·   {}", i * PAGE + 1, i * PAGE + shots.len(), tc(shots[0].time)).into()))
            .collect();
        rows.push(Param::new("page", tl!("Shots"), ParamKind::choice(ranges, Some("0".into()))).choice_submits_on_enter(false).not_remembered());
    }
    let options: Vec<_> = preview.cameras().map(|(angle, name)| (angle.to_string(), format!("{}  ·  {name}", angle + 1).into())).collect();
    for (i, shot) in shots.iter().enumerate().skip(page.min(pages.saturating_sub(1)) * PAGE).take(PAGE) {
        let label = format!("{}   {}", i + 1, tc(shot.time));
        let choice = ParamKind::choice(options.clone(), Some(shot.angle.to_string()));
        rows.push(Param::new(format!("shot.{i}"), label, choice).choice_submits_on_enter(false).not_remembered());
    }
    let end = tc(end);
    if preview.resumes_original_camera() {
        let camera = preview.cameras().next().map_or("", |(_, name)| name);
        rows.push(Param::read_only_text("end", tl!("After overlap"), tlf!("{end} · Keep {camera}", end, camera)));
    } else {
        rows.push(Param::read_only_text("end", tl!("End of overlap"), end));
    }
    rows
}

impl Owner {
    fn imported(&self, app: &FilmcraftApp, form: &mut HostedParamDialog, result: Result<PluginReviewStatus, String>) {
        let (stage, note) = match result {
            Ok(status) => match dialogue::offer(&app.session, &self.target) {
                Ok(consent) => (Stage::Offered(consent), tl!("Review the two microphones and any audio edit permission before enabling.").to_owned()),
                Err(e) => (Stage::Imported(status), e.to_string()),
            },
            Err(e) => (Stage::Off, tlf!("Could not import the Dialogue package: {e}", e)),
        };
        if let Stage::Offered(consent) = &stage {
            for (i, control) in consent.controls().iter().enumerate() {
                set_custom(form, i, control, control.default);
            }
        }
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = stage;
        announce(&self.ctx, note.clone(), Politeness::Polite);
        form.set_notes(vec![note.into()]);
    }

    fn start(&mut self, app: &mut FilmcraftApp, form: &mut HostedParamDialog) -> Result<(), String> {
        let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        let Stage::Offered(current) = &*stage else {
            return Err(tl!("Import a Dialogue package first.").into());
        };
        if !current.can_enable() {
            return Err(tl!("Allow both microphone inputs before enabling.").into());
        }
        let values = custom_values(form.fields(), current.controls())?;
        let consent = match std::mem::replace(&mut *stage, Stage::Off) {
            Stage::Offered(consent) => consent,
            previous => {
                *stage = previous;
                return Err(tl!("Import a Dialogue package first.").into());
            }
        };
        let analysis = consent.enable_with(&app.session, &values).map_err(|e| e.to_string())?;
        self.progress = Arc::new(AtomicUsize::new(0));
        self.shown = 0;
        self.cancel = Some(analysis.cancellation());
        let percent = self.progress.clone();
        let wake = self.ctx.clone();
        self.task = Some(PreviewTask::start_interruptible(
            move |stop| {
                analysis
                    .run_interruptible(stop, |n| {
                        percent.store(n, Ordering::Relaxed);
                        true
                    })
                    .map_err(|e| e.to_string())
            },
            move || wake.request_repaint(),
        )?);
        *stage = Stage::Analyzing;
        form.set_notes(vec![tl!("Comparing camera microphones over their shared range…").into()]);
        self.ctx.request_repaint();
        Ok(())
    }

    fn tune(&mut self, app: &FilmcraftApp, form: &mut HostedParamDialog, id: &str) -> Result<String, String> {
        let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        let Stage::Ready { preview, review } = &mut *stage else {
            return Err(tl!("Analyze microphones before adjusting detection.").into());
        };
        preview.check(&app.session).map_err(|e| e.to_string())?;
        let p = preview.tuning();
        match id {
            "tune" if *review == Review::Shots => {
                form.set_field("hold", FieldValue::Number(p.hold_windows as f64));
                form.set_field("confirm", FieldValue::Number(p.confirm_windows as f64));
                form.set_field("margin", FieldValue::Number(f64::from(p.margin_db)));
                for (i, &v) in p.custom.iter().enumerate() {
                    set_custom(form, i, &preview.controls()[i], v);
                }
                *review = Review::Detection;
                return Ok(
                    tl!("Recalculate reuses microphone levels and replaces manual camera choices. Keep existing shots to discard these adjustments.").into()
                );
            }
            key if *review == Review::Detection && key.starts_with("choose.") => {
                let choice = key
                    .strip_prefix("choose.")
                    .and_then(|s| s.parse::<usize>().ok())
                    .and_then(|i| preview.variations().get(i))
                    .ok_or_else(|| tl!("Choose a variation from this package.").to_owned())?;
                for (i, &value) in choice.values().iter().enumerate() {
                    set_custom(form, i, &preview.controls()[i], value);
                }
                return Ok(tl!("Review the new values. Recalculate replaces manual camera choices. Keep existing shots discards the change.").into());
            }
            "recalculate" if *review == Review::Detection => {
                let fields = form.fields();
                let next = Tuning {
                    hold_windows: fields.number("hold").unwrap_or(p.hold_windows as f64).round() as usize,
                    confirm_windows: fields.number("confirm").unwrap_or(p.confirm_windows as f64).round() as usize,
                    margin_db: fields.number("margin").map_or(p.margin_db, |v| v as f32),
                    custom: custom_values(fields, preview.controls())?,
                };
                if next.confirm_windows > next.hold_windows {
                    return Err(tl!("Confirmation must fit within the minimum shot.").into());
                }
                let wake = self.ctx.clone();
                self.retune = Some(preview.preview_retune(&app.session, next, move || wake.request_repaint())?);
                *review = Review::Recalculating;
                return Ok(tl!("Recalculating shots from the measured microphone levels…").into());
            }
            "keep" if matches!(*review, Review::Detection | Review::Recalculating) => self.retune = None,
            _ => return Err(tl!("Choose an action for the current Dialogue stage.").into()),
        }
        *review = Review::Shots;
        Ok(ready_note(preview))
    }

    fn regions(&self, app: &FilmcraftApp, form: &mut HostedParamDialog, id: &str) -> Result<String, String> {
        let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        let Stage::Ready { preview, review } = &mut *stage else {
            return Err(tl!("Analyze microphones before reviewing activity regions.").into());
        };
        preview.check(&app.session).map_err(|e| e.to_string())?;
        match (id, *review) {
            ("shots", Review::Regions { .. }) => {
                *review = Review::Shots;
                return Ok(ready_note(preview));
            }
            ("regions", Review::Shots) => {
                let tuning = preview.region_review().map_or_else(|| preview.region_defaults(), |result| result.tuning);
                regions::set_tuning(form, tuning);
                *review = Review::Regions { page: 0 };
                if preview.region_review().is_some() {
                    return Ok(region_note());
                }
            }
            ("scan", Review::Regions { .. }) => {
                *review = Review::Regions { page: 0 };
            }
            ("regions.previous" | "regions.next", Review::Regions { page }) => {
                let direction = if id == "regions.previous" { -1 } else { 1 };
                *review = Review::Regions { page: regions::move_page(preview, form.fields(), page, direction) };
                return Ok(region_note());
            }
            (key, Review::Regions { .. }) if key.starts_with("regions.pick.") => {
                let index = key.strip_prefix("regions.pick.").and_then(|raw| raw.parse().ok()).ok_or_else(|| tl!("Choose a reviewed region.").to_owned())?;
                let tuning = regions::tuning(form.fields()).ok_or_else(|| tl!("Check the three region settings.").to_owned())?;
                let selected = preview.toggle_region(&app.session, tuning, index).map_err(|e| e.to_string())?;
                return Ok(tlf!("{selected} regions selected for sequence markers.", selected));
            }
            _ => return Err(tl!("Choose an action for the current Dialogue stage.").into()),
        }
        let tuning = regions::tuning(form.fields()).ok_or_else(|| tl!("Check the three region settings.").to_owned())?;
        preview.review_regions(&app.session, tuning).map_err(|e| e.to_string())?;
        Ok(region_note())
    }

    fn stop(&mut self) {
        if let Some(token) = self.cancel.take() {
            token.cancel();
        }
        self.browser = None;
        self.pick = None;
        self.task = None;
        self.retune = None;
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = Stage::Ended;
    }
}

fn region_note() -> String {
    tl!("Include the estimated activity regions you want to mark. Picks carry across filters and pages. Adding them takes one undo step.").into()
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(token) = self.cancel.take() {
            token.cancel();
        }
    }
}

impl FormOwner for Owner {
    fn edited(&mut self, _: &mut FilmcraftApp, form: &mut HostedParamDialog, keys: &[String]) {
        let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        let Stage::Ready { preview, review } = &mut *stage else { return };
        if let Review::Ducking { page } = review {
            if keys.iter().any(|key| ducking::TUNING_FIELDS.contains(&key.as_str())) {
                preview.clear_ducking_review();
                *page = 0;
                let note = tl!("Ducking settings changed. Preview the new Volume keyframes before applying.");
                form.set_notes(vec![note.into()]);
                announce(&self.ctx, note.to_owned(), Politeness::Polite);
            }
            return;
        }
        let Review::Regions { page } = review else { return };
        if keys.iter().any(|key| key == regions::FILTER) {
            *page = 0;
        }
        if keys.iter().any(|key| regions::TUNING_FIELDS.contains(&key.as_str())) {
            let had_preview = preview.region_review().is_some();
            preview.clear_region_review();
            *page = 0;
            if had_preview {
                let note = tl!("Region settings changed. Preview Regions again to make new picks.");
                form.set_notes(vec![note.into()]);
                announce(&self.ctx, note.to_owned(), Politeness::Polite);
            }
        }
    }

    fn action(&mut self, app: &mut FilmcraftApp, form: &mut HostedParamDialog, id: &str) -> ActionDone {
        if app.synthetic_pass {
            form.set_notes(vec![tl!("Review and enable Dialogue yourself in this window.").into()]);
            return ActionDone::Stay;
        }
        if id == "analysis.stop" && self.task.is_some() {
            self.stop();
            app.session.clear_plugin_review();
            *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = Stage::Off;
            let note = tl!("Analysis stopped. Import again to review permissions. No edits were applied.");
            form.set_notes(vec![note.into()]);
            announce(&self.ctx, note.to_owned(), Politeness::Polite);
            self.ctx.request_repaint();
            return ActionDone::Stay;
        }
        let review = match id {
            "regions" | "scan" | "shots" => Some(self.regions(app, form, id)),
            key if key.starts_with("regions.") => Some(self.regions(app, form, id)),
            "tune" | "recalculate" | "keep" => Some(self.tune(app, form, id)),
            key if key.starts_with("choose.") => Some(self.tune(app, form, id)),
            "ducking" => Some(self.ducking(app, form, id)),
            key if key.starts_with("ducking.") => Some(self.ducking(app, form, id)),
            _ => None,
        };
        if let Some(result) = review {
            let note = result.unwrap_or_else(|e| {
                self.stop();
                app.session.clear_plugin_review();
                e
            });
            announce(&self.ctx, note.clone(), Politeness::Polite);
            form.set_notes(vec![note.into()]);
            self.ctx.request_repaint();
            return ActionDone::Stay;
        }
        if self.pick.is_some() || !self.stage.lock().unwrap_or_else(|e| e.into_inner()).can_import() {
            return ActionDone::Stay;
        }
        if let Err(e) = self.target.check(&app.session) {
            self.stop();
            app.session.clear_plugin_review();
            form.set_notes(vec![e.to_string().into()]);
            return ActionDone::Stay;
        }
        if matches!(id, "bundled" | "import" | "browse") {
            self.browser = None;
            app.session.clear_plugin_review();
            *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = Stage::Off;
            form.set_notes(vec![tl!("Import a Dialogue package to review its identity and permission.").into()]);
        }
        match id {
            "browse" => {
                self.browser = Some(Ticket::open(app, filmcraft_engine::library::Route::Dialogue));
                self.ctx.request_repaint();
            }
            "bundled" => {
                let result = dialogue::import_bundled(&mut app.session);
                self.imported(app, form, result);
            }
            "import" => {
                let (send, receive) = mpsc::channel();
                let pick = PickRequest::open("dialogue").title(tl!("Import Dialogue Package")).filter(tl!("Craft plug-in"), &["craftplugin"]);
                match app.pick(pick, move |_, picked| {
                    let _ = send.send(picked);
                }) {
                    Ok(_) => {
                        self.pick = Some(receive);
                        self.ctx.request_repaint();
                    }
                    Err(e) => form.set_notes(vec![e.into()]),
                }
            }
            "enable" => {
                if let Err(e) = self.start(app, form) {
                    app.session.clear_plugin_review();
                    *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = Stage::Off;
                    form.set_notes(vec![e.into()]);
                }
            }
            "mic.0" | "mic.1" | "allow.ducking" => {
                if let Stage::Offered(consent) = &mut *self.stage.lock().unwrap_or_else(|e| e.into_inner()) {
                    match id {
                        "mic.0" => consent.toggle_microphone(0),
                        "mic.1" => consent.toggle_microphone(1),
                        _ => consent.toggle_ducking(),
                    }
                    let note = if id == "allow.ducking" {
                        if consent.ducking_scope().is_some_and(|(_, _, allowed)| allowed) {
                            tl!("Volume keyframes allowed on the reviewed audio clip.")
                        } else {
                            tl!("Volume keyframe permission is off.")
                        }
                    } else if consent.can_enable() {
                        tl!("Both microphone inputs are allowed. Dialogue can now be enabled.")
                    } else {
                        tl!("Dialogue needs permission for both microphone inputs.")
                    };
                    announce(&self.ctx, note.to_owned(), Politeness::Polite);
                    form.set_notes(vec![note.into()]);
                    self.ctx.request_repaint();
                }
            }
            _ => {}
        }
        ActionDone::Stay
    }

    fn each_pass(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, form: &mut HostedParamDialog) -> ActionDone {
        let current = {
            let stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
            match &*stage {
                Stage::Ended => return ActionDone::Stay,
                Stage::Ready { preview, .. } => preview.check(&app.session),
                _ => self.target.check(&app.session),
            }
        };
        if let Err(e) = current {
            self.stop();
            app.session.clear_plugin_review();
            announce(ctx, e.to_string(), Politeness::Polite);
            form.set_notes(vec![e.to_string().into()]);
            return ActionDone::Stay;
        }
        if let Some(entry) = Ticket::take(&mut self.browser) {
            let result = app.session.import_library_entry(&entry, filmcraft_engine::library::Route::Dialogue);
            self.imported(app, form, result);
            ctx.request_repaint();
        }
        if let Some(pick) = &self.pick {
            match pick.try_recv() {
                Ok(picked) => {
                    self.pick = None;
                    match picked {
                        Picked::Paths(paths) if paths.len() == 1 => {
                            let result = dialogue::import_file(&mut app.session, &paths[0]);
                            self.imported(app, form, result);
                        }
                        Picked::Cancelled => {}
                        Picked::Failed(e) | Picked::Unavailable(e) => form.set_notes(vec![e.into()]),
                        _ => form.set_notes(vec![tl!("Choose a local .craftplugin file.").into()]),
                    }
                }
                Err(TryRecvError::Disconnected) => self.pick = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.retune.is_some() {
            while let Some(id) = form.take_action() {
                if self.action(app, form, &id) == ActionDone::Close {
                    return ActionDone::Close;
                }
            }
            let Some(result) = self.retune.as_ref().and_then(PreviewTask::poll) else { return ActionDone::Stay };
            self.retune = None;
            let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
            if let Stage::Ready { preview, review: review @ Review::Recalculating } = &mut *stage {
                let note = match result.and_then(|result| preview.accept_retune(&app.session, result).map_err(|e| e.to_string())) {
                    Ok(()) => {
                        set_shots(form, preview);
                        *review = Review::Shots;
                        ready_note(preview)
                    }
                    Err(e) => {
                        *stage = Stage::Ended;
                        app.session.clear_plugin_review();
                        e
                    }
                };
                announce(ctx, note.clone(), Politeness::Polite);
                form.set_notes(vec![note.into()]);
            }
            return ActionDone::Stay;
        }
        if self.task.is_some() {
            while let Some(id) = form.take_action() {
                if id == "analysis.stop" {
                    return self.action(app, form, &id);
                }
            }
        }
        let Some(task) = self.task.as_ref() else { return ActionDone::Stay };
        let Some(outcome) = task.poll() else {
            let n = self.progress.load(Ordering::Relaxed);
            if self.shown != n {
                form.set_notes(vec![tlf!("Comparing camera microphones… {n}%", n).into()]);
                self.shown = n;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return ActionDone::Stay;
        };
        self.task = None;
        let result = outcome.and_then(|preview| {
            preview.check_media(&app.session).map_err(|e| e.to_string())?;
            Ok(preview)
        });
        let (stage, note) = match result {
            Ok(preview) => {
                set_shots(form, &preview);
                let note = ready_note(&preview);
                (Stage::Ready { preview: Box::new(preview), review: Review::Shots }, note)
            }
            Err(reason) => {
                app.session.clear_plugin_review();
                (Stage::Ended, reason)
            }
        };
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = stage;
        announce(ctx, note.clone(), Politeness::Polite);
        form.set_notes(vec![note.into()]);
        ActionDone::Stay
    }

    fn accept(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, result: &ParamResult) -> Accepted {
        if app.synthetic_pass {
            return Accepted::Refused(tl!("Apply the reviewed edits yourself in this window.").into());
        }
        let mut stage = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        let Stage::Ready { preview, review } = &mut *stage else { return Accepted::Refused(tl!("No current Dialogue preview to apply.").into()) };
        let applied = match review {
            Review::Shots => {
                let angles: Option<Vec<u32>> =
                    (0..preview.shots().len()).map(|i| result.fields.text(&format!("shot.{i}")).and_then(|value| value.parse().ok())).collect();
                let Some(angles) = angles else { return Accepted::Refused(tl!("Choose a camera for every shot.").into()) };
                preview.apply(&mut app.session, &angles).map(|n| tlf!("Dialogue applied · {n} video shots. Audio unchanged.", n))
            }
            Review::Regions { .. } => {
                let Some(tuning) = regions::tuning(&result.fields) else { return Accepted::Refused(tl!("Check the three region settings.").into()) };
                preview.apply_region_markers(&mut app.session, tuning).map(|n| tlf!("Added {n} Dialogue region markers.", n))
            }
            Review::Detection | Review::Recalculating => return Accepted::Refused(tl!("Finish adjusting detection before applying edits.").into()),
            Review::Ducking { .. } => {
                let Some(tuning) = ducking::tuning(&result.fields) else { return Accepted::Refused(tl!("Check the ducking settings.").into()) };
                preview.apply_ducking(&mut app.session, tuning).map(|n| tlf!("Added {n} Volume keyframes to the selected audio clip.", n))
            }
        };
        match applied {
            Ok(status) => {
                app.ui.status = status;
                announce(ctx, app.ui.status.clone(), Politeness::Polite);
                Accepted::Close
            }
            Err(e) => {
                app.session.clear_plugin_review();
                *stage = Stage::Ended;
                Accepted::Refused(e.to_string())
            }
        }
    }

    fn closed(&mut self, app: &mut FilmcraftApp, _: bool) {
        if self.epoch == app.session.document_epoch {
            app.session.clear_plugin_review();
        }
        self.stop();
    }
}
