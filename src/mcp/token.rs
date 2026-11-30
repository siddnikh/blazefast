//! The bearer token agents present and the key their chat handles are made
//! with, kept in the OS keyring beside the archive keys and never written
//! anywhere else.

use anyhow::{Context, Result, ensure};
use keyring_core::api::CredentialStoreApi;
use zeroize::Zeroizing;

use crate::archive::{KEYRING_SERVICE, keyring_error};

const TOKEN: &str = "mcp-token";
const HANDLE_KEY: &str = "mcp-handle-key";

/// The stored token, or a new one of 32 random bytes in hex.
pub fn load_or_create(store: &dyn CredentialStoreApi) -> Result<Zeroizing<String>> {
    secret(store, TOKEN, "the MCP token")
}

/// A new token, saved over the old one, which stops working.
pub fn replace(store: &dyn CredentialStoreApi) -> Result<Zeroizing<String>> {
    let entry = store
        .build(KEYRING_SERVICE, TOKEN, None)
        .map_err(keyring_error)
        .context("The OS keyring could not open the MCP token")?;
    let value = generate("the MCP token")?;
    entry
        .set_secret(value.as_bytes())
        .map_err(keyring_error)
        .context("Could not save the MCP token in the OS keyring")?;
    Ok(value)
}

/// The key chat and person handles are made with, made once per install.
pub fn handle_key(store: &dyn CredentialStoreApi) -> Result<Zeroizing<[u8; 32]>> {
    let hex = secret(store, HANDLE_KEY, "the MCP handle key")?;
    let mut key = Zeroizing::new([0u8; 32]);
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .context("The MCP handle key is unreadable")?;
    }
    Ok(key)
}

/// 32 random bytes in hex under `account`, made and saved when missing or
/// unreadable.
fn secret(store: &dyn CredentialStoreApi, account: &str, what: &str) -> Result<Zeroizing<String>> {
    let entry = store
        .build(KEYRING_SERVICE, account, None)
        .map_err(keyring_error)
        .with_context(|| format!("The OS keyring could not open {what}"))?;
    match entry.get_secret() {
        Ok(secret) => {
            let secret = Zeroizing::new(secret);
            if let Ok(value) = std::str::from_utf8(&secret)
                && valid(value)
            {
                return Ok(Zeroizing::new(value.to_owned()));
            }
        }
        Err(keyring_core::Error::NoEntry) => {}
        Err(error) => return Err(keyring_error(error)).context("Unlock your OS keyring"),
    }
    let value = generate(what)?;
    entry
        .set_secret(value.as_bytes())
        .map_err(keyring_error)
        .with_context(|| format!("Could not save {what} in the OS keyring"))?;
    Ok(value)
}

fn generate(what: &str) -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::fill(bytes.as_mut()).with_context(|| format!("Could not generate {what}"))?;
    let mut value = Zeroizing::new(String::with_capacity(64));
    for byte in bytes.iter() {
        use std::fmt::Write;
        write!(&mut *value, "{byte:02x}").expect("writing to a String");
    }
    ensure!(valid(&value), "Could not generate {what}");
    Ok(value)
}

fn valid(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether an `Authorization` header carries `token`, compared without
/// leaving the time it takes to depend on where they differ.
pub fn authorizes(header: Option<&[u8]>, token: &str) -> bool {
    let Some(presented) = header.and_then(|header| header.strip_prefix(b"Bearer ")) else {
        return false;
    };
    let expected = token.as_bytes();
    if presented.len() != expected.len() {
        return false;
    }
    presented
        .iter()
        .zip(expected)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_made_once_and_kept() {
        let store = keyring_core::mock::Store::new().unwrap();
        let first = load_or_create(store.as_ref()).unwrap();
        assert!(valid(&first));
        let again = load_or_create(store.as_ref()).unwrap();
        assert_eq!(*first, *again);
    }

    #[test]
    fn a_new_token_replaces_the_old_one() {
        let store = keyring_core::mock::Store::new().unwrap();
        let first = load_or_create(store.as_ref()).unwrap();
        let second = replace(store.as_ref()).unwrap();
        assert!(valid(&second));
        assert_ne!(*first, *second);
        assert_eq!(*load_or_create(store.as_ref()).unwrap(), *second);
    }

    #[test]
    fn the_handle_key_is_made_once_kept_and_apart_from_the_token() {
        let store = keyring_core::mock::Store::new().unwrap();
        let key = handle_key(store.as_ref()).unwrap();
        assert_eq!(*key, *handle_key(store.as_ref()).unwrap());
        let token = load_or_create(store.as_ref()).unwrap();
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_ne!(*token, hex);
    }

    #[test]
    fn only_the_exact_bearer_token_authorizes() {
        let token = "ab".repeat(32);
        let header = format!("Bearer {token}");
        assert!(authorizes(Some(header.as_bytes()), &token));
        assert!(!authorizes(None, &token));
        assert!(!authorizes(Some(token.as_bytes()), &token));
        assert!(!authorizes(Some(b"Bearer "), &token));
        let wrong = format!("Bearer {}", "ac".repeat(32));
        assert!(!authorizes(Some(wrong.as_bytes()), &token));
        let longer = format!("{header}0");
        assert!(!authorizes(Some(longer.as_bytes()), &token));
    }
}
