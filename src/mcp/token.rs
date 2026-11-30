//! The bearer token agents present, kept in the OS keyring beside the
//! archive keys and never written anywhere else.

use anyhow::{Context, Result, ensure};
use keyring_core::api::CredentialStoreApi;
use zeroize::Zeroizing;

const SERVICE: &str = "rocks.zapfast.ZapFast";
const ACCOUNT: &str = "mcp-token";

/// The stored token, or a new one of 32 random bytes in hex.
pub fn load_or_create(store: &dyn CredentialStoreApi) -> Result<Zeroizing<String>> {
    let entry = store
        .build(SERVICE, ACCOUNT, None)
        .context("The OS keyring could not open the MCP token")?;
    match entry.get_secret() {
        Ok(secret) => {
            let secret = Zeroizing::new(secret);
            let token = std::str::from_utf8(&secret).context("The MCP token is unreadable")?;
            if valid(token) {
                return Ok(Zeroizing::new(token.to_owned()));
            }
        }
        Err(keyring_core::Error::NoEntry) => {}
        Err(error) => return Err(anyhow::anyhow!("{error}")).context("Unlock your OS keyring"),
    }
    let token = generate()?;
    entry
        .set_secret(token.as_bytes())
        .map_err(|error| anyhow::anyhow!("{error}"))
        .context("Could not save the MCP token in the OS keyring")?;
    Ok(token)
}

fn generate() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::fill(bytes.as_mut()).context("Could not generate an MCP token")?;
    let mut token = Zeroizing::new(String::with_capacity(64));
    for byte in bytes.iter() {
        use std::fmt::Write;
        write!(&mut *token, "{byte:02x}").expect("writing to a String");
    }
    ensure!(valid(&token), "Could not generate an MCP token");
    Ok(token)
}

fn valid(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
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
