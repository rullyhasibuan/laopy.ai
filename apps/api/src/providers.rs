use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy)]
struct CompatibleProvider<'a> {
    code: &'a str,
    endpoint: &'a str,
    token_parameter: &'a str,
}

use crate::{error::AppError, state::AppState};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug)]
pub struct ProviderResult {
    pub text: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub provider_request_id: Option<String>,
}

fn required_i64(value: &Value, path: &[&str]) -> Result<i64, AppError> {
    let mut current = value;
    for part in path {
        current = current.get(*part).ok_or(AppError::Upstream)?;
    }
    current.as_i64().ok_or(AppError::Upstream)
}

fn non_empty_text(value: Option<&Value>) -> Result<String, AppError> {
    value.and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
        .ok_or(AppError::Upstream)
}

async fn parse_response(
    response: reqwest::Response,
    provider: &str,
) -> Result<Value, AppError> {
    let status: StatusCode = response.status();
    if !status.is_success() {
        tracing::warn!(provider, status = status.as_u16(), "AI provider returned an error");
        return Err(AppError::Upstream);
    }
    response.json::<Value>().await.map_err(|_| AppError::Upstream)
}

pub async fn chat(
    state: &AppState,
    provider: &str,
    model: &str,
    messages: &[ProviderMessage],
    max_output_tokens: i32,
) -> Result<ProviderResult, AppError> {
    match provider {
        "openai" => openai_compatible(
            state,
            CompatibleProvider { code: "openai", endpoint: "https://api.openai.com/v1/chat/completions", token_parameter: "max_completion_tokens" },
            model, messages, max_output_tokens,
            state.provider_keys.openai.as_deref().ok_or(AppError::Upstream)?,
        ).await,
        "deepseek" => openai_compatible(
            state,
            CompatibleProvider { code: "deepseek", endpoint: "https://api.deepseek.com/chat/completions", token_parameter: "max_tokens" },
            model, messages, max_output_tokens,
            state.provider_keys.deepseek.as_deref().ok_or(AppError::Upstream)?,
        ).await,
        "xai" => openai_compatible(
            state,
            CompatibleProvider { code: "xai", endpoint: "https://api.x.ai/v1/chat/completions", token_parameter: "max_tokens" },
            model, messages, max_output_tokens,
            state.provider_keys.xai.as_deref().ok_or(AppError::Upstream)?,
        ).await,
        "anthropic" => anthropic(state, model, messages, max_output_tokens).await,
        "google" => gemini(state, model, messages, max_output_tokens).await,
        _ => Err(AppError::BadRequest("unsupported AI provider")),
    }
}

async fn openai_compatible(
    state: &AppState,
    provider: CompatibleProvider<'_>,
    model: &str,
    messages: &[ProviderMessage],
    max_output_tokens: i32,
    api_key: &str,
) -> Result<ProviderResult, AppError> {
    let token_parameter = provider.token_parameter;
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": false
    });
    body[token_parameter] = json!(max_output_tokens);

    let response = state.http.post(provider.endpoint)
        .bearer_auth(api_key)
        .json(&body)
        .send()
        .await
        .map_err(|_| AppError::Upstream)?;
    let value = parse_response(response, provider.code).await?;

    let text = non_empty_text(value.pointer("/choices/0/message/content"))?;
    let input_tokens = required_i64(&value, &["usage", "prompt_tokens"])?;
    let output_tokens = required_i64(&value, &["usage", "completion_tokens"])?;
    Ok(ProviderResult {
        text,
        input_tokens,
        output_tokens,
        provider_request_id: value.get("id").and_then(Value::as_str).map(ToOwned::to_owned),
    })
}

async fn anthropic(
    state: &AppState,
    model: &str,
    messages: &[ProviderMessage],
    max_output_tokens: i32,
) -> Result<ProviderResult, AppError> {
    let api_key = state.provider_keys.anthropic.as_deref().ok_or(AppError::Upstream)?;
    let system = messages.iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let conversation = messages.iter()
        .filter(|message| message.role != "system")
        .collect::<Vec<_>>();
    let mut body = json!({
        "model": model,
        "max_tokens": max_output_tokens,
        "messages": conversation
    });
    if !system.is_empty() {
        body["system"] = json!(system);
    }

    let response = state.http.post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", api_key)
        .header("anthropic-version", "2026-10-21")
        .json(&body)
        .send()
        .await
        .map_err(|_| AppError::Upstream)?;
    let value = parse_response(response, "anthropic").await?;

    let blocks = value.get("content").and_then(Value::as_array).ok_or(AppError::Upstream)?;
    let text = blocks.iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    if text.is_empty() {
        return Err(AppError::Upstream);
    }

    Ok(ProviderResult {
        text,
        input_tokens: required_i64(&value, &["usage", "input_tokens"])?,
        output_tokens: required_i64(&value, &["usage", "output_tokens"])?,
        provider_request_id: value.get("id").and_then(Value::as_str).map(ToOwned::to_owned),
    })
}

async fn gemini(
    state: &AppState,
    model: &str,
    messages: &[ProviderMessage],
    max_output_tokens: i32,
) -> Result<ProviderResult, AppError> {
    let api_key = state.provider_keys.google.as_deref().ok_or(AppError::Upstream)?;
    let system = messages.iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let contents = messages.iter()
        .filter(|message| message.role != "system")
        .map(|message| json!({
            "role": if message.role == "assistant" { "model" } else { "user" },
            "parts": [{"text": message.content}]
        }))
        .collect::<Vec<_>>();
    let mut body = json!({
        "contents": contents,
        "generationConfig": { "maxOutputTokens": max_output_tokens }
    });
    if !system.is_empty() {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }

    let endpoint = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
    );
    let response = state.http.post(endpoint)
        .header("x-goog-api-key", api_key)
        .json(&body)
        .send()
        .await
        .map_err(|_| AppError::Upstream)?;
    let value = parse_response(response, "google").await?;

    let parts = value.pointer("/candidates/0/content/parts")
        .and_then(Value::as_array).ok_or(AppError::Upstream)?;
    let text = parts.iter()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    if text.is_empty() {
        return Err(AppError::Upstream);
    }

    Ok(ProviderResult {
        text,
        input_tokens: required_i64(&value, &["usageMetadata", "promptTokenCount"])?,
        output_tokens: required_i64(&value, &["usageMetadata", "candidatesTokenCount"])?,
        provider_request_id: value.get("responseId").and_then(Value::as_str).map(ToOwned::to_owned),
    })
}
