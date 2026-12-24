//! Gemma prompts written by hand, for when llama.cpp cannot apply a model's own chat
//! template (split out of `llama_prompt` to stay under the 400-line budget).

use hiddengems_core::contract::{ChatRole, GenRequest};

/// The prompt when llama.cpp cannot render the model's `template`. The markers have to
/// be the ones the model was trained on: in the other generation's vocabulary they are
/// plain text, and nothing then separates the turns.
pub fn fallback_prompt(template: Option<&str>, req: &GenRequest) -> String {
    if template.is_some_and(|template| template.contains("<|turn>")) {
        gemma4_fallback_prompt(req)
    } else {
        gemma_fallback_prompt(req)
    }
}

/// Gemma 4 format, as the template published with the model renders it (thinking off):
/// `<|turn>system|user|model ... <turn|>` blocks, trimmed contents, consecutive model
/// messages joined into one turn, closing with an open model turn whose thought channel
/// is already closed. BOS is left to the tokenizer.
fn gemma4_fallback_prompt(req: &GenRequest) -> String {
    let system = req.system.iter().map(|text| ("system", text));
    let history = req.history.iter().map(|message| {
        let role = match message.role {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "model",
        };
        (role, &message.content)
    });
    let turns: Vec<(&str, &String)> = system
        .chain(history)
        .chain([("user", &req.prompt)])
        .collect();

    let mut out = String::new();
    for (index, (role, content)) in turns.iter().enumerate() {
        let joins = |other: Option<&(&str, &String)>| {
            *role == "model" && other.is_some_and(|(other, _)| *other == "model")
        };
        if !joins(
            index
                .checked_sub(1)
                .and_then(|previous| turns.get(previous)),
        ) {
            out.push_str(&format!("<|turn>{role}\n"));
        }
        out.push_str(content.trim());
        if !joins(turns.get(index + 1)) {
            out.push_str("<turn|>\n");
        }
    }
    out.push_str("<|turn>model\n<|channel>thought\n<channel|>");
    out
}

/// Gemma 1 to 3 fallback: `<start_of_turn>user|model ... <end_of_turn>` blocks, system
/// merged into the first user block, closing with the model tag.
pub fn gemma_fallback_prompt(req: &GenRequest) -> String {
    let mut turns: Vec<(bool, String)> = Vec::new(); // (is_user, content)
    if let Some(system) = &req.system {
        turns.push((true, system.clone()));
    }
    for message in &req.history {
        turns.push((message.role != ChatRole::Assistant, message.content.clone()));
    }
    turns.push((true, req.prompt.clone()));

    let mut out = String::new();
    let mut index = 0;
    while index < turns.len() {
        let is_user = turns[index].0;
        let mut block = String::new();
        while index < turns.len() && turns[index].0 == is_user {
            if !block.is_empty() {
                block.push('\n');
            }
            block.push_str(&turns[index].1);
            index += 1;
        }
        out.push_str(if is_user {
            "<start_of_turn>user\n"
        } else {
            "<start_of_turn>model\n"
        });
        out.push_str(&block);
        out.push_str("<end_of_turn>\n");
    }
    out.push_str("<start_of_turn>model\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiddengems_core::contract::ChatMessage;

    #[test]
    fn the_gemma_fallback_merges_system_and_closes_with_the_model_tag() {
        let req = GenRequest {
            prompt: "what changed?".into(),
            system: Some("be terse".into()),
            history: vec![ChatMessage {
                role: ChatRole::Assistant,
                content: "earlier answer".into(),
            }],
            ..GenRequest::default()
        };
        let prompt = gemma_fallback_prompt(&req);
        assert_eq!(
            prompt,
            "<start_of_turn>user\nbe terse<end_of_turn>\n\
             <start_of_turn>model\nearlier answer<end_of_turn>\n\
             <start_of_turn>user\nwhat changed?<end_of_turn>\n\
             <start_of_turn>model\n"
        );
    }

    fn message(role: ChatRole, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.into(),
        }
    }

    /// The expected strings are the output of the chat template inside
    /// `unsloth/gemma-4-12b-it-GGUF`, rendered with Jinja, minus the `<bos>`.
    #[test]
    fn a_gemma_4_template_selects_the_gemma_4_markers() {
        let template = Some("{{- '<|turn>' + role + '\\n' }}");
        let mut req = GenRequest {
            prompt: "what changed?".into(),
            system: Some(" be terse\n".into()),
            history: vec![
                message(ChatRole::User, "hi"),
                message(ChatRole::Assistant, "hello "),
            ],
            ..GenRequest::default()
        };
        assert_eq!(
            fallback_prompt(template, &req),
            "<|turn>system\nbe terse<turn|>\n<|turn>user\nhi<turn|>\n\
             <|turn>model\nhello<turn|>\n<|turn>user\nwhat changed?<turn|>\n\
             <|turn>model\n<|channel>thought\n<channel|>"
        );

        // User turns stay separate; model turns in a row are one turn.
        req.system = None;
        req.prompt = "e".into();
        req.history = vec![
            message(ChatRole::User, "a"),
            message(ChatRole::User, "b"),
            message(ChatRole::Assistant, "c"),
            message(ChatRole::Assistant, "d"),
        ];
        assert_eq!(
            fallback_prompt(template, &req),
            "<|turn>user\na<turn|>\n<|turn>user\nb<turn|>\n<|turn>model\ncd<turn|>\n\
             <|turn>user\ne<turn|>\n<|turn>model\n<|channel>thought\n<channel|>"
        );
    }

    #[test]
    fn other_templates_keep_the_gemma_3_markers() {
        let req = GenRequest::new("q");
        for template in [None, Some("{{ '<start_of_turn>' + role }}")] {
            assert_eq!(fallback_prompt(template, &req), gemma_fallback_prompt(&req));
        }
    }
}
