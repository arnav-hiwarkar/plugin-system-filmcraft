pub use crate::plugin_review::Package;
use crate::{Session, cue_plugin::Target as SequenceTarget, plugin_review::PackageSource};
use craft_field::pattern::{Motion, Prepared};
pub use craft_plugin_review::PreviewTask;
use craft_plugin_review::tool::{Command, Ticket, ToolGrant, ToolOffer};
use filmcraft_media::{
    Generator,
    generators::{GeneratorSource, loop_duration},
};
use filmcraft_project::{BinId, ItemId, Label, Project};
use filmcraft_time::FrameRate;
use std::sync::atomic::Ordering;

const STALE: &str = "The sequence, bin or package changed. Review the loop again.";

#[derive(Clone, PartialEq)]
pub struct Target {
    sequence: SequenceTarget,
    bin: BinId,
    bin_name: String,
    canvas: [u32; 2],
    rate: FrameRate,
    par: (u32, u32),
}

impl Target {
    pub fn capture(s: &Session, bin: BinId) -> Result<Self, String> {
        let sequence = SequenceTarget::capture(s)?;
        let q = s.active_sequence().ok_or(STALE)?;
        q.settings.validate()?;
        if !q.video_tracks.iter().any(|track| !track.locked) {
            return Err("Open a sequence with an unlocked video track.".into());
        }
        let settings = &q.settings;
        let canvas = [settings.width, settings.height];
        loop_duration(canvas, settings.frame_rate, 2)?;
        let bin_name = s.project.root.find_bin(bin).ok_or(STALE)?.name.clone();
        Ok(Self { sequence, bin, bin_name, canvas, rate: settings.frame_rate, par: settings.par })
    }

    pub fn label(&self) -> String {
        let [w, h] = self.canvas;
        format!("{} · {w} × {h} · {}/{} fps\nBin {} · #{}", self.sequence.name(), self.rate.num, self.rate.den, self.bin_name, self.bin.0)
    }

    pub fn check(&self, s: &Session, bin: BinId) -> Result<(), String> {
        if self != &Self::capture(s, bin)? {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn open(&self, s: &mut Session, package: Package<'_>) -> Result<Consent, String> {
        s.clear_plugin_review();
        self.check(s, self.bin)?;
        let source = match &package {
            Package::File(path) => PackageSource::File(path.to_path_buf()),
            Package::Library(entry) => {
                if entry.target(crate::library::Host::FilmCraft)?.route != crate::library::Route::Generator {
                    return Err("Choose a loop package.".into());
                }
                PackageSource::Library(Box::new((**entry).clone()))
            }
        };
        let offer = s.open_tool(package)?;
        let result = (|| {
            let Command::TileMotion(motion) = &offer.tool.command else { return Err("Choose a loop package.".into()) };
            motion.validate()?;
            loop_duration(self.canvas, self.rate, motion.frames)?;
            Ok(Consent { target: self.clone(), source, motion: motion.clone(), offer })
        })();
        result.inspect_err(|_| s.clear_plugin_review())
    }
}

pub struct Consent {
    target: Target,
    source: PackageSource,
    motion: Motion,
    offer: ToolOffer,
}

impl Consent {
    pub fn package(&self) -> &ToolOffer {
        &self.offer
    }
    pub fn motion(&self) -> &Motion {
        &self.motion
    }
    fn verify(&self) -> Result<(), String> {
        let actual = self.source.current()?;
        let expected = &self.offer.status;
        if actual.id != expected.id || actual.version != expected.version || actual.digest != expected.digest {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub fn preview(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Preview>, String> {
        self.target.check(s, self.target.bin)?;
        self.verify()?;
        let grant = s.plugin_review.enable_tool(&self.offer, self.target.clone())?;
        self.render(s, grant, None, 0, wake)
    }

    fn render(
        self,
        s: &Session,
        grant: ToolGrant<Target>,
        prepared: Option<Prepared>,
        frame: u16,
        wake: impl FnOnce() + Send + 'static,
    ) -> Result<PreviewTask<Preview>, String> {
        if frame >= self.motion.frames {
            return Err("Choose a frame within the loop.".into());
        }
        let ticket = grant.begin(&s.plugin_review, &self.target)?;
        let digest = self.offer.status.digest.clone();
        PreviewTask::start_reviewed(
            &digest,
            move |interrupt| {
                let stop = || interrupt.load(Ordering::Acquire) || ticket.is_cancelled();
                let prepared = match prepared {
                    Some(p) => p,
                    None => self.motion.prepare(stop)?,
                };
                let canvas = self.target.canvas;
                let longest = canvas[0].max(canvas[1]).max(384);
                let size = canvas.map(|n| ((n * 384 + longest / 2) / longest).max(1));
                let mut rgba = vec![0; (size[0] * size[1] * 4) as usize];
                prepared.render_rgba8(u64::from(frame), canvas, size, &mut rgba, stop)?;
                if stop() {
                    return Err("Loop preview cancelled.".into());
                }
                Ok(Preview { consent: self, grant, ticket, prepared, frame, size: size.map(|n| n as usize), rgba })
            },
            wake,
        )
    }
}

pub struct Preview {
    consent: Consent,
    grant: ToolGrant<Target>,
    ticket: Ticket,
    prepared: Prepared,
    frame: u16,
    size: [usize; 2],
    rgba: Vec<u8>,
}

impl Preview {
    pub fn sample(&self) -> ([usize; 2], &[u8]) {
        (self.size, &self.rgba)
    }
    pub fn frame(&self) -> u16 {
        self.frame
    }
    pub fn check(&self, s: &Session, bin: BinId) -> Result<(), String> {
        self.consent.target.check(s, bin)?;
        self.grant.check(&s.plugin_review, &self.consent.target)
    }
    pub fn seek(self, s: &Session, frame: u16, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Self>, String> {
        self.check(s, self.consent.target.bin)?;
        self.consent.verify()?;
        self.consent.render(s, self.grant, Some(self.prepared), frame, wake)
    }
    pub fn apply(self, s: &mut Session, bin: BinId) -> Result<ItemId, String> {
        self.check(s, bin)?;
        self.consent.verify()?;
        let target = self.consent.target;
        self.grant.finish(&s.plugin_review, &target, &self.ticket)?;
        if s.project.next_id >= Project::MAX_NEXT_ID || s.project.next_id <= s.project.max_id() {
            return Err("Invalid project item counter.".into());
        }
        let duration = loop_duration(target.canvas, target.rate, self.consent.motion.frames)?;
        let [w, h] = target.canvas;
        let src = GeneratorSource::new(Generator::TileMotion(Box::new(self.consent.motion)), w, h, target.rate, duration);
        let name = self.consent.offer.tool.title;
        let pool = s.media.clone();
        s.edit("Generate Loop", |project, state| {
            let id = crate::demo::add_generator(project, &pool, src, &name, Label::Iris, Some(bin));
            if let Some(video) = project.item_mut(id).and_then(|i| i.as_media_mut()).and_then(|m| m.info.video.as_mut()) {
                video.par = target.par;
            }
            state.project_selection = vec![id];
            Ok(id)
        })
        .map_err(|e| e.to_string())
    }
}
