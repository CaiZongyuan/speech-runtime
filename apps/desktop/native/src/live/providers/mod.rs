//! Read desktop user configuration on a worker. Keep transport details in Rust.
mod claude;
mod codex;
mod pi;
#[cfg(test)]
mod tests;

use super::Result;
use serde::Serialize;
use serde_json::Value;
use speech_runtime::responder::{HttpProtocol, HttpResponder};
use std::{
    env,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

const MAX_FILE: u64 = 8 * 1024 * 1024;
const MAX_MODELS: usize = 1024;

#[derive(Default, Serialize)]
pub(super) struct Catalog {
    providers: Vec<Provider>,
    warnings: Vec<&'static str>,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Api {
    Chat,
    Responses,
    Messages,
    Unsupported,
}

impl Api {
    fn parse(name: &str) -> Self {
        match name {
            "openai-completions" | "chat" | "chat_completions" => Self::Chat,
            "openai-responses" | "responses" => Self::Responses,
            "anthropic-messages" | "messages" => Self::Messages,
            _ => Self::Unsupported,
        }
    }

    fn target(self, base: &Url) -> Result<(HttpProtocol, String)> {
        let (protocol, route) = match self {
            Self::Chat => (HttpProtocol::ChatCompletions, "/chat/completions"),
            Self::Responses => (HttpProtocol::Responses, "/responses"),
            Self::Messages => (HttpProtocol::AnthropicMessages, "/messages"),
            Self::Unsupported => return Err("provider"),
        };
        let mut url = base.as_str().trim_end_matches('/').to_owned();
        let path = base.path().trim_end_matches('/');
        if !path.ends_with(route) {
            if path.is_empty() || (self == Self::Messages && !path.ends_with("/v1")) {
                url.push_str("/v1");
            }
            url.push_str(route);
        }
        Ok((protocol, url))
    }
}

#[derive(Serialize)]
struct Model {
    id: String,
    label: String,
    api: Api,
    #[serde(skip)]
    base: Option<Url>,
    #[serde(skip)]
    headers: Vec<(String, String)>,
}

#[derive(Serialize)]
struct Provider {
    id: String,
    source: &'static str,
    name: String,
    preferred: bool,
    origin: String,
    api: Api,
    models: Vec<Model>,
    default_model: Option<String>,
    problem: Option<&'static str>,
    #[serde(skip)]
    base: Option<Url>,
    #[serde(skip)]
    pi_key: Option<String>,
    #[serde(skip)]
    headers: Vec<(String, String)>,
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn base_url(s: &str) -> Option<Url> {
    let url = Url::parse(s).ok()?;
    if s.len() > 4096
        || s.contains('@')
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return None;
    }
    match url.scheme() {
        "https" => Some(url),
        "http" if matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) => Some(url),
        _ => None,
    }
}

impl Provider {
    fn new(
        source: &'static str,
        key: &str,
        name: &str,
        url: &str,
        api: Api,
        preferred: bool,
    ) -> Self {
        let base = base_url(url);
        Self {
            id: format!("{source}:{key}"),
            source,
            preferred,
            api,
            name: if valid_text(name) { name } else { key }.to_owned(),
            origin: base
                .as_ref()
                .map(|u| u.origin().ascii_serialization())
                .unwrap_or_default(),
            problem: base.is_none().then_some("endpoint"),
            base,
            pi_key: None,
            headers: vec![],
            models: vec![],
            default_model: None,
        }
    }

    fn model(&mut self, id: &str, name: Option<&str>) -> Option<&mut Model> {
        let id = id.trim();
        if !valid_text(id)
            || self.models.len() >= MAX_MODELS
            || self.models.iter().any(|m| m.id == id)
        {
            return None;
        }
        Some(self.models.push_mut(Model {
            id: id.into(),
            label: name.filter(|s| valid_text(s)).unwrap_or(id).into(),
            api: self.api,
            base: None,
            headers: Vec::new(),
        }))
    }

    fn default_model(&mut self, model: Option<&str>) {
        if let Some(id) = model.filter(|id| valid_text(id)) {
            self.model(id, None);
            if self.models.iter().any(|m| m.id == id) {
                self.default_model = Some(id.into());
            }
        }
    }

    fn key(&mut self, token: Option<String>, bearer: bool) {
        if let Some(token) = token.filter(|s| !s.trim().is_empty()) {
            if bearer {
                self.headers
                    .push(("Authorization".into(), format!("Bearer {token}")));
            } else {
                self.headers.push(("x-api-key".into(), token));
            }
        }
    }

    fn responder(&self, model: &str) -> Result<HttpResponder> {
        if self.problem.is_some() || !valid_text(model) {
            return Err("provider");
        }
        let selection = self.models.iter().find(|m| m.id == model);
        if !self.models.is_empty() && selection.is_none() {
            return Err("provider");
        }
        let api = selection.map_or(self.api, |m| m.api);
        let base = selection
            .and_then(|m| m.base.as_ref())
            .or(self.base.as_ref())
            .ok_or("provider")?;
        let (protocol, endpoint) = api.target(base)?;
        let mut headers = self.headers.clone();
        if let Some(key) = &self.pi_key {
            let (name, value) = if api == Api::Messages {
                ("x-api-key", key.clone())
            } else {
                ("Authorization", format!("Bearer {key}"))
            };
            if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
                headers.push((name.into(), value));
            }
        }
        if let Some(m) = selection {
            for (key, value) in &m.headers {
                headers.retain(|(k, _)| !key.eq_ignore_ascii_case(k));
                headers.push((key.clone(), value.clone()));
            }
        }
        HttpResponder::configured(&endpoint, model, protocol, headers, Duration::from_secs(30))
            .map_err(|_| "provider")
    }
}

// Keep credential resolution declarative. CLI helper commands belong to their original host.
fn secret(value: &str) -> Option<String> {
    if value.starts_with('!') || value.is_empty() {
        return None;
    }
    if value.starts_with("$$") || value.starts_with("$!") {
        return Some(value[1..].to_owned());
    }
    if let Some(name) = value.strip_prefix('$') {
        let name = name
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .unwrap_or(name);
        return variable(name);
    }
    if value.contains('_')
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return variable(value);
    }
    Some(value.to_owned())
}

fn variable(name: &str) -> Option<String> {
    if name.is_empty() || name.contains(['=', '\0']) {
        return None;
    }
    env::var(name).ok().filter(|s| !s.trim().is_empty())
}

fn read(path: &Path) -> Result<Value> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Null),
        Err(_) => return Err("provider"),
    };
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE)
    {
        return Err("provider");
    }
    let mut data = String::new();
    file.take(MAX_FILE + 1)
        .read_to_string(&mut data)
        .map_err(|_| "provider")?;
    if data.len() as u64 > MAX_FILE {
        return Err("provider");
    }
    let data = data.trim_start_matches('\u{feff}');
    if path.extension().is_some_and(|e| e == "toml") {
        toml::from_str(data).map_err(|_| "provider")
    } else {
        serde_json::from_str(data).map_err(|_| "provider")
    }
}

impl Catalog {
    fn file(&mut self, source: &'static str, path: &Path) -> Value {
        match read(path) {
            Ok(value) if value.is_object() || value.is_null() => value,
            _ => {
                if !self.warnings.contains(&source) {
                    self.warnings.push(source);
                }
                Value::Null
            }
        }
    }

    fn push(&mut self, mut provider: Provider) {
        if self.providers.len() >= 64 || provider.id.len() > 280 || !valid_text(&provider.name) {
            return;
        }
        if provider.problem.is_none() {
            if provider.api == Api::Unsupported
                && provider.models.iter().all(|m| m.api == Api::Unsupported)
            {
                provider.problem = Some("protocol");
            } else if provider.pi_key.is_none()
                && provider.headers.is_empty()
                && provider.origin.starts_with("https://")
                && provider.models.iter().all(|m| m.headers.is_empty())
            {
                provider.problem = Some("credentials");
            }
        }
        self.providers.push(provider);
    }

    pub(super) fn discover() -> Self {
        let mut catalog = Self::default();
        let Some(home) = env::home_dir() else {
            return catalog;
        };
        let root = |name: &str, fallback: &str| {
            env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        catalog.claude(&root("CLAUDE_CONFIG_DIR", ".claude"));
        catalog.codex(&root("CODEX_HOME", ".codex"));
        catalog.pi(&root("PI_CODING_AGENT_DIR", ".pi/agent"));
        catalog.providers.sort_by_key(|p| (p.source, !p.preferred));
        catalog
    }

    pub(super) fn responder(&self, id: &str, model: &str) -> Result<HttpResponder> {
        self.providers
            .iter()
            .find(|p| p.id == id)
            .ok_or("provider")?
            .responder(model)
    }
}
