use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Serialize)]
struct Message<'a> {
    role: &'a str,
    content: &'a str,
}
#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    temperature: f32,
    max_tokens: u32,
}
#[derive(Deserialize)]
struct Response {
    choices: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    message: ChoiceMessage,
}
#[derive(Deserialize)]
struct ChoiceMessage {
    content: String,
}

/// Calls the local OpenAI-compatible endpoint with finite connect/read/write timeouts.
pub fn complete(
    endpoint: &str,
    api_key: Option<&str>,
    model: &str,
    temperature: f32,
    max_tokens: u32,
    system: &str,
    prompt: &str,
) -> Result<String> {
    let request = Request {
        model,
        messages: vec![
            Message { role: "system", content: system },
            Message { role: "user", content: prompt },
        ],
        temperature,
        max_tokens,
    };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_write(Duration::from_secs(30))
        .timeout_read(Duration::from_secs(240))
        .build();
    let mut call = agent.post(endpoint).set("Content-Type", "application/json");
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        call = call.set("Authorization", &format!("Bearer {key}"));
    }
    let response: Response = call
        .send_json(&request)
        .context("local model request failed (connect/write/read timeout: 10s/30s/240s)")?
        .into_json()
        .context("invalid chat-completions JSON from model")?;
    let raw = response.choices.into_iter().next()
        .ok_or_else(|| anyhow!("model returned an empty choices array"))?
        .message.content;
    let value = raw.trim();
    let fence = "```";
    if let Some(rest) = value.strip_prefix(fence) {
        let body = rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest);
        Ok(body.strip_suffix(fence).unwrap_or(body).trim().to_string())
    } else {
        Ok(value.to_string())
    }
}
