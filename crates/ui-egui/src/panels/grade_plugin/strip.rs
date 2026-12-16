use egui::{Pos2, Rect, Stroke, pos2, vec2};
use filmcraft_engine::grade_plugin::{Channel, Preview, PulseRange};

pub(super) fn show(ui: &mut egui::Ui, preview: &Preview, selected: &mut Channel, range: PulseRange, frame: &mut i64, neighbors: bool) -> bool {
    let Some(curve) = preview.curve() else { return false };
    if curve.tracks().nth(1).is_some() {
        ui.horizontal_wrapped(|ui| {
            for (channel, _) in curve.tracks() {
                ui.selectable_value(selected, channel, crate::i18n::t(channel.label()));
            }
        });
    }
    let Some((channel, values)) = curve.tracks().find(|(channel, _)| *channel == *selected) else { return false };
    let Some(&first) = values.first() else { return false };
    let label = crate::i18n::t(channel.label());
    let unit = match channel {
        Channel::Exposure => " EV",
        Channel::Saturation => "%",
        _ => "",
    };
    let neutral = channel.neutral();
    let (low, high) = values.iter().fold((first, first), |(low, high), &v| (low.min(v), high.max(v)));
    let peak = (high - neutral).abs().max((low - neutral).abs()).max(0.01);
    let boundaries = curve.boundaries.len();
    ui.label(tlf!("Bars show proposed {label} · {low} to {high}{unit}", label, low = format!("{low:.2}"), high = format!("{high:.2}"), unit));
    ui.label(tlf!("Line shows measured brightness · −12 to 0 EV · {boundaries} detected cuts", boundaries));

    let slider = ui.add(egui::Slider::new(frame, range.first..=range.last).text(tl!("Review sequence frame")));
    let (rect, strip) = ui.allocate_exact_size(vec2(ui.available_width().clamp(1.0, 448.0), 108.0), egui::Sense::CLICK | egui::Sense::DRAG);
    let step = rect.width() / values.len() as f32;
    let index_at = |pos: Pos2| (((pos.x - rect.left()) / step) as usize).min(values.len() - 1);
    if (strip.clicked() || strip.dragged_by(egui::PointerButton::Primary) || strip.drag_stopped_by(egui::PointerButton::Primary))
        && let Some(pos) = strip.interact_pointer_pos()
    {
        *frame = range.first + index_at(pos) as i64;
        slider.request_focus();
    }
    let index = (*frame - range.first).clamp(0, values.len() as i64 - 1) as usize;
    let (shot, shot_range) = range.shot_at(*frame, curve);
    let (shot_start, shot_last) = shot_range.into_inner();
    let shot_first = (shot_start - range.first) as usize;
    let shot_end = (shot_last - range.first) as usize + 1;
    let cursor = rect.left() + step * (index as f32 + 0.5);
    let ink = ui.visuals().text_color();
    let accent = ui.visuals().selection.stroke.color;
    let painter = ui.painter_at(rect);
    let x_at = |edge: usize| rect.left() + step * edge as f32;
    let shot_rect = Rect::from_x_y_ranges(x_at(shot_first)..=x_at(shot_end), rect.top()..=rect.bottom());
    painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
    painter.rect_filled(shot_rect, 0.0, ui.visuals().faint_bg_color);
    let divider = rect.top() + 39.0;
    let base = divider + 34.0;
    painter.hline(rect.x_range(), divider, Stroke::new(1.0, ink.gamma_multiply(0.55)));
    painter.hline(rect.x_range(), base, Stroke::new(1.0, ink.gamma_multiply(0.55)));

    let mut last = None;
    for (i, &value) in values.iter().enumerate() {
        let x = x_at(i) + step * 0.5;
        let end = base - 29.0 * (value - neutral) / peak;
        painter.vline(x, base.min(end)..=base.max(end), Stroke::new(step.clamp(1.0, 3.0), accent));
        if let Some(ev) = preview.input_exposure(i) {
            let point = pos2(x, rect.top() + 3.0 + (-ev / 12.0).clamp(0.0, 1.0) * 32.0);
            if let Some(previous) = last.filter(|_| curve.boundaries.binary_search(&i).is_err()) {
                painter.line_segment([previous, point], Stroke::new(1.5, ink));
            } else {
                painter.circle_filled(point, 1.5, ink);
            }
            last = Some(point);
        }
    }
    for &boundary in &curve.boundaries {
        painter.vline(x_at(boundary), rect.y_range(), Stroke::new(1.0, ink.gamma_multiply(0.65)));
    }
    painter.vline(cursor, rect.y_range(), Stroke::new(3.0, ui.visuals().extreme_bg_color));
    painter.vline(cursor, rect.y_range(), Stroke::new(1.0, ink));

    let describe = |i| frame_value(range.first + i as i64, label, values[i], unit, preview.input_exposure(i));
    let summary = describe(index);
    strip.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &summary));
    if let Some(pos) = strip.hover_pos() {
        let hovered = index_at(pos);
        let mut text = describe(hovered);
        if let Some(meter) = curve.meter_summary(hovered) {
            text.push('\n');
            text.push_str(&meter);
        }
        strip.on_hover_text(text);
    }
    ui.label(summary);
    let shot_number = shot + 1;
    ui.label(tlf!("Shot {shot_number} · frames {shot_start}–{shot_last}", shot_number, shot_start, shot_last));
    if let Some(summary) = curve.meter_summary(index) {
        ui.label(summary);
    }
    if neighbors {
        egui::CollapsingHeader::new(tl!("Adjacent frame measurements")).show(ui, |ui| {
            let previous = (index > shot_first).then(|| index - 1);
            let next = (index + 1 < shot_end).then_some(index + 1);
            for (label, neighbor) in [(tl!("Previous frame"), previous), (tl!("Next frame"), next)] {
                ui.label(label);
                if let Some(summary) = neighbor.and_then(|i| curve.meter_summary(i)) {
                    ui.label(summary);
                } else {
                    ui.label(tl!("No adjacent measurement within this shot and trim."));
                }
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(shot_start > range.first, egui::Button::new(tl!("Preview previous shot"))).clicked() {
            *frame = *range.shot_at(shot_start - 1, curve).1.start();
            return true;
        }
        if ui.add_enabled(shot_last < range.last, egui::Button::new(tl!("Preview next shot"))).clicked() {
            *frame = shot_last + 1;
            return true;
        }
        let peak = (shot_first..shot_end).max_by(|&i, &j| (values[i] - neutral).abs().total_cmp(&(values[j] - neutral).abs()));
        if let Some(i) = peak.filter(|&i| (values[i] - neutral).abs() >= 0.0001)
            && ui.button(tlf!("Preview largest {label} change in shot", label)).clicked()
        {
            *frame = range.first + i as i64;
            return true;
        }
        false
    })
    .inner
}

fn frame_value(frame: i64, channel: &str, value: f32, unit: &str, input: Option<f32>) -> String {
    let output = tlf!("Frame {frame} · {channel} {value}{unit}", frame, channel, value = format!("{value:.3}"), unit);
    if let Some(ev) = input { tlf!("{output} · measured {ev} EV", output, ev = format!("{ev:.2}")) } else { output }
}

pub(super) fn edit_range(
    ui: &mut egui::Ui,
    range: PulseRange,
    frame: i64,
    edit: &mut filmcraft_engine::grade_plugin::PulseEdit,
    shot: Option<std::ops::RangeInclusive<i64>>,
    access: filmcraft_engine::grade_plugin::PulseAccess,
) {
    ui.collapsing(tl!("Exposure range and smoothing"), |ui| {
        ui.checkbox(&mut edit.protect, tl!("Protect marked frames from exposure correction"));
        ui.label(if edit.protect {
            tl!("Exposure is neutral inside this range. Fades extend outwards. Other grading tracks keep their full length.")
        } else {
            tl!("Exposure is neutral outside this range. Other grading tracks keep their full length.")
        });
        ui.horizontal_wrapped(|ui| {
            if let Some(shot) = shot
                && ui.button(tl!("Mark current shot")).clicked()
            {
                (edit.first, edit.last) = shot.into_inner();
            }
            if ui.button(tl!("Mark single frame")).clicked() {
                edit.first = frame;
                edit.last = frame;
            }
            if ui.button(tl!("Start here")).clicked() {
                edit.first = frame;
                edit.last = edit.last.max(frame);
            }
            if ui.button(tl!("End here")).clicked() {
                edit.last = frame;
                edit.first = edit.first.min(frame);
            }
            if ui.button(tl!("Reset range and fades")).clicked() {
                edit.first = range.first;
                edit.last = range.last;
                edit.fade = 0;
                edit.radius = 0;
                edit.median_radius = 0;
                edit.comparison_radius = 1;
                edit.protect = false;
            }
        });
        ui.add(egui::Slider::new(&mut edit.first, range.first..=edit.last).text(tl!("First frame")));
        ui.add(egui::Slider::new(&mut edit.last, edit.first..=range.last).text(tl!("Last frame")));
        if access.neighbors {
            ui.add(egui::Slider::new(&mut edit.median_radius, 0..=12).text(tl!("Median radius (frames)")));
            ui.label(tl!("Remove isolated exposure corrections before smoothing. Zero keeps the original corrections."));
            if access.filmstrip {
                ui.add(egui::Slider::new(&mut edit.comparison_radius, 1..=4).text(tl!("Filmstrip frames each way")));
            }
        }
        ui.add(egui::Slider::new(&mut edit.radius, 0..=12).text(tl!("Smooth within shot (radius in frames)")));
        ui.add(egui::Slider::new(&mut edit.fade, 0..=60).text(tl!("Fade at each end (frames)")));
    });
}
