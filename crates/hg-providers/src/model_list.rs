//! The models a server offers (`GET /models` of the OpenAI API).

use hiddengems_core::config::{EXTERNAL_PROVIDER, api_root, warn_if_key_is_readable};
use hiddengems_core::error::{Error, ProviderError, Result};

use crate::embed::retry;

/// Model names, sorted. Not every server has this list, and it does not say what a model is
/// for, so only a request to the model itself shows that it works.
pub async fn list_models(base_url: &str, api_key: Option<&str>) -> Result<Vec<String>> {
    let root = api_root(base_url).map_err(|message| Error::config("base_url", message))?;
    let mut request =
        retry::build_http_client(EXTERNAL_PROVIDER, &root)?.get(format!("{root}/models"));
    if let Some(key) = api_key {
        warn_if_key_is_readable(&root);
        request = request.bearer_auth(key);
    }
    let response = retry::send_once(request, EXTERNAL_PROVIDER).await?;
    let response = retry::error_for_status(response, EXTERNAL_PROVIDER).await?;
    let body = retry::read_json(response, EXTERNAL_PROVIDER).await?;
    let listed = body["data"].as_array().ok_or_else(|| {
        ProviderError::new(EXTERNAL_PROVIDER, "the list of models has no `data` field")
    })?;
    let mut names: Vec<String> = listed
        .iter()
        .filter_map(|model| model["id"].as_str().map(str::to_owned))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}
