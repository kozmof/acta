use crate::{CompletionBackend, ProduceError, StringProposal};
use async_trait::async_trait;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Per-million-token prices in micro-currency units. Zero is valid for a free endpoint.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TokenPricing {
    pub input_micros_per_million: u64,
    pub output_micros_per_million: u64,
}

impl TokenPricing {
    pub fn cost_micros(self, prompt_tokens: u64, completion_tokens: u64) -> u64 {
        fn charge(tokens: u64, rate: u64) -> u64 {
            let product = (tokens as u128).saturating_mul(rate as u128);
            product.div_ceil(1_000_000).min(u64::MAX as u128) as u64
        }
        charge(prompt_tokens, self.input_micros_per_million)
            .saturating_add(charge(completion_tokens, self.output_micros_per_million))
    }
}

/// Minimal OpenAI-compatible Chat Completions backend. It intentionally uses
/// the system `curl` client so applications can opt into a real provider
/// without pulling HTTP/TLS implementations into Acta's boundary crate.
///
/// Nothing sensitive reaches `argv`: the credential, the endpoint, and the
/// request body are handed to `curl` as a config file on stdin, so they are
/// not visible in `/proc/*/cmdline` to other users on the host and are not
/// bounded by `ARG_MAX`.
pub struct OpenAiCompatibleBackend {
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
    pub sampling: serde_json::Value,
    pub pricing: TokenPricing,
    /// Hard bound on one request, so a hung provider cannot outlive the
    /// scheduler's wall-clock budget.
    pub timeout: Duration,
}

/// Quote a value for curl's config-file grammar, which understands `\\` and
/// `\"` inside a double-quoted argument.
fn quoted(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for character in value.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

impl OpenAiCompatibleBackend {
    pub fn new(
        endpoint: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            endpoint: endpoint.into(),
            api_key: api_key.into(),
            model: model.into(),
            sampling: serde_json::json!({"temperature": 0.2}),
            pricing: TokenPricing::default(),
            timeout: Duration::from_secs(600),
        }
    }

    pub fn with_token_pricing(mut self, pricing: TokenPricing) -> Self {
        self.pricing = pricing;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn curl_config(&self, body: &str, timeout: Duration) -> String {
        [
            format!("url = {}", quoted(&self.endpoint)),
            "request = \"POST\"".to_owned(),
            "header = \"Content-Type: application/json\"".to_owned(),
            format!(
                "header = {}",
                quoted(&format!("Authorization: Bearer {}", self.api_key))
            ),
            format!("data-binary = {}", quoted(body)),
            format!("max-time = {}", timeout.as_secs().max(1)),
            "fail-with-body".to_owned(),
            "silent".to_owned(),
            "show-error".to_owned(),
        ]
        .join("\n")
    }

    async fn complete_with_request_timeout(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
        timeout: Duration,
    ) -> Result<StringProposal, ProduceError> {
        let mut body = serde_json::json!({
            "model": self.model,
            "messages": [{"role": "user", "content": prompt}],
        });
        if let (Some(target), Some(source)) = (body.as_object_mut(), self.sampling.as_object()) {
            target.extend(source.clone());
        }
        if let Some(index) = sample_index {
            body["seed"] = serde_json::json!(index);
        }
        let config = self.curl_config(&body.to_string(), timeout.min(self.timeout));
        let output = tokio::task::spawn_blocking(move || {
            let mut child = Command::new("curl")
                .args(["--config", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            child
                .stdin
                .take()
                .expect("stdin was requested as a pipe")
                .write_all(config.as_bytes())?;
            child.wait_with_output()
        })
        .await
        .map_err(|error| ProduceError::Other(format!("curl task failed: {error}")))?
        .map_err(|error| ProduceError::Other(format!("could not execute curl: {error}")))?;
        if !output.status.success() {
            return Err(ProduceError::Other(
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        let response: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|error| ProduceError::Malformed(error.to_string()))?;
        let raw = response
            .pointer("/choices/0/message/content")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ProduceError::Malformed("missing choices[0].message.content".into()))?
            .to_owned();
        let usage = response.get("usage");
        let prompt_tokens = usage
            .and_then(|value| value.get("prompt_tokens"))
            .and_then(serde_json::Value::as_u64);
        let completion_tokens = usage
            .and_then(|value| value.get("completion_tokens"))
            .and_then(serde_json::Value::as_u64);
        let priced = self.pricing != TokenPricing::default();
        if priced && (prompt_tokens.is_none() || completion_tokens.is_none()) {
            return Err(ProduceError::Malformed(
                "priced backend response is missing usage token counts".into(),
            ));
        }
        let cost_micros = self
            .pricing
            .cost_micros(prompt_tokens.unwrap_or(0), completion_tokens.unwrap_or(0));
        Ok(StringProposal {
            raw,
            cost_micros,
            tool_calls: vec![],
        })
    }
}

#[async_trait]
impl CompletionBackend for OpenAiCompatibleBackend {
    fn identity(&self) -> String {
        format!("openai-compatible:{}:{}", self.endpoint, self.model)
    }

    fn sampling_parameters(&self) -> String {
        crate::serialize_json(&self.sampling)
    }

    async fn complete(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
    ) -> Result<StringProposal, ProduceError> {
        self.complete_with_request_timeout(prompt, sample_index, self.timeout)
            .await
    }

    async fn complete_with_timeout(
        &self,
        prompt: &str,
        sample_index: Option<usize>,
        timeout: Duration,
    ) -> Result<StringProposal, ProduceError> {
        self.complete_with_request_timeout(prompt, sample_index, timeout)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_keeps_the_credential_and_body_off_the_command_line() {
        let backend = OpenAiCompatibleBackend::new("https://host/v1", "sk-secret", "model");
        let config = backend.curl_config(
            r#"{"messages":[{"content":"hi"}]}"#,
            Duration::from_secs(600),
        );
        // One directive per line, values double-quoted, JSON quotes escaped.
        assert!(config.contains(r#"url = "https://host/v1""#));
        assert!(config.contains(r#"header = "Authorization: Bearer sk-secret""#));
        assert!(config.contains(r#"data-binary = "{\"messages\":[{\"content\":\"hi\"}]}""#));
        assert!(config.contains("max-time = 600"));
        assert!(config.lines().all(|line| !line.starts_with('-')));
    }

    #[test]
    fn quoting_escapes_what_curls_parser_treats_specially() {
        assert_eq!(quoted(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(quoted("line\nbreak"), r#""line\nbreak""#);
    }

    #[test]
    fn priced_backends_require_usage_counts() {
        let free = TokenPricing::default();
        assert_eq!(free.cost_micros(1_000, 1_000), 0);
        let priced = TokenPricing {
            input_micros_per_million: 3_000,
            output_micros_per_million: 15_000,
        };
        // Partial millions round up, so a call is never billed as free.
        assert_eq!(priced.cost_micros(1, 0), 1);
        assert_eq!(priced.cost_micros(1_000_000, 1_000_000), 18_000);
    }
}
