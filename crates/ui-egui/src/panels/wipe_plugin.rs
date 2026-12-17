use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::wipe_plugin::{Alignment, Consent, Job, Package, Preview, ReviewMode, Target, Timing};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

enum Step {
    Choose,
    Picking(Receiver<Picked>),
    Review(Box<Consent>),
    Rendering(Job),
    Ready(Box<Preview>, Vec<egui::TextureHandle>),
    Stale,
}

enum Action {
    Mode(ReviewMode),
    Choose,
    Browse,
    Timing(Timing),
    Revise,
    Allow,
    Stop,
}

struct WipeDialog {
    mode: ReviewMode,
    sequence: filmcraft_engine::cue_plugin::Target,
    target: Result<Target, String>,
    timing: Timing,
    focus: usize,
    step: Step,
    browser: Option<super::plugin_library::Ticket>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let sequence = filmcraft_engine::cue_plugin::Target::capture(&app.session)?;
    let target = Target::capture(&app.session);
    let timing = target.as_ref().map(Target::timing).unwrap_or_default();
    super::dialogs::host(ctx).with(|host| {
        if host.get::<WipeDialog>().is_none() {
            host.open(WipeDialog {
                sequence,
                target,
                timing,
                focus: 1,
                browser: None,
                step: Step::Choose,
                action: None,
                error: None,
                mode: ReviewMode::Original,
            });
        }
    });
    Ok(json!({"dialog":"plugin.wipe"}))
}

impl WipeDialog {
    fn legacy(&self) -> bool {
        self.target.as_ref().is_ok_and(Target::legacy)
    }

    fn ready(&self) -> bool {
        matches!(&self.step, Step::Ready(..)) && self.action.is_none() && (!self.legacy() || self.mode == ReviewMode::Migrate)
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(480.);
        let legacy = self.legacy();
        if !legacy && self.mode == ReviewMode::Original && matches!(self.step, Step::Choose | Step::Review(_) | Step::Ready(..)) {
            let mut timing = self.timing;
            ui.horizontal(|ui| {
                let label = ui.label(tl!("Duration in frames"));
                ui.add(egui::DragValue::new(&mut timing.frames).range(3..=i64::from(i32::MAX))).labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                ui.selectable_value(&mut timing.align, Alignment::StartAtCut, tl!("Start at cut"));
                ui.selectable_value(&mut timing.align, Alignment::CenterAtCut, tl!("Center at cut"));
                ui.selectable_value(&mut timing.align, Alignment::EndAtCut, tl!("End at cut"));
            });
            if timing != self.timing {
                self.action = Some(Action::Timing(timing));
                return;
            }
            if !matches!(self.step, Step::Choose) {
                ui.label(tl!("Changing timing clears the package and approval."));
            }
        }
        match &self.target {
            Ok(target) => {
                if let Some(identity) = target.original() {
                    ui.strong(if self.mode == ReviewMode::Migrate {
                        tl!("Migrate record v1 to v2 · keep the original package, settings and timing")
                    } else if legacy {
                        tl!("Record v1 · preview only. Migrate separately to edit or update.")
                    } else if self.mode == ReviewMode::Update {
                        tl!("Update selected wipe · saved package")
                    } else {
                        tl!("Edit selected wipe · choose the original package")
                    });
                    ui.label(identity);
                    if matches!(self.step, Step::Choose | Step::Review(_) | Step::Ready(..)) && self.browser.is_none() {
                        let (switch, next) = match self.mode {
                            ReviewMode::Original if legacy => (tl!("Review migration to v2…"), ReviewMode::Migrate),
                            ReviewMode::Original => (tl!("Review a newer version…"), ReviewMode::Update),
                            _ => (tl!("Return to original package review"), ReviewMode::Original),
                        };
                        if ui.button(switch).clicked() {
                            self.action = Some(Action::Mode(next));
                            return;
                        }
                    }
                }
                ui.strong(target.label());
            }
            Err(reason) => {
                ui.label(self.error.as_deref().unwrap_or(reason));
                return;
            }
        }

        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
        match &mut self.step {
            Step::Stale => return,
            Step::Picking(..) => {
                ui.label(tl!("Choose one local file…"));
                return;
            }
            Step::Rendering(job) => {
                let done = job.completed();
                ui.label(tlf!("Preparing wipe · {done} of 3 frames", done));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                if ui.button(tl!("Stop preview")).clicked() {
                    self.action = Some(Action::Stop);
                }
                return;
            }
            Step::Review(consent) => {
                if self.mode == ReviewMode::Update {
                    ui.strong(tl!("Proposed package · starts with the new defaults"));
                }
                let offer = consent.package();
                let [a, b, c] = offer.status.version;
                ui.strong(format!("{} · {} {a}.{b}.{c}", offer.tool.title, offer.status.id));
                ui.label(offer.status.digest.as_str());
                ui.label(offer.tool.command.permission());
                let (wipe, offset) = consent.controls();
                if !legacy {
                    ui.add(egui::Slider::new(&mut wipe.softness, 0.000001..=1.0).max_decimals(6).text(tl!("Softness")));
                    ui.add(egui::Slider::new(&mut wipe.slant, -1.0..=1.0).text(tl!("Slant")));
                    ui.checkbox(&mut wipe.reverse, tl!("Mirror horizontally"));
                }
                ui.add(egui::Slider::new(offset, 1..=self.timing.frames - 2).text(tl!("Comparison frame offset")));
                if !legacy && ui.button(tl!("Reset to package settings")).clicked() {
                    consent.reset();
                }
                ui.label(consent.settings());
                ui.label(tl!("Read both clips over the listed ranges. Preview three frames of this track over black."));
                let allow = if self.mode == ReviewMode::Migrate {
                    tl!("Allow once and preview migration")
                } else if self.mode == ReviewMode::Update {
                    tl!("Allow once and preview update")
                } else {
                    tl!("Allow once and preview")
                };
                if ui.button(allow).clicked() {
                    self.action = Some(Action::Allow);
                }
            }
            Step::Ready(preview, textures) => {
                if self.mode == ReviewMode::Update {
                    let status = &preview.consent().package().status;
                    let [a, b, c] = status.version;
                    ui.strong(tl!("Proposed package"));
                    ui.label(format!("{} {a}.{b}.{c} · {}", status.id, status.digest));
                }
                ui.label(preview.consent().settings());
                let offsets = preview.consent().offsets();
                ui.horizontal(|ui| {
                    for (index, offset) in offsets.into_iter().enumerate() {
                        ui.selectable_value(&mut self.focus, index, tlf!("Frame +{offset}", offset));
                    }
                });
                let offset = offsets[self.focus];
                let image = |ui: &mut egui::Ui, index: usize, name: &str| {
                    ui.label(name);
                    if let Some(texture) = textures.get(index) {
                        ui.add(egui::Image::from_texture(texture).max_size(egui::vec2(ui.available_width(), 200.0)).alt_text(tlf!(
                            "{name} at frame +{offset}",
                            name,
                            offset
                        )));
                    }
                };
                if preview.comparison().is_empty() {
                    image(ui, self.focus, tl!("Reviewed wipe"));
                } else {
                    ui.columns(2, |cols| {
                        let original = if preview.consent().editing() { tl!("Saved settings") } else { tl!("Package defaults") };
                        image(&mut cols[0], self.focus + 3, original);
                        image(&mut cols[1], self.focus, tl!("Proposed settings"));
                    });
                }
                if ui.button(if legacy { tl!("Review other frames") } else { tl!("Adjust settings and review again") }).clicked() {
                    self.action = Some(Action::Revise);
                }
                ui.label(if self.mode == ReviewMode::Migrate {
                    tl!("Only the review record changes. Undo restores v1 in one step.")
                } else if legacy {
                    tl!("Close to keep v1 or choose migration for a fresh review.")
                } else if preview.consent().editing() {
                    tl!("Apply replaces only this wipe in one undo step.")
                } else {
                    tl!("Apply adds this wipe in one undo step. Audio stays unchanged.")
                });
            }
            Step::Choose => {
                ui.label(if legacy {
                    tl!("Choose the exact original package. The saved wipe stays unchanged during review.")
                } else if self.mode == ReviewMode::Update {
                    tl!("Choose a newer Wipe with the same ID. The saved timing stays fixed.")
                } else {
                    tl!("Choose a Wipe package for this edit.")
                });
            }
        }
        if ui.button(tl!("Choose wipe package…")).clicked() {
            self.action = Some(Action::Choose);
        }
        if ui.button(tl!("Browse local plug-ins…")).clicked() {
            self.action = Some(Action::Browse);
        }
    }

    fn review(&self, app: &mut FilmcraftApp, package: Package<'_>) -> Result<Step, String> {
        let target = self.target.as_ref().map_err(Clone::clone)?;
        let consent = match self.mode {
            ReviewMode::Original => target.open(&mut app.session, package)?,
            ReviewMode::Update => target.open_update(&mut app.session, package)?,
            ReviewMode::Migrate => target.open_migration(&mut app.session, package)?,
        };
        Ok(Step::Review(Box::new(consent)))
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        if matches!(self.step, Step::Stale) {
            return Ok(());
        }
        if let Err(e) = self.sequence.check(&app.session).and_then(|()| match &self.target {
            Ok(target) => target.check(&app.session),
            Err(_) => Ok(()),
        }) {
            self.step = Step::Stale;
            self.action = None;
            return Err(e);
        }
        if let Some(entry) = super::plugin_library::Ticket::take(&mut self.browser) {
            self.step = self.review(app, Package::Library(&entry))?;
            ctx.request_repaint();
        }
        if let Some(action) = self.action.take() {
            if app.synthetic_pass {
                return Err(tl!("Review this wipe in the editor window.").into());
            }
            self.error = None;
            self.browser = None;
            ctx.request_repaint();
            let previous = std::mem::replace(&mut self.step, Step::Choose);
            match action {
                Action::Mode(mode) => {
                    app.session.clear_plugin_review();
                    let target = Target::capture(&app.session)?;
                    self.timing = target.timing();
                    self.target = Ok(target);
                    self.mode = mode;
                }
                Action::Timing(timing) => {
                    app.session.clear_plugin_review();
                    self.timing = timing;
                    self.target = Target::with_timing(&app.session, timing);
                }
                Action::Browse => {
                    app.session.clear_plugin_review();
                    self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Transition));
                }
                Action::Choose => {
                    app.session.clear_plugin_review();
                    let request = PickRequest::open("plugin.wipe").title(tl!("Choose wipe package")).filter(tl!("Plug-in"), &["craftplugin"]);
                    let (tx, rx) = channel();
                    let wake = ctx.clone();
                    app.pick(request, move |_, answer| {
                        let _ = tx.send(answer);
                        wake.request_repaint();
                    })?;
                    self.step = Step::Picking(rx);
                }
                Action::Allow => {
                    if let Step::Review(consent) = previous {
                        let wake = ctx.clone();
                        self.step = Step::Rendering(consent.preview(&app.session, move || wake.request_repaint())?);
                    }
                }
                Action::Revise => {
                    if let Step::Ready(preview, _) = previous {
                        self.step = Step::Review(Box::new(preview.revise()));
                    }
                }
                Action::Stop => app.session.clear_plugin_review(),
            }
        }
        match &mut self.step {
            Step::Picking(rx) => {
                let answer = match rx.try_recv() {
                    Ok(p) => p,
                    Err(TryRecvError::Empty) => return Ok(()),
                    Err(TryRecvError::Disconnected) => Picked::Cancelled,
                };
                ctx.request_repaint();
                self.step = match answer {
                    Picked::Paths(paths) if paths.len() == 1 => self.review(app, Package::File(&paths[0]))?,
                    Picked::Cancelled => Step::Choose,
                    Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                    _ => return Err(tl!("Choose one local file.").into()),
                };
            }
            Step::Rendering(task) => {
                if let Some(result) = task.poll() {
                    ctx.request_repaint();
                    let preview = result?;
                    preview.check(&app.session)?;
                    let textures = preview
                        .samples()
                        .iter()
                        .chain(preview.comparison())
                        .map(|(size, rgba)| {
                            ctx.load_texture("wipe sample", egui::ColorImage::from_rgba_unmultiplied(*size, rgba), egui::TextureOptions::LINEAR)
                        })
                        .collect();
                    self.focus = 1;
                    self.step = Step::Ready(Box::new(preview), textures);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl StackDialog for WipeDialog {
    type Result = Preview;
    fn id(&self) -> DialogId {
        dialog_id("plugin.wipe")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.wipe")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Preview>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Package Wipe"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(if self.mode == ReviewMode::Migrate {
                tl!("Migrate record to v2")
            } else if self.mode == ReviewMode::Update {
                tl!("Apply update")
            } else {
                tl!("Apply")
            })
            .ok_enabled(can_apply)
            .ok_reason(if self.legacy() && self.mode == ReviewMode::Original {
                tl!("This v1 preview is read-only.")
            } else {
                tl!("Review the proposed wipe first.")
            })
            .show(ui, |ui, _, value| {
                egui::ScrollArea::vertical().max_height(ui.available_height().min(520.0)).show(ui, |ui| self.body(ui));
                *value = self.ready();
                *value
            });
        if synthetic {
            self.action = None;
            return None;
        }
        if result.accepted.is_some()
            && self.ready()
            && let Step::Ready(preview, _) = std::mem::replace(&mut self.step, Step::Choose)
        {
            return Some(DialogResult::Ok(*preview));
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<WipeDialog>()) {
        if let DialogResult::Ok(preview) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply this wipe in the editor window.").to_owned()
            } else {
                match preview.apply(&mut app.session) {
                    Ok(()) => tl!("Applied Package Wipe. Undo restores the previous edit.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<WipeDialog>()
            && let Err(e) = dialog.update(app, ctx)
        {
            app.session.clear_plugin_review();
            dialog.browser = None;
            if !matches!(dialog.step, Step::Stale) {
                dialog.step = Step::Choose;
            }
            dialog.error = Some(e);
            ctx.request_repaint();
        }
    });
}

pub(super) fn dismiss(ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|host| {
        host.cancel_by_id(ctx, dialog_id("plugin.wipe"));
        let _ = host.take::<WipeDialog>();
    });
}
