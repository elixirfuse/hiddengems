//! Text that a model writes, on the terminal while it is written.

use std::time::Duration;

use anyhow::Context;

use hiddengems::Engine;
use hiddengems_core::contract::OnDelta;

/// How long a model that was stopped may hold up the end of the command.
const FREEING: Duration = Duration::from_secs(5);

/// llama.cpp aborts a process that exits with a model in memory. See
/// [`hiddengems::generator::free_for_exit`].
pub(crate) async fn free_model(engine: Engine) {
    drop(engine);
    // Too late is not worth an error of its own.
    let _ = tokio::time::timeout(FREEING, hiddengems::generator::free_for_exit()).await;
}

/// Runs `work` and writes the text it hands over to `out` at once.
pub(crate) async fn stream<T>(
    out: &mut dyn std::io::Write,
    work: impl AsyncFnOnce(&mut OnDelta<'_>) -> hiddengems::Result<T>,
) -> anyhow::Result<T> {
    // `OnDelta` must be `Send` and `out` is not, so the text crosses a channel.
    let (sender, mut deltas) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut on_delta = move |delta: &str| {
        // Fails only when this function has returned, and then nobody reads the answer.
        let _ = sender.send(delta.to_owned());
        Ok(())
    };
    let mut write = |delta: String| {
        out.write_all(delta.as_bytes())
            .and_then(|()| out.flush())
            .context("writing answer")
    };
    let answer = work(&mut on_delta);
    tokio::pin!(answer);
    let outcome = loop {
        tokio::select! {
            biased;
            // A failed write returns, which drops `answer` and so stops the model.
            Some(delta) = deltas.recv() => write(delta)?,
            outcome = &mut answer => break outcome,
        }
    };
    // Also after an error: what was generated before it is still shown.
    while let Ok(delta) = deltas.try_recv() {
        write(delta)?;
    }
    Ok(outcome?)
}
