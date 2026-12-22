//! Making a style skill from edited photos, against the fixture shoot: `a.ARW` is saved at +1 EV
//! and turned upright, `b.ARW` and `day2/c.ARW` have no sidecar.

use std::fs;
use std::sync::Arc;

use rmcp::RoleClient;
use rmcp::model::GetPromptRequestParams;
use rmcp::service::RunningService;
use rohditor_edit::RecipeSection;
use rohditor_engine::persistence::save_recipe;
use rohditor_engine::style_skills::{DIRECTORY, StyleSkills};
use serde_json::{Value, json};

use super::{Shoot, call, connect, error_text, structured};

impl Shoot {
    /// A client over photos edited alike: `a.ARW` at +1 EV and +0.2 vibrance, `b.ARW` at
    /// +0.5 EV and +0.4 vibrance; `b.ARW` alone has clarity.
    async fn alike_client(&self) -> RunningService<RoleClient, ()> {
        let mut a = self.saved("a.ARW");
        a.color.vibrance = 0.2;
        save_recipe(&self.root.join("a.ARW"), &a).unwrap();
        let mut b = rohditor_core::default_recipe(None);
        b.light.exposure_ev = 0.5;
        b.color.vibrance = 0.4;
        b.presence.clarity = 0.3;
        save_recipe(&self.root.join("b.ARW"), &b).unwrap();
        connect(Arc::new(self.host_with_presets())).await
    }
}

fn request(paths: &[&str]) -> Value {
    json!({
        "name": "soft-lift",
        "description": "A soft, lifted look for portraits",
        "instructions": "Correct exposure per photo.",
        "paths": paths,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_style_is_the_average_of_what_the_photos_share() {
    let shoot = Shoot::new();
    let client = shoot.alike_client().await;
    let saved = structured(call(&client, "save_style_skill", request(&["a.ARW", "b.ARW"])).await);
    // Not presence, which only one photo changed, nor a.ARW's orientation.
    let sections = saved["sections"].as_array().unwrap();
    assert!(sections.contains(&json!("tone")), "{saved}");
    assert!(sections.contains(&json!("saturation")), "{saved}");
    assert!(!sections.contains(&json!("presence")), "{saved}");
    assert!(!sections.contains(&json!("geometry")), "{saved}");
    assert_eq!(saved["examples"].as_array().unwrap().len(), 4);

    let skills = StyleSkills::load(Some(&shoot.config()));
    let skill = skills.find("soft-lift").unwrap();
    assert_eq!(skill.description, "A soft, lifted look for portraits");
    assert_eq!(skill.instructions, "Correct exposure per photo.");
    // a.ARW is turned upright, so its after image is, and its before image is not.
    let size = |name: &str| {
        let path = skill.file(&format!("examples/{name}")).unwrap();
        let image = image::load_from_memory(&fs::read(path).unwrap()).unwrap();
        (image.width(), image.height())
    };
    assert_eq!(size("1-before.jpg"), (96, 64));
    assert_eq!(size("1-after.jpg"), (64, 96));
    assert_eq!(size("2-after.jpg"), (96, 64));

    // The new style applies at once.
    let arguments = json!({"paths": ["day2/c.ARW"], "style": "soft-lift"});
    structured(call(&client, "apply_style", arguments).await);
    let c = shoot.saved("day2/c.ARW");
    assert!((c.light.exposure_ev - 0.75).abs() < 1e-5);
    assert!((c.color.vibrance - 0.3).abs() < 1e-5);
    assert_eq!(c.presence.clarity, 0.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_can_name_the_sections() {
    let shoot = Shoot::new();
    let client = shoot.alike_client().await;
    let mut arguments = request(&["b.ARW"]);
    arguments["sections"] = json!(["presence"]);
    let saved = structured(call(&client, "save_style_skill", arguments).await);
    assert_eq!(saved["sections"], json!(["presence"]));
    let skills = StyleSkills::load(Some(&shoot.config()));
    let preset = &skills.find("soft-lift").unwrap().preset;
    assert_eq!(preset.sections(), [RecipeSection::Presence]);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_styles_write_nothing() {
    let shoot = Shoot::new();
    let client = shoot.alike_client().await;
    let with = |key: &str, value: Value| {
        let mut arguments = request(&["a.ARW"]);
        arguments[key] = value;
        arguments
    };
    for (arguments, expected) in [
        (with("name", json!("Soft Lift")), "not a skill name"),
        (with("description", json!(" ")), "description is empty"),
        (with("instructions", json!("")), "instructions is empty"),
        (with("paths", json!([])), "1 to 4 photos"),
        (
            with(
                "paths",
                json!(["a.ARW", "a.ARW", "a.ARW", "a.ARW", "a.ARW"]),
            ),
            "1 to 4 photos",
        ),
        (with("paths", json!(["day2/c.ARW"])), "no edits"),
        (with("sections", json!([])), "name the sections"),
        (with("paths", json!(["../outside.ARW"])), "outside"),
    ] {
        let message = error_text(call(&client, "save_style_skill", arguments).await);
        assert!(message.contains(expected), "{expected}: {message}");
    }
    assert!(!shoot.config().join(DIRECTORY).exists());

    structured(call(&client, "save_style_skill", request(&["a.ARW"])).await);
    let message = error_text(call(&client, "save_style_skill", request(&["b.ARW"])).await);
    assert!(message.contains("exists"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_create_style_skill_prompt_names_the_photos_and_the_tool() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let Value::Object(arguments) = json!({"name": "Soft lift", "photos": "a.ARW, b.ARW"}) else {
        unreachable!()
    };
    let request = GetPromptRequestParams::new("create_style_skill").with_arguments(arguments);
    let prompt = client.get_prompt(request).await.unwrap();
    let text = serde_json::to_string(&prompt.messages).unwrap();
    for expected in ["a.ARW, b.ARW", "Soft lift", "get_edits", "save_style_skill"] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}
