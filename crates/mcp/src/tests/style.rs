//! The style skill tools, prompts and resources, against the fixture shoot: `a.ARW` is saved at
//! +1 EV, `b.ARW` and `day2/c.ARW` have no sidecar. The style skills are folders in the
//! configuration directory.

use std::fs;

use base64::Engine as _;
use rmcp::model::{GetPromptRequestParams, ReadResourceRequestParams, ResourceContents};
use rohditor_edit::{EditRecipe, RecipeSection};
use rohditor_engine::named_files::NamedFile as _;
use rohditor_engine::presets::Preset;
use rohditor_engine::style_skills::DIRECTORY;
use serde_json::{Value, json};

use super::{Shoot, call, connect, error_text, structured};

/// What the example image file holds: not a real image, the server serves the bytes as they are.
const EXAMPLE_BYTES: &[u8] = b"\x89PNG-example";

impl Shoot {
    /// Write the style skill "warm-film": +0.7 EV and +0.3 vibrance, with one example image.
    pub(super) fn write_warm_film(&self) {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.7;
        recipe.color.vibrance = 0.3;
        let preset = Preset::new(
            "Warm film",
            &recipe,
            &[RecipeSection::Tone, RecipeSection::Saturation],
        )
        .unwrap();
        let folder = self.config().join(DIRECTORY).join("warm-film");
        fs::create_dir_all(folder.join("examples")).unwrap();
        fs::write(
            folder.join("SKILL.md"),
            "---\nname: warm-film\ndescription: Warm, lifted film look for golden hour\n---\n\
             Keep each photo's white balance. Correct exposure per photo after applying.\n",
        )
        .unwrap();
        fs::write(folder.join("preset.json"), preset.to_json().unwrap()).unwrap();
        fs::write(folder.join("examples/before-after.png"), EXAMPLE_BYTES).unwrap();
    }

    async fn style_client(&self) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
        self.write_warm_film();
        connect(std::sync::Arc::new(self.host_with_presets())).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_and_describes_the_style_skills() {
    let shoot = Shoot::new();
    let client = shoot.style_client().await;

    let list = structured(call(&client, "list_style_skills", json!({})).await);
    let styles = list["styles"].as_array().unwrap();
    assert_eq!(styles.len(), 1);
    assert_eq!(styles[0]["name"], "warm-film");
    assert_eq!(
        styles[0]["description"],
        "Warm, lifted film look for golden hour"
    );
    assert_eq!(styles[0]["sections"], json!(["tone", "saturation"]));
    assert_eq!(
        styles[0]["examples"],
        json!(["rohditor://style-skills/warm-film/examples/before-after.png"])
    );

    let details = structured(call(&client, "get_style_skill", json!({"name": "warm-film"})).await);
    assert!(
        details["instructions"]
            .as_str()
            .unwrap()
            .contains("Keep each photo's white balance"),
        "{details}"
    );
    let message = error_text(call(&client, "get_style_skill", json!({"name": "nope"})).await);
    assert!(message.contains("no style skill"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_skills_lists_none_and_warns_about_broken_ones() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let list = structured(call(&client, "list_style_skills", json!({})).await);
    assert_eq!(list["styles"], json!([]));

    let folder = shoot.config().join(DIRECTORY).join("broken");
    fs::create_dir_all(&folder).unwrap();
    let client = connect(std::sync::Arc::new(shoot.host_with_presets())).await;
    let list = structured(call(&client, "list_style_skills", json!({})).await);
    assert_eq!(list["styles"], json!([]));
    assert!(list["warnings"][0].as_str().unwrap().contains("broken"));
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_style_sets_the_styles_sections_and_leaves_the_rest() {
    let shoot = Shoot::new();
    let client = shoot.style_client().await;

    let arguments = json!({"paths": ["a.ARW", "b.ARW"], "style": "warm-film"});
    let applied = structured(call(&client, "apply_style", arguments).await);
    assert_eq!(applied["sections"], json!(["tone", "saturation"]));
    let changed: Vec<_> = (applied["photos"].as_array().unwrap().iter())
        .map(|photo| photo["changed"].as_bool().unwrap())
        .collect();
    assert_eq!(changed, [true, true]);
    // The style replaced a.ARW's +1 EV but kept its orientation, which is not a style section.
    let a = shoot.saved("a.ARW");
    assert_eq!(a.light.exposure_ev, 0.7);
    assert_eq!(a.color.vibrance, 0.3);
    assert!(a.geometry.orientation_override.is_some());
    assert_eq!(shoot.saved("b.ARW").light.exposure_ev, 0.7);

    // Half the look, only one section: blended from the photo's current values.
    let arguments = json!({
        "paths": ["day2/c.ARW"], "style": "warm-film", "amount": 0.5, "sections": ["tone"],
    });
    structured(call(&client, "apply_style", arguments).await);
    let c = shoot.saved("day2/c.ARW");
    assert!(
        (c.light.exposure_ev - 0.35).abs() < 1e-5,
        "{}",
        c.light.exposure_ev
    );
    assert_eq!(c.color.vibrance, 0.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_style_refuses_unknown_styles_bad_amounts_and_paths_outside_the_roots() {
    let shoot = Shoot::new();
    let client = shoot.style_client().await;
    let message = error_text(
        call(
            &client,
            "apply_style",
            json!({"paths": ["a.ARW"], "style": "nope"}),
        )
        .await,
    );
    assert!(message.contains("no style skill"), "{message}");
    let arguments = json!({"paths": ["a.ARW"], "style": "warm-film", "amount": 1.5});
    let message = error_text(call(&client, "apply_style", arguments).await);
    assert!(message.contains("amount"), "{message}");
    let message = error_text(
        call(
            &client,
            "apply_style",
            json!({"paths": [], "style": "warm-film"}),
        )
        .await,
    );
    assert!(!message.is_empty());
    // Nothing was written by any of the refused calls.
    assert_eq!(shoot.saved("a.ARW").light.exposure_ev, 1.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_style_skill_is_a_prompt() {
    let shoot = Shoot::new();
    let client = shoot.style_client().await;
    let prompts = client.list_all_prompts().await.unwrap();
    let mut names: Vec<_> = prompts.iter().map(|prompt| prompt.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "create_style_skill",
            "edit_like_reference",
            "style-warm-film"
        ]
    );
    let style = prompts
        .iter()
        .find(|p| p.name == "style-warm-film")
        .unwrap();
    assert_eq!(
        style.description.as_deref(),
        Some("Warm, lifted film look for golden hour")
    );
    let argument = &style.arguments.as_ref().unwrap()[0];
    assert_eq!(
        (argument.name.as_str(), argument.required),
        ("photos", Some(true))
    );

    let Value::Object(arguments) = json!({"photos": "b.ARW, day2/c.ARW"}) else {
        unreachable!()
    };
    let request = GetPromptRequestParams::new("style-warm-film").with_arguments(arguments);
    let prompt = client.get_prompt(request).await.unwrap();
    let text = serde_json::to_string(&prompt.messages).unwrap();
    for expected in [
        "b.ARW, day2/c.ARW",
        "apply_style",
        "tone, saturation",
        "Keep each photo's white balance",
        "rohditor://style-skills/warm-film/examples/before-after.png",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    // The built-in prompt still works beside them, and unknown prompts are refused.
    let request = GetPromptRequestParams::new("style-nope");
    assert!(client.get_prompt(request).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_skills_files_are_resources() {
    let shoot = Shoot::new();
    let client = shoot.style_client().await;
    let resources = client.list_all_resources().await.unwrap();
    let mut uris: Vec<_> = resources
        .iter()
        .map(|resource| resource.uri.as_str())
        .collect();
    uris.sort_unstable();
    assert_eq!(
        uris,
        [
            "rohditor://parameters",
            "rohditor://skills/edit-photos/SKILL.md",
            "rohditor://style-skills/warm-film/SKILL.md",
            "rohditor://style-skills/warm-film/examples/before-after.png",
            "rohditor://style-skills/warm-film/preset.json",
        ]
    );

    let read = |uri: &'static str| {
        let client = &client;
        async move {
            client
                .read_resource(ReadResourceRequestParams::new(uri))
                .await
        }
    };
    let skill = read("rohditor://style-skills/warm-film/SKILL.md")
        .await
        .unwrap();
    let ResourceContents::TextResourceContents {
        text, mime_type, ..
    } = &skill.contents[0]
    else {
        panic!("{skill:?}")
    };
    assert!(text.starts_with("---\nname: warm-film"));
    assert_eq!(mime_type.as_deref(), Some("text/markdown"));

    let preset = read("rohditor://style-skills/warm-film/preset.json")
        .await
        .unwrap();
    let ResourceContents::TextResourceContents { text, .. } = &preset.contents[0] else {
        panic!("{preset:?}")
    };
    assert!(Preset::from_json(text.as_bytes()).is_ok());

    let image = read("rohditor://style-skills/warm-film/examples/before-after.png")
        .await
        .unwrap();
    let ResourceContents::BlobResourceContents {
        blob, mime_type, ..
    } = &image.contents[0]
    else {
        panic!("{image:?}")
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(blob)
        .unwrap();
    assert_eq!(bytes, EXAMPLE_BYTES);
    assert_eq!(mime_type.as_deref(), Some("image/png"));

    // Nothing outside the skill's own files is served.
    for refused in [
        "rohditor://style-skills/warm-film/other.txt",
        "rohditor://style-skills/warm-film/examples/../SKILL.md",
        "rohditor://style-skills/nope/SKILL.md",
        "rohditor://style-skills/warm-film",
        "rohditor://elsewhere",
    ] {
        assert!(read(refused).await.is_err(), "{refused}");
    }
}
