use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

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
    let response = if let Some(key) = api_key {
        ureq::post(endpoint)
            .set("Content-Type", "application/json")
            .set("Authorization", &format!("Bearer {key}"))
            .send_json(&request)
    } else {
        ureq::post(endpoint)
            .set("Content-Type", "application/json")
            .send_json(&request)
    }
    .context("local model request failed")?
    .into_json()
    .context("invalid chat-completions JSON from model")?;

    let response: Response = response;
    let raw = response.choices.into_iter().next()
        .ok_or_else(|| anyhow!("model returned an empty choices array"))?
        .message.content;
    let value = raw.trim();
    let fence = char::from(96).to_string().repeat(3);
    if let Some(rest) = value.strip_prefix(&fence) {
        let body = rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest);
        Ok(body.strip_suffix(&fence).unwrap_or(body).trim().to_string())
    } else {
        Ok(value.to_string())
    }
}
