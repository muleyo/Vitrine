use anyhow::Result;
use librespot_oauth::OAuthClientBuilder;

use crate::setup::{self, KEY_PAGE};

const REDIRECT_URI: &str = "http://127.0.0.1:5588/login";
const DONE_PAGE: &str = "Signed in. You can close this tab and go back to Vitrine.";

/// Leads straight on to the page with the player key, in the same tab.
fn key_page() -> String {
    format!(
        "<!doctype html><meta charset=utf-8><title>Vitrine</title><meta http-equiv=refresh content='6;url={KEY_PAGE}'>\
        <body style='font:18px/1.6 sans-serif;max-width:32em;margin:20vh auto;padding:0 1em;background:#12141c;color:#eee'>\
        <h2>You are signed in</h2><p>One thing is left: your free player key. Spotify's page for it opens in a moment. \
        Accept the terms if it asks, press <b>Generate API Key</b>, then <b>Copy</b>, and go back to Vitrine. It does the rest.\
        <p><a style='color:#6bc1f5' href='{KEY_PAGE}'>Open it now</a>"
    )
}

/// Opens the browser and waits for the login to finish.
pub async fn browser_login(client_id: &str) -> Result<String> {
    let client = OAuthClientBuilder::new(client_id, REDIRECT_URI, vec!["streaming"])
        .open_in_browser()
        .with_custom_message(&if setup::has_key() { DONE_PAGE.to_owned() } else { key_page() })
        .build()?;
    let token = tokio::task::spawn_blocking(move || client.get_access_token()).await??;
    Ok(token.access_token)
}
