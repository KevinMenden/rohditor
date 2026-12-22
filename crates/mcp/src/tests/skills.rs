//! MCP's Skills extension and the editing guide: what an `rmcp` client lists, gets and reads.

use std::collections::BTreeSet;
use std::fs;
use std::sync::Arc;

use base64::Engine as _;
use rmcp::RoleClient;
use rmcp::model::{
    GetSkillRequestParams, ReadResourceRequestParams, ResourceContents, Skill, SkillResources,
};
use rmcp::service::RunningService;
use rohditor_edit::RecipeSection;
use rohditor_engine::style_skills::DIRECTORY;
use serde_json::{Value, json};

use super::live::live_host;
use super::{Shoot, call, connect};
use crate::ParameterCatalogue;

const EDIT_PHOTOS_URI: &str = "rohditor://skills/edit-photos/SKILL.md";
const WARM_FILM_URI: &str = "rohditor://style-skills/warm-film/SKILL.md";

type Client = RunningService<RoleClient, ()>;

/// Clients of the headless and the live host over `shoot`, which share its style skills.
async fn clients(shoot: &Shoot) -> [Client; 2] {
    let (_app, live) = live_host(shoot);
    let live = Arc::into_inner(live).unwrap();
    let live = Arc::new(live.with_config_directory(Some(shoot.config())));
    [
        connect(Arc::new(shoot.host_with_presets())).await,
        connect(live).await,
    ]
}

async fn listed(client: &Client) -> Vec<Skill> {
    client.list_skills(None).await.unwrap().skills
}

fn names(skills: &[Skill]) -> Vec<&str> {
    skills.iter().map(Skill::name).collect()
}

/// Read every file of `skill` and check it against the manifest; the number of files.
async fn verify_files(client: &Client, skill: &Skill) -> usize {
    let SkillResources::Files(files) = &skill.resources else {
        panic!("{skill:?}")
    };
    for file in files {
        let request = ReadResourceRequestParams::new(file.uri.as_str());
        let read = client.read_resource(request).await.unwrap();
        let bytes = match &read.contents[0] {
            ResourceContents::TextResourceContents { text, .. } => text.clone().into_bytes(),
            ResourceContents::BlobResourceContents { blob, .. } => {
                base64::engine::general_purpose::STANDARD
                    .decode(blob)
                    .unwrap()
            }
            other => panic!("{other:?}"),
        };
        file.verify(&bytes).unwrap();
    }
    files.len()
}

/// The text `get_editing_guide` returns.
async fn guide(client: &Client) -> String {
    let result = call(client, "get_editing_guide", json!({})).await;
    result.content[0].as_text().unwrap().text.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn both_hosts_serve_the_editing_skill_and_the_style_skills() {
    let shoot = Shoot::new();
    shoot.write_warm_film();
    for client in clients(&shoot).await {
        let skills = listed(&client).await;
        assert_eq!(names(&skills), ["edit-photos", "warm-film"]);
        assert_eq!(skills[0].uri, EDIT_PHOTOS_URI);
        assert_eq!(skills[1].uri, WARM_FILM_URI);
        for (skill, file_count) in skills.iter().zip([1, 3]) {
            let request = GetSkillRequestParams::new(skill.uri.as_str());
            assert_eq!(&client.get_skill(request).await.unwrap().skill, skill);
            assert_eq!(verify_files(&client, skill).await, file_count);
        }
        let unknown = GetSkillRequestParams::new("rohditor://skills/nope/SKILL.md");
        assert!(client.get_skill(unknown).await.is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_editing_guide_is_the_skills_text() {
    let shoot = Shoot::new();
    for client in clients(&shoot).await {
        let request = ReadResourceRequestParams::new(EDIT_PHOTOS_URI);
        let read = client.read_resource(request).await.unwrap();
        let ResourceContents::TextResourceContents { text, .. } = &read.contents[0] else {
            panic!("{read:?}")
        };
        assert_eq!(&guide(&client).await, text);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_style_skill_the_extension_cannot_carry_hides_no_other() {
    let shoot = Shoot::new();
    shoot.write_warm_film();
    let styles = shoot.config().join(DIRECTORY);
    let copy = |name: &str, front: &str| {
        let folder = styles.join(name);
        fs::create_dir_all(folder.join("examples")).unwrap();
        fs::copy(
            styles.join("warm-film/preset.json"),
            folder.join("preset.json"),
        )
        .unwrap();
        fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {name}\n{front}\n---\nUse it.\n"),
        )
        .unwrap();
        folder
    };
    copy("licensed", "description: d\nlicense: MIT");
    // The engine reads this description, but it is not valid YAML.
    copy("not-yaml", "description: Warm: film");
    fs::remove_file(copy("broken", "description: d").join("preset.json")).unwrap();
    // Three examples of 6 MiB: each is allowed, together they are too much for one skill.
    let large = copy("large", "description: d");
    for index in 0..3 {
        let example = fs::File::create(large.join(format!("examples/{index}.png"))).unwrap();
        example.set_len(6 * 1024 * 1024).unwrap();
    }

    let client = connect(Arc::new(shoot.host_with_presets())).await;
    let skills = listed(&client).await;
    assert_eq!(names(&skills), ["edit-photos", "licensed", "warm-film"]);
    assert_eq!(skills[1].frontmatter.extra["license"], "MIT");
    // The tools still offer the styles that only the extension cannot carry.
    let styles = super::structured(call(&client, "list_style_skills", json!({})).await);
    let styles: Vec<_> = (styles["styles"].as_array().unwrap().iter())
        .map(|style| style["name"].as_str().unwrap())
        .collect();
    assert_eq!(styles, ["large", "licensed", "not-yaml", "warm-film"]);
    let request = GetSkillRequestParams::new("rohditor://style-skills/large/SKILL.md");
    let error = client.get_skill(request).await.unwrap_err().to_string();
    assert!(error.contains("larger than"), "{error}");
}

/// Every key of the objects in `value`, at any depth: the argument and result names of a schema.
fn keys(value: &Value, into: &mut BTreeSet<String>) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                into.insert(key.clone());
                keys(value, into);
            }
        }
        Value::Array(values) => values.iter().for_each(|value| keys(value, into)),
        _ => {}
    }
}

/// The guide writes every name in backticks. Each must be a tool, a parameter, a section, or an
/// argument, result or choice of a tool, so that renaming one without the guide fails here.
#[tokio::test(flavor = "multi_thread")]
async fn every_name_in_the_guide_exists() {
    let shoot = Shoot::new();
    let [_, live] = clients(&shoot).await;
    let tools = live.list_all_tools().await.unwrap();
    let mut known: BTreeSet<String> = tools.iter().map(|tool| tool.name.to_string()).collect();
    for tool in &tools {
        keys(&Value::Object((*tool.input_schema).clone()), &mut known);
        if let Some(schema) = &tool.output_schema {
            keys(&Value::Object((**schema).clone()), &mut known);
        }
    }
    let catalogue = ParameterCatalogue::new();
    known.extend(catalogue.parameters.iter().map(|p| p.name.to_owned()));
    for section in RecipeSection::ALL {
        let name = serde_json::to_value(section).unwrap();
        known.insert(name.as_str().unwrap().to_owned());
    }
    // Values rather than names: preview variants and percentiles.
    known.extend(["edited", "unedited", "p1", "p50", "p99"].map(str::to_owned));

    let text = guide(&live).await;
    let quoted: Vec<_> = text.split('`').skip(1).step_by(2).collect();
    assert!(quoted.contains(&"set_parameters"), "{quoted:?}");
    for name in quoted {
        // A JSON example: its keys are the names.
        if name.starts_with('{') {
            let mut names = BTreeSet::new();
            keys(&serde_json::from_str(name).unwrap(), &mut names);
            names.remove("add");
            assert!(names.is_subset(&known), "{name}");
        } else {
            assert!(known.contains(name), "the guide names `{name}`");
        }
    }
}
