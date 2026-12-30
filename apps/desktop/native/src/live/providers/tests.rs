use super::*;
use crate::live::{
    Host,
    tests::{request, wait_for_worker},
};
use serde_json::json;
use std::fs;

#[test]
fn claude_code_resolves_aliases_and_picker_ids_without_exporting_auth() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("settings.json"), json!({
        "env": {"ANTHROPIC_BASE_URL":"http://127.0.0.1:8080/private-prefix", "ANTHROPIC_AUTH_TOKEN":"private-token",
        "ANTHROPIC_DEFAULT_SONNET_MODEL":"alias[1m]", "ANTHROPIC_MODEL":"sonnet"},
        "modelPicker":{"options":[{"model":"alias[1m]"},{"model":"other/ml","label":"Another"}]},
        "hooks":{"text":"private-config"}
    }).to_string()).unwrap();
    let mut catalog = Catalog::default();
    catalog.claude(dir.path());
    let claude = &catalog.providers[0];
    assert_eq!(claude.default_model.as_deref(), Some("alias"));
    assert_eq!(claude.models.len(), 2);
    assert_eq!(claude.models[1].label, "Another");
    assert_eq!(claude.headers[0].1, "Bearer private-token");
    assert_eq!(
        claude.api.target(claude.base.as_ref().unwrap()).unwrap().1,
        "http://127.0.0.1:8080/private-prefix/v1/messages"
    );
    assert!(!json!(catalog).to_string().contains("private"));
}

#[test]
fn codex_reads_catalog_relative_to_config_and_keeps_profile_in_its_provider() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("config.toml"),
        r#"
model_provider = "local"
model = "model-a"
model_catalog_json = "local.json"
[model_providers.local]
name = "Local"
base_url = "http://localhost:8111/v1"
experimental_bearer_token = "private-token"
http_headers = { x-openai-actor-authorization = "private-header" }
wire_api = "responses"
[model_providers.alt]
base_url = "https://example.org/v1"
env_key = "SPEECH_MISSING_TEST_KEY_44E1F8"
wire_api = "chat"
[profiles.small]
model_provider = "alt"
model = "model-b"
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("local.json"),
        r#"{"models":[{"slug":"model-a"},{"slug":"model-c","display_name":"Third"}]}"#,
    )
    .unwrap();
    let mut catalog = Catalog::default();
    catalog.codex(dir.path());
    let active = catalog.providers.iter().find(|p| p.preferred).unwrap();
    assert_eq!(active.models.len(), 2);
    assert_eq!(active.headers.len(), 2);
    assert_eq!(
        active.api.target(active.base.as_ref().unwrap()).unwrap().1,
        "http://localhost:8111/v1/responses"
    );
    let other = catalog.providers.iter().find(|p| !p.preferred).unwrap();
    assert_eq!(other.models.len(), 1);
    assert_eq!(other.models[0].id, "model-b");
    assert_eq!(other.problem, Some("credentials"));
    assert!(!json!(catalog).to_string().contains("private"));
}

#[test]
fn pi_preserves_per_model_dialects_and_refuses_cross_origin_authorization() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("settings.json"),
        r#"{"defaultProvider":"local","defaultModel":"text"}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("auth.json"),
        r#"{"local":{"type":"api_key","key":"private-override"}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("models.json"),json!({"providers":{"local":{
        "api":"openai-completions", "apiKey":"private-config", "baseUrl":"https://example.org/v1/",
        "models":[{"id":"text"},{"id":"response","api":"openai-responses"},
        {"id":"messages","api":"anthropic-messages","baseUrl":"https://example.org"},
        {"id":"foreign","baseUrl":"https://different.example.org/"},{"id":"image","type":"image"}]
    },"dynamic":{"api":"anthropic-messages","baseUrl":"https://example.com","apiKey":"!never-run-this"}}}).to_string()).unwrap();
    let mut catalog = Catalog::default();
    catalog.pi(dir.path());
    let pi = catalog.providers.iter().find(|p| p.preferred).unwrap();
    assert_eq!(pi.pi_key.as_deref(), Some("private-override"));
    assert_eq!(pi.default_model.as_deref(), Some("text"));
    assert_eq!(pi.models.len(), 4);
    assert!(
        pi.models[0].api == Api::Chat
            && pi.models[1].api == Api::Responses
            && pi.models[2].api == Api::Messages
    );
    assert!(pi.responder("foreign").is_err());
    assert!(pi.responder("unlisted").is_err());
    assert!(catalog.responder("pi:dynamic", "text").is_err());
    assert!(!json!(catalog).to_string().contains("private"));
}

#[test]
fn malformed_sources_are_isolated_and_an_untrusted_url_cannot_replace_a_provider() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("models.json"), "{invalid").unwrap();
    let mut host = Host::default();
    host.providers.pi(dir.path());
    assert_eq!(host.providers.warnings, ["pi"]);
    host.providers.push(Provider::new(
        "pi",
        "local",
        "Local",
        "http://localhost:1234/v1",
        Api::Chat,
        true,
    ));
    let action = json!({"type":"realtime","responder":"provider","provider":"pi:local","model":"test",
        "language":"en","speech_language":"en","terms":{"dictionary":""},"endpoint":"https://foreign.example"});
    assert_eq!(request(&mut host, action)["error"], "provider");
    assert!(host.active.is_none());
    for url in [
        "http://example.org",
        "https://id:key@example.org",
        "https://example.org/?key=secret",
        "file:///private",
    ] {
        assert!(base_url(url).is_none());
    }
}

#[test]
#[ignore = "reads installed user providers locally, prints only counts and opens no connections"]
fn installed_provider_inventory() {
    let mut host = Host::default();
    let start = request(&mut host, json!({"type":"providers"}));
    assert_eq!(start["result"]["job"], 7);
    wait_for_worker(&host);
    let result = request(&mut host, json!({"type":"poll","job":7}));
    let data = &result["result"]["catalog"];
    assert!(data["providers"].is_array());
    for p in &host.providers.providers {
        let usable = p
            .models
            .iter()
            .filter(|m| p.responder(&m.id).is_ok())
            .count();
        println!(
            "{} models={} configured={} preferred={} default_ready={}",
            p.source,
            p.models.len(),
            usable,
            p.preferred,
            p.default_model
                .as_deref()
                .is_some_and(|model| p.responder(model).is_ok())
        );
        for (_, value) in &p.headers {
            if value.len() > 12 {
                assert!(!data.to_string().contains(value.as_str()));
            }
        }
    }
    println!("unreadable sources={}", host.providers.warnings.len());
}
