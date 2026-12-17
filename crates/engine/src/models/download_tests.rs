//! Tests of model downloads against a local HTTP server: a verified download installs the model,
//! and a wrong checksum, an unusable file, an HTTP error or a cancel install nothing.

use std::io::{BufRead as _, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::thread::JoinHandle;

use rohditor_neural::UpscaleFactor;
use sha2::Sha256;

use super::*;

/// A temporary data directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rohditor-download-{label}-{}", std::process::id()));
        drop(fs::remove_dir_all(&path));
        fs::create_dir_all(&path).expect("scratch");
        Self(path)
    }

    fn registry(&self) -> ModelRegistry {
        ModelRegistry::new(&self.0)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

/// Serve one request on a local port with `status` and `body`; returns the URL.
fn serve_once(status: &'static str, body: Vec<u8>) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!(
        "http://{}/model.onnx",
        listener.local_addr().expect("address")
    );
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut request = BufReader::new(stream);
        let mut line = String::new();
        while request.read_line(&mut line).expect("request") > 2 {
            line.clear();
        }
        let mut stream = request.into_inner();
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        // The client may hang up early (a cancelled download).
        let _ = stream
            .write_all(header.as_bytes())
            .and_then(|()| stream.write_all(&body));
    });
    (url, server)
}

fn tiny_model() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../neural/tests/data/tiny.onnx");
    fs::read(path).expect("tiny.onnx")
}

fn sha256(bytes: &[u8]) -> &'static str {
    hex(&Sha256::digest(bytes)).leak()
}

fn sky_download(url: String, sha256: &'static str, size: u64) -> ModelDownload {
    ModelDownload {
        role: ModelRole::SkyMask,
        install: DownloadInstall::Single,
        url: url.leak(),
        sha256,
        size,
    }
}

/// Everything in the models directory and below, to show that nothing was left behind.
fn files_below(directory: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.map(|entry| entry.expect("entry")) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() {
            names.extend(
                files_below(&entry.path())
                    .into_iter()
                    .map(|below| format!("{name}/{below}")),
            );
        } else {
            names.push(name);
        }
    }
    names.sort();
    names
}

#[test]
fn a_verified_download_installs_the_model_with_progress() {
    let scratch = Scratch::new("ok");
    let registry = scratch.registry();
    let model = tiny_model();
    let (url, server) = serve_once("200 OK", model.clone());
    let download = sky_download(url, sha256(&model), model.len() as u64);
    let mut reports = Vec::new();

    let installed = registry
        .download(&download, &AtomicBool::new(false), &mut |progress| {
            reports.push(progress);
        })
        .expect("download");
    server.join().expect("server");

    assert_eq!(installed.id, "rohditor-skyseg");
    assert_eq!(installed.role, ModelRole::SkyMask);
    assert_eq!(fs::read(&installed.path).expect("installed"), model);
    assert_eq!(registry.list().models, vec![installed]);
    assert_eq!(
        files_below(registry.directory()),
        vec!["masks/skyseg/model.onnx"]
    );
    let last = reports.last().expect("progress");
    assert_eq!(last.received, model.len() as u64);
    assert_eq!(last.total, model.len() as u64);
}

#[test]
fn a_wrong_checksum_installs_nothing() {
    let scratch = Scratch::new("checksum");
    let registry = scratch.registry();
    let model = tiny_model();
    let (url, server) = serve_once("200 OK", model.clone());
    let download = sky_download(url, sha256(b"another file"), model.len() as u64);

    let error = registry
        .download(&download, &AtomicBool::new(false), &mut |_| {})
        .expect_err("refused");
    server.join().expect("server");

    assert!(error.to_string().contains("SHA-256"), "{error}");
    assert_eq!(files_below(registry.directory()), Vec::<String>::new());
}

#[test]
fn a_file_that_does_not_load_installs_nothing() {
    let scratch = Scratch::new("garbage");
    let registry = scratch.registry();
    let garbage = b"not a model".to_vec();
    let (url, server) = serve_once("200 OK", garbage.clone());
    let download = sky_download(url, sha256(&garbage), garbage.len() as u64);

    let error = registry
        .download(&download, &AtomicBool::new(false), &mut |_| {})
        .expect_err("refused");
    server.join().expect("server");

    assert!(error.to_string().contains("does not load"), "{error}");
    assert_eq!(files_below(registry.directory()), Vec::<String>::new());
}

#[test]
fn an_http_error_or_an_oversized_file_installs_nothing() {
    let scratch = Scratch::new("http");
    let registry = scratch.registry();

    let (url, server) = serve_once("404 Not Found", b"gone".to_vec());
    let download = sky_download(url, sha256(b"gone"), 4);
    let error = registry
        .download(&download, &AtomicBool::new(false), &mut |_| {})
        .expect_err("refused");
    server.join().expect("server");
    assert!(error.to_string().contains("404"), "{error}");

    let large = vec![0; 100];
    let (url, server) = serve_once("200 OK", large.clone());
    let download = sky_download(url, sha256(&large), 10);
    let error = registry
        .download(&download, &AtomicBool::new(false), &mut |_| {})
        .expect_err("refused");
    server.join().expect("server");
    assert!(error.to_string().contains("expected 10"), "{error}");

    assert_eq!(files_below(registry.directory()), Vec::<String>::new());
}

#[test]
fn a_cancelled_download_installs_nothing() {
    let scratch = Scratch::new("cancel");
    let registry = scratch.registry();
    let body = vec![7; 3 * CHUNK];
    let (url, server) = serve_once("200 OK", body.clone());
    let download = sky_download(url, sha256(&body), body.len() as u64);
    let cancel = AtomicBool::new(false);

    let error = registry
        .download(&download, &cancel, &mut |_| {
            cancel.store(true, Ordering::Relaxed);
        })
        .expect_err("cancelled");
    server.join().expect("server");

    assert_eq!(error, DownloadError::Cancelled);
    assert_eq!(files_below(registry.directory()), Vec::<String>::new());
}

#[test]
fn a_cancel_after_the_last_chunk_installs_nothing() {
    let scratch = Scratch::new("cancel-late");
    let registry = scratch.registry();
    let model = tiny_model();
    let (url, server) = serve_once("200 OK", model.clone());
    let download = sky_download(url, sha256(&model), model.len() as u64);
    let cancel = AtomicBool::new(false);

    // The model fits in one chunk, so this cancels after the last one.
    let error = registry
        .download(&download, &cancel, &mut |_| {
            cancel.store(true, Ordering::Relaxed);
        })
        .expect_err("cancelled");
    server.join().expect("server");

    assert_eq!(error, DownloadError::Cancelled);
    assert_eq!(files_below(registry.directory()), Vec::<String>::new());
}

#[test]
fn only_the_mask_and_upscale_models_are_downloadable() {
    for download in &MODEL_DOWNLOADS {
        assert!(matches!(
            download.role,
            ModelRole::SubjectMask | ModelRole::SkyMask | ModelRole::Upscale
        ));
        assert!(download.url.starts_with("https://"), "{}", download.url);
        assert_eq!(download.sha256.len(), 64);
        assert_eq!(ModelDownload::for_role(download.role), Some(download));
    }
    assert_eq!(ModelDownload::for_role(ModelRole::Demosaic), None);
    let subject = ModelDownload::for_role(ModelRole::SubjectMask).expect("subject");
    assert_eq!(subject.name(), "Rohditor Subject (BiRefNet lite)");
    assert_eq!(subject.host(), "github.com");
    let sky = ModelDownload::for_role(ModelRole::SkyMask).expect("sky");
    assert_eq!(sky.name(), "Rohditor Sky (SkySeg)");
    assert_eq!(sky.host(), "huggingface.co");
    let upscale = ModelDownload::for_role(ModelRole::Upscale).expect("upscale");
    assert_eq!(upscale.name(), "Real-ESRGAN general x4v3");
    assert_eq!(upscale.host(), "github.com");
}

/// The shipped upscale download, pointed at a local server.
fn upscale_download(url: String, sha256: &'static str, size: u64) -> ModelDownload {
    ModelDownload {
        url: url.leak(),
        sha256,
        size,
        ..ModelDownload::for_role(ModelRole::Upscale)
            .expect("an upscale download")
            .clone()
    }
}

#[test]
fn a_downloaded_upscale_model_installs_as_a_package_and_is_the_active_upscaler() {
    let scratch = Scratch::new("upscale");
    let registry = scratch.registry();
    let model = tiny_model();
    let (url, server) = serve_once("200 OK", model.clone());
    let download = upscale_download(url, sha256(&model), model.len() as u64);

    let installed = registry
        .download(&download, &AtomicBool::new(false), &mut |_| {})
        .expect("download");
    server.join().expect("server");

    assert_eq!(installed.id, "rohditor-realesrgan-general-x4v3");
    assert_eq!(installed.role, ModelRole::Upscale);
    assert_eq!(installed.name(), download.name());
    assert_eq!(installed.upscale_factors(), vec![UpscaleFactor::X4]);
    assert_eq!(
        files_below(registry.directory()),
        vec![
            "rohditor-realesrgan-general-x4v3/config.json",
            "rohditor-realesrgan-general-x4v3/model_x4.onnx"
        ]
    );
    let listing = registry.list();
    assert!(listing.broken.is_empty(), "{:?}", listing.broken);
    assert_eq!(
        listing.active(ModelRole::Upscale, None).map(|m| &m.id),
        Some(&installed.id)
    );
}

#[test]
fn a_damaged_upscale_download_installs_nothing_and_keeps_the_installed_model() {
    let scratch = Scratch::new("upscale-damaged");
    let registry = scratch.registry();
    let model = tiny_model();
    let (url, server) = serve_once("200 OK", model.clone());
    let download = upscale_download(url, sha256(&model), model.len() as u64);
    registry
        .download(&download, &AtomicBool::new(false), &mut |_| {})
        .expect("first download");
    server.join().expect("server");
    let before = files_below(registry.directory());

    let (url, server) = serve_once("200 OK", model.clone());
    let wrong = upscale_download(url, sha256(b"another file"), model.len() as u64);
    let error = registry
        .download(&wrong, &AtomicBool::new(false), &mut |_| {})
        .expect_err("refused");
    server.join().expect("server");

    assert!(error.to_string().contains("SHA-256"), "{error}");
    assert_eq!(files_below(registry.directory()), before);
}

#[test]
fn a_cancelled_upscale_download_leaves_no_staging_directory_behind() {
    let scratch = Scratch::new("upscale-cancel");
    let registry = scratch.registry();
    let model = tiny_model();
    let (url, server) = serve_once("200 OK", model.clone());
    let download = upscale_download(url, sha256(&model), model.len() as u64);
    let cancel = AtomicBool::new(false);

    // The model fits in one chunk, so this cancels after the fetch and before the install.
    let error = registry
        .download(&download, &cancel, &mut |_| {
            cancel.store(true, Ordering::Relaxed);
        })
        .expect_err("cancelled");
    server.join().expect("server");

    assert_eq!(error, DownloadError::Cancelled);
    // `files_below` lists hidden entries too, so a leftover `.download-*` staging directory
    // with the config and the partial model would show here.
    assert_eq!(files_below(registry.directory()), Vec::<String>::new());
    assert!(registry.list().models.is_empty());
}
