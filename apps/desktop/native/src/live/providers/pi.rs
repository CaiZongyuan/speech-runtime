use super::{Api, Catalog, Provider, Value, base_url, secret, text, variable};
use std::path::Path;

fn builtin(id: &str) -> Option<(&'static str, Api, &'static str)> {
    match id {
        "openai" => Some((
            "https://api.openai.com/v1",
            Api::Responses,
            "OPENAI_API_KEY",
        )),
        "anthropic" => Some((
            "https://api.anthropic.com",
            Api::Messages,
            "ANTHROPIC_API_KEY",
        )),
        "deepseek" => Some(("https://api.deepseek.com/v1", Api::Chat, "DEEPSEEK_API_KEY")),
        "openrouter" => Some((
            "https://openrouter.ai/api/v1",
            Api::Chat,
            "OPENROUTER_API_KEY",
        )),
        "groq" => Some(("https://api.groq.com/openai/v1", Api::Chat, "GROQ_API_KEY")),
        "xai" => Some(("https://api.x.ai/v1", Api::Chat, "XAI_API_KEY")),
        _ => None,
    }
}

fn headers(entry: &Value) -> Option<Vec<(String, String)>> {
    entry["headers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, v)| {
            let value = v.as_str()?;
            let resolved = match value.strip_prefix("Bearer ") {
                Some(token) => format!("Bearer {}", secret(token)?),
                None => secret(value)?,
            };
            Some((k.clone(), resolved))
        })
        .collect()
}

impl Catalog {
    pub(super) fn pi(&mut self, dir: &Path) {
        let settings = self.file("pi", &dir.join("settings.json"));
        let models = self.file("pi", &dir.join("models.json"));
        let auth = self.file("pi", &dir.join("auth.json"));
        let default = text(&settings, "defaultProvider");
        let mut entries = models["providers"].as_object().cloned().unwrap_or_default();
        for id in auth
            .as_object()
            .into_iter()
            .flat_map(|a| a.keys().map(String::as_str))
            .chain(default)
        {
            if !entries.contains_key(id) {
                entries.insert(id.to_owned(), Value::Null);
            }
        }
        for (id, entry) in entries {
            let known = builtin(&id);
            let primary = default == Some(&id);
            let url = text(&entry, "baseUrl")
                .or_else(|| known.map(|v| v.0))
                .unwrap_or_default();
            let api = text(&entry, "api")
                .map(Api::parse)
                .or_else(|| known.map(|v| v.1))
                .unwrap_or(Api::Unsupported);
            let mut provider = Provider::new(
                "pi",
                &id,
                text(&entry, "name").unwrap_or(&id),
                url,
                api,
                primary,
            );
            let stored = &auth[&id];
            let declared = text(stored, "type")
                .filter(|v| *v == "api_key")
                .and_then(|_| text(stored, "key"))
                .or_else(|| text(&entry, "apiKey"));
            let key = match declared {
                Some(value) => secret(value),
                None if text(&entry, "baseUrl").is_none() => known.and_then(|v| variable(v.2)),
                None => None,
            };
            if key.is_none() && (declared.is_some() || !stored.is_null()) {
                provider.problem = Some("credentials");
            }
            if entry["authHeader"].as_bool() == Some(true) {
                provider.key(key, true);
            } else {
                provider.pi_key = key;
            }
            if let Some(fields) = headers(&entry) {
                provider.headers.extend(fields);
            } else {
                provider.problem = Some("credentials");
            }
            let origin = provider.base.as_ref().map(|u| u.origin());
            for item in entry["models"].as_array().into_iter().flatten() {
                if text(item, "type").is_some_and(|t| t != "chat") {
                    continue;
                }
                let Some(slug) = text(item, "id") else {
                    continue;
                };
                let Some(model) = provider.model(slug, text(item, "name")) else {
                    continue;
                };
                if let Some(mode) = text(item, "api") {
                    model.api = Api::parse(mode);
                }
                if let Some(url) = text(item, "baseUrl") {
                    // A model override can change the route, never the origin of inherited credentials.
                    model.base = base_url(url).filter(|u| Some(u.origin()) == origin);
                    if model.base.is_none() {
                        model.api = Api::Unsupported;
                    }
                }
                if let Some(fields) = headers(item) {
                    model.headers = fields;
                } else {
                    model.api = Api::Unsupported;
                }
            }
            if primary {
                provider.default_model(text(&settings, "defaultModel"));
            }
            self.push(provider);
        }
    }
}
