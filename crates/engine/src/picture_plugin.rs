//! A one-frame desktop export. Only an opaque reviewed preview can be published.
use crate::{Session, plugin_review::Package};
pub use craft_plugin_review::{PreviewTask, picture::Receipt};
use craft_plugin_review::{
    picture::{Frame, Picture, Preview, Profile, Staged},
    tool::{Command, Ticket, ToolGrant, ToolOffer},
};
use filmcraft_project::{ItemId, Project};
use filmcraft_time::Tick;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak, atomic::Ordering},
};
pub(crate) mod destination;
#[cfg(test)]
mod tests;

const STALE: &str = "The sequence, frame, project or media changed. Reopen QOI Snapshot.";

#[derive(Clone)]
pub struct Target {
    document: Arc<()>,
    snapshot: Weak<Project>,
    selection: Arc<()>,
    revision: u64,
    epoch: u64,
    media: u64,
    sequence: ItemId,
    time: Tick,
}
impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.document, &other.document)
            && self.snapshot.ptr_eq(&other.snapshot)
            && Arc::ptr_eq(&self.selection, &other.selection)
            && self.revision == other.revision
            && self.epoch == other.epoch
            && self.media == other.media
            && self.sequence == other.sequence
            && self.time == other.time
    }
}
impl Target {
    pub fn capture(s: &Session) -> Result<Self, String> {
        if s.mcrec.active() || s.mcrec.held() || s.trim_play.active() {
            return Err("Finish recording or trimming first.".into());
        }
        let sequence = s.renderable_sequence(1.0).map_err(|e| e.to_string())?;
        let (w, h) = filmcraft_render::output_size(s.active_sequence().ok_or(STALE)?, 1.0);
        if !(1..=16_777_216).contains(&w.saturating_mul(h)) {
            return Err("Choose a sequence of up to 16,777,216 pixels.".into());
        }
        Ok(Self {
            document: s.project_instance.clone(),
            snapshot: Arc::downgrade(&s.project),
            selection: s.plugin_selection.clone(),
            revision: s.revision,
            epoch: s.plugin_frame_epoch,
            media: s.media.last_change(),
            sequence,
            time: s.playhead(),
        })
    }
    pub fn label(&self) -> String {
        format!("Sequence #{} · playhead {} ticks · revision {}", self.sequence.0, self.time.0, self.revision)
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        if *self != Self::capture(s)? {
            return Err(STALE.into());
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq)]
struct Scope {
    target: Target,
    destination: PathBuf,
    folder: (u64, u64),
    settings: Picture,
}
pub struct Offer {
    target: Target,
    tool: ToolOffer,
    settings: Picture,
}
impl Offer {
    pub fn open(s: &mut Session, target: &Target, path: &Path) -> Result<Self, String> {
        Self::choose(s, target, Package::File(path))
    }

    pub fn from_entry(s: &mut Session, target: &Target, entry: &crate::library::Entry) -> Result<Self, String> {
        Self::choose(s, target, Package::Library(entry))
    }

    fn choose(s: &mut Session, target: &Target, source: Package<'_>) -> Result<Self, String> {
        s.clear_plugin_review();
        target.check(s)?;
        let tool = s.open_tool(source)?;
        let Command::Picture(settings) = &tool.tool.command else {
            return Err("Choose a QOI Snapshot package.".into());
        };
        settings.validate()?;
        if settings.profile != Profile::Srgb {
            return Err("The FilmCraft program frame requires an sRGB package.".into());
        }
        Ok(Self { target: target.clone(), settings: *settings, tool })
    }
    pub fn description(&self) -> String {
        let status = &self.tool.status;
        let [a, b, c] = status.version;
        format!("{} · {} {a}.{b}.{c}\n{}\nsRGB · limit {} bytes", self.tool.tool.title, status.id, status.digest, self.settings.max_bytes)
    }
    pub fn preview(self, s: &Session, path: &Path, wake: impl FnOnce() + Send + 'static) -> Result<PreviewTask<Review>, String> {
        self.target.check(s)?;
        let scope = Scope { target: self.target, destination: destination::chosen(path)?, folder: destination::folder(path)?, settings: self.settings };
        let grant = s.plugin_review.enable_tool(&self.tool, scope.clone())?;
        let ticket = grant.begin(&s.plugin_review, &scope)?;
        let project = s.project.clone();
        let media = s.media.clone();
        let provider = media.full_res_provider(project.clone(), s.services.clone()).own_sources().recording();
        let digest = self.tool.status.digest.clone();
        PreviewTask::start_reviewed(
            &digest,
            move |stop| {
                let cancelled = || stop.load(Ordering::Acquire) || ticket.is_cancelled() || media.last_change() != scope.target.media;
                if cancelled() {
                    return Err(STALE.into());
                }
                let _ = filmcraft_media::pending::take();
                let opts = filmcraft_render::RenderOptions { scale: 1.0, captions: true, ..Default::default() };
                let _linked = grant.cancellation().for_request(stop.clone())?;
                let image = filmcraft_media::cancel::with_cancel(&stop, || {
                    filmcraft_render::optics::checked_frame(&provider, |sources| {
                        filmcraft_render::render_sequence(&project, scope.target.sequence, scope.target.time, opts, sources)
                    })
                })?;
                if filmcraft_media::pending::take() || !provider.offline_used().is_empty() {
                    return Err("Wait for the full-resolution media or relink it first.".into());
                }
                if cancelled() {
                    return Err(STALE.into());
                }
                let rgba = image.to_rgba8();
                let (w, h) = (image.w, image.h);
                drop(image);
                let frame =
                    Frame { width: u32::try_from(w).map_err(|_| STALE)?, height: u32::try_from(h).map_err(|_| STALE)?, profile: Profile::Srgb, rgba: &rgba };
                let preview = scope.settings.preview(frame, &scope.destination, cancelled)?;
                if preview.receipt().destination != scope.destination || destination::folder(&scope.destination)? != scope.folder {
                    return Err("The folder changed.".into());
                }
                Ok(Review { scope, grant, ticket, tool: self.tool, preview })
            },
            wake,
        )
    }
}

pub struct Review {
    scope: Scope,
    grant: ToolGrant<Scope>,
    ticket: Ticket,
    tool: ToolOffer,
    preview: Preview,
}
impl Review {
    pub fn receipt(&self) -> &Receipt {
        self.preview.receipt()
    }
    pub fn thumbnail_size(&self) -> [usize; 2] {
        self.preview.thumbnail().0
    }
    pub fn pixels(&self) -> &[u8] {
        self.preview.thumbnail().1
    }
    pub fn check(&self, s: &Session) -> Result<(), String> {
        self.scope.target.check(s)?;
        self.grant.check(&s.plugin_review, &self.scope)?;
        if self.ticket.is_cancelled() {
            return Err(STALE.into());
        }
        Ok(())
    }
    pub fn publish(self, s: &Session, wake: impl FnOnce() + Send + 'static) -> Result<Publication, String> {
        self.check(s)?;
        let receipt = self.preview.receipt();
        if destination::chosen(&receipt.destination)? != self.scope.destination || destination::folder(&receipt.destination)? != self.scope.folder {
            return Err("Choose the destination again.".into());
        }
        // finish consumes the preview grant and revokes its ticket. Bind the
        // confirmation to this immutable payload and keep its own ticket live.
        self.grant.finish(&s.plugin_review, &self.scope, &self.ticket)?;
        let bound = (self.scope, receipt.sha256.clone());
        let grant = s.plugin_review.enable_tool(&self.tool, bound.clone())?;
        let ticket = grant.begin(&s.plugin_review, &bound)?;
        let media = s.media.clone();
        let generation = bound.0.target.media;
        let cancellation = ticket.cancellation();
        let task = PreviewTask::start_interruptible(
            move |stop| {
                let staged = self.preview.stage(|| stop.load(Ordering::Acquire) || cancellation.is_cancelled() || media.last_change() != generation)?;
                Ok((staged, grant))
            },
            wake,
        )?;
        Ok(Publication { bound, ticket, task })
    }
}

pub struct Publication {
    bound: (Scope, String),
    ticket: Ticket,
    task: PreviewTask<(Staged, ToolGrant<(Scope, String)>)>,
}
impl Publication {
    pub fn cancel(&self) {
        self.ticket.cancellation().cancel()
    }
    pub fn poll(&self, s: &Session) -> Option<Result<Receipt, String>> {
        let scope = &self.bound.0;
        let current = scope.target.check(s);
        if current.is_err() {
            self.cancel();
        }
        // Drain the worker even after cancellation so a completed stage is
        // dropped. Only this session borrow covers the final link operation.
        let result = self.task.poll()?;
        Some(current.and_then(|()| {
            let (staged, grant) = result?;
            // This is the final approval boundary. Recheck the package or
            // suite once after staging. Finishing revokes its own ticket.
            grant.finish(&s.plugin_review, &self.bound, &self.ticket)?;
            if destination::chosen(&scope.destination)? != scope.destination || destination::folder(&scope.destination)? != scope.folder {
                return Err("Choose the destination again.".into());
            }
            if s.media.last_change() != scope.target.media {
                return Err(STALE.into());
            }
            staged.publish()
        }))
    }
}
