use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use librespot_core::session::Session;
use prost::Message;
use serde_json::Value;

const TOKENS: &str = "https://accounts.spotify.com/api/token";

/// What the player wants a login code to be bound to.
#[derive(Clone, PartialEq, Message)]
struct Request {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(string, tag = "2")]
    client: String,
    #[prost(message, optional, tag = "3")]
    terms: Option<Terms>,
}

#[derive(Clone, PartialEq, Message)]
struct Terms {
    #[prost(message, optional, tag = "1")]
    keys: Option<Keys>,
}

#[derive(Clone, PartialEq, Message)]
struct Keys {
    #[prost(string, tag = "1")]
    thumbprint: String,
    #[prost(string, tag = "2")]
    challenge: String,
}

#[derive(Clone, PartialEq, Message)]
struct Answer {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(message, optional, tag = "10")]
    code: Option<Code>,
}

#[derive(Clone, PartialEq, Message)]
struct Code {
    #[prost(string, tag = "1")]
    value: String,
}

/// Signs a player on this computer in, as Spotify's own apps do over the network.
pub async fn pair(port: u16, session: &Session) -> Result<()> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?;
    let address = format!("http://127.0.0.1:{port}/zc");
    let info = http.get(&address).query(&[("action", "getInfo")]).send().await?.bytes().await?;
    let request = wanted(&serde_json::from_slice(&info)?)?;
    let code = login_code(&http, session, &request).await?;
    let answer = Answer { id: request.id, code: Some(Code { value: code }) };
    let user = session.username();
    let form = [
        ("action", "addUser"),
        ("version", "2.13.0"),
        ("tokenType", "auth_token"),
        ("clientKey", ""),
        ("userName", &user),
        ("loginId", &user),
        ("blob", &BASE64.encode(answer.encode_to_vec())),
        ("deviceName", "Vitrine"),
        ("deviceId", session.device_id()),
    ];
    let reply = http.post(&address).form(&form).send().await?.bytes().await?;
    let reply: Value = serde_json::from_slice(&reply)?;
    if reply["status"].as_i64() != Some(101) {
        bail!("Soloist refused the login ({})", reply["statusString"].as_str().unwrap_or("no reason given"));
    }
    Ok(())
}

fn wanted(info: &Value) -> Result<Request> {
    let packed = info["authInfo"].as_str().context("This Soloist cannot be paired by Vitrine")?;
    Ok(Request::decode(BASE64.decode(packed)?.as_slice())?)
}

/// A code that works once and only for this player, so our own login stays here.
async fn login_code(http: &reqwest::Client, session: &Session, request: &Request) -> Result<String> {
    let keys = request.terms.as_ref().and_then(|t| t.keys.as_ref()).context("Soloist sent no terms")?;
    let own = session.login5().auth_token().await?.access_token;
    let form = [
        ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
        ("client_id", &session.client_id()),
        ("subject_token", &own),
        ("subject_token_type", "urn:ietf:params:oauth:token-type:access_token"),
        ("requested_token_type", "urn:spotify:params:oauth:authorization_code"),
        ("audience", &request.client),
        ("resource", "urn:spotify:resources:connect"),
        ("scope", "streaming"),
        ("dpop_jkt", &keys.thumbprint),
        ("code_challenge", &keys.challenge),
        ("code_challenge_method", "S256"),
    ];
    let reply = http.post(TOKENS).form(&form).send().await.map_err(reqwest::Error::without_url)?;
    let status = reply.status();
    let reply: Value = serde_json::from_slice(&reply.bytes().await?).unwrap_or_default();
    match reply["access_token"].as_str() {
        Some(code) => Ok(code.to_owned()),
        None => bail!("Spotify gave no login for the player ({status} {})", reply["error"].as_str().unwrap_or("")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_players_request_is_understood() {
        // Taken from a real answer, with the values replaced.
        let packed = "CgJpZBIGY2xpZW50GhEKDwoFdGh1bWISBmNoYWxsZQ==";
        let request = wanted(&json!({ "authInfo": packed })).unwrap();
        assert_eq!((request.id.as_str(), request.client.as_str()), ("id", "client"));
        let keys = request.terms.unwrap().keys.unwrap();
        assert_eq!((keys.thumbprint.as_str(), keys.challenge.as_str()), ("thumb", "challe"));
        assert!(wanted(&json!({})).is_err());
    }

    #[test]
    fn the_answer_names_the_request_it_belongs_to() {
        let answer = Answer { id: "id".into(), code: Some(Code { value: "code".into() }) };
        assert_eq!(answer.encode_to_vec(), b"\x0a\x02id\x52\x06\x0a\x04code");
    }
}
