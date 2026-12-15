use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use craft::host::{PickRequest, Picked};
use craft::ui::contract::{Bind, Politeness, announce};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use filmcraft_engine::PluginReviewStatus;
use filmcraft_engine::multicam::dialogue::{
    self, Cancellation, Consent, Control, ControlKind, Preview, PreviewTask, RegionReview, RegionTuning, Target, Tuning,
};
use filmcraft_time::{Tick, format_timecode_frames};
use serde_json::Value;

use crate::FilmcraftApp;
use crate::panels::command_forms::{self, Accepted, ActionDone, FormOwner};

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
    Regions,
}

impl Stage {
    fn can_import(&self) -> bool {
        matches!(self, Self::Off | Self::Imported(_) | Self::Offered(_))
    }
}

struct Owner {
    ctx: egui::Context,
    target: Target,
    stage: Arc<Mutex<Stage>>,
    pick: Option<Receiver<Picked>>,
    task: Option<PreviewTask<Preview>>,
    cancel: Option<Cancellation>,
    progress: Arc<AtomicUsize>,
    shown: usize,
}

pub(super) fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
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
            control_rows(&mut rows, consent.controls());
            if let Some(summary) = consent.field_summary() {
                rows.push(Param::read_only_text("program", tl!("Program"), summary.to_owned()));
            }
            rows.push(Param::read_only_text("permission", tl!("Permission"), consent.permission()).action("enable", tl!("Enable for this clip")));
        }
        let (ok_label, can_apply) = match &*view {
            Stage::Ready { preview, review: Review::Shots } => {
                rows.push(Param::read_only_text("detection", "", "").hide_caption().action("tune", tl!("Adjust detection…")));
                rows.push(Param::read_only_text("regions", "", "").hide_caption().action("regions", tl!("Review microphone regions…")));
                if preview.has_switches() {
                    rows.extend(shot_rows(preview, fields, &tc, end));
                }
                (tl!("Apply Camera Cuts"), preview.has_switches())
            }
            Stage::Ready { preview, review: Review::Detection } => {
                tune_rows(&mut rows, preview);
                (tl!("Apply Camera Cuts"), false)
            }
            Stage::Ready { preview, review: Review::Regions } => {
                let result = current_regions(preview, fields);
                region_rows(&mut rows, result, fields, &region_time);
                (tl!("Add Region Markers"), result.is_some_and(|result| !result.rows.is_empty()))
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
    let owner = Owner { ctx: ctx.clone(), target, stage, pick: None, task: None, cancel: None, progress: Arc::new(AtomicUsize::new(0)), shown: 0 };
    command_forms::open(app, ctx, form, Box::new(owner))
}

fn control_rows(rows: &mut Vec<Param>, controls: &[Control]) {
    for (i, control) in controls.iter().enumerate() {
        let (min, max, v) = (f64::from(control.min), f64::from(control.max), f64::from(control.default));
        let kind = match &control.kind {
            ControlKind::Continuous => ParamKind::number(Some(min), Some(max), v, (max - min) / 100.0, 4),
            ControlKind::Integer => ParamKind::number(Some(min), Some(max), v, 1.0, 0),
            ControlKind::Choice(names) => {
                ParamKind::choice(names.iter().enumerate().map(|(i, name)| (i.to_string(), name.clone().into())).collect(), Some(v.to_string()))
            }
            ControlKind::Toggle => ParamKind::choice(vec![("0".into(), tl!("Off").into()), ("1".into(), tl!("On").into())], Some(v.to_string())),
        };
        rows.push(Param::new(format!("custom.{i}"), control.label.clone(), kind).choice_submits_on_enter(false).not_remembered());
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
    controls
        .iter()
        .enumerate()
        .map(|(i, control)| {
            let key = format!("custom.{i}");
            let value = match &control.kind {
                ControlKind::Toggle | ControlKind::Choice(_) => fields.text(&key).and_then(|s| s.parse().ok()),
                _ => fields.number(&key).map(|v| v as f32),
            };
            value.filter(|&v| control.kind.accepts(control.min, control.max, v)).ok_or_else(|| tlf!("Check the value for {name}.", name = control.label))
        })
        .collect()
}

fn tune_rows(rows: &mut Vec<Param>, preview: &Preview) {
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
    control_rows(rows, preview.controls());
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

fn region_tuning(fields: &DialogFields) -> Option<RegionTuning> {
    let floor = fields.number("region.floor")?;
    let overlap = fields.number("region.overlap")?;
    let minimum = fields.number("region.minimum")?;
    if !(-90.0..=-6.0).contains(&floor) || !(0.0..=24.0).contains(&overlap) || !(1.0..=100.0).contains(&minimum) || minimum.fract() != 0.0 {
        return None;
    }
    Some(RegionTuning { floor_db: floor as f32, overlap_db: overlap as f32, min_windows: minimum as usize })
}

fn current_regions<'a>(preview: &'a Preview, fields: &DialogFields) -> Option<&'a RegionReview> {
    let tuning = region_tuning(fields)?;
    preview.region_review().filter(|result| result.tuning == tuning)
}

fn region_rows(rows: &mut Vec<Param>, review: Option<&RegionReview>, fields: &DialogFields, time: &impl Fn(Tick) -> String) {
    let defaults = RegionTuning::default();
    for (id, label, min, max, default, step, decimals) in [
        ("region.floor", tl!("Quiet threshold (dBFS)"), -90.0, -6.0, f64::from(defaults.floor_db), 0.5, 1),
        ("region.overlap", tl!("Overlap level difference (dB)"), 0.0, 24.0, f64::from(defaults.overlap_db), 0.5, 1),
        ("region.minimum", tl!("Minimum region (100 ms units)"), 1.0, 100.0, defaults.min_windows as f64, 1.0, 0),
    ] {
        rows.push(Param::new(id, label, ParamKind::number(Some(min), Some(max), default, step, decimals)).not_remembered());
    }
    rows.push(Param::read_only_text("scan", "", "").hide_caption().action("scan", tl!("Preview Regions")));
    rows.push(Param::read_only_text("shots", "", "").hide_caption().action("shots", tl!("Back to Camera Shots")));
    let Some(review) = review else {
        rows.push(Param::read_only_text("region.status", tl!("Preview"), tl!("Preview the current settings to review regions.")));
        return;
    };
    let total = review.rows.len();
    rows.push(Param::read_only_text("region.policy", tl!("Sequence markers"), tl!("Keep existing markers and skip matching Dialogue markers.")));
    if total == 0 {
        rows.push(Param::read_only_text("region.status", tl!("Preview"), tl!("No regions match these settings.")));
        return;
    }
    let pages = total.div_ceil(PAGE);
    let page = fields.text("region.page").and_then(|value| value.parse::<usize>().ok()).unwrap_or(0).min(pages - 1);
    if pages > 1 {
        let ranges = review
            .rows
            .chunks(PAGE)
            .enumerate()
            .map(|(index, chunk)| (index.to_string(), format!("{}–{} / {total}", index * PAGE + 1, index * PAGE + chunk.len()).into()))
            .collect();
        rows.push(Param::new("region.page", tl!("Regions"), ParamKind::choice(ranges, Some("0".into()))).choice_submits_on_enter(false).not_remembered());
    }
    for (index, region) in review.rows.iter().enumerate().skip(page * PAGE).take(PAGE) {
        let peak = format!("{:.1}", region.peak_db);
        let value = tlf!("{start}–{end} · {peak} dBFS", start = time(region.start), end = time(region.end), peak);
        rows.push(Param::read_only_text(format!("region.{index}"), region.name.clone(), value));
    }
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
                Ok(consent) => {
                    (Stage::Offered(consent), tl!("Enable to analyze this clip’s microphones and review camera shots or activity regions.").to_owned())
                }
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
        let values = custom_values(form.fields(), current.controls())?;
        let consent = match std::mem::replace(&mut *stage, Stage::Off) {
            Stage::Offered(consent) => consent,
            previous => {
                *stage = previous;
                return Err(tl!("Import a Dialogue package first.").into());
            }
        };
        let analysis = consent.enable_with(&mut app.session, &values).map_err(|e| e.to_string())?;
        self.cancel = Some(analysis.cancellation());
        let percent = self.progress.clone();
        let wake = self.ctx.clone();
        self.task = Some(PreviewTask::start(
            move || {
                analysis
                    .run(|n| {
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

    fn tune(&self, app: &FilmcraftApp, form: &mut HostedParamDialog, id: &str) -> Result<String, String> {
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
                preview.retune(&app.session, next).map_err(|e| e.to_string())?;
                set_shots(form, preview);
            }
            "keep" if *review == Review::Detection => {}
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
            ("shots", Review::Regions) => {
                *review = Review::Shots;
                return Ok(ready_note(preview));
            }
            ("regions", Review::Shots) => {
                let tuning = preview.region_review().map_or_else(|| preview.region_defaults(), |result| result.tuning);
                form.set_field("region.floor", FieldValue::Number(f64::from(tuning.floor_db)));
                form.set_field("region.overlap", FieldValue::Number(f64::from(tuning.overlap_db)));
                form.set_field("region.minimum", FieldValue::Number(tuning.min_windows as f64));
                *review = Review::Regions;
            }
            ("scan", Review::Regions) => {}
            _ => return Err(tl!("Choose an action for the current Dialogue stage.").into()),
        }
        let tuning = region_tuning(form.fields()).ok_or_else(|| tl!("Check the three region settings.").to_owned())?;
        preview.review_regions(&app.session, tuning).map_err(|e| e.to_string())?;
        form.set_field("region.page", FieldValue::Text("0".into()));
        Ok(tl!("Estimated voice activity from microphone levels. Adding markers writes only the sequence markers in one undo step.").into())
    }

    fn stop(&mut self) {
        if let Some(token) = self.cancel.take() {
            token.cancel();
        }
        self.pick = None;
        self.task = None;
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = Stage::Ended;
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(token) = self.cancel.take() {
            token.cancel();
        }
    }
}

impl FormOwner for Owner {
    fn action(&mut self, app: &mut FilmcraftApp, form: &mut HostedParamDialog, id: &str) -> ActionDone {
        if app.synthetic_pass {
            form.set_notes(vec![tl!("Review and enable Dialogue yourself in this window.").into()]);
            return ActionDone::Stay;
        }
        let review = match id {
            "regions" | "scan" | "shots" => Some(self.regions(app, form, id)),
            "tune" | "recalculate" | "keep" => Some(self.tune(app, form, id)),
            key if key.starts_with("choose.") => Some(self.tune(app, form, id)),
            _ => None,
        };
        if let Some(result) = review {
            let note = result.unwrap_or_else(|e| e);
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
            form.set_notes(vec![e.to_string().into()]);
            return ActionDone::Stay;
        }
        match id {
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
                    form.set_notes(vec![e.into()]);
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
            announce(ctx, e.to_string(), Politeness::Polite);
            form.set_notes(vec![e.to_string().into()]);
            return ActionDone::Stay;
        }
        if let Some(pick) = &self.pick {
            match pick.try_recv() {
                Ok(picked) => {
                    self.pick = None;
                    match picked {
                        Picked::Paths(paths) => {
                            if let Some(path) = paths.first() {
                                let result = dialogue::import_file(&mut app.session, path);
                                self.imported(app, form, result);
                            }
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
            preview.check(&app.session).map_err(|e| e.to_string())?;
            Ok(preview)
        });
        let (stage, note) = match result {
            Ok(preview) => {
                set_shots(form, &preview);
                let note = ready_note(&preview);
                (Stage::Ready { preview: Box::new(preview), review: Review::Shots }, note)
            }
            Err(reason) => (Stage::Ended, reason),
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
            Review::Regions => {
                let Some(tuning) = region_tuning(&result.fields) else { return Accepted::Refused(tl!("Check the three region settings.").into()) };
                preview.apply_region_markers(&mut app.session, tuning).map(|n| tlf!("Added {n} Dialogue region markers.", n))
            }
            Review::Detection => return Accepted::Refused(tl!("Finish adjusting detection before applying edits.").into()),
        };
        match applied {
            Ok(status) => {
                app.ui.status = status;
                announce(ctx, app.ui.status.clone(), Politeness::Polite);
                Accepted::Close
            }
            Err(e) => {
                if preview.check(&app.session).is_err() {
                    *stage = Stage::Ended;
                }
                Accepted::Refused(e.to_string())
            }
        }
    }

    fn closed(&mut self, _: &mut FilmcraftApp, _: bool) {
        self.stop();
    }
}
