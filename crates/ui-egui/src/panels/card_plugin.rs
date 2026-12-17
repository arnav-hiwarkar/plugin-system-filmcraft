//! Desktop-only consent and preview. No command accepts a grant or a proposal.
use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use craft::ui::contract::Bind;
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::patterns::form_dialogs::FormDialog;
use filmcraft_engine::card_plugin::{Enabled, Package, Target, Values};
use serde_json::{Value, json};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

enum Action {
    Browse,
    File,
    Enable,
    Preview,
}

struct CardDialog {
    target: Target,
    pick: Option<Receiver<Picked>>,
    browser: Option<super::plugin_library::Ticket>,
    package: Option<Package>,
    text: String,
    badge: String,
    enabled: Option<Enabled>,
    values: Option<Values>,
    image: Option<egui::TextureHandle>,
    action: Option<Action>,
    error: Option<String>,
}

pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    super::plugin_library::begin(app, ctx);
    let target = Target::capture(&app.session)?;
    super::dialogs::host(ctx).with(|host| {
        if host.get::<CardDialog>().is_none() {
            host.open(CardDialog {
                target,
                pick: None,
                browser: None,
                package: None,
                text: String::new(),
                badge: String::new(),
                enabled: None,
                values: None,
                image: None,
                action: None,
                error: None,
            });
        }
    });
    Ok(json!({"dialog":"plugin.card"}))
}

impl CardDialog {
    fn clear(&mut self) {
        self.browser = None;
        self.package = None;
        self.enabled = None;
        self.image = None;
        self.values = None;
        self.text.clear();
        self.badge.clear();
        self.pick = None;
        self.action = None;
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.set_width(448.0);
        ui.label(self.target.label());
        if ui.add_enabled(self.pick.is_none(), egui::Button::new(tl!("Choose card package…"))).clicked() {
            self.action = Some(Action::File);
        }
        if ui.add_enabled(self.pick.is_none(), egui::Button::new(tl!("Browse local plug-ins…"))).clicked() {
            self.action = Some(Action::Browse);
        }
        if let Some(e) = &self.error {
            ui.label(e.as_str());
        }
        let Some(offer) = self.package.as_ref().map(Package::offer).or_else(|| self.enabled.as_ref().map(Enabled::offer)) else { return };
        let card = &offer.card;
        let [a, b, c] = offer.status.version;
        ui.strong(format!("{} · {} {a}.{b}.{c}", card.title, offer.status.id));
        ui.label(offer.status.digest.as_str());
        ui.label(tl!("Read this graphic for a private preview. Apply can change only text and layer visibility on this clip, once."));
        ui.add_enabled_ui(self.enabled.is_none(), |ui| {
            ui.label(format!("{} ({})", card.headline.label, card.headline.id));
            for slot in self.target.text() {
                ui.radio_value(&mut self.text, slot.id.clone(), slot.label.as_str());
            }
            ui.label(format!("{} ({})", card.badge.label, card.badge.id));
            for slot in self.target.visibility() {
                ui.radio_value(&mut self.badge, slot.id.clone(), slot.label.as_str());
            }
        });
        if let Some(values) = &mut self.values {
            if let Some(enabled) = &self.enabled {
                let original = enabled.original();
                let headline = &original.headline;
                let visibility = if original.badge { tl!("visible") } else { tl!("hidden") };
                ui.label(tlf!("Current text “{headline}” · badge {visibility}"));
            }
            let label = ui.label(format!("{} · {} / {} B", card.headline.label, values.headline.len(), card.headline.max_bytes));
            let text = ui.add(egui::TextEdit::singleline(&mut values.headline)).labelled_by(label.id);
            let badge = ui.checkbox(&mut values.badge, card.badge.label.as_str());
            if text.changed() || badge.changed() {
                self.image = None;
                self.error = None;
            }
            if ui.button(tl!("Use package defaults")).clicked() {
                *values = card.defaults();
                self.image = None;
                self.error = None;
            }
            if ui.button(tl!("Preview graphic")).clicked() {
                self.action = Some(Action::Preview);
            }
            if let Some(image) = &self.image {
                ui.label(tl!("Graphic at playhead · before clip effects and compositing"));
                ui.add(egui::Image::from_texture(image).max_size(egui::vec2(448.0, 220.0)).alt_text(tl!("Proposed graphic")));
            }
        } else if ui.add_enabled(!self.text.is_empty() && !self.badge.is_empty(), egui::Button::new(tl!("Enable for this graphic"))).clicked() {
            self.action = Some(Action::Enable);
        }
    }

    fn update(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<(), String> {
        // Only an explicit new choice may retarget. Never transfer a pending
        // picker response, proposed edit or grant to another graphic.
        if matches!(self.action, Some(Action::Browse | Action::File)) && !app.synthetic_pass {
            let action = self.action.take();
            self.clear();
            app.session.clear_plugin_review();
            self.target = Target::capture(&app.session)?;
            self.action = action;
        } else if let Some(enabled) = &self.enabled {
            enabled.check(&app.session)?;
        } else {
            self.target.check(&app.session)?;
        }
        if let Some(entry) = super::plugin_library::Ticket::take(&mut self.browser) {
            self.clear();
            self.package = Some(Package::from_entry(&mut app.session, &entry)?);
            ctx.request_repaint();
        }
        if let Some(rx) = &self.pick {
            let result = match rx.try_recv() {
                Ok(v) => v,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => Picked::Cancelled,
            };
            self.pick = None;
            ctx.request_repaint();
            match result {
                Picked::Paths(paths) if paths.len() == 1 => self.package = Some(Package::load(&mut app.session, &paths[0])?),
                Picked::Cancelled => {}
                Picked::Failed(e) | Picked::Unavailable(e) => return Err(e),
                _ => return Err(tl!("Choose one local card package.").into()),
            }
        }
        let Some(action) = self.action.take() else { return Ok(()) };
        if app.synthetic_pass {
            return Err(tl!("Review the card in the editor window.").into());
        }
        self.error = None;
        ctx.request_repaint();
        match action {
            Action::Browse => {
                self.browser = Some(super::plugin_library::Ticket::open(app, filmcraft_engine::library::Route::Card));
            }
            Action::File => {
                let (tx, rx) = channel();
                let request = PickRequest::open("plugin.card").title(tl!("Choose card package")).filter(tl!("Craft plug-in"), &["craftplugin"]);
                let wake = ctx.clone();
                app.pick(request, move |_, picked| {
                    let _ = tx.send(picked);
                    wake.request_repaint();
                })?;
                self.pick = Some(rx);
            }
            Action::Enable => {
                if let Some(package) = self.package.take() {
                    let enabled = package.enable(&app.session, &self.target, &self.text, &self.badge)?;
                    self.values = Some(enabled.original().clone());
                    self.enabled = Some(enabled);
                }
            }
            Action::Preview => {
                self.image = None;
                if let (Some(enabled), Some(values)) = (&mut self.enabled, &self.values) {
                    let frame = enabled.preview(&app.session, values)?;
                    let image = egui::ColorImage::from_rgba_unmultiplied(frame.size, &frame.rgba);
                    self.image = Some(ctx.load_texture("template-preview", image, egui::TextureOptions::LINEAR));
                }
            }
        }
        Ok(())
    }

    fn ready(&self) -> bool {
        self.action.is_none() && self.image.is_some() && self.error.is_none()
    }
}

impl StackDialog for CardDialog {
    type Result = (Enabled, Values);
    fn id(&self) -> DialogId {
        dialog_id("plugin.card")
    }
    fn key(&self) -> Option<&str> {
        Some("plugin.card")
    }
    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<Self::Result>> {
        let synthetic = craft::ui::runtime::windows::WindowHost::of(ui.ctx()).injected_pass();
        if synthetic {
            ui.disable();
        }
        let mut ready = self.ready();
        let can_apply = ready;
        let result = FormDialog::new(tl!("Fill Template"), Bind::bound(&mut ready))
            .alt_resets(false)
            .ok_label(tl!("Apply"))
            .ok_enabled(can_apply)
            .ok_reason(tl!("Preview the changed graphic first."))
            .show(ui, |ui, _, value| {
                egui::ScrollArea::vertical().max_height(540.0).show(ui, |ui| self.body(ui));
                *value = self.ready();
                *value
            });
        if synthetic {
            self.action = None;
            return None;
        }
        if result.accepted.is_some() && self.ready() {
            return self.enabled.take().zip(self.values.take()).map(DialogResult::Ok);
        }
        result.closed.map(|_| DialogResult::Cancel)
    }
}

pub fn pump(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    if let Some(result) = host.with(|h| h.take::<CardDialog>()) {
        if let DialogResult::Ok((enabled, values)) = result {
            app.ui.status = if app.synthetic_pass {
                tl!("Apply the graphic in the editor window.").to_owned()
            } else {
                match enabled.apply(&mut app.session, &values) {
                    Ok(()) => tl!("Template updated. Undo restores both properties.").to_owned(),
                    Err(e) => e,
                }
            };
        }
        app.session.clear_plugin_review();
        ctx.request_repaint();
        return;
    }
    host.with(|h| {
        if let Some(dialog) = h.get_mut::<CardDialog>()
            && let Err(error) = dialog.update(app, ctx)
        {
            dialog.clear();
            app.session.clear_plugin_review();
            if dialog.error.as_ref() != Some(&error) {
                dialog.error = Some(error);
                ctx.request_repaint();
            }
        }
    });
}

pub(super) fn dismiss(ctx: &egui::Context) {
    super::dialogs::host(ctx).with(|host| {
        host.cancel_by_id(ctx, dialog_id("plugin.card"));
        let _ = host.take::<CardDialog>();
    });
}
