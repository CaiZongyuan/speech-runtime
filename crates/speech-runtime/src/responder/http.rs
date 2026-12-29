use super::{Emit, Responder, ResponseError};
use crate::Ticket;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

/// Explicit opt-in, text-only OpenAI-compatible streaming endpoint. No tools or system actions.
pub struct HttpResponder {
    endpoint: ureq::http::Uri,
    model: String,
    key: Option<String>,
    agent: ureq::Agent,
}

impl HttpResponder {
    pub fn new(
        endpoint: &str,
        model: &str,
        key: Option<String>,
        timeout: Duration,
    ) -> Result<Self, ResponseError> {
        let endpoint = endpoint
            .parse::<ureq::http::Uri>()
            .map_err(|_| ResponseError::InvalidStream)?;
        let local = matches!(endpoint.host(), Some("127.0.0.1" | "localhost" | "[::1]"));
        if model.trim().is_empty()
            || timeout.is_zero()
            || endpoint.host().is_none()
            || !matches!(
                (endpoint.scheme_str(), local),
                (Some("https"), _) | (Some("http"), true)
            )
        {
            return Err(ResponseError::InvalidStream);
        }
        let mut config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .max_redirects(0);
        if local {
            // Keep loopback transcripts and bearer credentials on the machine,
            // even when the host has a process-wide HTTP proxy configured.
            config = config.proxy(None);
        }
        let agent = config.build().into();
        Ok(Self {
            endpoint,
            model: model.to_owned(),
            key,
            agent,
        })
    }
}

impl Responder for HttpResponder {
    fn stream(
        &mut self,
        ticket: &Ticket,
        input: &str,
        emit: &mut Emit<'_>,
    ) -> Result<(), ResponseError> {
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        let mut req = self
            .agent
            .post(self.endpoint.clone())
            .header("Accept", "text/event-stream");
        if let Some(key) = &self.key {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        let response = req.send_json(json!({"model": self.model, "stream":true, "messages":[{"role":"user","content":input}]}))
            .map_err(|error| ResponseError::Transport(error.to_string()))?;
        if !response.status().is_success() {
            return Err(ResponseError::InvalidStream);
        }
        consume_events(
            BufReader::new(response.into_body().into_reader()),
            ticket,
            emit,
        )
    }
}

fn consume_events(
    mut reader: impl BufRead,
    ticket: &Ticket,
    emit: &mut Emit<'_>,
) -> Result<(), ResponseError> {
    const MAX_LINE: u64 = 64 * 1024;
    let mut line = String::new();
    loop {
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        line.clear();
        let count = reader
            .by_ref()
            .take(MAX_LINE + 1)
            .read_line(&mut line)
            .map_err(|e| ResponseError::Transport(e.to_string()))?;
        if count == 0 || count as u64 > MAX_LINE {
            return Err(ResponseError::InvalidStream);
        }
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if ticket.is_cancelled() {
            return Err(ResponseError::Cancelled);
        }
        if data == "[DONE]" {
            return Ok(());
        }
        let body: Value = serde_json::from_str(data).map_err(|_| ResponseError::InvalidStream)?;
        if body.get("error").is_some() {
            return Err(ResponseError::InvalidStream);
        }
        if let Some(delta) = body
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            emit(delta)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Policy, Scheduler, SessionId};

    #[test]
    fn streams_text_and_observes_midstream_cancellation() {
        let mut scheduler = Scheduler::new(1, 0, 1).unwrap();
        let ticket = scheduler
            .submit(SessionId(1), Policy::Queue)
            .unwrap()
            .ticket;
        let sse = ": ping\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\r\n\ndata: [DONE]\n";
        let mut result = String::new();
        consume_events(sse.as_bytes(), &ticket, &mut |s| {
            result.push_str(s);
            Ok(())
        })
        .unwrap();
        assert_eq!(result, "你好");
        assert_eq!(
            consume_events(&b"data: {}\n"[..], &ticket, &mut |_| Ok(())),
            Err(ResponseError::InvalidStream)
        );
        assert_eq!(
            consume_events(sse.as_bytes(), &ticket, &mut |_| {
                scheduler.cancel(ticket.id());
                Ok(())
            }),
            Err(ResponseError::Cancelled)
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
        assert!(
            HttpResponder::new("http://example.org", "test", None, Duration::from_secs(2)).is_err()
        );
    }
}
