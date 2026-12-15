use std::sync::mpsc::{Receiver, TryRecvError, channel};

use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::grade_plugin::{Consent, Enabled, Preview, PreviewTask, Settings, Target};
use serde_json::{Value, json};

use crate::FilmcraftApp;

enum Action {
    File,
    Bundled,
    Enable,
    Preview,
}

struct GradeDialog {
    target: Target,
    pick: Option<Receiver<Picked>>,
    consent: Option<Consent>,
    enabled: Option<Enabled>,
    values: Vec<f32>,
    strength: f32,
    task: Option<PreviewTask<Preview>>,
    preview: Option<Preview>,
    image: Option<egui::TextureHandle>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    let target = Target::capture(&app.session)?;
    let dialog = GradeDialog {
        target,
        pick: None,
        consent: None,
        enabled: None,
        values: Vec::new(),
        strength: 1.0,
        task: None,
        preview: None,
        image: None,
        action: None,
        error: None,
    };
    super::dialogs::host(ctx).with(|host| {
        if host.get::<GradeDialog>().is_none() {
            host.open(dialog);
        }
    });
    Ok(json!({"dialog":"plugin.grade"}))
}

impl GradeDialog {
    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_width(448.0);
        ui.label(self.target.label.as_str());
        if let Some(enabled) = &self.enabled {
            ui.label(tl!("Enabled for this clip and frame"));
            if self.task.is_some() {
                ui.spinner();
                ui.label(tl!("Rendering the private program frame…"));
            } else {
                let mut dirty = ui.add(egui::Slider::new(&mut self.strength, 0.0..=1.0).text(tl!("Grade strength"))).changed();
                for (control, value) in enabled.controls().iter().zip(&mut self.values) {
                    dirty |= ui.add(egui::Slider::new(value, control.min..=control.max).text(control.label.as_str())).changed();
                }
                if ui.button(tl!("Preview")).clicked() {
                    self.action = Some(Action::Preview);
                    dirty = true;
                }
                if dirty {
                    self.preview = None;
                    self.image = None;
                }
                if let Some(image) = &self.image {
                    ui.add(egui::Image::from_texture(image).max_size(egui::vec2(448.0, 260.0)).alt_text(tl!("Program frame with the proposed grade")));
                }
            }
        } else if self.pick.is_some() {
            ui.label(tl!("Choose a local package…"));
        } else {
            ui.label(tl!("Off"));
            ui.horizontal_wrapped(|ui| {
                if ui.button(tl!("Import .craftplugin…")).clicked() {
                    self.action = Some(Action::File);
                }
                if ui.button(tl!("Import bundled Grade")).clicked() {
                    self.action = Some(Action::Bundled);
                }
            });
            if let Some(consent) = &self.consent {
                let status = &consent.offer.status;
                let [a, b, c] = status.version;
                ui.label(format!("{}   {a}.{b}.{c}", status.id));
                ui.label(format!("SHA-256  {}", status.digest));
                ui.label(consent.offer.permission);
                ui.label(tl!("Apply embeds a color table and adds Color Grading to this clip. Audio remains unchanged."));
                if ui.button(tl!("Enable for this clip")).clicked() {
                    self.action = Some(Action::Enable);
                }
            }
        }
        if let Some(error) = &self.error {
            ui.label(error.as_str());
        }
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        self.target.check(&app.session)?;
        if let Some(enabled) = &self.enabled {
            enabled.check(&app.session)?;
        }
        if let Some(pick) = &self.pick {
            let answer = match pick.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => Picked::Cancelled,
            };
            self.pick = None;
            ctx.request_repaint();
            match answer {
                Picked::Paths(paths) if paths.len() == 1 => self.consent = Some(self.target.import(&mut app.session, paths.first().map(|p| p.as_path()))?),
                Picked::Cancelled => {}
                Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                _ => return Err(tl!("Choose one local Grade package.").into()),
            }
        }
        if let Some(task) = &self.task {
            let Some(result) = task.poll() else { return Ok(()) };
            self.task = None;
            ctx.request_repaint();
            let mut preview = result?;
            let image = egui::ColorImage::from_rgba_premultiplied(preview.size, &preview.rgba);
            preview.rgba = Vec::new();
            self.image = Some(ctx.load_texture("grade-preview", image, egui::TextureOptions::LINEAR));
            self.preview = Some(preview);
        }
        let Some(action) = self.action.take() else { return Ok(()) };
        if app.synthetic_pass {
            return Err(tl!("Choose and enable a grade in the editor window.").into());
        }
        self.error = None;
        ctx.request_repaint();
        match action {
            Action::File => {
                self.consent = None;
                let (tx, rx) = channel();
                let request = PickRequest::open("plugin.grade").title(tl!("Import Grade Package")).filter(tl!("Craft plug-in"), &["craftplugin"]);
                let wake = ctx.clone();
                app.pick(request, move |_, picked| {
                    let _ = tx.send(picked);
                    wake.request_repaint();
                })?;
                self.pick = Some(rx);
            }
            Action::Bundled => {
                self.consent = None;
                self.consent = Some(self.target.import(&mut app.session, None)?);
            }
            Action::Enable => {
                let consent = self.consent.take().ok_or("Review a package first.")?;
                let Settings::Grade { strength, .. } = consent.offer.settings else { return Err("Choose a Grade package.".into()) };
                let enabled = consent.enable(&app.session)?;
                self.values = enabled.controls().iter().map(|c| c.default).collect();
                self.strength = strength;
                self.enabled = Some(enabled);
                self.action = Some(Action::Preview);
            }
            Action::Preview => {
                let enabled = self.enabled.as_mut().ok_or("Enable this grade first.")?;
                let wake = ctx.clone();
                self.task = Some(enabled.preview(&app.session, &self.values, self.strength, move || wake.request_repaint())?);
            }
        }
        Ok(())
    }
}

impl StackDialog for GradeDialog {
    type Result = (Enabled, Preview);

    fn id(&self) -> DialogId {
        dialog_id("plugin.grade")
    }

    fn key(&self) -> Option<&str> {
        Some("plugin.grade")
    }

    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Self::Result>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.preview.is_some();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Color Grade Plugin"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Preview the current grade first."))
            .show(ui, |ui, _, value| {
                self.body(ui);
                *value = self.preview.is_some();
                *value
            });
        if synthetic {
            self.action = None;
            return None;
        }
        if result.accepted.is_some() && self.preview.is_some() {
            return self.enabled.take().zip(self.preview.take()).map(DialogResult::Ok);
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<GradeDialog>()) {
        if let DialogResult::Ok((enabled, preview)) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply the grade yourself in the editor window.").to_owned()
            } else {
                match enabled.apply(&mut app.session, preview) {
                    Ok(()) => tl!("Added Color Grading. Undo removes the edit.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        let Some(dialog) = h.get_mut::<GradeDialog>() else { return };
        if let Err(error) = dialog.update(app, ctx) {
            if dialog.target.check(&app.session).is_err() || dialog.enabled.as_ref().is_some_and(|enabled| enabled.check(&app.session).is_err()) {
                dialog.enabled = None;
                dialog.consent = None;
                dialog.pick = None;
                dialog.preview = None;
                dialog.image = None;
                dialog.task = None;
                dialog.action = None;
            }
            if dialog.error.as_ref() != Some(&error) {
                dialog.error = Some(error);
                ctx.request_repaint();
            }
        }
    });
}
