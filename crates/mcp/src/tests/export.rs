//! The export tool and its confirmation, against the fixture shoot: `a.ARW` is saved at +1 EV
//! and turned upright, `b.ARW` and `day2/c.ARW` have no sidecar.
//!
//! The clients differ in what they can ask the user: nothing (the plain `()` client), or a
//! confirmation over the older protocol (a request to the client) or over `2026-07-28` (the
//! tool call is repeated with the answer).

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, ErrorData, Implementation, InitializeResult, ProtocolVersion,
    ServerCapabilities,
};
use rmcp::service::{RequestContext, RunningService, serve_directly};
use rmcp::{ClientHandler, RoleClient, RoleServer, ServiceExt as _};
use rohditor_core::{
    CancellationToken, CollisionPolicy, ExportColorSpace, ExportFormat, ExportSettings,
    OutputBitDepth, PluginFormat, UpscaleFactor,
};
use rohditor_engine::batch_export::BatchNaming;
use rohditor_engine::export_choices::{ExportChoices, save_last};
use rohditor_engine::export_options::{ExportKind, ExportOptions, SizeMode};
use rohditor_engine::export_presets::{ExportPreset, ExportPresetStore};
use serde_json::{Value, json};

use super::{Shoot, call, error_text, structured};
use crate::{ExportRequest, HostError, PhotoHost, PhotoServer};

/// A client that asks its user, who answers `accept` or declines. Keeps every question.
#[derive(Clone)]
struct User {
    accept: bool,
    protocol: ProtocolVersion,
    asked: Arc<Mutex<Vec<String>>>,
}

impl User {
    fn new(accept: bool, protocol: ProtocolVersion) -> Self {
        Self {
            accept,
            protocol,
            asked: Arc::default(),
        }
    }

    fn questions(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl ClientHandler for User {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::builder().enable_elicitation().build(),
            Implementation::new("test-client", "0.0.0"),
        )
        .with_protocol_version(self.protocol.clone())
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        if let ElicitRequestParams::FormElicitationParams { message, .. } = request {
            self.asked.lock().unwrap().push(message);
        }
        let action = if self.accept {
            ElicitationAction::Accept
        } else {
            ElicitationAction::Decline
        };
        Ok(ElicitResult::new(action))
    }
}

impl Shoot {
    /// The server over this shoot, connected to `user`'s client with the protocol it speaks.
    /// From `2026-07-28` on there is no handshake, so each side is given the other's info.
    async fn client_of(&self, user: User) -> RunningService<RoleClient, User> {
        let server = PhotoServer::new(Arc::new(self.host()));
        let (server_side, client_side) = tokio::io::duplex(1 << 20);
        if user.protocol < ProtocolVersion::V_2026_07_28 {
            tokio::spawn(async move { server.serve(server_side).await.unwrap().waiting().await });
            return user.serve(client_side).await.unwrap();
        }
        let client_info = user.get_info();
        let mut server_info = InitializeResult::new(ServerCapabilities::builder().build());
        server_info.protocol_version = user.protocol.clone();
        tokio::spawn(async move {
            serve_directly::<RoleServer, _, _, _, _>(server, server_side, Some(client_info))
                .waiting()
                .await
        });
        serve_directly::<RoleClient, _, _, _, _>(user, client_side, Some(server_info.into()))
    }
}

fn outcomes(results: &Value) -> Vec<(&str, &str)> {
    (results["photos"].as_array().unwrap().iter())
        .map(|photo| {
            (
                photo["outcome"].as_str().unwrap(),
                photo["file"].as_str().unwrap_or(""),
            )
        })
        .collect()
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8])
}

#[tokio::test(flavor = "multi_thread")]
async fn the_export_tool_is_marked_destructive() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let tools = client.list_all_tools().await.unwrap();
    let export = tools.iter().find(|tool| tool.name == "export").unwrap();
    let hints = export.annotations.as_ref().unwrap();
    assert_eq!(hints.destructive_hint, Some(true));
    assert_eq!(hints.read_only_hint, None);
    assert!(export.output_schema.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_cannot_ask_is_refused_unless_the_server_allows_it() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({"paths": [shoot.path("a.ARW")]});
    let error = error_text(call(&client, "export", arguments.clone()).await);
    assert!(error.contains("--allow-export"), "{error}");
    assert!(!shoot.root.join("a-edited.jpg").exists());

    let server = PhotoServer::new(Arc::new(shoot.host())).allow_export(true);
    let (server_side, client_side) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_side).await.unwrap().waiting().await });
    let client = ().serve(client_side).await.unwrap();
    let results = structured(call(&client, "export", arguments).await);
    assert_eq!(results["exported"], 1);
    assert!(is_jpeg(&fs::read(shoot.root.join("a-edited.jpg")).unwrap()));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_confirms_every_setting_before_anything_is_written() {
    for protocol in [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2026_07_28] {
        let shoot = Shoot::new();
        let user = User::new(true, protocol.clone());
        let client = shoot.client_of(user.clone()).await;
        let arguments = json!({
            "paths": [shoot.path("a.ARW"), shoot.path("b.ARW")],
            "format": "png",
            "bit_depth": 16,
            "long_edge": 40,
            "color_space": "display_p3",
            "folder": "day2",
            "file_name": "{seq:2}-{name}",
        });
        let results = structured(call(&client, "export", arguments).await);

        let [question] = user.questions().try_into().unwrap();
        assert!(
            question.starts_with(&format!(
                "Export 2 photos as 16-bit PNG, 40 pixels on the long edge, Display P3, into {}, \
                 named {{seq:2}}-{{name}}.png? Photos whose file exists are skipped.",
                shoot.path("day2")
            )),
            "{protocol:?}: {question}"
        );
        assert!(question.contains(&shoot.path("b.ARW")), "{question}");
        let (first, second) = (shoot.path("day2/01-a.png"), shoot.path("day2/02-b.png"));
        assert_eq!(
            outcomes(&results),
            [("exported", first.as_str()), ("exported", second.as_str())],
            "{protocol:?}"
        );
        let png = image::open(&first).unwrap();
        // `a.ARW` is turned upright: its long edge is now its height.
        assert_eq!((png.width(), png.height()), (27, 40));
        assert_eq!(png.color(), image::ColorType::Rgb16);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_export_writes_nothing() {
    for protocol in [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2026_07_28] {
        let shoot = Shoot::new();
        let user = User::new(false, protocol.clone());
        let client = shoot.client_of(user.clone()).await;
        let arguments = json!({"paths": [shoot.path("a.ARW")]});
        let error = error_text(call(&client, "export", arguments).await);
        assert!(error.contains("did not confirm"), "{protocol:?}: {error}");
        assert_eq!(user.questions().len(), 1);
        assert!(!shoot.root.join("a-edited.jpg").exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_files_are_skipped_or_renamed_never_replaced() {
    let shoot = Shoot::new();
    let user = User::new(true, ProtocolVersion::V_2025_11_25);
    let client = shoot.client_of(user).await;
    let existing = shoot.root.join("a-edited.jpg");
    fs::write(&existing, b"keep me").unwrap();
    let arguments = json!({"paths": [shoot.path("a.ARW")]});

    let results = structured(call(&client, "export", arguments.clone()).await);
    assert_eq!(results["skipped"], 1);
    assert_eq!(
        outcomes(&results),
        [("skipped", shoot.path("a-edited.jpg").as_str())]
    );

    let mut renaming = arguments;
    renaming["if_exists"] = json!("rename");
    let results = structured(call(&client, "export", renaming).await);
    assert_eq!(
        outcomes(&results),
        [("exported", shoot.path("a-edited-1.jpg").as_str())]
    );
    assert_eq!(fs::read(&existing).unwrap(), b"keep me");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_export_that_cannot_run_is_refused_before_the_user_is_asked() {
    let shoot = Shoot::new();
    let user = User::new(true, ProtocolVersion::V_2025_11_25);
    let client = shoot.client_of(user.clone()).await;
    let a = shoot.path("a.ARW");
    for (arguments, expected) in [
        (json!({"paths": []}), "no photos"),
        (
            json!({"paths": [shoot.path("missing.ARW")]}),
            "does not exist",
        ),
        (json!({"paths": [a], "folder": ".."}), "outside the folders"),
        (json!({"paths": [a], "folder": "a.ARW"}), "not a folder"),
        (
            json!({"paths": [a], "format": "png", "quality": 80}),
            "JPEG only",
        ),
        (
            json!({"paths": [a], "bit_depth": 16}),
            "bit_depth is for PNG and TIFF",
        ),
        (
            json!({"paths": [a], "format": "tiff", "bit_depth": 12}),
            "8 or 16",
        ),
        (json!({"paths": [a], "quality": 0}), "quality"),
        (json!({"paths": [a], "long_edge": 0}), "size"),
        (json!({"paths": [a], "file_name": ""}), "empty"),
    ] {
        let error = error_text(call(&client, "export", arguments.clone()).await);
        assert!(error.contains(expected), "{arguments}: {error}");
    }
    assert!(user.questions().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_photo_that_fails_is_reported_and_the_others_still_export() {
    let shoot = Shoot::new();
    fs::write(shoot.root.join("b.ARW"), b"damaged").unwrap();
    let user = User::new(true, ProtocolVersion::V_2025_11_25);
    let client = shoot.client_of(user).await;
    let arguments = json!({"paths": [shoot.path("b.ARW"), shoot.path("a.ARW")]});
    let results = structured(call(&client, "export", arguments).await);
    assert_eq!(
        (results["exported"].clone(), results["failed"].clone()),
        (json!(1), json!(1))
    );
    let failed = &results["photos"][0];
    assert_eq!(failed["outcome"], "failed");
    assert!(
        failed["error"].as_str().unwrap().contains("damaged"),
        "{failed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_holds_only_for_the_export_the_user_was_asked_about() {
    let shoot = Shoot::new();
    let user = User::new(true, ProtocolVersion::V_2026_07_28);
    let client = shoot.client_of(user).await;
    let request = |paths: Value| {
        let Value::Object(arguments) = json!({ "paths": paths }) else {
            unreachable!()
        };
        CallToolRequestParams::new("export").with_arguments(arguments)
    };
    let a = json!([shoot.path("a.ARW")]);

    // A first call asks, and nothing is written until the answer comes back.
    let CallToolResponse::InputRequired(asked) =
        client.call_tool_once(request(a.clone())).await.unwrap()
    else {
        panic!("a first call must ask");
    };
    assert!(!shoot.root.join("a-edited.jpg").exists());
    let state = asked.request_state.unwrap();
    let accepted = BTreeMap::from([("confirm".to_owned(), json!({ "action": "accept" }))]);

    // The answer does not carry over to other photos: they are asked about again.
    let other = request(json!([shoot.path("b.ARW")]))
        .with_request_state(state.clone())
        .with_input_responses(accepted.clone());
    let response = client.call_tool_once(other).await.unwrap();
    assert!(matches!(response, CallToolResponse::InputRequired(_)));
    assert!(!shoot.root.join("b-edited.jpg").exists());

    // Nor to a change the question does not show: it lists only the first ten photos.
    let many = |last: &str| json!([vec![shoot.path("a.ARW"); 11], vec![shoot.path(last)]].concat());
    let CallToolResponse::InputRequired(asked_many) =
        client.call_tool_once(request(many("a.ARW"))).await.unwrap()
    else {
        panic!("a first call must ask");
    };
    let swapped = request(many("b.ARW"))
        .with_request_state(asked_many.request_state.unwrap())
        .with_input_responses(accepted.clone());
    let response = client.call_tool_once(swapped).await.unwrap();
    assert!(matches!(response, CallToolResponse::InputRequired(_)));
    assert!(!shoot.root.join("b-edited.jpg").exists());

    // A repeat that claims to answer but carries no answer is refused.
    let unanswered = request(a.clone()).with_request_state(state.clone());
    let CallToolResponse::Complete(result) = client.call_tool_once(unanswered).await.unwrap()
    else {
        panic!("a repeat must not ask again");
    };
    assert!(error_text(result).contains("without the user's confirmation"));

    // The same export with the answer runs.
    let confirmed = request(a)
        .with_request_state(state)
        .with_input_responses(accepted);
    let CallToolResponse::Complete(result) = client.call_tool_once(confirmed).await.unwrap() else {
        panic!("a confirmed repeat must export");
    };
    assert_eq!(structured(result)["exported"], 1);
}

#[test]
fn a_cancelled_export_stops_before_decoding() {
    let shoot = Shoot::new();
    let host = shoot.host();
    let request = ExportRequest {
        photos: vec![shoot.root.join("a.ARW")],
        settings: ExportOptions::default().core(),
        naming: BatchNaming::default(),
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        host.export(&request, &cancel),
        Err(HostError::Cancelled)
    ));
    assert!(!shoot.root.join("a-edited.jpg").exists());
}

#[test]
fn a_format_whose_plugin_is_missing_is_refused_before_the_user_is_asked() {
    let shoot = Shoot::new();
    let request = ExportRequest {
        photos: vec!["a.ARW".into()],
        settings: ExportSettings {
            format: ExportFormat::Plugin(PluginFormat {
                plugin_id: "gone.webp".to_owned(),
                contribution: "webp".to_owned(),
                label: "WebP".to_owned(),
                extensions: vec!["webp".to_owned()],
                bit_depth: OutputBitDepth::Eight,
                params: BTreeMap::new(),
            }),
            ..ExportSettings::default()
        },
        naming: BatchNaming::default(),
    };
    let error = shoot.host().check_export(&request).unwrap_err();
    assert!(error.to_string().contains("gone.webp"), "{error}");
}

/// The server over `shoot`'s host with the editor's configuration folder, which may allow
/// exports without asking.
async fn client_with_config(shoot: &Shoot) -> RunningService<RoleClient, ()> {
    let server = PhotoServer::new(Arc::new(shoot.host_with_presets())).allow_export(true);
    let (server_side, client_side) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_side).await.unwrap().waiting().await });
    ().serve(client_side).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_export_starts_from_the_users_last_settings_and_what_the_agent_passes_wins() {
    let shoot = Shoot::new();
    let mut last = ExportChoices::default();
    last.options.kind = ExportKind::Png;
    last.options.size_mode = SizeMode::LongEdge;
    last.options.long_edge = 40;
    last.options.kind = ExportKind::Png;
    // Neither of these may reach an agent: it never replaces files or upscales.
    last.options.upscale = Some(UpscaleFactor::X2);
    last.options.overwrite = true;
    last.naming.template = "{name}-web".to_owned();
    last.naming.collision = CollisionPolicy::Overwrite;
    save_last(Some(&shoot.config()), &last).unwrap();
    let client = client_with_config(&shoot).await;

    let results =
        structured(call(&client, "export", json!({"paths": [shoot.path("a.ARW")]})).await);
    assert_eq!(
        outcomes(&results),
        [("exported", shoot.path("a-web.png").as_str())]
    );
    let png = image::open(shoot.root.join("a-web.png")).unwrap();
    assert_eq!(png.height(), 40);

    // Its own choices win over the user's; the file is not replaced.
    let arguments =
        json!({"paths": [shoot.path("a.ARW")], "long_edge": 20, "file_name": "{name}-small"});
    let results = structured(call(&client, "export", arguments).await);
    assert_eq!(
        outcomes(&results),
        [("exported", shoot.path("a-small.png").as_str())]
    );
    assert_eq!(
        image::open(shoot.root.join("a-small.png"))
            .unwrap()
            .height(),
        20
    );
    let results =
        structured(call(&client, "export", json!({"paths": [shoot.path("a.ARW")]})).await);
    assert_eq!(results["skipped"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_preset_decides_what_the_agent_leaves_out() {
    let shoot = Shoot::new();
    let mut choices = ExportChoices::default();
    choices.options.jpeg_quality = 60;
    choices.options.color_space = ExportColorSpace::DisplayP3;
    choices.naming.template = "{name}-social".to_owned();
    choices.naming.collision = CollisionPolicy::AutoRename;
    ExportPresetStore::load(Some(&shoot.config()))
        .save(ExportPreset::new("Social", choices).unwrap())
        .unwrap();
    let client = client_with_config(&shoot).await;

    let arguments = json!({"paths": [shoot.path("a.ARW")], "preset": "social"});
    let results = structured(call(&client, "export", arguments.clone()).await);
    assert_eq!(
        outcomes(&results),
        [("exported", shoot.path("a-social.jpg").as_str())]
    );
    // The preset renames rather than skips.
    let results = structured(call(&client, "export", arguments).await);
    assert_eq!(
        outcomes(&results),
        [("exported", shoot.path("a-social-1.jpg").as_str())]
    );

    // A preset that does not exist is refused, naming the ones that do.
    let error = error_text(
        call(
            &client,
            "export",
            json!({"paths": [shoot.path("a.ARW")], "preset": "Print"}),
        )
        .await,
    );
    assert!(
        error.contains("Print") && error.contains("Social"),
        "{error}"
    );

    // Options the format does not have are still refused, whatever the preset holds.
    let error = error_text(
        call(
            &client,
            "export",
            json!({"paths": [shoot.path("a.ARW")], "format": "png", "quality": 80}),
        )
        .await,
    );
    assert!(error.contains("quality is for JPEG only"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gain_map_last_export_becomes_a_plain_jpeg_for_the_agent() {
    let shoot = Shoot::new();
    let mut last = ExportChoices::default();
    last.options.kind = ExportKind::GainMapJpeg;
    save_last(Some(&shoot.config()), &last).unwrap();
    let client = client_with_config(&shoot).await;

    let arguments = json!({"paths": [shoot.path("a.ARW")], "quality": 80});
    let results = structured(call(&client, "export", arguments).await);
    assert_eq!(results["exported"], 1);
    let bytes = fs::read(shoot.root.join("a-edited.jpg")).unwrap();
    assert!(is_jpeg(&bytes));
    // A plain JPEG carries a single image, no appended gain map.
    assert_eq!(
        bytes
            .windows(2)
            .filter(|pair| pair == &[0xFF, 0xD8])
            .count(),
        1
    );
    // And it has no bit depth to choose.
    let error = error_text(
        call(
            &client,
            "export",
            json!({"paths": [shoot.path("b.ARW")], "bit_depth": 16}),
        )
        .await,
    );
    assert!(error.contains("a JPEG has 8 bits"), "{error}");
}
