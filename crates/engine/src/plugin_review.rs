use crate::{PluginReviewStatus, Session};

impl Session {
    pub fn import_plugin_for_review(&mut self, bytes: &[u8]) -> Result<PluginReviewStatus, String> {
        self.clear_plugin_review();
        self.plugin_review.import(bytes)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn import_library_entry(&mut self, entry: &crate::library::Entry, route: crate::library::Route) -> Result<PluginReviewStatus, String> {
        use crate::library::{Host, Route};
        self.clear_plugin_review();
        let target = entry.target(Host::FilmCraft)?;
        if !matches!(route, Route::Clip | Route::Dialogue | Route::Card | Route::Inspection | Route::Tool) || !route.accepts(target.route) {
            return Err("Choose a package for this review.".into());
        }
        if let Some(reason) = &target.refusal {
            return Err(reason.clone());
        }
        entry.open(&mut self.plugin_review)
    }

    pub fn compare_plugin_receipt(&mut self, line: &str) -> Result<PluginReviewStatus, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.repair_window = None;
        }
        self.plugin_review.compare(line)
    }

    pub fn plugin_review_status(&self) -> Option<PluginReviewStatus> {
        self.plugin_review.status()
    }

    pub fn clear_plugin_review(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.repair_window = None;
        }
        self.plugin_review.clear();
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn valid_saved_identity(id: &str, digest: &str) -> bool {
    id.len() <= 64
        && id.contains('.')
        && id.bytes().all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_'))
        && id.split('.').all(|part| part.starts_with(|c: char| c.is_ascii_alphanumeric()) && part.ends_with(|c: char| c.is_ascii_alphanumeric()))
        && digest.len() == 64
        && digest.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(not(target_arch = "wasm32"))]
pub enum Package<'a> {
    File(&'a std::path::Path),
    Library(&'a crate::library::Entry),
}

#[cfg(not(target_arch = "wasm32"))]
impl Session {
    pub(crate) fn open_tool(&mut self, package: Package<'_>) -> Result<craft_plugin_review::tool::ToolOffer, String> {
        self.clear_plugin_review();
        match package {
            Package::File(path) => {
                if !path.is_file() {
                    return Err("Choose a local plug-in file.".into());
                }
                self.plugin_review.import_file(path)?;
            }
            Package::Library(entry) => {
                self.import_library_entry(entry, crate::library::Route::Tool)?;
            }
        }
        self.plugin_review.tool_offer(crate::library::Host::FilmCraft).inspect_err(|_| self.clear_plugin_review())
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum PackageSource {
    File(std::path::PathBuf),
    Library(Box<crate::library::Entry>),
}

#[cfg(not(target_arch = "wasm32"))]
impl PackageSource {
    pub(crate) fn current(&self) -> Result<PluginReviewStatus, String> {
        let mut review = craft_plugin_review::Review::default();
        match self {
            Self::File(path) => review.import_file(path),
            Self::Library(entry) => entry.open(&mut review),
        }
    }
}
