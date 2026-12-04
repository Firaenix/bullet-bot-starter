use serde_json::{Value, json};

use super::AiScore;

pub(super) const PATH: &[&str] = &["v1", "chat", "completions"];

pub(super) fn request(source: &AiScore) -> Value {
    let mut body = json!({
        "model":source.model,
        "messages":[
            {"role":"system","content":source.system()},
            {"role":"user","content":source.prompt},
        ],
    });
    if let Some(effort) = source.effort {
        body["reasoning_effort"] = json!(effort);
    }
    body
}

pub(super) fn read(body: &Value) -> Result<&str, String> {
    let choice = &body["choices"][0];
    match choice["finish_reason"].as_str() {
        Some("stop") => choice["message"]["content"]
            .as_str()
            .ok_or_else(|| "OpenAI response has no text".into()),
        Some(reason) => Err(format!("OpenAI stopped with {reason}")),
        None => Err("OpenAI response is missing finish_reason".into()),
    }
}
