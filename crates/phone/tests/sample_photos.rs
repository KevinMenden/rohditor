//! The sample photos of the test in the iOS simulator, which runs too rarely to notice when the
//! format of the smart preview changes.

use std::error::Error;
use std::fs;
use std::path::Path;

use rohditor_smartpreview::read_smart_preview;

#[test]
fn the_sample_photos_have_the_current_format() -> Result<(), Box<dyn Error>> {
    let folder =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/mobile/integration_test/photos");
    let mut photos = 0;
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "rohsmart")
        {
            read_smart_preview(&path).map_err(|error| {
                format!("{}: {error} (see the README.md beside it)", path.display())
            })?;
            photos += 1;
        }
    }
    assert!(photos > 0);
    Ok(())
}
