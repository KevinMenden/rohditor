use std::fs;
use std::path::PathBuf;

use super::*;
use crate::marks::{ColorLabel, PhotoMarks, PickFlag};

const LIGHTROOM: &str = include_str!("fixtures/lightroom.xmp");
const CAPTURE_ONE: &str = include_str!("fixtures/capture_one.xmp");
const DARKTABLE: &str = include_str!("fixtures/darktable.xmp");

fn marks(rating: u8, label: Option<ColorLabel>, flag: PickFlag) -> PhotoMarks {
    PhotoMarks {
        rating,
        label,
        flag,
    }
}

fn update(marks: PhotoMarks) -> XmpUpdate<'static> {
    XmpUpdate {
        marks,
        keywords: None,
    }
}

fn keywords(list: &[&str]) -> Vec<String> {
    list.iter().map(|&keyword| keyword.to_owned()).collect()
}

#[test]
fn reads_a_lightroom_file_with_attributes_and_keyword_paths() {
    let metadata = parse(LIGHTROOM).expect("parse");
    assert_eq!(
        metadata.marks,
        marks(4, Some(ColorLabel::Blue), PickFlag::Unflagged)
    );
    // The bag, then the hierarchical path split into its parts; "Paris" once.
    assert_eq!(
        metadata.keywords,
        keywords(&["Paris", "street & night", "Places", "Europe"])
    );
}

#[test]
fn reads_a_capture_one_file_with_elements_in_two_descriptions() {
    let metadata = parse(CAPTURE_ONE).expect("parse");
    assert_eq!(
        metadata.marks,
        marks(2, Some(ColorLabel::Green), PickFlag::Unflagged)
    );
    assert_eq!(metadata.keywords, keywords(&["portrait", "studio"]));
}

#[test]
fn reads_a_darktable_file_where_minus_one_is_a_rejection() {
    let metadata = parse(DARKTABLE).expect("parse");
    assert_eq!(
        metadata.marks,
        marks(0, Some(ColorLabel::Yellow), PickFlag::Rejected)
    );
    assert!(metadata.keywords.is_empty());
}

#[test]
fn reads_properties_under_other_prefixes_and_ignores_unknown_values() {
    let xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <r:Description xmlns:a="http://ns.adobe.com/xap/1.0/" a:Rating="3.0" a:Label="Orange"/>
        </r:RDF></x:xmpmeta>"#;
    // A color Rohditor has no name for is no label.
    assert_eq!(
        parse(xml).expect("parse").marks,
        marks(3, None, PickFlag::Unflagged)
    );
    let nonsense = xml.replace("3.0", "9");
    assert_eq!(
        parse(&nonsense).expect("parse").marks,
        PhotoMarks::default()
    );
}

#[test]
fn text_that_is_not_xml_is_an_error_and_a_file_without_description_cannot_be_written() {
    assert!(parse("<a><b></a>").is_err());
    let empty = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"/>"#;
    assert_eq!(parse(empty).expect("parse"), XmpMetadata::default());
    assert_eq!(
        merge(Some(empty), &update(marks(1, None, PickFlag::Unflagged))),
        Err(XmpError::NoDescription)
    );
}

#[test]
fn changing_marks_in_a_lightroom_file_edits_only_those_attributes() {
    let merged = merge(
        Some(LIGHTROOM),
        &update(marks(5, Some(ColorLabel::Purple), PickFlag::Picked)),
    )
    .expect("merge");
    // Everything else, develop settings and keywords included, is byte for byte the same.
    let expected = LIGHTROOM
        .replace("xmp:Rating=\"4\"", "xmp:Rating=\"5\"")
        .replace("xmp:Label=\"Blue\"", "xmp:Label=\"Purple\"");
    assert_eq!(merged, expected);
}

#[test]
fn clearing_a_label_removes_the_attribute_and_the_space_before_it() {
    let merged = merge(
        Some(LIGHTROOM),
        &update(marks(4, None, PickFlag::Unflagged)),
    )
    .expect("merge");
    assert_eq!(merged, LIGHTROOM.replace("\n   xmp:Label=\"Blue\"", ""));
}

#[test]
fn a_file_that_already_says_the_same_comes_back_unchanged() {
    let same = update(marks(4, Some(ColorLabel::Blue), PickFlag::Picked));
    assert_eq!(merge(Some(LIGHTROOM), &same).expect("merge"), LIGHTROOM);
    // A label's own spelling is kept.
    let shouting = LIGHTROOM.replace("\"Blue\"", "\"BLUE\"");
    assert_eq!(merge(Some(&shouting), &same).expect("merge"), shouting);
}

#[test]
fn elements_are_changed_in_place_and_the_other_description_is_untouched() {
    let merged = merge(
        Some(CAPTURE_ONE),
        &update(marks(0, None, PickFlag::Unflagged)),
    )
    .expect("merge");
    let expected = CAPTURE_ONE
        .replace("<xmp:Rating>2</xmp:Rating>", "<xmp:Rating>0</xmp:Rating>")
        .replace("      <xmp:Label>Green</xmp:Label>\n", "");
    assert_eq!(merged, expected);
}

#[test]
fn a_rejection_is_rating_minus_one_and_darktables_history_survives() {
    let picked = merge(
        Some(DARKTABLE),
        &update(marks(3, Some(ColorLabel::Yellow), PickFlag::Unflagged)),
    )
    .expect("merge");
    assert_eq!(
        picked,
        DARKTABLE.replace("xmp:Rating=\"-1\"", "xmp:Rating=\"3\"")
    );

    let rejected = merge(
        Some(&picked),
        &update(marks(3, Some(ColorLabel::Yellow), PickFlag::Rejected)),
    )
    .expect("merge");
    assert_eq!(rejected, DARKTABLE);
}

#[test]
fn rejecting_a_rated_photo_gives_up_its_stars_in_the_file() {
    // A photo rated 4 in Lightroom, rejected here: the file says -1, the stars are gone.
    let rejected = merge(
        Some(LIGHTROOM),
        &update(marks(4, Some(ColorLabel::Blue), PickFlag::Rejected)),
    )
    .expect("merge");
    assert_eq!(
        rejected,
        LIGHTROOM.replace("xmp:Rating=\"4\"", "xmp:Rating=\"-1\"")
    );
    let read = parse(&rejected).expect("parse");
    assert_eq!(
        (read.marks.rating, read.marks.flag),
        (0, PickFlag::Rejected)
    );

    // Un-rejecting in Rohditor, which still holds the 4 in its own sidecar, restores it.
    let restored = merge(
        Some(&rejected),
        &update(marks(4, Some(ColorLabel::Blue), PickFlag::Unflagged)),
    )
    .expect("merge");
    assert_eq!(restored, LIGHTROOM);
    // A photo that was only rejected here has nothing to restore: it ends at 0 stars.
    let bare = merge(
        Some(&rejected),
        &update(marks(0, Some(ColorLabel::Blue), PickFlag::Unflagged)),
    )
    .expect("merge");
    assert_eq!(parse(&bare).expect("parse").marks.rating, 0);
}

#[test]
fn keywords_are_replaced_added_or_removed_only_when_given() {
    let new = keywords(&["a < b", "Paris"]);
    let merged = merge(
        Some(LIGHTROOM),
        &XmpUpdate {
            marks: marks(4, Some(ColorLabel::Blue), PickFlag::Unflagged),
            keywords: Some(&new),
        },
    )
    .expect("merge");
    assert!(merged.contains(
        "<dc:subject><rdf:Bag><rdf:li>a &lt; b</rdf:li><rdf:li>Paris</rdf:li></rdf:Bag></dc:subject>"
    ));
    assert!(merged.contains("<lr:hierarchicalSubject>"), "{merged}");
    assert_eq!(parse(&merged).expect("parse").keywords[..2], new[..]);

    let cleared = merge(
        Some(CAPTURE_ONE),
        &XmpUpdate {
            marks: marks(2, Some(ColorLabel::Green), PickFlag::Unflagged),
            keywords: Some(&[]),
        },
    )
    .expect("merge");
    assert!(!cleared.contains("dc:subject"), "{cleared}");
    assert!(cleared.contains("<COS:SessionName>shoot 7</COS:SessionName>"));

    // Without keywords in the update the file's own are kept.
    let kept = merge(
        Some(CAPTURE_ONE),
        &update(marks(1, Some(ColorLabel::Green), PickFlag::Unflagged)),
    )
    .expect("merge");
    assert_eq!(
        parse(&kept).expect("parse").keywords,
        keywords(&["portrait", "studio"])
    );
}

#[test]
fn a_new_file_holds_the_marks_and_keywords_and_reads_back() {
    let words = keywords(&["bird", "sky"]);
    let created = merge(
        None,
        &XmpUpdate {
            marks: marks(3, Some(ColorLabel::Red), PickFlag::Unflagged),
            keywords: Some(&words),
        },
    )
    .expect("merge");
    assert!(created.starts_with("<?xpacket begin="), "{created}");
    assert!(created.contains("xmp:Rating=\"3\""), "{created}");
    let metadata = parse(&created).expect("parse");
    assert_eq!(
        metadata.marks,
        marks(3, Some(ColorLabel::Red), PickFlag::Unflagged)
    );
    assert_eq!(metadata.keywords, words);

    // Nothing to say, nothing added.
    let blank = merge(None, &update(PhotoMarks::default())).expect("merge");
    assert_eq!(parse(&blank).expect("parse"), XmpMetadata::default());
    assert!(!blank.contains("xmp:Rating"), "{blank}");
}

#[test]
fn missing_namespaces_are_declared_where_properties_are_added() {
    let xml = concat!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n",
        " <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
        "  <rdf:Description rdf:about=\"\" xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\" crs:Exposure2012=\"+1.0\">\n",
        "  </rdf:Description>\n",
        " </rdf:RDF>\n",
        "</x:xmpmeta>\n",
    );
    let words = keywords(&["x"]);
    let merged = merge(
        Some(xml),
        &XmpUpdate {
            marks: marks(2, None, PickFlag::Unflagged),
            keywords: Some(&words),
        },
    )
    .expect("merge");
    assert!(
        merged.contains("xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\""),
        "{merged}"
    );
    assert!(
        merged.contains("xmlns:dc=\"http://purl.org/dc/elements/1.1/\""),
        "{merged}"
    );
    assert!(merged.contains("crs:Exposure2012=\"+1.0\""));
    let metadata = parse(&merged).expect("parse");
    assert_eq!(metadata.marks.rating, 2);
    assert_eq!(metadata.keywords, words);
}

#[test]
fn a_prefix_bound_to_another_namespace_is_not_overwritten() {
    let xml = concat!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">",
        "<rdf:Description xmlns:xmp=\"http://example.com/other/\"/></rdf:RDF></x:xmpmeta>",
    );
    assert_eq!(
        merge(Some(xml), &update(marks(1, None, PickFlag::Unflagged))),
        Err(XmpError::PrefixConflict("xmp"))
    );
}

#[test]
fn candidate_paths_cover_lightroom_and_darktable_naming() {
    let source = PathBuf::from("/shoot/DSC001.ARW");
    assert_eq!(default_path(&source), PathBuf::from("/shoot/DSC001.xmp"));
    assert_eq!(
        candidate_paths(&source),
        vec![
            PathBuf::from("/shoot/DSC001.xmp"),
            PathBuf::from("/shoot/DSC001.ARW.xmp")
        ]
    );
}

#[test]
fn the_first_existing_file_is_read_and_a_broken_one_is_skipped() {
    let directory = std::env::temp_dir().join(format!("rohditor-xmp-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("create directory");
    let source = directory.join("A.ARW");
    assert!(read_beside(&source).is_none());

    fs::write(directory.join("A.ARW.xmp"), DARKTABLE).expect("write darktable");
    let (path, metadata) = read_beside(&source).expect("darktable file");
    assert_eq!(path, directory.join("A.ARW.xmp"));
    assert_eq!(metadata.marks.flag, PickFlag::Rejected);

    // photo.xmp comes first when both exist.
    fs::write(directory.join("A.xmp"), LIGHTROOM).expect("write lightroom");
    let (path, metadata) = read_beside(&source).expect("lightroom file");
    assert_eq!(path, directory.join("A.xmp"));
    assert_eq!(metadata.marks.rating, 4);
    assert_eq!(existing_paths(&source).len(), 2);

    fs::write(directory.join("A.xmp"), "<a><b></a>").expect("write broken");
    assert!(read_beside(&source).is_none());
    let _ = fs::remove_dir_all(&directory);
}

/// Lightroom reads a keyword from its path too, so a removed one must not stay there.
#[test]
fn the_paths_of_removed_keywords_go_and_the_others_stay_as_they_are() {
    let with = |list: &[&str]| {
        let update = XmpUpdate {
            marks: marks(4, Some(ColorLabel::Blue), PickFlag::Unflagged),
            keywords: Some(&keywords(list)),
        };
        parse_paths(&merge(Some(TWO_PATHS), &update).expect("merge"))
    };
    let (paris, heron) = ("Places|Europe|Paris", "Animals|Heron");
    assert_eq!(with(&["paris", "heron", "sea"]), [paris, heron]);
    // Without its parents the path still names a keyword that is there.
    assert_eq!(with(&["Paris"]), [paris]);
    assert_eq!(with(&["Europe"]), [""; 0]);
    let cleared = merge(
        Some(TWO_PATHS),
        &XmpUpdate {
            marks: PhotoMarks::default(),
            keywords: Some(&[]),
        },
    )
    .expect("merge");
    assert!(parse(&cleared).expect("parse").keywords.is_empty());
    assert!(!cleared.contains("hierarchicalSubject>"), "{cleared}");
}

const TWO_PATHS: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:lr="http://ns.adobe.com/lightroom/1.0/">
  <dc:subject><rdf:Bag><rdf:li>Paris</rdf:li><rdf:li>Heron</rdf:li></rdf:Bag></dc:subject>
  <lr:hierarchicalSubject><rdf:Bag><rdf:li>Places|Europe|Paris</rdf:li><rdf:li>Animals|Heron</rdf:li></rdf:Bag></lr:hierarchicalSubject>
 </rdf:Description></rdf:RDF></x:xmpmeta>"#;

fn parse_paths(xml: &str) -> Vec<String> {
    let scan = scan(xml).expect("scan");
    scan.occurrences(Property::HierarchicalSubject)
        .flat_map(|value| value.items.clone())
        .collect()
}
