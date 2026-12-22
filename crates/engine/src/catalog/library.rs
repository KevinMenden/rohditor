//! Toolkit-free state of the photos the library shows.
//!
//! A frontend owns the widgets; this holds what a second frontend would
//! otherwise duplicate: the display order of the catalog, stepping through it,
//! the selection, and the policy of which thumbnails to decode, how
//! many per frame and how many to keep resident. The decoded thumbnail is
//! handed to the frontend to turn into its own texture type `T`.

use std::cmp::Ordering;
use std::collections::HashMap;

use rohditor_sidecar::PhotoId;
use tracing::warn;

use super::grid::{GridStep, grid_step};
use super::state::ThumbnailVersion;
use super::{CatalogSource, CatalogState, PhotoSelection, ThumbnailSlot};
use rohditor_sidecar::marks::MarksFilter;

/// Longest texture edge; thumbnails decode down to this size.
pub const TEXTURE_LONG_EDGE: u32 = 256;
/// Maximum resident textures before the least recently used are evicted.
pub const TEXTURE_CAP: usize = 256;
/// Textures decoded per frame, so a folder fill never blocks a frame.
pub const DECODE_BUDGET: usize = 8;
/// Extra entries around the visible range kept warm for smooth scrolling.
pub const VISIBLE_MARGIN: usize = 24;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LibrarySort {
    /// Scan order, which is natural order by filename.
    #[default]
    Filename,
    CaptureDate,
}

impl LibrarySort {
    pub const ALL: [Self; 2] = [Self::Filename, Self::CaptureDate];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Filename => "Filename",
            Self::CaptureDate => "Capture date",
        }
    }
}

/// A thumbnail decoded and reduced to at most [`TEXTURE_LONG_EDGE`].
pub struct DecodedThumbnail {
    pub width: usize,
    pub height: usize,
    /// Packed RGB8, row-major.
    pub rgb: Vec<u8>,
}

/// Selection, display order and resident thumbnail textures.
pub struct LibraryState<T> {
    /// The source and its photos as of the last [`Self::sync`].
    source: Option<CatalogSource>,
    revision: u64,
    photos: Vec<PhotoId>,
    pub selection: PhotoSelection,
    /// Display order for the current sort and filter, mapping positions to
    /// catalog entry indices.
    order: Vec<usize>,
    pub sort: LibrarySort,
    /// Which photos are shown, by rating, color label and pick flag.
    pub filter: MarksFilter,
    textures: HashMap<PhotoId, Texture<T>>,
    /// Thumbnails whose bytes could not be decoded, so
    /// failures are not retried every frame.
    failures: HashMap<PhotoId, ThumbnailVersion>,
    /// Positions that intersected the viewport last frame.
    pub visible: (usize, usize),
    frame: u64,
    decode_pending: bool,
}

struct Texture<T> {
    texture: T,
    /// The thumbnail it shows.
    version: ThumbnailVersion,
    last_used: u64,
}

impl<T> Default for LibraryState<T> {
    fn default() -> Self {
        Self {
            source: None,
            revision: 0,
            photos: Vec::new(),
            selection: PhotoSelection::default(),
            order: Vec::new(),
            sort: LibrarySort::default(),
            filter: MarksFilter::default(),
            textures: HashMap::new(),
            failures: HashMap::new(),
            visible: (0, VISIBLE_MARGIN),
            frame: 0,
            decode_pending: false,
        }
    }
}

impl<T> LibraryState<T> {
    /// Count a frame; texture recency is measured in frames.
    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
    }

    /// Follow the catalog: another source resets the selection to the open
    /// photo, photos that went away leave it, and the display order is
    /// recomputed.
    pub fn sync(&mut self, catalog: &CatalogState) {
        let source = catalog.source();
        let same = match (&self.source, source) {
            (Some(before), Some(now)) => before.is_same_place(now),
            (before, now) => before.is_none() && now.is_none(),
        };
        if !same {
            self.source = source.cloned();
            self.photos.clear();
            self.selection.reset();
            self.textures.clear();
            self.failures.clear();
        }
        if catalog.revision() != self.revision {
            self.revision = catalog.revision();
            for photo in &self.photos {
                let gone = catalog.entry_index_for_id(photo).is_none();
                if gone && self.selection.open() != Some(photo) {
                    self.selection.remove(photo);
                }
            }
            self.photos = catalog.ids().collect();
        }
        self.refresh_order(catalog);
    }

    /// Recompute the display order for the current sort and filter.
    pub fn refresh_order(&mut self, catalog: &CatalogState) {
        let mut order = sorted_indices(catalog.entry_count(), self.sort, |index| {
            catalog.capture_date(index)
        });
        if self.filter.is_active() {
            order.retain(|&index| {
                catalog
                    .marks(index)
                    .is_some_and(|marks| self.filter.matches(marks))
            });
        }
        self.order = order;
    }

    /// Catalog entry indices in display order.
    pub fn order(&self) -> &[usize] {
        &self.order
    }

    /// The catalog entry shown at a position.
    pub fn catalog_index(&self, position: usize) -> Option<usize> {
        self.order.get(position).copied()
    }

    /// The position of a catalog entry.
    pub fn position(&self, catalog_index: usize) -> Option<usize> {
        self.order.iter().position(|&index| index == catalog_index)
    }

    /// The photos and virtual copies in display order.
    pub fn ids<'a>(&'a self, catalog: &'a CatalogState) -> Vec<PhotoId> {
        self.order
            .iter()
            .filter_map(|&index| catalog.entry_id(index))
            .collect()
    }

    /// The position of the photo shown before or after the one at
    /// `active_catalog_index`, stepping in display order (which differs from
    /// catalog order when sorted by capture date) and over missing files.
    /// `None` at the ends or when nothing is active.
    pub fn adjacent_position(
        &self,
        catalog: &CatalogState,
        active_catalog_index: Option<usize>,
        forward: bool,
    ) -> Option<usize> {
        let active = self.position(active_catalog_index?)?;
        let is_there = |&position: &usize| !catalog.is_missing(self.order[position]);
        if forward {
            (active + 1..self.order.len()).find(is_there)
        } else {
            (0..active).rev().find(is_there)
        }
    }

    /// The photo or virtual copy after or before `current`, or the first one if
    /// `current` is not shown. Missing files are skipped.
    pub fn adjacent_id(
        &self,
        catalog: &CatalogState,
        current: Option<&PhotoId>,
        forward: bool,
    ) -> Option<PhotoId> {
        let active = current.and_then(|id| catalog.entry_index_for_id(id));
        let index = match active {
            None => self
                .order
                .iter()
                .copied()
                .find(|&index| !catalog.is_missing(index))?,
            active => self.catalog_index(self.adjacent_position(catalog, active, forward)?)?,
        };
        catalog.entry_id(index)
    }

    /// The photo or virtual copy to open next after marking for auto-advance: the one shown
    /// after the open photo, when the open photo is the whole selection (a
    /// multi-selection is marked in place). `None` at the end, and when the
    /// open photo is not shown.
    ///
    /// Ask before marking: the mark may hide the open photo from the filter.
    pub fn after_marking(&self, catalog: &CatalogState) -> Option<PhotoId> {
        let open = self.selection.open()?;
        if self.selection.len() != 1 || !self.selection.contains(open) {
            return None;
        }
        self.shown_after(catalog, open)
    }

    /// The photo or virtual copy to put the gallery's cursor on after marking for auto-advance:
    /// the one shown after the cursor, when the cursor's photo is the whole selection. `None` at
    /// the end, and when the cursor's photo is not shown.
    ///
    /// Ask before marking: the mark may hide the cursor's photo from the filter.
    pub fn after_marking_cursor(&self, catalog: &CatalogState) -> Option<PhotoId> {
        if self.selection.len() != 1 {
            return None;
        }
        let cursor = catalog.entry_id(self.catalog_index(self.cursor_position(catalog)?)?)?;
        if !self.selection.contains(&cursor) {
            return None;
        }
        self.shown_after(catalog, &cursor)
    }

    /// The photo or virtual copy shown after `photo`, skipping missing files.
    fn shown_after(&self, catalog: &CatalogState, photo: &PhotoId) -> Option<PhotoId> {
        let active = catalog.entry_index_for_id(photo);
        let position = self.adjacent_position(catalog, active, true)?;
        catalog.entry_id(self.catalog_index(position)?)
    }

    /// Select every photo shown, which leaves out those the filter hides.
    pub fn select_all(&mut self, catalog: &CatalogState) {
        let shown = self.ids(catalog);
        self.selection.select_all(&shown);
    }

    /// Select the photos shown between the anchor and `photo`.
    pub fn select_range(&mut self, catalog: &CatalogState, photo: &PhotoId) {
        let order = self.ids(catalog);
        self.selection.select_range(photo, &order);
    }

    /// The position of a gallery's cursor: the anchor of the selection, or else the open
    /// photo, while it is shown.
    pub fn cursor_position(&self, catalog: &CatalogState) -> Option<usize> {
        let shown = |photo: &PhotoId| self.position(catalog.entry_index_for_id(photo)?);
        let anchor = self.selection.anchor().and_then(shown);
        anchor.or_else(|| self.selection.open().and_then(shown))
    }

    /// Move the cursor through the photos shown in rows of `columns`, and make the photo it
    /// lands on the selection. Without a cursor it starts at the first photo. Returns the
    /// position it landed on, or `None` while nothing is shown.
    pub fn step_cursor(
        &mut self,
        catalog: &CatalogState,
        step: GridStep,
        columns: usize,
    ) -> Option<usize> {
        let count = self.order.len();
        let position = match self.cursor_position(catalog) {
            Some(position) => grid_step(position, count, columns, step),
            None => 0,
        };
        let id = catalog.entry_id(self.catalog_index(position)?)?;
        self.selection.select_only(&id);
        Some(position)
    }

    /// Whether more thumbnails are waiting for a later frame's decode budget.
    pub const fn decode_pending(&self) -> bool {
        self.decode_pending
    }

    pub fn texture(&self, id: &PhotoId) -> Option<&T> {
        self.textures.get(id).map(|entry| &entry.texture)
    }

    /// Decode thumbnails for positions around `range`, at most
    /// [`DECODE_BUDGET`] per call, and keep at most [`TEXTURE_CAP`] resident, or as many as
    /// `range` and its margin hold.
    /// `upload` turns a decoded thumbnail into the frontend's texture.
    pub fn fill_textures(
        &mut self,
        catalog: &CatalogState,
        (start, end): (usize, usize),
        mut upload: impl FnMut(&PhotoId, DecodedThumbnail) -> T,
    ) {
        self.decode_pending = false;
        let count = self.order.len();
        if count == 0 {
            return;
        }
        let start = start.saturating_sub(VISIBLE_MARGIN).min(count);
        let end = end.saturating_add(VISIBLE_MARGIN).min(count);
        let mut budget = DECODE_BUDGET;
        for position in start..end {
            let Some(catalog_index) = self.order.get(position).copied() else {
                continue;
            };
            let (Some(id), Some(version), Some(ThumbnailSlot::Ready(thumbnail))) = (
                catalog.entry_id(catalog_index),
                catalog.thumbnail_version(catalog_index),
                catalog.slot(catalog_index),
            ) else {
                continue;
            };
            if let Some(entry) = self.textures.get_mut(&id)
                && entry.version == version
            {
                entry.last_used = self.frame;
                continue;
            }
            if budget == 0 {
                self.decode_pending = true;
                continue;
            }
            if self.failures.get(&id) == Some(&version) {
                continue;
            }
            match decode_thumbnail(thumbnail.bytes()) {
                Ok(decoded) => {
                    let entry = Texture {
                        texture: upload(&id, decoded),
                        version,
                        last_used: self.frame,
                    };
                    self.textures.insert(id, entry);
                    budget -= 1;
                }
                // A failed decode spends no budget: it is remembered, so each
                // corrupt thumbnail costs one attempt in total, not one per frame.
                Err(error) => {
                    warn!(
                        %error,
                        %id,
                        "library thumbnail decoding failed"
                    );
                    self.failures.insert(id, version);
                }
            }
        }
        // A gallery of small cells can show more than the cap; those in the range all stay, or
        // they would be decoded again on every frame.
        evict_least_recently_used(&mut self.textures, TEXTURE_CAP.max(end - start));
    }
}

/// Display order of catalog entries: scan order for filename sort, or
/// capture-date order with undated entries last and ties in scan order.
pub fn sorted_indices<'a>(
    count: usize,
    sort: LibrarySort,
    capture_date: impl Fn(usize) -> Option<&'a str>,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    if sort == LibrarySort::CaptureDate {
        // Stable, so ties keep the scan order.
        order.sort_by(
            |&left, &right| match (capture_date(left), capture_date(right)) {
                (Some(left), Some(right)) => left.cmp(right),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            },
        );
    }
    order
}

/// Decode encoded thumbnail bytes into a bounded texture image.
pub fn decode_thumbnail(bytes: &[u8]) -> Result<DecodedThumbnail, String> {
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
        .map_err(|error| format!("thumbnail JPEG decoding failed: {error}"))?
        .to_rgb8();
    let (width, height) = decoded.dimensions();
    let long_edge = width.max(height);
    let resized = if long_edge <= TEXTURE_LONG_EDGE {
        decoded
    } else {
        let scale = f64::from(TEXTURE_LONG_EDGE) / f64::from(long_edge);
        let target_width = ((f64::from(width) * scale).round() as u32).max(1);
        let target_height = ((f64::from(height) * scale).round() as u32).max(1);
        image::imageops::resize(
            &decoded,
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        )
    };
    let (width, height) = resized.dimensions();
    Ok(DecodedThumbnail {
        width: width as usize,
        height: height as usize,
        rgb: resized.into_raw(),
    })
}

/// Evict least-recently-used textures until the map fits within `cap`.
fn evict_least_recently_used<T>(textures: &mut HashMap<PhotoId, Texture<T>>, cap: usize) {
    if textures.len() <= cap {
        return;
    }
    let mut order: Vec<(u64, PhotoId)> = textures
        .iter()
        .map(|(id, entry)| (entry.last_used, id.clone()))
        .collect();
    order.sort_unstable();
    let evict = order.len() - cap;
    for (_, id) in order.into_iter().take(evict) {
        textures.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use image::{Rgb, RgbImage};
    use rohditor_catalog::{ScannedFile, Thumbnail, scan_folder, scan_photo_ids};
    use rohditor_raw::SourceIdentity;

    use super::*;
    use crate::catalog::test_directory::TestDirectory;
    use crate::catalog::{CatalogEvent, ThumbnailResult};

    const IDENTITY: SourceIdentity = SourceIdentity {
        size_bytes: 1,
        modified_unix_nanos: None,
        filesystem_device: None,
        filesystem_inode: None,
    };

    fn create(directory: &TestDirectory, name: &str) -> PhotoId {
        PhotoId::original(directory.create_arw(name))
    }

    /// Shows files as they are on disk.
    fn show(
        catalog: &mut CatalogState,
        library: &mut LibraryState<u32>,
        generation: u64,
        source: CatalogSource,
    ) {
        let files = match &source {
            CatalogSource::Folder(folder) => scan_folder(folder)
                .expect("scan test folder")
                .into_iter()
                .map(ScannedFile::Found)
                .collect(),
            CatalogSource::Album { photos, .. }
            | CatalogSource::Search { photos, .. }
            | CatalogSource::SmartCollection { photos, .. } => scan_photo_ids(photos),
        };
        catalog.apply_event(CatalogEvent::ScanStarted { generation, source });
        library.sync(catalog);
        let marks = HashMap::new();
        catalog.apply_event(CatalogEvent::ScanEntries {
            generation,
            files,
            marks,
        });
        library.sync(catalog);
    }

    fn resolve(
        catalog: &mut CatalogState,
        generation: u64,
        id: &PhotoId,
        outcome: ThumbnailResult,
        date: Option<&str>,
    ) {
        let index = catalog.entry_index_for_id(id).expect("shown");
        catalog.apply_event(CatalogEvent::ThumbnailReady {
            generation,
            id: id.clone(),
            identity: catalog.identity(index).expect("not missing"),
            outcome,
            captured_at: date.map(str::to_owned),
        });
    }

    fn failed() -> ThumbnailResult {
        ThumbnailResult::Failed("not a photo".to_owned())
    }

    fn album(photos: &[&PhotoId]) -> CatalogSource {
        CatalogSource::Album {
            name: "Best".to_owned(),
            photos: photos.iter().map(|id| (*id).clone()).collect(),
        }
    }

    fn folder(directory: &TestDirectory) -> CatalogSource {
        CatalogSource::Folder(directory.path().to_path_buf())
    }

    #[test]
    fn stepping_follows_display_order_and_stops_at_the_ends() {
        let directory = TestDirectory::new();
        let [a, b, c] = ["a.arw", "b.arw", "c.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        for (id, date) in [(&a, "2024:02"), (&b, "2024:03"), (&c, "2024:01")] {
            resolve(&mut catalog, 1, id, failed(), Some(date));
        }
        library.sort = LibrarySort::CaptureDate;
        library.sync(&catalog);

        let step = |from: Option<&PhotoId>, forward| library.adjacent_id(&catalog, from, forward);
        assert_eq!(library.order(), [2, 0, 1]);
        assert_eq!(step(Some(&c), true), Some(a.clone()));
        assert_eq!(step(Some(&b), false), Some(a.clone()));
        assert_eq!(step(Some(&c), false), None);
        assert_eq!(step(Some(&b), true), None);
        assert_eq!(step(None, true), Some(c.clone()));
        let other = PhotoId::original(Path::new("/other.arw"));
        assert_eq!(step(Some(&other), false), Some(c));
        assert_eq!(library.adjacent_position(&catalog, Some(0), true), Some(2));
        assert_eq!(library.adjacent_position(&catalog, None, true), None);
    }

    #[test]
    fn stepping_skips_missing_photos() {
        let directory = TestDirectory::new();
        let gone = |name: &str| PhotoId::original(directory.path().join(name));
        let (b, d) = (create(&directory, "b.arw"), create(&directory, "d.arw"));
        let (a, c, e) = (gone("a.arw"), gone("c.arw"), gone("e.arw"));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, album(&[&a, &b, &c, &d, &e]));

        let step = |from: Option<&PhotoId>, forward| library.adjacent_id(&catalog, from, forward);
        assert_eq!(step(None, true), Some(b.clone()));
        assert_eq!(step(Some(&b), true), Some(d.clone()));
        assert_eq!(step(Some(&d), false), Some(b.clone()));
        assert_eq!(step(Some(&d), true), None);
        assert_eq!(step(Some(&b), false), None);
    }

    #[test]
    fn the_selection_survives_sorting_thumbnails_and_rescans() {
        let directory = TestDirectory::new();
        let [a, b, c] = ["a.arw", "b.arw", "c.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        library.selection.select_only(&b);
        library.selection.toggle(&c);

        resolve(&mut catalog, 1, &c, failed(), Some("2024:01"));
        library.sort = LibrarySort::CaptureDate;
        library.sync(&catalog);
        directory.create_arw("0.arw");
        show(&mut catalog, &mut library, 2, folder(&directory));
        assert_eq!(
            library.selection.in_order(library.ids(&catalog).iter()),
            [c.clone(), b.clone()]
        );

        // A photo that is gone is not selected any more.
        std::fs::remove_file(b.path()).expect("delete a photo");
        show(&mut catalog, &mut library, 3, folder(&directory));
        assert_eq!(
            library.selection.in_order(library.ids(&catalog).iter()),
            [c]
        );

        library.select_all(&catalog);
        assert_eq!(library.selection.len(), 3);
        assert!(library.selection.contains(&a));
    }

    #[test]
    fn ranges_follow_the_display_order() {
        let directory = TestDirectory::new();
        let [a, b, c] = ["a.arw", "b.arw", "c.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        resolve(&mut catalog, 1, &c, failed(), Some("2024:01"));
        library.sort = LibrarySort::CaptureDate;
        library.sync(&catalog);

        library.selection.select_only(&c);
        library.select_range(&catalog, &a);
        assert_eq!(
            library.selection.in_order(library.ids(&catalog).iter()),
            [c, a]
        );
        assert!(!library.selection.contains(&b));
    }

    #[test]
    fn another_source_resets_the_selection_to_the_open_photo() {
        let directory = TestDirectory::new();
        let [a, b] = ["a.arw", "b.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        library.selection.set_open(&a);
        library.select_all(&catalog);

        show(&mut catalog, &mut library, 2, album(&[&b]));
        assert_eq!(library.selection.in_order([]), std::slice::from_ref(&a));

        // Photos of other folders may be selected too, as in the folder tree.
        let elsewhere = PhotoId::original(Path::new("/elsewhere.arw"));
        library.selection.toggle(&elsewhere);
        library.selection.toggle(&b);
        show(&mut catalog, &mut library, 3, album(&[]));
        assert!(library.selection.contains(&elsewhere));
        assert!(library.selection.contains(&a));
        assert!(!library.selection.contains(&b), "removed from the album");
    }

    #[test]
    fn the_filter_hides_photos_from_the_order_stepping_and_select_all() {
        use rohditor_sidecar::marks::{ColorLabel, PhotoMarks};

        let directory = TestDirectory::new();
        let [a, b, c] = ["a.arw", "b.arw", "c.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        let marks = |rating, label| PhotoMarks {
            rating,
            label,
            ..PhotoMarks::default()
        };
        catalog.set_marks(&a, marks(4, Some(ColorLabel::Green)));
        catalog.set_marks(&b, marks(2, Some(ColorLabel::Green)));
        catalog.set_marks(&c, marks(5, None));

        library.filter = MarksFilter {
            min_rating: 3,
            ..MarksFilter::default()
        };
        library.sync(&catalog);
        assert_eq!(library.order(), [0, 2]);
        assert_eq!(
            library.adjacent_id(&catalog, Some(&a), true),
            Some(c.clone())
        );
        library.select_all(&catalog);
        assert_eq!(
            library.selection.in_order(library.ids(&catalog).iter()),
            [a.clone(), c]
        );

        library.filter.label = Some(ColorLabel::Green);
        library.sync(&catalog);
        assert_eq!(library.order(), [0]);

        // A photo that is marked down leaves at once.
        catalog.set_marks(&a, marks(1, Some(ColorLabel::Green)));
        library.sync(&catalog);
        assert!(library.order().is_empty());

        library.filter = MarksFilter::default();
        library.sync(&catalog);
        assert_eq!(library.order(), [0, 1, 2]);
        assert_eq!(library.position(1), Some(1));
        assert!(library.selection.contains(&a));
        assert!(!library.selection.contains(&b));
    }

    #[test]
    fn auto_advance_steps_from_the_open_photo_in_display_order_only() {
        use rohditor_sidecar::marks::{PhotoMarks, PickFlag};

        let directory = TestDirectory::new();
        let [a, b, c, d] =
            ["a.arw", "b.arw", "c.arw", "d.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        for (id, date) in [
            (&a, "2024:04"),
            (&b, "2024:01"),
            (&c, "2024:03"),
            (&d, "2024:02"),
        ] {
            resolve(&mut catalog, 1, id, failed(), Some(date));
        }
        library.sort = LibrarySort::CaptureDate;
        let rejected = PhotoMarks {
            flag: PickFlag::Rejected,
            ..PhotoMarks::default()
        };
        catalog.set_marks(&c, rejected);
        library.filter.flag = Some(PickFlag::Unflagged);
        library.sync(&catalog);
        // By date b, d, (c rejected and hidden), a.
        assert_eq!(library.order(), [1, 3, 0]);

        assert_eq!(library.after_marking(&catalog), None, "nothing is open");
        library.selection.set_open(&d);
        assert_eq!(library.after_marking(&catalog), Some(a.clone()));
        library.selection.set_open(&a);
        assert_eq!(library.after_marking(&catalog), None, "the last one");

        // A multi-selection is marked in place.
        library.selection.set_open(&b);
        library.selection.toggle(&d);
        assert_eq!(library.after_marking(&catalog), None);
        // So is a selection the open photo is not part of.
        library.selection.select_only(&d);
        assert_eq!(library.after_marking(&catalog), None);
        // And the open photo the filter hides has no place to step from.
        library.selection.set_open(&c);
        assert_eq!(library.after_marking(&catalog), None);
    }

    #[test]
    fn gallery_auto_advance_steps_from_the_cursor_over_a_single_selection() {
        let directory = TestDirectory::new();
        let [a, b, c] = ["a.arw", "b.arw", "c.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        for id in [&a, &b, &c] {
            resolve(&mut catalog, 1, id, failed(), None);
        }
        library.sync(&catalog);

        assert_eq!(library.after_marking_cursor(&catalog), None, "no cursor");
        // The cursor is the photo last clicked, not the open one.
        library.selection.set_open(&c);
        library.selection.select_only(&a);
        assert_eq!(library.after_marking_cursor(&catalog), Some(b.clone()));
        assert_eq!(
            library.after_marking(&catalog),
            None,
            "the open photo is not selected"
        );
        library.selection.select_only(&c);
        assert_eq!(library.after_marking_cursor(&catalog), None, "the last one");

        // A multi-selection is marked in place.
        library.selection.select_only(&a);
        library.selection.toggle(&b);
        assert_eq!(library.after_marking_cursor(&catalog), None);
    }

    #[test]
    fn a_changed_photo_gets_a_new_texture() {
        let directory = TestDirectory::new();
        let photo = create(&directory, "a.arw");
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        let thumbnail = |color| {
            let bytes = jpeg(&RgbImage::from_pixel(2, 2, Rgb([color, 0, 0])));
            ThumbnailResult::Ready(Thumbnail::new(2, 2, bytes))
        };
        let mut uploads = 0;
        let mut fill = |catalog: &CatalogState, library: &mut LibraryState<u32>| {
            library.fill_textures(catalog, (0, 1), |_, _| {
                uploads += 1;
                uploads
            });
            library.texture(&photo).copied()
        };
        show(&mut catalog, &mut library, 1, folder(&directory));
        resolve(&mut catalog, 1, &photo, thumbnail(10), None);
        assert_eq!(fill(&catalog, &mut library), Some(1));

        // Nothing changed.
        show(&mut catalog, &mut library, 2, folder(&directory));
        assert_eq!(fill(&catalog, &mut library), Some(1));

        std::fs::write(photo.path(), b"longer now").expect("change the photo");
        show(&mut catalog, &mut library, 3, folder(&directory));
        assert_eq!(fill(&catalog, &mut library), Some(1), "until it is known");
        resolve(&mut catalog, 3, &photo, thumbnail(200), None);
        assert_eq!(fill(&catalog, &mut library), Some(2));
    }

    #[test]
    fn a_new_thumbnail_of_an_unchanged_photo_gets_a_new_texture() {
        let directory = TestDirectory::new();
        let photo = create(&directory, "a.arw");
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::<u32>::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        let mut uploads = 0;
        let mut fill = |catalog: &CatalogState| {
            library.fill_textures(catalog, (0, 1), |_, _| {
                uploads += 1;
                uploads
            });
            library.texture(&photo).copied()
        };
        let thumbnail = |shade| {
            let image = RgbImage::from_pixel(3, 2, Rgb([shade; 3]));
            let options = rohditor_catalog::ThumbnailOptions::default();
            ThumbnailResult::Ready(Thumbnail::encode(&image, options).expect("encode"))
        };
        resolve(&mut catalog, 1, &photo, thumbnail(10), None);
        assert_eq!(fill(&catalog), Some(1));
        resolve(&mut catalog, 1, &photo, thumbnail(10), None);
        assert_eq!(fill(&catalog), Some(1), "the same picture again");
        resolve(&mut catalog, 1, &photo, thumbnail(200), None);
        assert_eq!(fill(&catalog), Some(2), "the photo was edited");
    }

    #[test]
    fn a_range_wider_than_the_cap_keeps_all_of_its_textures() {
        let directory = TestDirectory::new();
        let count = TEXTURE_CAP + 40;
        let photos: Vec<_> = (0..count)
            .map(|index| create(&directory, &format!("{index:03}.arw")))
            .collect();
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        let bytes = jpeg(&RgbImage::from_pixel(2, 2, Rgb([10, 0, 0])));
        for photo in &photos {
            let ready = ThumbnailResult::Ready(Thumbnail::new(2, 2, bytes.clone()));
            resolve(&mut catalog, 1, photo, ready, None);
        }
        library.sync(&catalog);
        let mut uploads = 0;
        let mut fill = |library: &mut LibraryState<u32>| {
            library.fill_textures(&catalog, (0, count), |_, _| {
                uploads += 1;
                uploads
            });
        };
        for _ in 0..count.div_ceil(DECODE_BUDGET) {
            fill(&mut library);
        }
        assert!(!library.decode_pending());
        assert!(photos.iter().all(|photo| library.texture(photo).is_some()));
        // Nothing is decoded again.
        fill(&mut library);
        assert!(!library.decode_pending());
        assert_eq!(uploads, u32::try_from(count).expect("a few hundred photos"));
    }

    #[test]
    fn the_cursor_starts_at_the_anchor_or_the_open_photo_and_selects_where_it_lands() {
        let directory = TestDirectory::new();
        let [a, b, c, d, e] =
            ["a.arw", "b.arw", "c.arw", "d.arw", "e.arw"].map(|name| create(&directory, name));
        let (mut catalog, mut library) = (CatalogState::default(), LibraryState::default());
        show(&mut catalog, &mut library, 1, folder(&directory));
        let selected = |library: &LibraryState<u32>| library.selection.in_order([]);

        // Without a cursor, any key starts at the first photo.
        assert_eq!(library.cursor_position(&catalog), None);
        assert_eq!(library.step_cursor(&catalog, GridStep::Up, 2), Some(0));
        assert_eq!(selected(&library), [a]);
        // Rows of two: a b / c d / e.
        assert_eq!(library.step_cursor(&catalog, GridStep::Down, 2), Some(2));
        assert_eq!(library.step_cursor(&catalog, GridStep::Right, 2), Some(3));
        assert_eq!(library.step_cursor(&catalog, GridStep::Down, 2), Some(4));
        assert_eq!(selected(&library), std::slice::from_ref(&e));

        // The open photo, while the anchor is not shown.
        library.selection.set_open(&b);
        let elsewhere = PhotoId::original(Path::new("/elsewhere.arw"));
        library.selection.select_only(&elsewhere);
        assert_eq!(library.cursor_position(&catalog), Some(1));
        assert_eq!(library.step_cursor(&catalog, GridStep::Down, 2), Some(3));
        assert_eq!(selected(&library), [d]);
        assert_eq!(library.step_cursor(&catalog, GridStep::Last, 2), Some(4));
        assert_eq!(selected(&library), [e]);

        // The cursor follows the display order.
        resolve(&mut catalog, 1, &c, failed(), Some("2024:01"));
        library.sort = LibrarySort::CaptureDate;
        library.sync(&catalog);
        assert_eq!(library.step_cursor(&catalog, GridStep::First, 2), Some(0));
        assert_eq!(selected(&library), [c]);
    }

    #[test]
    fn capture_date_order_puts_undated_entries_last_and_keeps_ties_in_scan_order() {
        let dates = [
            Some("2024:05:02"),
            None,
            Some("2024:05:01"),
            Some("2024:05:02"),
            None,
        ];
        let order = sorted_indices(dates.len(), LibrarySort::CaptureDate, |index| dates[index]);
        assert_eq!(order, [2, 0, 3, 1, 4]);

        let by_name = sorted_indices(dates.len(), LibrarySort::Filename, |index| dates[index]);
        assert_eq!(by_name, [0, 1, 2, 3, 4]);
    }

    fn jpeg(image: &RgbImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85)
            .encode_image(image)
            .expect("encode a thumbnail");
        bytes
    }

    #[test]
    fn thumbnail_decoding_reduces_long_edges() {
        let large = decode_thumbnail(&jpeg(&RgbImage::from_pixel(400, 300, Rgb([200, 10, 10]))))
            .expect("decode texture");
        assert_eq!((large.width, large.height), (256, 192));
        assert_eq!(large.rgb.len(), 256 * 192 * 3);

        let small = decode_thumbnail(&jpeg(&RgbImage::from_pixel(64, 64, Rgb([10, 200, 10]))))
            .expect("decode small texture");
        assert_eq!((small.width, small.height), (64, 64));
    }

    #[test]
    fn textures_evict_least_recently_used_beyond_the_cap() {
        let mut textures = HashMap::new();
        for (last_used, path) in [(1_u64, "a"), (2, "b"), (3, "c")] {
            let entry = Texture {
                texture: (),
                version: (IDENTITY, 0),
                last_used,
            };
            textures.insert(PhotoId::original(PathBuf::from(path)), entry);
        }

        evict_least_recently_used(&mut textures, 2);

        assert_eq!(textures.len(), 2);
        assert!(!textures.contains_key(&PhotoId::original(PathBuf::from("a"))));
        assert!(textures.contains_key(&PhotoId::original(PathBuf::from("c"))));
    }
}
