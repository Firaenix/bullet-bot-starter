use serde_json::{Value, json};

use super::AiScore;

pub(super) const PATH: &[&str] = &["v1", "messages"];

pub(super) fn request(source: &AiScore, web_search: bool, conversation: &[Value]) -> Value {
    let mut system = source.system();
    if web_search {
        system.insert_str(0, "Search the web if you need to. ");
    }
    let mut messages = vec![json!({"role": "user", "content": source.prompt})];
    messages.extend_from_slice(conversation);
    let mut body = json!({
        "model":source.model,
        "max_tokens":16000,
        "system":system,
        "messages":messages,
    });
    if let Some(effort) = source.effort {
        body["output_config"] = json!({"effort":effort});
    }
    if web_search {
        body["tools"] = json!([{"type":"web_search_20260209","name":"web_search","max_uses":3}]);
    }
    body
}

pub(super) enum Reply<'a> {
    Text(&'a str),
    Continue,
}

pub(super) fn read<'a>(
    body: &'a Value,
    conversation: &mut Vec<Value>,
) -> Result<Reply<'a>, String> {
    match body["stop_reason"].as_str() {
        Some("end_turn") => {
            let text = body["content"]
                .as_array()
                .and_then(|blocks| blocks.iter().rev().find(|block| block["type"] == "text"))
                .and_then(|block| block["text"].as_str())
                .ok_or("Anthropic response has no text block")?;
            Ok(Reply::Text(text))
        }
        Some("pause_turn") => {
            let content =
                body["content"].as_array().ok_or("Anthropic pause_turn has no content")?;
            conversation.push(json!({"role":"assistant","content":content}));
            Ok(Reply::Continue)
        }
        Some("refusal") => {
            let category = body["stop_details"]["category"].as_str().unwrap_or("unknown category");
            Err(format!("Anthropic refusal: {category}"))
        }
        Some(reason) => Err(format!("Anthropic stopped with {reason}")),
        None => Err("Anthropic response is missing stop_reason".into()),
    }
}
