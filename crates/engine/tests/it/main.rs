//! Integration tests of `filmcraft-engine` through its public `Session` API (one binary, rule 30).

#[cfg(not(target_arch = "wasm32"))]
mod audio_chain;
#[cfg(not(target_arch = "wasm32"))]
mod card_plugin;
#[cfg(not(target_arch = "wasm32"))]
mod cue_plugin;
#[cfg(not(target_arch = "wasm32"))]
mod curves_plugin;
#[cfg(not(target_arch = "wasm32"))]
mod inspection_plugin;
#[cfg(not(target_arch = "wasm32"))]
mod loop_plugin;
mod marker_search;
mod plugin_review;
#[cfg(not(target_arch = "wasm32"))]
mod quiet_plugin;
#[cfg(not(target_arch = "wasm32"))]
mod repair_plugin;
mod subclip_transcript;
mod transcribe_options;
#[cfg(not(target_arch = "wasm32"))]
mod wipe_plugin;
