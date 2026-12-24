//! Importing, choosing and removing LUTs.

use rohditor_edit::LutLook;

use super::color::{drag, opened_tall, recipe};
use super::*;

const LUT: &str = "dropdown:lut";

/// A file that maps every color to `map` of it.
fn cube(folder: &Path, name: &str, map: impl Fn([f32; 3]) -> [f32; 3]) -> PathBuf {
    let mut text = "LUT_3D_SIZE 2\n".to_owned();
    // Red changes fastest.
    for index in 0..8_u8 {
        let corner = [0, 1, 2].map(|channel| f32::from(index >> channel & 1));
        let [red, green, blue] = map(corner);
        text += &format!("{red} {green} {blue}\n");
    }
    let path = folder.join(name);
    std::fs::write(&path, text).expect("the LUT is written");
    path
}

/// Do what the file dialog does with the files chosen in it, and wait until it is done.
pub(super) fn import(harness: &mut Harness, paths: Vec<PathBuf>) {
    harness.with_session(|session, cx| {
        let document = session.document().map(|document| document.id);
        session.import_luts(document, paths, cx);
    });
    // The files are read in the background; a change replaces the store.
    let before = harness.with_session(|session, _| session.luts());
    harness.wait_until("the import", |session| session.luts() != before);
}

/// Wait until the LUTs are the ones named, and the photo is shown with its edit.
fn wait_for_luts(harness: &mut Harness, names: &[&str]) {
    harness.wait_until("the LUTs", |session| {
        session.luts().is_some_and(|store| {
            let installed = store.luts().iter().map(|lut| lut.name.as_str());
            installed.eq(names.iter().copied())
        })
    });
    wait_for_photo(harness);
}

/// As `settled`, on either processor.
fn wait_for_photo(harness: &mut Harness) {
    harness.wait_until("the edited preview", |session| {
        frame_shown(session)
            && session.document().is_some_and(|document| {
                document.preview.status.is_none()
                    && document.preview.histogram_revision == Some(document.edits.revision())
            })
    });
}

fn lut(harness: &mut Harness) -> Option<LutLook> {
    recipe(harness).lut
}

/// How much redder than blue the middle of the photo is.
fn warmth(harness: &mut Harness, name: &str) -> f64 {
    let center = harness.find("viewport").center();
    let shot = harness.capture(name);
    let (x, y) = (center.x.as_f32() as u32, center.y.as_f32() as u32);
    let scale = shot.width() / 1440;
    let mut sum = 0.0;
    for (x, y) in (0..100).flat_map(|dx| (0..100).map(move |dy| (x + dx, y + dy))) {
        let pixel = shot.get_pixel(x * scale, y * scale);
        sum += f64::from(pixel[0]) - f64::from(pixel[2]);
    }
    sum / 10_000.0
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_lut_is_imported_chosen_mixed_and_removed() {
    let Some(mut harness) = opened_tall("luts") else {
        return;
    };
    let downloads = tempfile::tempdir().expect("a folder for the files");
    let warm = cube(downloads.path(), "Warm Film.cube", |[red, green, blue]| {
        [red, green * 0.9, blue * 0.5]
    });
    let faded = cube(downloads.path(), "Faded.cube", |color| {
        color.map(|value| 0.15 + value * 0.7)
    });
    let broken = downloads.path().join("Broken.cube");
    std::fs::write(&broken, "LUT_3D_SIZE 2\n0 0 0\n").expect("the file is written");

    let plain = warmth(&mut harness, "lut-none");
    assert_eq!(harness.lookup("adjustment:lut-amount"), None);

    // One imported file is applied; it is one undo step.
    import(&mut harness, vec![warm.clone()]);
    wait_for_luts(&mut harness, &["Warm Film"]);
    let applied = lut(&mut harness).expect("the LUT is applied");
    assert_eq!((applied.name.as_str(), applied.amount), ("Warm Film", 1.0));
    let full = warmth(&mut harness, "lut-applied");
    assert!(full > plain + 15.0, "{plain} -> {full}");
    harness.keys("secondary-z");
    assert_eq!(lut(&mut harness), None);
    harness.keys("secondary-shift-z");

    drag(&mut harness, "adjustment:lut-amount", -60.0, 0.0);
    wait_for_photo(&mut harness);
    let amount = lut(&mut harness).expect("the LUT is kept").amount;
    assert!((0.2..0.8).contains(&amount), "{amount}");
    let half = warmth(&mut harness, "lut-amount");
    assert!(plain < half && half < full, "{plain} < {half} < {full}");

    // Several files only join the list, and a refused one says why.
    import(&mut harness, vec![faded, broken]);
    wait_for_luts(&mut harness, &["Faded", "Warm Film"]);
    harness.capture("lut-refused");
    assert_eq!(lut(&mut harness).expect("the LUT is kept").amount, amount);
    harness.click(LUT);
    harness.capture("lut-menu");
    harness.click("menu:Warm Film");
    assert_eq!(
        lut(&mut harness).expect("the LUT is kept").amount,
        amount,
        "choosing the current one changes nothing"
    );
    harness.click(LUT);
    harness.click("menu:Faded");
    let faded = lut(&mut harness).expect("the other LUT is applied");
    assert_eq!((faded.name.as_str(), faded.amount), ("Faded", 1.0));
    harness.keys("secondary-z");
    assert_eq!(lut(&mut harness).expect("it is back").amount, amount);

    // The list starts at the photo's LUT.
    harness.click(LUT);
    harness.click("menu:Remove LUT…");
    harness.keys("enter");
    harness.capture("lut-remove");
    assert_eq!(lut(&mut harness).expect("still asking").name, "Warm Film");
    harness.click("button:accept");
    wait_for_luts(&mut harness, &["Faded"]);
    harness.find("lut-problem");
    assert_eq!(lut(&mut harness).expect("the edit keeps it").amount, amount);
    let missing = warmth(&mut harness, "lut-missing");
    assert!((missing - plain).abs() < 2.0, "{plain} -> {missing}");

    // Another file does not take its place.
    let other = cube(downloads.path(), "Other.cube", |color| {
        color.map(|value| value * 0.5)
    });
    import(&mut harness, vec![other]);
    wait_for_luts(&mut harness, &["Faded", "Other"]);
    assert_eq!(
        lut(&mut harness).expect("the edit keeps it").name,
        "Warm Film"
    );
    harness.find("lut-problem");

    // Importing the same file brings it back, whatever it is called.
    let renamed = downloads.path().join("Other name.cube");
    std::fs::rename(&warm, &renamed).expect("the file is renamed");
    import(&mut harness, vec![renamed]);
    wait_for_luts(&mut harness, &["Faded", "Other", "Other name"]);
    assert_eq!(harness.lookup("lut-problem"), None);
    assert_eq!(lut(&mut harness).expect("it was never gone").amount, amount);
    let back = warmth(&mut harness, "lut-back");
    assert!((back - half).abs() < 2.0, "{half} -> {back}");

    harness.click("button:reset-Lut");
    assert_eq!(lut(&mut harness), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_lut_section_is_searched_and_copied() {
    let Some((mut harness, _, second)) = opened("lut-search") else {
        return;
    };
    let downloads = tempfile::tempdir().expect("a folder for the files");
    let film = cube(downloads.path(), "Film.cube", |[red, green, blue]| {
        [red, green, blue * 0.5]
    });
    import(&mut harness, vec![film]);
    wait_for_luts(&mut harness, &["Film"]);
    harness.keys("secondary-f l u t");
    harness.find(LUT);
    harness.find("adjustment:lut-amount");
    assert_eq!(harness.lookup(EXPOSURE), None);
    harness.capture("lut-search");
    harness.keys("escape");

    let look = lut(&mut harness);
    harness.keys("secondary-shift-c");
    harness.click("button:accept");
    harness.open(second);
    assert_eq!(lut(&mut harness), None);
    harness.keys("secondary-shift-v");
    assert_eq!(lut(&mut harness), look);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_lut_whose_file_is_damaged_says_why_it_is_not_applied() {
    let Some((mut harness, ..)) = opened("lut-damaged") else {
        return;
    };
    let downloads = tempfile::tempdir().expect("a folder for the files");
    let same = |color| color;
    let film = cube(downloads.path(), "Film.cube", |[red, green, blue]| {
        [red, green, blue * 0.5]
    });
    import(
        &mut harness,
        vec![film.clone(), cube(downloads.path(), "Same.cube", same)],
    );
    wait_for_luts(&mut harness, &["Film", "Same"]);
    let installed = harness.config.join("luts/Film.cube");
    std::fs::write(installed, "damaged").expect("the installed file is damaged");

    harness.keys("secondary-f l u t");
    harness.click(LUT);
    harness.click("menu:Film");
    wait_for_photo(&mut harness);
    harness.find("lut-problem");
    harness.capture("lut-damaged");

    import(&mut harness, vec![film]);
    wait_for_photo(&mut harness);
    assert_eq!(harness.lookup("lut-problem"), None);
}
