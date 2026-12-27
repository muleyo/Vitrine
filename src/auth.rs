use anyhow::Result;
use librespot_oauth::OAuthClientBuilder;

const REDIRECT_URI: &str = "http://127.0.0.1:5588/login";
const DONE_PAGE: &str = "Signed in. You can close this tab and go back to Vitrine.";

/// Opens the browser and waits for the login to finish.
pub async fn browser_login(client_id: &str) -> Result<String> {
    let client = OAuthClientBuilder::new(client_id, REDIRECT_URI, vec!["streaming"])
        .open_in_browser()
        .with_custom_message(DONE_PAGE)
        .build()?;
    let token = tokio::task::spawn_blocking(move || client.get_access_token()).await??;
    Ok(token.access_token)
}
