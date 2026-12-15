//! Native shot review for the bundled Dialogue plug-in. No timeline edits until Apply.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

use craft::ui::contract::{Bind, Politeness, announce};
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use filmcraft_engine::multicam::dialogue::{Review, prepare};
use filmcraft_time::{Tick, format_timecode_frames};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::panels::command_forms::{self, Accepted, ActionDone, FormOwner};

const PAGE: usize = 8;

struct Owner {
    project: Arc<()>,
    task: Option<JoinHandle<Result<Review, String>>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicUsize>,
    shown: usize,
    review: Arc<OnceLock<Review>>,
}

pub(super) fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    let analysis = prepare(&app.session).map_err(|e| e.to_string())?;
    let sequence = app.session.active_sequence().ok_or(tl!("No active sequence"))?;
    let (rate, drop, origin) = (sequence.settings.frame_rate, sequence.settings.drop_frame, sequence.start_timecode);
    let tc = move |t| format_timecode_frames(origin.saturating_add(rate.frame_at(Tick(t))), rate, drop);
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let progress = Arc::new(AtomicUsize::new(0));
    let percent = progress.clone();
    let task = std::thread::Builder::new()
        .name("filmcraft-dialogue".into())
        .spawn(move || {
            analysis
                .run(|n| {
                    percent.store(n, Ordering::Relaxed);
                    !stop.load(Ordering::Relaxed)
                })
                .map_err(|e| e.to_string())
        })
        .map_err(|e| e.to_string())?;
    let review = Arc::new(OnceLock::<Review>::new());
    let ready = review.clone();
    let mut form = HostedParamDialog::command(ctx, "dialogue", DialogFields::new(), move |fields| {
        let mut rows = Vec::new();
        if let Some(plan) = ready.get() {
            let page = fields.text("page").and_then(|p| p.parse::<usize>().ok()).unwrap_or(0);
            let pages = plan.shots.len().div_ceil(PAGE);
            if pages > 1 {
                let ranges = plan
                    .shots
                    .chunks(PAGE)
                    .enumerate()
                    .map(|(i, shots)| (i.to_string(), format!("{}–{}   ·   {}", i * PAGE + 1, i * PAGE + shots.len(), tc(shots[0].time)).into()))
                    .collect();
                rows.push(Param::new("page", tl!("Shots"), ParamKind::choice(ranges, Some("0".into()))).choice_submits_on_enter(false));
            }
            let options: Vec<_> =
                plan.target.angles.iter().zip(&plan.cameras).map(|(angle, name)| (angle.to_string(), format!("{}  ·  {name}", angle + 1).into())).collect();
            for (i, shot) in plan.shots.iter().enumerate().skip(page.min(pages - 1) * PAGE).take(PAGE) {
                let label = format!("{}   {}", i + 1, tc(shot.time));
                let choice = ParamKind::choice(options.clone(), Some(shot.angle.to_string()));
                rows.push(Param::new(format!("shot.{i}"), label, choice).choice_submits_on_enter(false).not_remembered());
            }
            let end = tc(plan.target.end);
            if plan.target.end < plan.target.clip_end {
                let camera = &plan.cameras[0];
                rows.push(Param::read_only_text("end", tl!("After overlap"), tlf!("{end} · Keep {camera}", end, camera)));
            } else {
                rows.push(Param::read_only_text("end", tl!("End of overlap"), end));
            }
        }
        ParamDialog::command("dialogue", tl!("Dialogue · Review camera switches"), rows)
            .ok_label(tl!("Apply").into())
            .ok_enabled(ready.get().is_some())
            .values(Bind::bound(fields))
            .shaped(command_forms::width(command_forms::MENU_DIALOG))
    });
    form.set_notes(vec![tl!("Comparing camera microphones over their shared range…").into()]);
    let owner = Owner { project: app.session.project_instance.clone(), task: Some(task), cancel, progress, shown: 0, review };
    command_forms::open(app, ctx, form, Box::new(owner))
}

impl FormOwner for Owner {
    fn each_pass(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, form: &mut HostedParamDialog) -> ActionDone {
        if !Arc::ptr_eq(&self.project, &app.session.project_instance) {
            return ActionDone::Close;
        }
        let Some(task) = self.task.as_ref() else { return ActionDone::Stay };
        if !task.is_finished() {
            let n = self.progress.load(Ordering::Relaxed);
            if self.shown != n {
                form.set_notes(vec![tlf!("Comparing camera microphones… {n}%", n).into()]);
                self.shown = n;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return ActionDone::Stay;
        }
        let Some(task) = self.task.take() else { return ActionDone::Stay };
        let note = match task.join() {
            Ok(Ok(plan)) => {
                form.set_field("page", FieldValue::Text("0".into()));
                for (i, shot) in plan.shots.iter().enumerate() {
                    form.set_field(format!("shot.{i}"), FieldValue::Text(shot.angle.to_string()));
                }
                let n = plan.shots.len();
                let _ = self.review.set(plan);
                tlf!("Review {n} shots by start time. Adjacent shots with the same camera merge. Audio stays intact.", n)
            }
            Ok(Err(reason)) => reason,
            Err(_) => tl!("Could not analyze the camera microphones.").to_owned(),
        };
        announce(ctx, note.clone(), Politeness::Polite);
        form.set_notes(vec![note.into()]);
        ActionDone::Stay
    }

    fn accept(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, result: &ParamResult) -> Accepted {
        let Some(plan) = self.review.get() else { return Accepted::Refused(tl!("Analysis is not ready.").into()) };
        let mut shots = plan.shots.clone();
        for (i, shot) in shots.iter_mut().enumerate() {
            let Some(angle) = result.fields.text(&format!("shot.{i}")).and_then(|v| v.parse().ok()) else {
                return Accepted::Refused(tl!("Choose a camera for every shot.").into());
            };
            shot.angle = angle;
        }
        match app.session.execute("multicam.applyDialogue", json!({"target": plan.target, "shots": shots})) {
            Ok(value) => {
                app.ui.status = tlf!("Dialogue applied · {n} video shots. Audio unchanged.", n = value["shots"]);
                announce(ctx, app.ui.status.clone(), Politeness::Polite);
                Accepted::Close
            }
            Err(e) => Accepted::Refused(e.to_string()),
        }
    }

    fn closed(&mut self, _: &mut FilmcraftApp, _: bool) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
