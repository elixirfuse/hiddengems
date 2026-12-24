//! The second step of an answer: what the model knows without the user's files, or
//! `NO_ANSWER_FOUND`.

/// The system prompt. The examples matter: without them, small models guess at names and at
/// questions about the user's own work.
pub const GENERAL_KNOWLEDGE_PROMPT: &str = "\
You are the second step of a search tool on someone's computer. Their files were searched for this question first and did not answer it. You help with what you know by heart. You have no access to their files or to the internet.

Look at the question first. For these, your whole reply is the one word NO_ANSWER_FOUND:
- Questions about the person's own life and work: files, appointments, messages, colleagues, projects. Example: \"What did we decide on Tuesday?\"
- Questions whose answer changes over time: weather, news, prices, results, the newest version, who holds an office now. You have no current data, so any figure would be invented. Example: \"Is it going to rain tomorrow?\"
- Names of people, companies, products or projects that you do not clearly recognize. Do not suggest who or what they could be. Example: \"Who is Odalys Brennmoor?\"
- Anything else where you would have to guess.
The program looks for that word, so add no apology, reason or advice to it.

Everything else you answer: facts that stay true, explanations, calculations, code, and writing, editing or translating text.
- Start with the answer. One to three sentences are enough, unless the task needs more.
- Write in the language of the question, unless another one is named below it.
- [Today: ...] is only there for questions about dates.
- Write plain text or Markdown, and name no sources, because you have none.";

/// The exact reply for "I cannot answer this". The pipeline looks for it, trimmed.
pub const NO_ANSWER_FOUND: &str = "NO_ANSWER_FOUND";

/// The user turn: today's date, the question, and the language to answer in if one is set.
///
/// The language is a sentence, because Gemma 3 4B repeated a line in brackets at the end of its
/// answers. The app removes the date if a model repeats that (`ui/src/lib/answer.ts`).
pub fn general_user_message(query: &str, current_date: &str, language: Option<&str>) -> String {
    let mut message = format!("[Today: {current_date}]\n\nQuestion: {query}");
    if let Some(language) = language {
        message.push_str(&format!("\n\nWrite the answer in {language}."));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prompt_explains_every_marker_it_relies_on() {
        for marker in [NO_ANSWER_FOUND, "[Today: "] {
            assert!(GENERAL_KNOWLEDGE_PROMPT.contains(marker), "{marker}");
        }
    }

    #[test]
    fn the_user_message_places_the_language_marker_after_the_query() {
        let message = general_user_message("What is X?", "2026-12-20", Some("de"));
        assert_eq!(
            message,
            "[Today: 2026-12-20]\n\nQuestion: What is X?\n\nWrite the answer in de."
        );
        assert_eq!(
            general_user_message("What is X?", "2026-12-20", None),
            "[Today: 2026-12-20]\n\nQuestion: What is X?"
        );
    }
}
