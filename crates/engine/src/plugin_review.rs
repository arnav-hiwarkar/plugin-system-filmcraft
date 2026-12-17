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
        if !matches!(route, Route::Clip | Route::Dialogue | Route::Card | Route::Tool) || target.route != route {
            return Err("Choose a package for this review.".into());
        }
        if let Some(reason) = &target.refusal {
            return Err(reason.clone());
        }
        entry.open(&mut self.plugin_review)
    }

    pub fn compare_plugin_receipt(&mut self, line: &str) -> Result<PluginReviewStatus, String> {
        self.plugin_review.compare(line)
    }

    pub fn plugin_review_status(&self) -> Option<PluginReviewStatus> {
        self.plugin_review.status()
    }

    pub fn clear_plugin_review(&mut self) {
        self.plugin_review.clear();
    }
}
