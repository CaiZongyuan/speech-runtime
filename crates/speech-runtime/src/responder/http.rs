use super::{Emit, Exchange, Responder, ResponseError, ResponseProgress};
use crate::Ticket;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::time::Duration;
use ureq::http::{HeaderMap, HeaderName, HeaderValue, Uri};

mod transport;

/// Request body and server-sent event format for a text-only endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpProtocol {
    ChatCompletions,
    Responses,
    AnthropicMessages,
}

impl HttpProtocol {
    /// System instruction included in this transport's text request, when present.
    pub fn instructions(self) -> Option<&'static str> {
        (self == Self::Responses).then_some("Reply in plain text.")
    }

    fn request(self, model: &str, input: &str) -> Value {
        match self {
            Self::ChatCompletions => json!({
                "model": model,
                "stream": true,
                "messages": [{"role": "user", "content": input}],
            }),
            Self::Responses => json!({
                "model": model,
                "stream": true,
                "store": false,
                "instructions": self.instructions(),
                "input": [{"role": "user", "content": [{"type": "input_text", "text": input}]}],
            }),
            Self::AnthropicMessages => json!({
                "model": model,
                "stream": true,
                "max_tokens": 1024,
                "messages": [{"role": "user", "content": input}],
            }),
        }
    }
}

/// One streaming request per committed turn, with no tools or system actions.
pub struct HttpResponder {
    endpoint: Uri,
    model: String,
    protocol: HttpProtocol,
    headers: HeaderMap,
    voice: bool,
    history: Option<Vec<Exchange>>,
    agent: ureq::Agent,
    cancellation: transport::Cancellation,
}

impl HttpResponder {
    /// Retain at most three completed exchanges, scoped to this instance.
    pub fn with_history(mut self, enabled: bool) -> Self {
        self.history = enabled.then(Vec::new);
        self
    }

    /// Opt in to concise speech and a low effort request for compatible GLM routes.
    pub fn with_voice_mode(mut self, enabled: bool) -> Self {
        self.voice = enabled;
        self
    }

    pub fn instructions(&self) -> Option<&'static str> {
        if self.voice {
            Some(
                "Reply in the user's language in one or two short, natural spoken sentences unless more detail is requested. Use plain text without Markdown or emoji.",
            )
        } else {
            self.protocol.instructions()
        }
    }

    pub fn requested_effort(&self) -> Option<&'static str> {
        let model = self.model.rsplit('/').next()?.to_ascii_lowercase();
        (self.voice && matches!(model.as_str(), "glm-5.3-flash" | "glm-5.3" | "glm-5.4"))
            .then_some("low")
    }

    fn body(&self, input: &str) -> Value {
        let mut body = self.protocol.request(&self.model, input);
        if let Some(text) = self.instructions() {
            match self.protocol {
                HttpProtocol::ChatCompletions => {
                    body["messages"] = json!([{"role":"system", "content":text}, {"role":"user", "content":input}]);
                }
                HttpProtocol::Responses => body["instructions"] = json!(text),
                HttpProtocol::AnthropicMessages => body["system"] = json!(text),
            }
        }
        if let Some(history) = &self.history
            && !history.is_empty()
        {
            let key = if self.protocol == HttpProtocol::Responses {
                "input"
            } else {
                "messages"
            };
            let messages = body[key]
                .as_array_mut()
                .expect("structured conversation request");
            let current = messages.len() - 1;
            messages.splice(
                current..current,
                history.iter().flat_map(|exchange| {
                    [
                        json!({"role":"user", "content":exchange.user}),
                        json!({"role":"assistant", "content":exchange.assistant}),
                    ]
                }),
            );
        }
        if let Some(effort) = self.requested_effort() {
            match self.protocol {
                HttpProtocol::ChatCompletions => body["reasoning_effort"] = json!(effort),
                HttpProtocol::Responses => body["reasoning"] = json!({"effort":effort}),
                HttpProtocol::AnthropicMessages => body["output_config"] = json!({"effort":effort}),
            }
        }
        body
    }

    pub fn protocol(&self) -> HttpProtocol {
        self.protocol
    }

    /// Display the destination without the request path, query or credentials.
    pub fn origin(&self) -> String {
        format!(
            "{}://{}",
            self.endpoint.scheme_str().unwrap_or_default(),
            self.endpoint.authority().expect("validated HTTP authority")
        )
    }

    /// Use Chat Completions with an optional bearer token.
    pub fn new(
        endpoint: &str,
        model: &str,
        key: Option<String>,
        timeout: Duration,
    ) -> Result<Self, ResponseError> {
        let mut headers = Vec::new();
        if let Some(key) = key {
            headers.push(("Authorization".into(), format!("Bearer {key}")));
        }
        Self::configured(
            endpoint,
            model,
            HttpProtocol::ChatCompletions,
            headers,
            timeout,
        )
    }

    /// Post to a fixed HTTPS or loopback HTTP URL with redirects disabled.
    /// Supply each provider header once, including any authorization scheme.
    /// The client sets the host, framing, JSON content type and SSE accept header.
    /// Anthropic Messages defaults to `anthropic-version: 2023-06-01` and caps replies at 1024 tokens.
    ///
    /// ```
    /// use speech_runtime::responder::{HttpProtocol, HttpResponder};
    /// use std::time::Duration;
    ///
    /// let responder = HttpResponder::configured(
    ///     "http://127.0.0.1:8080/v1/responses",
    ///     "local-model",
    ///     HttpProtocol::Responses,
    ///     vec![("Authorization".into(), "Bearer example".into())],
    ///     Duration::from_secs(30),
    /// ).unwrap();
    /// ```
    pub fn configured(
        endpoint: &str,
        model: &str,
        protocol: HttpProtocol,
        headers: Vec<(String, String)>,
        timeout: Duration,
    ) -> Result<Self, ResponseError> {
        if endpoint.contains('#') || model.trim().is_empty() || timeout.is_zero() {
            return Err(ResponseError::InvalidStream);
        }
        let endpoint = endpoint
            .parse::<Uri>()
            .map_err(|_| ResponseError::InvalidStream)?;
        let authority = endpoint.authority().ok_or(ResponseError::InvalidStream)?;
        let local = matches!(authority.host(), "127.0.0.1" | "localhost" | "[::1]");
        if authority.host().is_empty()
            || authority.as_str().contains('@')
            || (authority.as_str() != authority.host() && authority.port_u16().is_none())
            || !matches!(
                (endpoint.scheme_str(), local),
                (Some("https"), _) | (Some("http"), true)
            )
        {
            return Err(ResponseError::InvalidStream);
        }
        let mut headers = provider_headers(headers)?;
        if protocol == HttpProtocol::AnthropicMessages {
            headers
                .try_entry("anthropic-version")
                .map_err(|_| ResponseError::InvalidStream)?
                .or_insert(HeaderValue::from_static("2023-06-01"));
        }
        let mut config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .max_redirects(0);
        if local {
            // Keep loopback transcripts and bearer credentials on the machine,
            // even when the host has a process-wide HTTP proxy configured.
            config = config.proxy(None);
        }
        let (agent, cancellation) = transport::agent(config.build());
        Ok(Self {
            endpoint,
            model: model.to_owned(),
            protocol,
            headers,
            voice: false,
            history: None,
            agent,
            cancellation,
        })
    }
}

fn provider_headers(headers: Vec<(String, String)>) -> Result<HeaderMap, ResponseError> {
    let mut checked = HeaderMap::new();
    for (name, value) in headers {
        let name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| ResponseError::InvalidStream)?;
        // The client owns routing, framing and content negotiation.
        if matches!(
            name.as_str(),
            "host"
                | "forwarded"
                | "x-http-method-override"
                | "x-method-override"
                | "x-http-method"
                | "connection"
                | "keep-alive"
                | "upgrade"
                | "expect"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "content-length"
                | "content-type"
                | "content-encoding"
                | "accept"
                | "accept-encoding"
        ) || name.as_str().starts_with("proxy-")
            || name.as_str().starts_with("x-forwarded-")
            || value.trim().is_empty()
        {
            return Err(ResponseError::InvalidStream);
        }
        let mut value = HeaderValue::from_str(&value).map_err(|_| ResponseError::InvalidStream)?;
        value.set_sensitive(true);
        if checked
            .try_insert(name, value)
            .map_err(|_| ResponseError::InvalidStream)?
            .is_some()
        {
            return Err(ResponseError::InvalidStream);
        }
    }
    Ok(checked)
}

impl Responder for HttpResponder {
    fn history(&self) -> Option<&[Exchange]> {
        self.history.as_deref()
    }

    fn record_playout(&mut self, turn: Exchange) {
        let Some(history) = &mut self.history else {
            return;
        };
        if turn.user.len() > Exchange::MAX_BYTES
            || turn.assistant.len() > Exchange::MAX_BYTES
            || turn.user.trim().is_empty()
            || turn.assistant.trim().is_empty()
        {
            return;
        }
        if history.len() == 3 {
            history.remove(0);
        }
        history.push(turn);
    }

    fn stream(
        &mut self,
        ticket: &Ticket,
        input: &str,
        emit: &mut Emit<'_>,
    ) -> Result<(), ResponseError> {
        self.stream_observed(ticket, input, emit, &mut |_| {})
    }

    fn stream_observed(
        &mut self,
        ticket: &Ticket,
        input: &str,
        emit: &mut Emit<'_>,
        progress: &mut dyn FnMut(ResponseProgress),
    ) -> Result<(), ResponseError> {
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        let body = self.body(input);
        let _active = self.cancellation.bind(ticket);
        let mut req = self
            .agent
            .post(self.endpoint.clone())
            .header("Accept", "text/event-stream");
        for (name, value) in &self.headers {
            req = req.header(name, value);
        }
        let response = req.send_json(body);
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        // Raw transport errors can contain provider-controlled or private data.
        let response = response.map_err(|error| {
            ResponseError::Transport(match error {
                ureq::Error::StatusCode(code) => format!("http status: {code}"),
                ureq::Error::Timeout(_) => "request timed out".into(),
                _ => "request failed".into(),
            })
        })?;
        if !response.status().is_success() {
            return Err(ResponseError::InvalidStream);
        }
        progress(ResponseProgress::Headers);
        consume_events(
            BufReader::new(response.into_body().into_reader()),
            self.protocol,
            ticket,
            emit,
            progress,
        )
    }
}

// Providers may report a failure in the SSE event name or the JSON type.
fn error_event(kind: &str) -> bool {
    matches!(
        kind,
        "error"
            | "response.error"
            | "response.failed"
            | "response.incomplete"
            | "response.cancelled"
    )
}

fn consume_events(
    mut reader: impl BufRead,
    protocol: HttpProtocol,
    ticket: &Ticket,
    emit: &mut Emit<'_>,
    progress: &mut dyn FnMut(ResponseProgress),
) -> Result<(), ResponseError> {
    use HttpProtocol::*;
    const MAX_LINE: u64 = 64 * 1024;
    let mut line = String::new();
    let mut event = String::new();
    let mut first_data = true;
    let mut reasoning_seen = false;
    loop {
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        line.clear();
        let count = reader.by_ref().take(MAX_LINE + 1).read_line(&mut line);
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        let count = count
            .map_err(|e| ResponseError::Transport(format!("stream read failed ({})", e.kind())))?;
        if count == 0 || count as u64 > MAX_LINE {
            return Err(ResponseError::InvalidStream);
        }
        if line.trim_end().is_empty() {
            event.clear();
            continue;
        }
        if let Some(name) = line.strip_prefix("event:") {
            if error_event(name.trim()) {
                return Err(ResponseError::InvalidStream);
            }
            event.clear();
            event.push_str(name.trim());
            continue;
        }
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if protocol == ChatCompletions && data == "[DONE]" {
            return Ok(());
        }
        let body: Value = serde_json::from_str(data).map_err(|_| ResponseError::InvalidStream)?;
        let kind = body["type"].as_str().unwrap_or(&event);
        if !body.is_object() || !body["error"].is_null() || error_event(kind) {
            return Err(ResponseError::InvalidStream);
        }
        if first_data {
            first_data = false;
            progress(ResponseProgress::FirstEvent);
        }
        if !reasoning_seen && reasoning_event(protocol, kind, &body) {
            reasoning_seen = true;
            progress(ResponseProgress::FirstReasoning);
        }
        if let Some(count) = reasoning_count(&body) {
            progress(ResponseProgress::ReasoningTokens(count));
        }
        let delta = match (protocol, kind) {
            (ChatCompletions, _) => body["choices"][0]["delta"]["content"].as_str(),
            (Responses, "response.output_text.delta") => {
                Some(body["delta"].as_str().ok_or(ResponseError::InvalidStream)?)
            }
            (Responses, "response.completed") => {
                let response = &body["response"];
                if !response["error"].is_null()
                    || response
                        .get("status")
                        .is_some_and(|status| status != "completed")
                {
                    return Err(ResponseError::InvalidStream);
                }
                return Ok(());
            }
            (AnthropicMessages, "content_block_start")
                if body["content_block"]["type"] == "text" =>
            {
                body["content_block"]["text"].as_str()
            }
            (AnthropicMessages, "content_block_delta") if body["delta"]["type"] == "text_delta" => {
                Some(
                    body["delta"]["text"]
                        .as_str()
                        .ok_or(ResponseError::InvalidStream)?,
                )
            }
            (AnthropicMessages, "message_stop") => return Ok(()),
            _ => None,
        };
        if let Some(delta) = delta.filter(|s| !s.is_empty()) {
            if ticket.is_cancelled() {
                return Err(ResponseError::Cancelled);
            }
            emit(delta)?;
        }
        event.clear();
    }
}

fn reasoning_event(protocol: HttpProtocol, kind: &str, body: &Value) -> bool {
    match protocol {
        HttpProtocol::ChatCompletions => {
            let delta = &body["choices"][0]["delta"];
            ["reasoning_content", "reasoning"]
                .iter()
                .any(|k| delta[*k].as_str().is_some_and(|v| !v.is_empty()))
                || delta["reasoning_details"]
                    .as_array()
                    .is_some_and(|v| !v.is_empty())
        }
        HttpProtocol::Responses => {
            kind.starts_with("response.reasoning_") || body["item"]["type"] == "reasoning"
        }
        HttpProtocol::AnthropicMessages => {
            matches!(
                body["content_block"]["type"].as_str(),
                Some("thinking" | "redacted_thinking")
            ) || body["delta"]["type"] == "thinking_delta"
        }
    }
}

fn reasoning_count(body: &Value) -> Option<u64> {
    let usage = body
        .get("usage")
        .or_else(|| body["response"].get("usage"))?;
    usage["completion_tokens_details"]["reasoning_tokens"]
        .as_u64()
        .or_else(|| usage["output_tokens_details"]["reasoning_tokens"].as_u64())
        .or_else(|| usage["output_tokens_details"]["thinking_tokens"].as_u64())
        .or_else(|| usage["reasoning_tokens"].as_u64())
        .filter(|n| *n <= 9_007_199_254_740_991)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Policy, Scheduler, SessionId};
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    const TIMEOUT: Duration = Duration::from_secs(5);
    const CHAT: &str =
        ": ping\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\r\n\ndata: [DONE]\n";
    const RESPONSES: &str = r#"event: response.output_text.delta
data: {"type":"response.output_text.delta","delta":"Hello"}

data: {"type":"response.function_call_arguments.delta","delta":"ignored"}

data: {"type":"response.output_text.delta","delta":" there"}

data: {"type":"response.output_text.done","text":"Hello there"}

data: {"type":"response.completed","response":{"status":"completed","error":null}}

"#;
    const MESSAGES: &str = r#"event: content_block_start
data: {"type":"content_block_start","content_block":{"type":"text","text":""}}

event: content_block_delta
data: {"type":"content_block_delta","delta":{"type":"text_delta","text":"你"}}

data: {"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"ignored"}}

data: {"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"ignored"}}

event: content_block_delta
data: {"delta":{"type":"text_delta","text":"好"}}

event: message_stop
data: {"type":"message_stop"}

"#;

    fn fixture(
        status: &'static str,
        sse: &'static str,
    ) -> (String, JoinHandle<(HeaderMap, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "http://{}/fixed/path?test=1",
            listener.local_addr().unwrap()
        );
        let request = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(TIMEOUT)).unwrap();
            let mut reader = BufReader::new(&socket);
            let mut lines = reader.by_ref().lines();
            assert_eq!(
                lines.next().unwrap().unwrap(),
                "POST /fixed/path?test=1 HTTP/1.1"
            );
            let mut headers = HeaderMap::new();
            for line in lines {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
                assert!(
                    headers
                        .insert(name, value.trim().parse().unwrap())
                        .is_none()
                );
            }
            assert_eq!(headers["accept"], "text/event-stream");
            assert!(
                headers["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with("application/json")
            );
            let size = headers["content-length"].to_str().unwrap().parse().unwrap();
            let body = serde_json::from_reader(reader.take(size)).unwrap();
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            socket.write_all(response.as_bytes()).unwrap();
            (headers, body)
        });
        (endpoint, request)
    }

    fn active_turn() -> (Scheduler, Ticket) {
        let mut scheduler = Scheduler::new(1, 0, 1).unwrap();
        let ticket = scheduler
            .submit(SessionId(1), Policy::Queue)
            .unwrap()
            .ticket;
        (scheduler, ticket)
    }

    fn reply(mut client: HttpResponder) -> Result<Vec<String>, ResponseError> {
        let (_scheduler, ticket) = active_turn();
        let mut deltas = Vec::new();
        client.stream(&ticket, "问候", &mut |text| {
            deltas.push(text.to_owned());
            Ok(())
        })?;
        Ok(deltas)
    }

    #[test]
    fn voice_route_splits_reasoning_from_visible_text_and_retains_only_counts() {
        let stream = r#": ping

data: {"choices":[{"delta":{"reasoning_content":"private"}}]}

data: {"choices":[{"delta":{"reasoning_content":"still private"}}]}

data: {"choices":[{"delta":{"content":"ready"}}]}

data: {"usage":{"completion_tokens_details":{"reasoning_tokens":123}}}

data: [DONE]

"#;
        let (endpoint, server) = fixture("200 OK", stream);
        let mut client = HttpResponder::new(&endpoint, "zhipu/glm-5.3-flash", None, TIMEOUT)
            .unwrap()
            .with_voice_mode(true);
        let (_scheduler, ticket) = active_turn();
        let mut progress = vec![];
        let mut spoken = String::new();
        client
            .stream_observed(
                &ticket,
                "hello",
                &mut |delta| {
                    spoken.push_str(delta);
                    Ok(())
                },
                &mut |signal| progress.push(signal),
            )
            .unwrap();
        let (_, body) = server.join().unwrap();
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(
            body["messages"][0]["content"],
            client.instructions().unwrap()
        );
        assert_eq!(body["messages"][1]["content"], "hello");
        assert_eq!(spoken, "ready");
        assert_eq!(
            progress,
            [
                ResponseProgress::Headers,
                ResponseProgress::FirstEvent,
                ResponseProgress::FirstReasoning,
                ResponseProgress::ReasoningTokens(123)
            ]
        );
    }

    #[test]
    fn voice_effort_respects_model_and_api() {
        for protocol in [HttpProtocol::Responses, HttpProtocol::AnthropicMessages] {
            let client = HttpResponder::configured(
                "https://example.org/v1",
                "glm-5.3-flash",
                protocol,
                vec![],
                TIMEOUT,
            )
            .unwrap();
            assert!(client.requested_effort().is_none());
            let client = client.with_voice_mode(true);
            let body = client.body("example");
            let key = if protocol == HttpProtocol::Responses {
                "reasoning"
            } else {
                "output_config"
            };
            assert_eq!(body[key]["effort"], "low");
            assert!(body.get("thinking").is_none());
        }
        let other = HttpResponder::new("https://example.org/v1", "unknown-model", None, TIMEOUT)
            .unwrap()
            .with_voice_mode(true);
        assert!(other.requested_effort().is_none());
        assert!(other.body("test").get("reasoning_effort").is_none());
    }

    #[test]
    fn history_uses_only_opted_in_playout_and_keeps_the_current_request_last() {
        for protocol in [
            HttpProtocol::ChatCompletions,
            HttpProtocol::Responses,
            HttpProtocol::AnthropicMessages,
        ] {
            let mut client = HttpResponder::configured(
                "https://example.org/v1",
                "default",
                protocol,
                vec![],
                TIMEOUT,
            )
            .unwrap()
            .with_voice_mode(true);
            let turn = |n| Exchange {
                user: format!("user-{n}"),
                assistant: format!("spoken-{n}"),
            };
            client.record_playout(turn(0));
            assert!(client.history().is_none());
            let mut client = client.with_history(true);
            for n in 1..=4 {
                client.record_playout(turn(n));
            }
            client.record_playout(Exchange {
                user: "long".into(),
                assistant: "x".repeat(4097),
            });
            assert_eq!(client.history().unwrap().len(), 3);
            let body = client.body("current");
            let key = if protocol == HttpProtocol::Responses {
                "input"
            } else {
                "messages"
            };
            let messages = body[key].as_array().unwrap();
            let start = usize::from(protocol == HttpProtocol::ChatCompletions);
            assert_eq!(messages.len(), start + 7);
            assert_eq!(messages[start]["content"], "user-2");
            assert_eq!(messages[start + 5]["content"], "spoken-4");
            assert_eq!(messages.last().unwrap()["role"], "user");
            assert!(messages.last().unwrap().to_string().contains("current"));
        }
    }

    #[test]
    fn new_streams_chat_completions_with_bearer_auth() {
        let (endpoint, request) = fixture("200 OK", CHAT);
        let client =
            HttpResponder::new(&endpoint, "chat", Some("test-key".into()), TIMEOUT).unwrap();
        assert_eq!(reply(client).unwrap(), ["你好"]);
        let (headers, body) = request.join().unwrap();
        assert_eq!(headers["authorization"], "Bearer test-key");
        assert_eq!(
            body,
            json!({
                "model":"chat", "stream":true, "messages":[{"role":"user", "content":"问候"}]
            })
        );
    }

    #[test]
    fn responses_streams_only_output_text_and_disables_storage() {
        let (endpoint, request) = fixture("200 OK", RESPONSES);
        let client = HttpResponder::configured(
            &endpoint,
            "responses",
            HttpProtocol::Responses,
            vec![
                ("Authorization".into(), "Bearer test-key".into()),
                (
                    "x-openai-actor-authorization".into(),
                    "Bearer test-actor".into(),
                ),
            ],
            TIMEOUT,
        )
        .unwrap();
        assert_eq!(reply(client).unwrap(), ["Hello", " there"]);
        let (headers, body) = request.join().unwrap();
        assert_eq!(headers["authorization"], "Bearer test-key");
        assert_eq!(headers["x-openai-actor-authorization"], "Bearer test-actor");
        assert_eq!(
            body,
            json!({
                "model":"responses", "stream":true, "store":false,
                "instructions":"Reply in plain text.",
                "input":[{"role":"user","content":[{"type":"input_text","text":"问候"}]}]
            })
        );
    }

    #[test]
    fn messages_streams_only_text_with_version_and_api_key() {
        let (endpoint, request) = fixture("200 OK", MESSAGES);
        let client = HttpResponder::configured(
            &endpoint,
            "messages",
            HttpProtocol::AnthropicMessages,
            vec![("x-api-key".into(), "test-key".into())],
            TIMEOUT,
        )
        .unwrap();
        assert_eq!(reply(client).unwrap(), ["你", "好"]);
        let (headers, body) = request.join().unwrap();
        assert_eq!(headers["x-api-key"], "test-key");
        assert!(!headers.contains_key("authorization"));
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert_eq!(
            body,
            json!({
                "model":"messages", "stream":true, "max_tokens":1024,
                "messages":[{"role":"user", "content":"问候"}]
            })
        );
    }

    #[test]
    fn midstream_cancellation_stops_before_any_later_delta_or_success() {
        for (protocol, stream) in [
            (HttpProtocol::ChatCompletions, CHAT),
            (HttpProtocol::Responses, RESPONSES),
            (HttpProtocol::AnthropicMessages, MESSAGES),
        ] {
            let (endpoint, request) = fixture("200 OK", stream);
            let mut client =
                HttpResponder::configured(&endpoint, "test", protocol, vec![], TIMEOUT).unwrap();
            let (mut scheduler, ticket) = active_turn();
            let mut count = 0;
            let result = client.stream(&ticket, "input", &mut |_| {
                count += 1;
                scheduler.cancel(ticket.id());
                Ok(())
            });
            assert_eq!(result, Err(ResponseError::Cancelled));
            assert_eq!(count, 1);
            request.join().unwrap();
        }
    }

    #[test]
    fn rejects_provider_errors_incomplete_streams_and_wrong_terminals() {
        use HttpProtocol::*;
        let (_scheduler, ticket) = active_turn();
        for (protocol, sse) in [
            (ChatCompletions, "data: {}\n"),
            (ChatCompletions, "data: {\"error\":{}}\n\ndata: [DONE]\n"),
            (Responses, "data: [DONE]\n"),
            (
                Responses,
                "data: {\"type\":\"response.failed\"}\n\ndata: {\"type\":\"response.completed\"}\n",
            ),
            (
                Responses,
                "data: {\"type\":\"response.incomplete\"}\n\ndata: {\"type\":\"response.completed\"}\n",
            ),
            (
                Responses,
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"failed\"}}\n",
            ),
            (AnthropicMessages, "data: [DONE]\n"),
            (
                AnthropicMessages,
                "event: error\ndata: {}\n\ndata: {\"type\":\"message_stop\"}\n",
            ),
            (
                AnthropicMessages,
                "data: {\"type\":\"error\"}\n\ndata: {\"type\":\"message_stop\"}\n",
            ),
        ] {
            assert_eq!(
                consume_events(
                    sse.as_bytes(),
                    protocol,
                    &ticket,
                    &mut |_| panic!(),
                    &mut |_| {}
                ),
                Err(ResponseError::InvalidStream)
            );
        }
        assert_eq!(
            consume_events(
                CHAT.as_bytes(),
                ChatCompletions,
                &ticket,
                &mut |_| Err(ResponseError::Backpressure),
                &mut |_| {}
            ),
            Err(ResponseError::Backpressure)
        );
    }

    #[test]
    fn provider_credentials_and_error_details_are_redacted() {
        for (status, body) in [
            ("401 private-key", "private-key"),
            (
                "200 OK",
                "data: {\"error\":{\"message\":\"private-key\"}}\n",
            ),
            ("307 Redirect\r\nLocation: /private-key", CHAT),
        ] {
            let (endpoint, request) = fixture(status, body);
            let client = HttpResponder::configured(
                &endpoint,
                "test",
                HttpProtocol::ChatCompletions,
                vec![("x-api-key".into(), "private-key".into())],
                TIMEOUT,
            )
            .unwrap();
            assert_eq!(client.agent.config().max_redirects(), 0);
            assert!(!format!("{:?}", client.headers).contains("private-key"));
            let error = reply(client).unwrap_err();
            assert!(!format!("{error} {error:?}").contains("private-key"));
            request.join().unwrap();
        }
    }

    #[test]
    fn invalid_duplicate_and_transport_headers_fail_during_setup() {
        for name in [
            "bad name",
            "",
            "Host",
            "X-Forwarded-Host",
            "Proxy-Authorization",
            "Connection",
            "Content-Type",
            "Content-Length",
            "Transfer-Encoding",
            "TE",
            "Upgrade",
            "Accept",
        ] {
            assert!(
                provider_headers(vec![(name.into(), "test".into())]).is_err(),
                "{name}"
            );
        }
        for value in ["", "  ", "private-key\r\nHost: elsewhere", "private-key\0"] {
            assert_eq!(
                provider_headers(vec![("x-api-key".into(), value.into())]),
                Err(ResponseError::InvalidStream)
            );
        }
        assert!(
            provider_headers(vec![
                ("X-Api-Key".into(), "first".into()),
                ("x-api-key".into(), "second".into()),
            ])
            .is_err()
        );
    }

    #[test]
    fn local_endpoints_use_a_direct_connection() {
        for address in ["127.0.0.1", "localhost", "[::1]"] {
            let client = HttpResponder::new(
                &format!("http://{address}:8080/chat"),
                "test",
                None,
                Duration::from_secs(2),
            )
            .unwrap();
            assert!(client.agent.config().proxy().is_none());
        }
        for endpoint in [
            "http://example.org",
            "https://user:pass@example.org",
            "http://localhost:bad",
            "https://example.org/#fragment",
        ] {
            assert!(HttpResponder::new(endpoint, "test", None, TIMEOUT).is_err());
        }
    }
}
