use crate::{PluginReviewStatus, Session};

impl Session {
    pub fn import_plugin_for_review(&mut self, bytes: &[u8]) -> Result<PluginReviewStatus, String> {
        self.plugin_review.import(bytes)
    }

    pub fn compare_plugin_review_receipt(&mut self, line: &str) -> Result<PluginReviewStatus, String> {
        self.plugin_review.compare(line)
    }

    pub fn plugin_review_status(&self) -> Option<PluginReviewStatus> {
        self.plugin_review.status()
    }

    pub fn clear_plugin_review(&mut self) {
        self.plugin_review.clear();
    }
}
