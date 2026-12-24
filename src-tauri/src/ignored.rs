//! What someone keeps out of the library, as the page shows it.

use std::path::PathBuf;
use std::sync::Arc;

use hiddengems::{IgnoreRule, Ignoring};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::error::UiResult;
use crate::folders::{Refused, shown};
use crate::state::App;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "rule", rename_all = "camelCase")]
pub enum Rule {
    Path(PathBuf),
    Pattern(String),
}

impl From<Rule> for IgnoreRule {
    fn from(rule: Rule) -> Self {
        match rule {
            Rule::Path(path) => Self::Path(path),
            Rule::Pattern(pattern) => Self::Pattern(pattern),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Listed {
    #[serde(flatten)]
    pub rule: Rule,
    pub shown: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Effect {
    /// This many documents leave the library.
    pub documents: usize,
    pub accepted: Vec<Rule>,
    pub refused: Vec<Refused>,
}

#[tauri::command]
pub async fn ignored(app: State<'_, Arc<App>>) -> UiResult<Vec<Listed>> {
    list(&app).await
}

pub async fn list(app: &Arc<App>) -> UiResult<Vec<Listed>> {
    let rules = app.engine().await?.ignored().await?;
    let listed = |rule| match rule {
        IgnoreRule::Path(path) => Listed {
            shown: shown(&path),
            rule: Rule::Path(path),
        },
        IgnoreRule::Pattern(pattern) => Listed {
            shown: pattern.clone(),
            rule: Rule::Pattern(pattern),
        },
    };
    Ok(rules.into_iter().map(listed).collect())
}

/// What [`ignore`] would do.
#[tauri::command]
pub async fn ignore_preview(app: State<'_, Arc<App>>, rules: Vec<Rule>) -> UiResult<Effect> {
    preview(&app, rules).await
}

pub async fn preview(app: &Arc<App>, rules: Vec<Rule>) -> UiResult<Effect> {
    let engine = app.engine().await?;
    let mut effect = Effect::default();
    for rule in rules {
        let answer = engine.ignore_preview(&rule.clone().into()).await;
        effect.count(rule, answer)?;
    }
    Ok(effect)
}

/// Takes the documents out of the library and keeps them out. The files are untouched.
#[tauri::command]
pub async fn ignore(app: State<'_, Arc<App>>, rules: Vec<Rule>) -> UiResult<Effect> {
    add(&app, rules).await
}

pub async fn add(app: &Arc<App>, rules: Vec<Rule>) -> UiResult<Effect> {
    // Otherwise the file being read right now would come in after the others have gone.
    let _turn = app.user_turn().await?;
    let engine = app.engine().await?;
    let mut effect = Effect::default();
    for rule in rules {
        let answer = engine.ignore(&rule.clone().into()).await;
        effect.count(rule, answer)?;
    }
    app.following.start_again();
    Ok(effect)
}

#[tauri::command]
pub async fn stop_ignoring(app: State<'_, Arc<App>>, rule: Rule) -> UiResult<()> {
    remove(&app, rule).await
}

pub async fn remove(app: &Arc<App>, rule: Rule) -> UiResult<()> {
    let _turn = app.user_turn().await?;
    app.engine().await?.stop_ignoring(&rule.into()).await?;
    app.following.start_again();
    Ok(())
}

impl Effect {
    fn count(&mut self, rule: Rule, answer: hiddengems::Result<Ignoring>) -> UiResult<()> {
        let message = match answer {
            Ok(Ignoring::Ignored { documents }) => {
                self.documents += documents;
                self.accepted.push(rule);
                return Ok(());
            }
            Ok(Ignoring::Watched { .. }) => {
                "This folder, or one inside it, is in your list of folders. Stop watching that one instead."
            }
            Ok(Ignoring::BadPattern) => {
                "Type one name, such as *.csv or drafts/. For one place, choose the folder or file."
            }
            // `Ignoring` can grow. Not knowing what happened is not success.
            Ok(_) => "It cannot be ignored.",
            Err(hiddengems::Error::Io(_)) => {
                "It could not be opened. It may have moved, or this app may not read it."
            }
            Err(error) => return Err(error.into()),
        };
        self.refused.push(Refused {
            name: match rule {
                Rule::Path(path) => crate::ingest::name(&path),
                Rule::Pattern(pattern) => pattern,
            },
            message,
        });
        Ok(())
    }
}
