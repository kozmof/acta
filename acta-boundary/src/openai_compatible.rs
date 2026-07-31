use crate::{CompletionBackend, ProduceError, StringProposal};
use async_trait::async_trait;
use std::process::Command;

/// Minimal OpenAI-compatible Chat Completions backend. It intentionally uses
/// the system `curl` client so applications can opt into a real provider
/// without pulling HTTP/TLS implementations into Acta's boundary crate.
pub struct OpenAiCompatibleBackend {
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
    pub sampling: serde_json::Value,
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
        }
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
        let endpoint = self.endpoint.clone();
        let api_key = self.api_key.clone();
        let output = tokio::task::spawn_blocking(move || {
            Command::new("curl")
                .args([
                    "--fail-with-body",
                    "--silent",
                    "--show-error",
                    "--request",
                    "POST",
                    "--header",
                    "Content-Type: application/json",
                    "--header",
                    &format!("Authorization: Bearer {}", api_key),
                    "--data-binary",
                    &body.to_string(),
                    &endpoint,
                ])
                .output()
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
        Ok(StringProposal {
            raw,
            cost_micros: 0,
            tool_calls: vec![],
        })
    }
}
