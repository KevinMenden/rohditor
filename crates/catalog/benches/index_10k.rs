use std::path::PathBuf;

use criterion::{Criterion, black_box, criterion_group, criterion_main};
use rohditor_catalog::index::{CatalogIndex, FileStamp, IndexQuery, PhotoRecord};
use rohditor_sidecar::marks::{ColorLabel, PhotoMarks, PickFlag};

const LIBRARY_SIZE: usize = 10_000;

fn synthetic_records(count: usize) -> Vec<PhotoRecord> {
    let cameras = [
        ("Sony", "ILCE-7M4", "Sony ILCE-7M4"),
        ("Sony", "ILCE-7CR", "Sony ILCE-7CR"),
        ("Canon", "EOS R5", "Canon EOS R5"),
        ("Nikon", "Z8", "Nikon Z8"),
        ("Panasonic", "DC-S5M2", "Panasonic DC-S5M2"),
    ];
    let lenses = [
        "Sony FE 35mm F1.8",
        "Sony FE 85mm F1.4 GM",
        "Canon RF 50mm F1.2L",
        "NIKKOR Z 24-70mm f/2.8 S",
        "LUMIX S 20-60mm F3.5-5.6",
    ];
    let isos = [100, 200, 400, 800, 1600, 3200, 6400];
    let apertures = [1.4, 1.8, 2.0, 2.8, 4.0, 5.6, 8.0, 11.0];
    let focals = [24.0, 35.0, 50.0, 70.0, 85.0, 135.0];
    let keywords_pool = [
        "landscape",
        "portrait",
        "street",
        "travel",
        "night",
        "architecture",
        "wildlife",
        "macro",
    ];

    (0..count)
        .map(|i| {
            let (make, model, label) = cameras[i % cameras.len()];
            let lens = lenses[i % lenses.len()];
            let year = 2020 + (i % 6);
            let month = 1 + (i % 12);
            let day = 1 + (i % 28);
            let folder = format!("/library/{year}/{month:02}");
            let file_name = format!("DSC{i:05}.ARW");
            let rating = u8::try_from(i % 6).unwrap_or(0);
            let color_label = match i % 10 {
                0 => Some(ColorLabel::Red),
                1 => Some(ColorLabel::Yellow),
                2 => Some(ColorLabel::Green),
                3 => Some(ColorLabel::Blue),
                4 => Some(ColorLabel::Purple),
                _ => None,
            };
            let flag = match i % 4 {
                0 => PickFlag::Picked,
                1 => PickFlag::Rejected,
                _ => PickFlag::Unflagged,
            };
            let keywords = if i % 3 == 0 {
                vec![
                    keywords_pool[i % keywords_pool.len()].to_owned(),
                    keywords_pool[(i + 3) % keywords_pool.len()].to_owned(),
                ]
            } else {
                Vec::new()
            };

            PhotoRecord {
                path: PathBuf::from(format!("{folder}/{file_name}")),
                copy: None,
                file_name,
                raw_stamp: FileStamp {
                    size_bytes: 32_000_000 + i64::try_from(i).unwrap_or(0),
                    modified_unix_nanos: Some(
                        1_700_000_000_000_000_000 + i64::try_from(i).unwrap_or(0),
                    ),
                },
                sidecar_stamp: None,
                camera_make: Some(make.to_owned()),
                camera_model: Some(model.to_owned()),
                camera_label: Some(label.to_owned()),
                lens_make: None,
                lens_model: Some(lens.to_owned()),
                lens_label: Some(lens.to_owned()),
                captured_at: Some(format!("{year:04}-{month:02}-{day:02} 12:00:00")),
                iso: Some(isos[i % isos.len()]),
                aperture: Some(apertures[i % apertures.len()]),
                focal_length: Some(focals[i % focals.len()]),
                exposure_time: Some(1.0 / 250.0),
                marks: PhotoMarks {
                    rating,
                    label: color_label,
                    flag,
                },
                keywords,
            }
        })
        .collect()
}

fn bench_index_10k(c: &mut Criterion) {
    let records = synthetic_records(LIBRARY_SIZE);

    let mut group = c.benchmark_group("catalog_index_10k");
    group.sample_size(10);
    group.bench_function("insert_10k_photos", |b| {
        b.iter(|| {
            let mut index = CatalogIndex::open_in_memory().expect("open");
            index
                .upsert_photos_batch(black_box(&records))
                .expect("insert 10k");
            index
        });
    });

    let mut populated = CatalogIndex::open_in_memory().expect("open");
    populated
        .upsert_photos_batch(&records)
        .expect("populate 10k");

    let filtered_query = IndexQuery {
        camera: Some("Sony ILCE-7M4".to_owned()),
        date_from: Some("2022-01-01".to_owned()),
        date_to: Some("2024-12-31".to_owned()),
        iso_min: Some(200),
        iso_max: Some(1600),
        min_rating: 3,
        flag: Some(PickFlag::Picked),
        keyword: Some("portrait".to_owned()),
        ..IndexQuery::default()
    };

    group.bench_function("query_filtered_10k", |b| {
        b.iter(|| {
            let rows = populated.query(black_box(&filtered_query)).expect("query");
            black_box(rows.len())
        });
    });

    let text_query = IndexQuery {
        text: Some("sony".to_owned()),
        min_rating: 4,
        ..IndexQuery::default()
    };

    group.bench_function("query_text_10k", |b| {
        b.iter(|| {
            let rows = populated.query(black_box(&text_query)).expect("query");
            black_box(rows.len())
        });
    });

    group.bench_function("facets_10k", |b| {
        b.iter(|| black_box(populated.facets().expect("facets")));
    });

    group.finish();
}

criterion_group!(benches, bench_index_10k);
criterion_main!(benches);
