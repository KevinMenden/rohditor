//! What the library shows of a folder: its subfolders, and the photos directly in it.
//!
//! The main folder is the one with all photos on the phone. A folder is known by its path in it, with
//! `/` between the names, which is empty for the main folder itself.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;

use rohditor_sidecar::marks::PickFlag;
use rohditor_sidecar::{
    PhotoId, SIDECAR_SUFFIX, load_marks, parse_conflict_copy_name, parse_copy_sidecar_name,
};
use rohditor_smartpreview::SMART_PREVIEW_SUFFIX;

use crate::api::{FolderContents, Photo, SmartPreviewStatus, Subfolder};
use crate::library::describe;
use crate::thumbnail::KeptThumbnails;

/// The subfolders of the folder at `path` that hold photos at any depth, and its own photos and
/// virtual copies with a smart preview or a sidecar, copies after their photo. Those that were
/// rejected on the desktop, which writes no smart previews for them, count nowhere.
///
/// `in_cloud` has the paths of the smart previews in the cloud. A folder other than the main one that
/// is not there is empty, since a sync may have removed it.
pub(crate) fn list(
    main_folder: &Path,
    path: &str,
    in_cloud: &[String],
    thumbnails: &KeptThumbnails,
) -> io::Result<FolderContents> {
    let mut folders = BTreeMap::new();
    read_files(main_folder, path, &mut folders)?;
    add_previews_in_cloud(path, in_cloud, &mut folders);
    let own = folders.remove(path).unwrap_or_default();

    // The files of each subfolder with those of all folders below it.
    let mut subfolders = BTreeMap::<_, Vec<_>>::new();
    for (inner, files) in &folders {
        let below = inner[path.len()..].trim_start_matches('/');
        let name = below.split('/').next().unwrap_or_default();
        // By name, whether it is written in small or capital letters.
        let place = (name.to_lowercase(), name.to_owned());
        let folder = main_folder.join(inner);
        subfolders.entry(place).or_default().push((folder, files));
    }
    let subfolders = subfolders.into_iter().filter_map(|((_, name), folders)| {
        let photos: Vec<_> = (folders.iter())
            .flat_map(|(folder, files)| files.shown(folder).map(move |photo| (files, photo)))
            .collect();
        if photos.is_empty() {
            return None;
        }
        Some(Subfolder {
            path: join(path, &name),
            name,
            photos: u32::try_from(photos.len()).unwrap_or(u32::MAX),
            cover: (photos.iter())
                .filter(|(files, photo)| files.may_have_picture(photo, thumbnails))
                .map(|(files, photo)| files.describe(photo, thumbnails))
                .find(has_picture),
        })
    });
    let folder = main_folder.join(path);
    Ok(FolderContents {
        subfolders: subfolders.collect(),
        photos: (own.shown(&folder))
            .map(|photo| own.describe(&photo, thumbnails))
            .collect(),
    })
}

/// What the files directly in a folder say about its photos, which are known by the names of their RAW
/// files.
#[derive(Default)]
struct Files {
    /// The photos, and their virtual copies by number.
    photos: BTreeSet<(String, Option<u32>)>,
    /// Those of them with a sidecar.
    with_sidecar: HashSet<(String, Option<u32>)>,
    /// The photos whose smart preview is on the phone.
    previews: HashSet<String>,
    /// The photos whose smart preview is in the cloud.
    previews_in_cloud: HashSet<String>,
    /// How many conflict copies there are, by the name of the sidecar.
    conflict_copies: BTreeMap<String, u32>,
}

struct Found<'a> {
    raw_name: &'a str,
    id: PhotoId,
}

impl Files {
    fn add(&mut self, name: &OsStr) {
        // A copy has only a sidecar of its own; its photo comes from other files.
        if let Some((raw_name, copy)) = parse_copy_sidecar_name(name) {
            self.with_sidecar.insert((raw_name.clone(), Some(copy)));
            self.photos.insert((raw_name, Some(copy)));
            return;
        }
        // Not the hidden files that a write leaves behind when it is interrupted.
        let Some(name) = name.to_str().filter(|name| !name.starts_with('.')) else {
            return;
        };
        if let Some(sidecar) = parse_conflict_copy_name(name) {
            *self.conflict_copies.entry(sidecar).or_default() += 1;
        } else if let Some(raw_name) = name.strip_suffix(SMART_PREVIEW_SUFFIX) {
            self.previews.insert(raw_name.to_owned());
            self.photos.insert((raw_name.to_owned(), None));
        } else if let Some(raw_name) = name.strip_suffix(SIDECAR_SUFFIX) {
            self.with_sidecar.insert((raw_name.to_owned(), None));
            self.photos.insert((raw_name.to_owned(), None));
        }
    }

    /// The photos and virtual copies that are not rejected.
    fn shown(&self, folder: &Path) -> impl Iterator<Item = Found<'_>> {
        self.photos.iter().filter_map(move |photo| {
            let (raw_name, copy) = photo;
            let id = PhotoId::from_copy(folder.join(raw_name), *copy);
            let rejected = self.with_sidecar.contains(photo) && is_rejected(&id);
            (!rejected).then_some(Found { raw_name, id })
        })
    }

    /// Whether it is worth looking for a picture of `photo`, which takes longer.
    fn may_have_picture(&self, photo: &Found, thumbnails: &KeptThumbnails) -> bool {
        self.previews.contains(photo.raw_name) || thumbnails.find(&photo.id).is_some()
    }

    fn describe(&self, found: &Found, thumbnails: &KeptThumbnails) -> Photo {
        let sidecar = found.id.sidecar_path();
        let sidecar = sidecar.as_ref().and_then(|path| path.file_name()?.to_str());
        let others = sidecar.and_then(|name| self.conflict_copies.get(name));
        let mut photo = describe(&found.id, others.copied().unwrap_or(0));
        if photo.smart_preview == SmartPreviewStatus::Missing
            && self.previews_in_cloud.contains(found.raw_name)
        {
            photo.smart_preview = SmartPreviewStatus::InCloud;
            let thumbnail = thumbnails.find(&found.id).and_then(|file| {
                let (width, height) = image::image_dimensions(&file).ok()?;
                Some((file, f64::from(width) / f64::from(height)))
            });
            if let Some((file, aspect_ratio)) = thumbnail {
                photo.kept_thumbnail = Some(file.to_string_lossy().into_owned());
                photo.aspect_ratio = Some(aspect_ratio);
            }
        }
        photo
    }
}

/// Read the names of the files in the folder at `path` and all folders below it, by the paths of the
/// folders. Like a sync, it does not enter hidden folders and symbolic links.
fn read_files(
    main_folder: &Path,
    path: &str,
    folders: &mut BTreeMap<String, Files>,
) -> io::Result<()> {
    let entries = match fs::read_dir(main_folder.join(path)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_empty() => return Ok(()),
        entries => entries?,
    };
    let mut files = Files::default();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if !entry.file_type()?.is_dir() {
            files.add(&name);
        } else if let Some(name) = name.to_str().filter(|name| !name.starts_with('.')) {
            read_files(main_folder, &join(path, name), folders)?;
        }
    }
    folders.insert(path.to_owned(), files);
    Ok(())
}

/// Add the photos in the folder at `path` and below it whose smart previews are `in_cloud`.
fn add_previews_in_cloud(path: &str, in_cloud: &[String], folders: &mut BTreeMap<String, Files>) {
    for preview in in_cloud {
        let (folder, name) = preview.rsplit_once('/').unwrap_or(("", preview));
        let is_inside = path.is_empty() || Path::new(folder).starts_with(path);
        let Some(raw_name) = name.strip_suffix(SMART_PREVIEW_SUFFIX) else {
            continue;
        };
        if is_inside {
            let files = folders.entry(folder.to_owned()).or_default();
            files.photos.insert((raw_name.to_owned(), None));
            files.previews_in_cloud.insert(raw_name.to_owned());
        }
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}/{name}")
    }
}

/// Whether the photo or virtual copy itself is rejected. Not if its sidecar cannot be read.
fn is_rejected(id: &PhotoId) -> bool {
    load_marks(id).is_ok_and(|marks| marks.flag == PickFlag::Rejected)
}

/// Whether there is or can be a thumbnail of `photo`.
fn has_picture(photo: &Photo) -> bool {
    photo.kept_thumbnail.is_some()
        || matches!(
            photo.smart_preview,
            SmartPreviewStatus::Current | SmartPreviewStatus::OutOfDate
        )
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{EditRecipe, NormalizedCropRect};
    use rohditor_sidecar::marks::PhotoMarks;
    use rohditor_sidecar::{create_copy, save_recipe, update_marks};
    use rohditor_smartpreview::smart_preview_path;

    use super::*;
    use crate::library;
    use crate::test_support::{HEIGHT, WIDTH, write_smart_preview};
    use crate::thumbnail;

    fn no_thumbnails() -> KeptThumbnails {
        KeptThumbnails::read(Path::new("/nowhere"))
    }

    fn photos_of(folder: &Path, in_cloud: &[String]) -> Vec<Photo> {
        let contents = list(folder, "", in_cloud, &no_thumbnails()).expect("list");
        contents.photos
    }

    /// The subfolders of a folder with their counts and the names of their covers.
    fn subfolders(contents: &FolderContents) -> Vec<(&str, u32, Option<&str>)> {
        (contents.subfolders.iter())
            .map(|folder| {
                let cover = folder.cover.as_ref().map(|photo| photo.name.as_str());
                (folder.path.as_str(), folder.photos, cover)
            })
            .collect()
    }

    #[test]
    fn a_folder_lists_photos_and_copies_with_their_shape() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = PhotoId::original(folder.path().join("b.ARW"));
        write_smart_preview(&photo);
        save_recipe(&photo, &EditRecipe::default()).expect("save");
        let copy = create_copy(&photo).expect("copy");
        let mut cropped = EditRecipe::default();
        cropped.geometry.crop = Some(NormalizedCropRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 0.5,
        });
        save_recipe(&copy, &cropped).expect("crop the copy");
        let without = PhotoId::original(folder.path().join("a.ARW"));
        save_recipe(&without, &EditRecipe::default()).expect("save");
        for other in [
            "notes.txt",
            ".c.ARW.rohsmart.1.0.tmp",
            ".d.ARW.rohsmart",
            "b.ARW.conflict-phone.rohdit",
            "b.ARW.copy-2.conflict-phone.rohdit",
            "b.ARW-laptop-safeBackup-0001.rohdit",
            "b.ARW.copy-2 (conflicted copy 2026-12-28 093612).rohdit",
            "b.ARW.copy-2-laptop-3.rohdit",
            "b.ARW.rohdit.unreadable",
        ] {
            fs::write(folder.path().join(other), "x").expect("write");
        }

        fs::create_dir(folder.path().join("2026")).expect("a subfolder");
        fs::write(folder.path().join("2026/e.ARW.rohsmart"), "x").expect("write");

        let in_cloud = [
            "a.ARW.rohsmart",
            "b.ARW.rohsmart",
            "z.ARW.rohsmart",
            "2026/f.ARW.rohsmart",
        ];
        let photos = photos_of(folder.path(), &in_cloud.map(str::to_owned));
        let seen: Vec<_> = photos
            .iter()
            .map(|photo| (photo.name.as_str(), photo.aspect_ratio))
            .collect();
        // The test photo is turned by 90 degrees.
        let aspect = HEIGHT as f64 / WIDTH as f64;
        assert_eq!(
            seen,
            [
                ("a.ARW", None),
                ("b.ARW", Some(aspect)),
                ("b.ARW, Copy 2", Some(aspect * 2.0)),
                ("z.ARW", None),
            ]
        );
        let statuses: Vec<_> = photos.iter().map(|photo| photo.smart_preview).collect();
        assert_eq!(statuses[0], SmartPreviewStatus::InCloud);
        assert_ne!(statuses[1], SmartPreviewStatus::InCloud, "it is here too");
        assert_eq!(statuses[3], SmartPreviewStatus::InCloud);
        let others: Vec<_> = photos.iter().map(|photo| photo.other_versions).collect();
        assert_eq!(others, [0, 2, 3, 0]);
        assert_eq!(library::read(&copy).other_versions, 3);
        assert_eq!(
            photos_of(folder.path(), &[])[0].smart_preview,
            SmartPreviewStatus::Missing
        );
        assert!(list(&folder.path().join("absent"), "", &[], &no_thumbnails()).is_err());
    }

    #[test]
    fn rejected_photos_and_copies_are_left_out() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let photo = |name: &str| PhotoId::original(folder.path().join(name));
        let mark = |id: &PhotoId, flag| {
            update_marks(id, |marks| PhotoMarks { flag, ..marks }).expect("mark");
        };
        // Without a smart preview, as the desktop leaves them.
        mark(&photo("a.ARW"), PickFlag::Rejected);
        mark(&photo("b.ARW"), PickFlag::Picked);
        write_smart_preview(&photo("c.ARW"));
        mark(&photo("c.ARW"), PickFlag::Rejected);
        let copy = create_copy(&photo("c.ARW")).expect("copy");
        mark(&copy, PickFlag::Unflagged);
        write_smart_preview(&photo("d.ARW"));
        let rejected_copy = create_copy(&photo("d.ARW")).expect("copy");
        mark(&rejected_copy, PickFlag::Rejected);
        fs::write(folder.path().join("e.ARW.rohdit"), "not json").expect("write");

        let names = |in_cloud: &[String]| -> Vec<_> {
            let photos = photos_of(folder.path(), in_cloud);
            photos.into_iter().map(|photo| photo.name).collect()
        };
        let shown = ["b.ARW", "c.ARW, Copy 2", "d.ARW", "e.ARW"];
        assert_eq!(names(&["a.ARW.rohsmart".to_owned()]), shown);
        mark(&photo("a.ARW"), PickFlag::Unflagged);
        // Without a flag it has no sidecar any more, only its smart preview in the cloud.
        assert_eq!(names(&["a.ARW.rohsmart".to_owned()])[0], "a.ARW");
    }

    #[test]
    fn subfolders_count_all_their_photos_and_show_the_first_picture() {
        let main = tempfile::tempdir().expect("scratch folder");
        let photo = |path: &str| {
            let id = PhotoId::original(main.path().join(path));
            fs::create_dir_all(id.path().parent().expect("folder")).expect("create");
            id
        };
        write_smart_preview(&photo("2026/b day/2.ARW"));
        save_recipe(&photo("2026/b day/1.ARW"), &EditRecipe::default()).expect("save");
        write_smart_preview(&photo("2026/b day/a/1.ARW"));
        let rejected = photo("2026/b day/0.ARW");
        write_smart_preview(&rejected);
        update_marks(&rejected, |marks| PhotoMarks {
            flag: PickFlag::Rejected,
            ..marks
        })
        .expect("reject");
        write_smart_preview(&photo("2026/own.ARW"));
        // A name that begins like the other folder's.
        write_smart_preview(&photo("2026-b/1.ARW"));
        fs::write(photo("published/1.jpg").path(), "a JPEG").expect("write");
        fs::write(photo("2026/.hidden/1.ARW.rohsmart").path(), "x").expect("write");
        let in_cloud = ["2026/A day/x/1.ARW.rohsmart", "2026/b day/2.ARW.rohsmart"];
        let in_cloud = in_cloud.map(str::to_owned);

        let open = |path| list(main.path(), path, &in_cloud, &no_thumbnails()).expect("list");
        assert_eq!(
            subfolders(&open("")),
            [("2026", 5, Some("own.ARW")), ("2026-b", 1, Some("1.ARW"))]
        );
        let year = open("2026");
        assert_eq!(
            subfolders(&year),
            [("2026/A day", 1, None), ("2026/b day", 3, Some("2.ARW"))]
        );
        assert_eq!(year.subfolders[1].name, "b day");
        assert_eq!(year.photos.len(), 1);
        assert_eq!(year.photos[0].name, "own.ARW");
        // It has no files here at all.
        let far = open("2026/A day/x");
        assert_eq!(far.photos[0].smart_preview, SmartPreviewStatus::InCloud);
        let gone = open("gone");
        assert!(gone.photos.is_empty() && gone.subfolders.is_empty());
    }

    #[test]
    fn a_photo_that_made_room_for_others_keeps_its_thumbnail_and_shape() {
        let main = tempfile::tempdir().expect("scratch folder");
        let cache = main.path().join("cache");
        fs::create_dir(main.path().join("day")).expect("create");
        let id = PhotoId::original(main.path().join("day/a.ARW"));
        write_smart_preview(&id);
        let file = thumbnail::cached(&id, 60, &cache).expect("thumbnail");
        fs::remove_file(smart_preview_path(id.path()).expect("path")).expect("make room");

        let in_cloud = ["day/a.ARW.rohsmart".to_owned()];
        let kept = KeptThumbnails::read(&cache);
        let photo = list(main.path(), "day", &in_cloud, &kept)
            .expect("list")
            .photos;
        assert_eq!(photo[0].kept_thumbnail.as_deref(), file.to_str());
        assert_eq!(photo[0].aspect_ratio, Some(HEIGHT as f64 / WIDTH as f64));
        let contents = list(main.path(), "", &in_cloud, &kept).expect("list");
        assert_eq!(subfolders(&contents), [("day", 1, Some("a.ARW"))]);
        // One that the cloud does not have either is gone.
        assert!(
            list(main.path(), "day", &[], &kept)
                .expect("list")
                .photos
                .is_empty()
        );
    }

    /// Run with `cargo test --release -p rohditor-mobile -- --ignored --nocapture time_`.
    #[test]
    #[ignore = "a measurement"]
    fn time_to_list_3000_photos_in_50_folders() {
        let main = tempfile::tempdir().expect("scratch folder");
        let sample = PhotoId::original(main.path().join("sample.ARW"));
        write_smart_preview(&sample);
        save_recipe(&sample, &EditRecipe::default()).expect("save");
        let preview = smart_preview_path(sample.path()).expect("path");
        let sidecar = sample.sidecar_path().expect("path");
        let mut in_cloud = Vec::new();
        for folder in 0..50 {
            let folder_path = main.path().join(format!("{folder:02}"));
            fs::create_dir(&folder_path).expect("create");
            for photo in 0..60 {
                let name = format!("{photo}.ARW");
                fs::copy(&sidecar, folder_path.join(format!("{name}.rohdit"))).expect("copy");
                in_cloud.push(format!("{folder:02}/{name}.rohsmart"));
                // As many as fit into the space on the phone.
                if folder < 17 {
                    fs::copy(&preview, folder_path.join(format!("{name}.rohsmart"))).expect("copy");
                }
            }
        }
        let size = fs::metadata(&sidecar).expect("sidecar").len();
        for path in ["", "", "05"] {
            let start = std::time::Instant::now();
            let contents = list(main.path(), path, &in_cloud, &no_thumbnails()).expect("list");
            println!(
                "\"{path}\": {} folders, {} photos in {:?}, sidecars of {size} bytes",
                contents.subfolders.len(),
                contents.photos.len(),
                start.elapsed()
            );
        }
    }
}
