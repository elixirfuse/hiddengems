//! What the page says while a meeting is recorded but not written down.

use hiddengems::meetings::Trouble;

use crate::error::UiError;

pub fn notice(trouble: Trouble) -> UiError {
    let (error, audio_kept) = match trouble {
        Trouble::Late => {
            return UiError::new("late", "The text is running late. The recording goes on.");
        }
        Trouble::Failing { error, audio_kept } => (error, audio_kept),
    };
    let UiError { kind, message } = UiError::from(&*error);
    // An answer from the server, which rarely ends like a sentence.
    let stop = if message.ends_with('.') { "" } else { "." };
    let rest = if audio_kept {
        "The recording goes on, and its audio stays on this computer until it is written down."
    } else {
        "Its audio could not be saved either, so what is said now is lost."
    };
    UiError::new(kind, format!("{message}{stop} {rest}"))
}
