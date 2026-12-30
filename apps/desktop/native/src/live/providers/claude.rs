use super::{Api, Catalog, Provider, Value, secret, text, variable};
use std::path::Path;

fn model_id<'a>(s: &'a str, env: &'a Value) -> &'a str {
    let name = match s {
        "opus" | "sonnet" | "haiku" => text(
            env,
            &format!("ANTHROPIC_DEFAULT_{}_MODEL", s.to_ascii_uppercase()),
        )
        .unwrap_or(s),
        _ => s,
    };
    // Claude Code uses the suffix as a local context-window setting.
    name.strip_suffix("[1m]")
        .or_else(|| name.strip_suffix("[1M]"))
        .unwrap_or(name)
}

impl Catalog {
    pub(super) fn claude(&mut self, dir: &Path) {
        let settings = self.file("claude", &dir.join("settings.json"));
        let vars = &settings["env"];
        let option = |k: &str| text(vars, k).map(str::to_owned).or_else(|| variable(k));
        let url = option("ANTHROPIC_BASE_URL");
        if settings.is_null()
            && url.is_none()
            && variable("ANTHROPIC_API_KEY").is_none()
            && variable("ANTHROPIC_AUTH_TOKEN").is_none()
        {
            return;
        }
        let mut provider = Provider::new(
            "claude",
            "default",
            "Claude Code",
            url.as_deref().unwrap_or("https://api.anthropic.com"),
            Api::Messages,
            true,
        );
        // Never pair a credential from a different config source with a custom destination.
        let credential = |k: &str| {
            if text(vars, "ANTHROPIC_BASE_URL").is_some() {
                text(vars, k).and_then(secret)
            } else if url.is_some() {
                variable(k)
            } else {
                option(k).and_then(|s| secret(&s))
            }
        };
        if let Some(token) = credential("ANTHROPIC_AUTH_TOKEN") {
            provider.key(Some(token), true);
        } else {
            provider.key(credential("ANTHROPIC_API_KEY"), false);
        }
        if provider.headers.is_empty()
            && (settings.get("apiKeyHelper").is_some()
                || text(vars, "ANTHROPIC_AUTH_TOKEN").is_some()
                || text(vars, "ANTHROPIC_API_KEY").is_some())
        {
            provider.problem = Some("credentials");
        }
        for list in [
            &settings["modelPicker"]["options"],
            &settings["availableModels"],
        ] {
            for item in list.as_array().into_iter().flatten() {
                if let Some(model) = item.as_str().or_else(|| text(item, "model")) {
                    provider.model(model_id(model, vars), text(item, "label"));
                }
            }
        }
        for key in [
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            "ANTHROPIC_SMALL_FAST_MODEL",
        ] {
            if let Some(model) = option(key) {
                provider.model(model_id(&model, vars), None);
            }
        }
        let active =
            option("ANTHROPIC_MODEL").or_else(|| text(&settings, "model").map(str::to_owned));
        provider.default_model(active.as_deref().map(|m| model_id(m, vars)));
        self.push(provider);
    }
}
