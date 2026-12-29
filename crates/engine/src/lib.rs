//! Frontend-agnostic application runtime on top of the processing crates.
//!
//! Owns what an interactive RAW editor needs beyond algorithms: render and
//! export workers with preview scheduling, preview caches, undo-aware edit
//! sessions, recipe sidecars and noticing their changes, smart previews, settings, installed plugins, and
//! the catalog thumbnail worker.
//!
//! Nothing here depends on a UI toolkit. Frontends are woken through a plain
//! callback ([`WakeFn`]), receive plain pixel buffers, inject their own wgpu
//! device, and pass configuration directories in explicitly. This crate does
//! not wrap or re-export the lower crates; depend on them directly.

pub mod albums;
pub mod auto_tone;
pub mod autosave;
pub mod batch_export;
pub mod camera_look;
pub mod camera_look_cache;
pub mod camera_profiles;
pub mod catalog;
pub mod coordinator;
pub mod copy_paste;
pub mod diagnostics;
pub mod disk_edit;
pub mod document;
pub mod export_choices;
pub mod export_metadata;
pub mod export_options;
pub mod export_presets;
pub mod export_processor;
mod gain_map_export;
pub mod headroom_overlay;
pub mod index;
pub mod library_file;
pub mod luts;
pub mod mask_inference;
pub mod merge_photos;
pub mod models;
pub mod named_files;
pub mod noise_cache;
pub mod open_document;
pub mod persistence;
mod photo_cache;
pub mod pipeline;
pub mod plugins;
pub mod presets;
pub mod preview;
pub mod preview_cache;
pub mod publish;
pub mod settings;
pub mod sidecar_watcher;
pub mod smart_collections;
pub mod smart_previews;
mod staging;
pub mod style_skills;
pub mod tabs;
pub mod tools;
pub mod view;
pub mod wake;

pub use wake::WakeFn;
