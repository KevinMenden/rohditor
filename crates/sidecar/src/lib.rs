//! The **Sidecar** of a photo: the `.rohdit` file beside the RAW with its recipe, rating, color
//! label, pick flag, photo metadata and snapshots.
//!
//! This crate reads and writes it, and also the XMP sidecars of other editors. It knows nothing
//! of RAW files or rendering, so the phone app can use it as well. Changes are complete file
//! replacements, and writers in one process take turns.

mod file;
mod label;
pub mod marks;
mod photo_id;
pub mod photo_metadata;
mod storage;
pub mod xmp;

pub use file::{
    CHANGED_EDIT_NAME, MAX_SNAPSHOTS, SavedEdit, SavedRecipe, SidecarError, Snapshot,
    SnapshotError, SnapshotList, add_snapshot, create_copy, delete_copy, delete_snapshot,
    list_copies, load_edit, load_marks, load_photo_metadata, load_recipe, load_recipe_file,
    load_snapshots, rename_snapshot, replace_snapshot, save_recipe, save_recipe_over, sidecar_path,
    update_marks, update_photo_metadata,
};
pub use label::{InvalidName, checked_label};
pub use photo_id::{
    COPY_MARKER, MIN_COPY_NUMBER, PhotoId, SIDECAR_SUFFIX, list_copy_numbers, next_copy_number,
    parse_copy_sidecar_name,
};
pub use storage::write_transactionally;
