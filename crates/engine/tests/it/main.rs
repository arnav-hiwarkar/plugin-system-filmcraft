//! Integration tests of `filmcraft-engine` through its public `Session` API (one binary, rule 30).

#[cfg(not(target_arch = "wasm32"))]
mod audio_chain;
#[cfg(not(target_arch = "wasm32"))]
mod card_plugin;
mod marker_search;
mod plugin_review;
mod subclip_transcript;
mod transcribe_options;
