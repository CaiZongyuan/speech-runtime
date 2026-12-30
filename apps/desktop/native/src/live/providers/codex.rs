use super::{Api, Catalog, Provider, Value, secret, text, variable};
use std::path::{Path, PathBuf};

fn credential(config: &Value, auth: &Value, builtin: bool) -> Option<String> {
    if let Some(name) = text(config, "env_key") {
        return variable(name);
    }
    if let Some(token) =
        text(config, "experimental_bearer_token").or_else(|| text(config, "api_key"))
    {
        return secret(token);
    }
    if builtin {
        return variable("OPENAI_API_KEY")
            .or_else(|| text(auth, "OPENAI_API_KEY").map(str::to_owned));
    }
    None
}

impl Catalog {
    pub(super) fn codex(&mut self, dir: &Path) {
        let settings = self.file("codex", &dir.join("config.toml"));
        let auth = self.file("codex", &dir.join("auth.json"));
        if settings.is_null() && auth.is_null() && variable("OPENAI_API_KEY").is_none() {
            return;
        }
        let selected = text(&settings, "profile")
            .map(|p| &settings["profiles"][p])
            .unwrap_or(&Value::Null);
        let active = text(selected, "model_provider")
            .or_else(|| text(&settings, "model_provider"))
            .unwrap_or("openai");
        let model = text(selected, "model").or_else(|| text(&settings, "model"));
        let mut providers = settings["model_providers"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if !providers.contains_key(active) {
            providers.insert(active.into(), Value::Null);
        }
        for (key, config) in providers {
            let builtin = key == "openai" && config.is_null();
            let primary = key == active;
            let url = if builtin {
                text(&settings, "openai_base_url").unwrap_or("https://api.openai.com/v1")
            } else {
                text(&config, "base_url").unwrap_or_default()
            };
            let api = Api::parse(text(&config, "wire_api").unwrap_or("responses"));
            let mut provider = Provider::new(
                "codex",
                &key,
                text(&config, "name").unwrap_or(&key),
                url,
                api,
                primary,
            );
            let token = credential(&config, &auth, builtin);
            if token.is_none()
                && ["env_key", "experimental_bearer_token", "api_key"]
                    .iter()
                    .any(|key| text(&config, key).is_some())
            {
                provider.problem = Some("credentials");
            }
            provider.key(token, true);
            for field in ["http_headers", "env_http_headers"] {
                for (name, value) in config[field].as_object().into_iter().flatten() {
                    let Some(v) = value.as_str() else { continue };
                    let value = if field == "env_http_headers" {
                        variable(v)
                    } else {
                        Some(v.to_owned())
                    };
                    if let Some(value) = value {
                        provider.headers.push((name.clone(), value));
                    }
                }
            }
            if let Some(profiles) = settings["profiles"].as_object() {
                for profile in profiles.values() {
                    if text(profile, "model_provider").unwrap_or(active) == key
                        && let Some(id) = text(profile, "model")
                    {
                        provider.model(id, None);
                    }
                }
            }
            let catalog = text(&config, "model_catalog_json").or_else(|| {
                if primary {
                    text(&settings, "model_catalog_json")
                } else {
                    None
                }
            });
            if catalog.is_some() || primary {
                let path = PathBuf::from(catalog.unwrap_or("models_cache.json"));
                let path = if path.is_absolute() {
                    path
                } else {
                    dir.join(path)
                };
                if path.extension().is_some_and(|ext| ext == "json") {
                    let data = self.file("codex", &path);
                    for entry in data["models"].as_array().into_iter().flatten() {
                        if let Some(slug) = text(entry, "slug").or_else(|| text(entry, "id")) {
                            provider.model(slug, text(entry, "display_name"));
                        }
                    }
                }
            }
            if primary {
                provider.default_model(model);
            }
            self.push(provider);
        }
    }
}
