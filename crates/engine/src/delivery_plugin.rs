use crate::{Session, export_tools, library::Host};
pub use crate::{cue_plugin::Target, plugin_review::Package};
use craft_plugin_review::{
    delivery::{Codec, Delivery, Encoder, Proposal, Route, Signal, Span, Target as Output},
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_export::{ColorSignal, ExportSettings, Exporter, Format, HardwareEncoding, frame_span, validate_range};
use filmcraft_time::{Tick, TimeRange};
use serde_json::json;

pub struct Consent {
    target: Target,
    offer: ToolOffer,
}

pub fn open(s: &mut Session, target: &Target, package: Package<'_>) -> Result<Consent, String> {
    s.clear_plugin_review();
    check(s, target)?;
    let offer = s.open_tool(package)?;
    if !matches!(offer.tool.command, Command::Delivery(_)) {
        s.clear_plugin_review();
        return Err("Choose a delivery settings package.".into());
    }
    Ok(Consent { target: target.clone(), offer })
}

pub fn check(s: &Session, target: &Target) -> Result<(), String> {
    if target != &Target::capture(s)? {
        return Err("Sequence or selection changed. Reopen Delivery Settings.".into());
    }
    Ok(())
}

impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }

    pub fn description(&self) -> String {
        let Command::Delivery(d) = &self.offer.tool.command else { return String::new() };
        let span = match d.range {
            Span::WorkArea {} => "Current work area".to_owned(),
            Span::Trim { start, end } => format!("Source frames [{start}..{end}), end excluded"),
        };
        format!("{} · {:?} · {} × {} · {:?} · {:?}\n{span}", d.name, d.codec, d.width, d.height, d.signal, d.encoder)
    }

    pub fn preview(self, s: &Session) -> Result<Preview, String> {
        let current = Target::capture(s)?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.target)?;
        let ticket = grant.begin(&s.plugin_review, &current)?;
        let Command::Delivery(request) = self.offer.tool.command else { return Err("Choose a delivery package.".into()) };
        let plan = plan(s, &request)?;
        Ok(Preview { grant, ticket, plan, identity: format!("{} · {}", self.offer.status.id, self.offer.status.digest) })
    }
}

pub struct Preview {
    grant: ToolGrant<Target>,
    ticket: Ticket,
    plan: Plan,
    identity: String,
}

#[derive(PartialEq)]
struct Plan {
    proposal: Proposal,
    hardware: Option<&'static str>,
    start: f64,
    end: f64,
    fps: (i64, i64),
}

pub struct Edit {
    pub settings: ExportSettings,
    pub start: f64,
    pub end: f64,
}

impl Preview {
    pub fn summary(&self) -> String {
        let p = &self.plan.proposal;
        let d = &p.request;
        let route = match p.route {
            Route::BuiltIn => "Software",
            Route::FilmAuto => "Auto (software fallback allowed)",
            Route::FilmHevc => "Hardware only",
            Route::VideoToolbox => "Unsupported",
        };
        format!(
            "{}\n{} · MP4 {:?} · {} × {} · {}/{} fps · {:?}\n{:?} → {route} · probe: {}\nFrames [{}..{}) · {} frames · zero-based, end excluded",
            self.identity,
            d.name,
            d.codec,
            d.width,
            d.height,
            self.plan.fps.0,
            self.plan.fps.1,
            d.signal,
            d.encoder,
            self.plan.hardware.unwrap_or("software"),
            p.frames.start,
            p.frames.end,
            p.frames.len()
        )
    }

    pub fn finish(self, s: &Session) -> Result<Edit, String> {
        let current = Target::capture(s)?;
        self.grant.check(&s.plugin_review, &current)?;
        let d = &self.plan.proposal.request;
        if self.plan != plan(s, d)? {
            return Err("The encoder or range changed. Preview again.".into());
        }
        let settings = settings(d, self.plan.proposal.route)?;
        self.grant.finish(&s.plugin_review, &current, &self.ticket)?;
        Ok(Edit { settings, start: self.plan.start, end: self.plan.end })
    }
}

fn settings(d: &Delivery, route: Route) -> Result<ExportSettings, String> {
    let (format, hardware_encoding) = match (d.codec, route) {
        (Codec::H264, Route::BuiltIn) => (Format::H264, HardwareEncoding::Off),
        (Codec::H264, Route::FilmAuto) => (Format::H264, HardwareEncoding::Auto),
        (Codec::Hevc, Route::FilmHevc) => (Format::Hevc, HardwareEncoding::Auto),
        _ => return Err("Unsupported FilmCraft encoder.".into()),
    };
    Ok(ExportSettings { format, hardware_encoding, frame_size: Some((d.width, d.height)), ..Default::default() })
}

fn plan(s: &Session, d: &Delivery) -> Result<Plan, String> {
    d.validate()?;
    let seq = s.state.active_sequence.ok_or("Open a sequence.")?;
    let q = s.active_sequence().ok_or("Open a sequence.")?;
    q.check_bounds().map_err(|e| e.to_string())?;
    let rate = q.settings.frame_rate;
    let end = q.export_end(Tick::ZERO);
    let whole = TimeRange::from_bounds(Tick::ZERO, end);
    validate_range(whole).map_err(|e| e.to_string())?;
    let frames = u32::try_from(frame_span(rate, whole).1).map_err(|_| "Sequence is too long.")?;
    let work_area = if matches!(d.range, Span::WorkArea {}) {
        let area = q.work_area.ok_or("Set a work area first.")?;
        validate_range(area).map_err(|e| e.to_string())?;
        let (a, b) = frame_span(rate, area);
        if area.start != rate.tick_of(a) || area.end() != rate.tick_of(b) || area.end() > end {
            return Err("Use a frame-aligned work area within the sequence.".into());
        }
        let start = u32::try_from(a).map_err(|_| "Invalid start.")?;
        let end = u32::try_from(b).map_err(|_| "Invalid end.")?;
        Some(start..end)
    } else {
        None
    };
    let signal = match q.settings.color.working {
        filmcraft_color::WorkingSpace::Rec2100Pq => Signal::Rec2100Pq,
        filmcraft_color::WorkingSpace::Rec2100Hlg => Signal::Rec2100Hlg,
        _ => Signal::Rec709,
    };
    let mut target = Output { host: Host::FilmCraft, frames, work_area, signal, hardware_available: d.encoder != Encoder::Software };
    let candidate = d.propose(&target)?;
    let start = rate.tick_of(i64::from(candidate.frames.start));
    let stop = rate.tick_of(i64::from(candidate.frames.end));
    let (a, b) = (start.seconds(), stop.seconds());
    if stop > end || b > 86400.0 || b - a < 0.001 {
        return Err("Choose complete frames inside the native custom range.".into());
    }
    let params = json!({"range":"custom","startSeconds":a,"endSeconds":b});
    let (range, _) = export_tools::range_param(s, &s.project, seq, params.get("range"), &params, "export.queue.add").map_err(|e| e.to_string())?;
    if !range.is_some_and(|r| r.start == start && r.end() == stop) {
        return Err("The native range cannot reproduce those exact frame boundaries.".into());
    }
    let probe = |route| {
        let st = settings(d, route)?;
        Exporter::probe_mp4_video(&s.project, seq, &st).map_err(|e| e.to_string())
    };
    let (signal, hardware) = probe(candidate.route)?;
    target.signal = if signal == ColorSignal::PQ {
        Signal::Rec2100Pq
    } else if signal == ColorSignal::HLG {
        Signal::Rec2100Hlg
    } else if signal == ColorSignal::default() {
        Signal::Rec709
    } else {
        return Err("Unsupported native signal.".into());
    };
    target.hardware_available = hardware.is_some();
    let proposal = d.propose(&target)?;
    if (proposal.route == Route::BuiltIn && hardware.is_some()) || (proposal.route != candidate.route && probe(proposal.route)? != (signal, hardware)) {
        return Err("The encoder cannot honor the requested policy.".into());
    }
    Ok(Plan { proposal, hardware, start: a, end: b, fps: (rate.num, rate.den) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_plugin_review::{library::Catalog, tool::Tool};

    fn example() -> (Session, Delivery) {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let request = Delivery {
            name: "Review".into(),
            width: 320,
            height: 180,
            codec: Codec::H264,
            signal: Signal::Rec709,
            encoder: Encoder::Software,
            range: Span::Trim { start: 1, end: 4 },
        };
        (s, request)
    }

    #[test]
    fn picker_and_library_review_only_edit_settings() {
        let (mut s, d) = example();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("delivery.craftplugin");
        let tool = Tool {
            schema: "craft.tool.1".into(),
            id: "studio.example.delivery-test".into(),
            version: [1, 0, 0],
            title: "Delivery".into(),
            command: Command::Delivery(d),
        };
        std::fs::write(&path, tool.pack().unwrap()).unwrap();
        let target = Target::capture(&s).unwrap();
        let entry = Catalog::scan(dir.path(), || false).unwrap().entries.pop().unwrap();
        assert_eq!(entry.target(Host::FilmCraft).unwrap().route, crate::library::Route::Delivery);
        let old = open(&mut s, &target, Package::File(&path)).unwrap().preview(&s).unwrap();
        s.clear_plugin_review();
        assert!(old.finish(&s).is_err());
        let p = open(&mut s, &target, Package::Library(&entry)).unwrap().preview(&s).unwrap();
        assert!(p.summary().contains("[1..4)"));
        let edit = p.finish(&s).unwrap();
        assert_eq!(edit.settings.hardware_encoding, HardwareEncoding::Off);
        assert_eq!(edit.settings.frame_size, Some((320, 180)));
        assert_eq!(edit.settings.extension(), "mp4");
        assert!(edit.settings.path.is_empty() && edit.settings.output_file.is_none() && edit.settings.sink.is_none());
        let rate = s.active_sequence().unwrap().settings.frame_rate;
        assert_eq!((edit.start, edit.end), (rate.tick_of(1).seconds(), rate.tick_of(4).seconds()));
        assert!(s.export_queue.items.is_empty() && s.jobs.is_empty());
        let stale = open(&mut s, &target, Package::File(&path)).unwrap().preview(&s).unwrap();
        s.execute("file.newSequence", json!({"name":"Other"})).unwrap();
        assert!(stale.finish(&s).is_err());
    }

    #[test]
    fn refuses_fallback_signal_changes_and_clamping() {
        let (mut s, mut d) = example();
        d.encoder = Encoder::RequireHardware;
        assert!(plan(&s, &d).is_err());
        d.encoder = Encoder::Software;
        d.codec = Codec::Hevc;
        assert!(plan(&s, &d).is_err());
        d.codec = Codec::H264;
        d.range = Span::Trim { start: u32::MAX - 1, end: u32::MAX };
        assert!(plan(&s, &d).is_err());
        d.range = Span::WorkArea {};
        let seq = s.state.active_sequence.unwrap();
        let rate = s.active_sequence().unwrap().settings.frame_rate;
        let q = std::sync::Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap();
        q.work_area = None;
        assert!(plan(&s, &d).is_err());
        std::sync::Arc::make_mut(&mut s.project).sequence_mut(seq).unwrap().work_area = Some(TimeRange::from_bounds(rate.tick_of(2), rate.tick_of(5)));
        assert_eq!(plan(&s, &d).unwrap().proposal.frames, 2..5);
        s.execute("sequence.settings", json!({"workingSpace":"rec2100-pq"})).unwrap();
        assert!(plan(&s, &d).is_err());
    }
}
