//! Shortens a long conversation to a memo, which then stands for the earlier messages.

use crate::contract::{ChatMessage, ChatRole};

/// The system prompt. Its last line keeps small models from repeating themselves until the
/// token limit.
pub const MEMO_PROMPT: &str = "\
You get a conversation between a person and an assistant. Write notes on it, so that the assistant can go on without having read it.
- Write one bullet point per item, in the order in which things came up.
- Keep what later answers depend on: facts with their names and numbers, decisions, how the person wants to be answered, and questions that are still open. If something was corrected, keep only the corrected version.
- Leave out greetings and small talk.
- Write in the language of the conversation.
- Mention everything once, then stop.";

/// Stands above the memo in the next request.
pub const MEMO_HEADER: &str = "Notes on our conversation so far:";

/// The user turn: one `Role: content` line per message, oldest first. System messages are
/// included, so that what they ask for survives.
pub fn memo_user_message(history: &[ChatMessage]) -> String {
    let mut transcript = String::new();
    for message in history {
        let role = match message.role {
            ChatRole::System => "System",
            ChatRole::User => "User",
            ChatRole::Assistant => "Assistant",
        };
        transcript.push_str(role);
        transcript.push_str(": ");
        transcript.push_str(message.content.trim_end());
        transcript.push('\n');
    }
    transcript
}

/// The memo as a message of the next request. It comes from the user, because it is
/// information and not an instruction to the model.
pub fn memo_history_message(memo: &str) -> ChatMessage {
    ChatMessage::new(ChatRole::User, format!("{MEMO_HEADER}\n{}", memo.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transcript_labels_each_turn_and_the_header_wraps_the_memo() {
        let history = [
            ChatMessage::new(ChatRole::User, "Where is the Q3 plan?  \n"),
            ChatMessage::new(ChatRole::Assistant, "It lives in budget-2026."),
        ];
        assert_eq!(
            memo_user_message(&history),
            "User: Where is the Q3 plan?\nAssistant: It lives in budget-2026.\n"
        );

        let message = memo_history_message("- Q3 plan is in budget-2026.\n- Owner: Sam.");
        assert_eq!(message.role, ChatRole::User);
        assert_eq!(
            message.content,
            "Notes on our conversation so far:\n- Q3 plan is in budget-2026.\n- Owner: Sam."
        );
    }
}
