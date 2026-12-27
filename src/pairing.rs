use std::time::Duration;

use aes::{
    Aes128, Aes192,
    cipher::{BlockEncrypt, KeyInit, KeyIvInit, StreamCipher, generic_array::GenericArray},
};
use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hmac::{Hmac, Mac};
use librespot_core::{authentication::Credentials, diffie_hellman::DhLocalKeys};
use protobuf::Enum as _;
use rand::RngCore;
use serde_json::Value;
use sha1::{Digest, Sha1};

const BLOCK: usize = 16;

/// Signs a player on this computer in with our login, as Spotify's own apps do over the network.
pub async fn pair(port: u16, login: &Credentials) -> Result<()> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?;
    let address = format!("http://127.0.0.1:{port}/zc");
    let info = http.get(&address).query(&[("action", "getInfo")]).send().await?.bytes().await?;
    let info: Value = serde_json::from_slice(&info)?;
    let device = info["deviceID"].as_str().context("The player did not say who it is")?;
    let their_key = BASE64.decode(info["publicKey"].as_str().context("The player sent no key")?)?;
    if let Some(kind) = info["tokenType"].as_str().filter(|kind| *kind != "default") {
        bail!("This Soloist asks for a login Vitrine cannot give ({kind})");
    }

    let user = login.username.as_deref().context("The saved login has no user name")?;
    let keys = DhLocalKeys::random(&mut rand::rng());
    let blob = seal(&login_blob(user, login, device), &keys.shared_secret(&their_key));
    let form = [
        ("action", "addUser"),
        ("userName", user),
        ("blob", &blob),
        ("clientKey", &BASE64.encode(keys.public_key())),
        ("tokenType", "default"),
        ("loginId", ""),
        ("deviceName", "Vitrine"),
    ];
    let answer = http.post(&address).form(&form).send().await?.bytes().await?;
    let answer: Value = serde_json::from_slice(&answer)?;
    if answer["status"].as_i64() != Some(101) {
        bail!("Soloist refused the login ({})", answer["statusString"].as_str().unwrap_or("no reason given"));
    }
    Ok(())
}

/// The login itself, readable only for one user on one device.
fn login_blob(user: &str, login: &Credentials, device: &str) -> String {
    let mut data = vec![b'I'];
    put_bytes(&mut data, user.as_bytes());
    data.push(b'P');
    put_int(&mut data, login.auth_type.value() as usize);
    data.push(b'Q');
    put_bytes(&mut data, &login.auth_data);
    let padding = BLOCK - data.len() % BLOCK;
    data.resize(data.len() + padding, padding as u8);
    for at in BLOCK..data.len() {
        data[at] ^= data[at - BLOCK];
    }

    let mut key = [0u8; 24];
    pbkdf2::pbkdf2_hmac::<Sha1>(&Sha1::digest(device), user.as_bytes(), 0x100, &mut key[..20]);
    let hash = Sha1::digest(&key[..20]);
    key[..20].copy_from_slice(&hash);
    key[20..].copy_from_slice(&20u32.to_be_bytes());
    let cipher = Aes192::new(GenericArray::from_slice(&key));
    for block in data.as_chunks_mut::<BLOCK>().0 {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    BASE64.encode(data)
}

/// Encrypts for the way there, with the key both sides worked out.
fn seal(blob: &str, shared: &[u8]) -> String {
    let base = Sha1::digest(shared);
    let part = |label: &[u8]| keyed_hash(&base[..16], label);
    let mut iv = [0u8; BLOCK];
    rand::rng().fill_bytes(&mut iv);
    let mut data = blob.as_bytes().to_vec();
    let key = part(b"encryption");
    ctr::Ctr128BE::<Aes128>::new(GenericArray::from_slice(&key[..16]), GenericArray::from_slice(&iv))
        .apply_keystream(&mut data);
    let checksum = keyed_hash(&part(b"checksum"), &data);
    BASE64.encode([&iv[..], &data, &checksum].concat())
}

fn keyed_hash(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(key).expect("any key length works");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn put_int(data: &mut Vec<u8>, value: usize) {
    if value < 0x80 {
        data.push(value as u8);
    } else {
        data.extend([(value & 0x7f) as u8 | 0x80, (value >> 7) as u8]);
    }
}

fn put_bytes(data: &mut Vec<u8>, bytes: &[u8]) {
    put_int(data, bytes.len());
    data.extend(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use librespot_protocol::authentication::AuthenticationType;

    #[test]
    fn the_receiving_side_reads_the_same_login() {
        for length in [3, 170, 227] {
            let login = Credentials {
                username: Some("someone".into()),
                auth_type: AuthenticationType::AUTHENTICATION_STORED_SPOTIFY_CREDENTIALS,
                auth_data: (0..length).map(|n| n as u8).collect(),
            };
            let blob = login_blob("someone", &login, "device");
            let read = Credentials::with_blob("someone", blob, "device").unwrap();
            assert_eq!((read.auth_type, read.auth_data), (login.auth_type, login.auth_data));
        }
    }
}
