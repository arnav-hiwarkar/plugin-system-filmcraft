//! Preset choices belong to one enabled Grade dialog. A native picker answer
//! supplies a path only. The SDK asks separately before reading or publishing.
use crate::FilmcraftApp;
use craft::host::{PickRequest, Picked};
use filmcraft_engine::grade_plugin::{Enabled, PresetFiles, PresetPicker, preset_files};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Review {
    files: PresetFiles,
    request: Option<PresetPicker>,
    pending: Option<(PresetPicker, Receiver<Picked>)>,
}

impl Review {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, enabled: &Enabled, values: &mut [f32]) -> bool {
        let response = preset_files!(ui, &mut self.files, &enabled.package().status, enabled.controls(), values);
        if let Some(picker) = response.picker {
            self.request = Some(picker);
            ui.ctx().request_repaint();
        }
        response.changed
    }

    pub(super) fn pending(&self) -> bool {
        self.files.pending() || self.request.is_some() || self.pending.is_some()
    }

    pub(super) fn retire(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) {
        // An answered picker has already vacated the shared slot. Another
        // command may have taken it before this dialog's next pump.
        if let Some((_, rx)) = &self.pending
            && matches!(rx.try_recv(), Err(TryRecvError::Empty))
        {
            app.forget_plugin_pick(ctx);
        }
        *self = Self::default();
    }

    pub(super) fn pump(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context) {
        if app.synthetic_pass || app.control_input_only {
            return;
        }
        if let Some((picker, rx)) = self.pending.take() {
            match rx.try_recv() {
                Err(TryRecvError::Empty) if picker.live() => {
                    // A retry cannot replace an outstanding native request.
                    self.pending = Some((picker, rx));
                    self.request = None;
                    return;
                }
                Err(TryRecvError::Empty) => app.forget_plugin_pick(ctx),
                Err(TryRecvError::Disconnected) => self.answer(picker, Picked::Cancelled),
                Ok(answer) => self.answer(picker, answer),
            }
            ctx.request_repaint();
        }
        let Some(picker) = self.request.take().filter(PresetPicker::live) else { return };
        let request = if picker.saving() {
            PickRequest::save("plugin.grade.preset")
                .title(tl!("Choose new grade preset"))
                .file_name("preset.json".to_owned())
                .suggested_extension("json")
                .save_as(true)
        } else {
            PickRequest::open("plugin.grade.preset").title(tl!("Choose grade preset"))
        }
        .filter(tl!("Grade preset"), &["json"]);
        let (tx, rx) = channel();
        let wake = ctx.clone();
        match app.pick(request, move |_, picked| {
            let _ = tx.send(picked);
            wake.request_repaint();
        }) {
            Ok(_) => self.pending = Some((picker, rx)),
            Err(error) => self.answer(picker, Picked::Failed(error)),
        }
        ctx.request_repaint();
    }

    fn answer(&mut self, picker: PresetPicker, answer: Picked) {
        if !picker.live() {
            return;
        }
        let result = match answer {
            Picked::Saved { path, .. } if picker.saving() => self.files.selected(picker, &path),
            Picked::Paths(paths) if !picker.saving() && paths.len() == 1 => self.files.selected(picker, &paths[0]),
            Picked::Cancelled => return self.files.reset(),
            Picked::Failed(error) | Picked::Unavailable(error) => Err(error),
            _ => Err(tl!("Choose one local JSON preset.").into()),
        };
        if let Err(error) = result {
            self.files.reset();
            self.files.report(error);
        }
    }
}
