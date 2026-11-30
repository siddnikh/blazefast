//! The names agents use for chats and people instead of their WhatsApp ids,
//! which for a person are a phone number.
//!
//! A handle is a keyed hash of the account and the id, so it stays the same
//! for as long as the key does, and nothing that only sees handles can tell
//! a number from one. The key is a random secret made once per install and
//! kept in the OS keyring beside the bearer token.

use std::collections::HashMap;
use std::sync::Mutex;

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::archive::Archive;
use crate::model::AccountId;

const CHAT: &str = "c_";
const PERSON: &str = "p_";
/// 26 base32 characters, 130 bits of the hash.
const LENGTH: usize = 26;
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

pub struct Handles {
    key: Zeroizing<[u8; 32]>,
    chats: Mutex<HashMap<AccountId, HashMap<String, String>>>,
}

impl Handles {
    pub fn new(key: Zeroizing<[u8; 32]>) -> Self {
        Self {
            key,
            chats: Mutex::new(HashMap::new()),
        }
    }

    fn handle(&self, prefix: &str, account: &AccountId, id: &str) -> String {
        let mut message = Vec::with_capacity(prefix.len() + account.as_str().len() + id.len() + 2);
        message.extend_from_slice(prefix.as_bytes());
        message.extend_from_slice(account.as_str().as_bytes());
        message.push(0);
        message.extend_from_slice(id.as_bytes());
        let mac = hmac_sha256(&self.key, &message);
        let mut handle = String::with_capacity(prefix.len() + LENGTH);
        handle.push_str(prefix);
        handle.push_str(&base32(&mac)[..LENGTH]);
        handle
    }

    pub fn chat(&self, account: &AccountId, chat: &str) -> String {
        self.handle(CHAT, account, chat)
    }

    pub fn person(&self, account: &AccountId, person: &str) -> String {
        self.handle(PERSON, account, person)
    }

    /// The chat a handle names, among the account's chats. Chats seen
    /// before are remembered; an unknown handle reads the chat list again,
    /// since the chat may be new.
    pub fn resolve_chat(
        &self,
        account: &AccountId,
        handle: &str,
        archive: &Archive,
    ) -> rusqlite::Result<Option<String>> {
        if !handle.starts_with(CHAT) || handle.len() != CHAT.len() + LENGTH {
            return Ok(None);
        }
        if let Some(chat) = self.known(account, handle) {
            return Ok(Some(chat));
        }
        let map: HashMap<String, String> = archive
            .chats()?
            .into_iter()
            .map(|chat| (self.chat(account, &chat.id), chat.id))
            .collect();
        let found = map.get(handle).cloned();
        self.chats
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(account.clone(), map);
        Ok(found)
    }

    fn known(&self, account: &AccountId, handle: &str) -> Option<String> {
        self.chats
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(account)?
            .get(handle)
            .cloned()
    }

    pub fn forget_account(&self, account: &AccountId) {
        self.chats
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(account);
    }
}

/// HMAC-SHA256 (RFC 2104), on the SHA-256 the archive's keyring labels use.
fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut inner_pad = Zeroizing::new([0x36u8; BLOCK]);
    let mut outer_pad = Zeroizing::new([0x5cu8; BLOCK]);
    for (index, byte) in key.iter().enumerate() {
        inner_pad[index] ^= byte;
        outer_pad[index] ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad.as_slice());
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad.as_slice());
    outer.update(inner.as_slice());
    let mut mac = [0u8; 32];
    mac.copy_from_slice(outer.finalize().as_slice());
    mac
}

/// Lowercase RFC 4648 base32 without padding.
fn base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231() {
        // Test case 2, with its four-byte key zero-padded to the 32 bytes
        // this takes: HMAC pads short keys with zeros the same way.
        let mut key = [0u8; 32];
        key[..4].copy_from_slice(b"Jefe");
        let mac = hmac_sha256(&key, b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn base32_matches_rfc_4648() {
        assert_eq!(base32(b"foobar"), "mzxw6ytboi");
        assert_eq!(base32(b"f"), "my");
    }

    #[test]
    fn handles_are_stable_and_distinct() {
        let account = AccountId::first();
        let handles = Handles::new(Zeroizing::new([3; 32]));
        let again = Handles::new(Zeroizing::new([3; 32]));
        let other_key = Handles::new(Zeroizing::new([4; 32]));
        let chat = "5511999990000@s.whatsapp.net";
        let handle = handles.chat(&account, chat);
        assert!(handle.starts_with("c_") && handle.len() == 28);
        assert_eq!(handle, again.chat(&account, chat));
        assert_ne!(handle, other_key.chat(&account, chat));
        assert_ne!(handle, handles.chat(&AccountId("2".into()), chat));
        assert_ne!(&handle[2..], &handles.person(&account, chat)[2..]);
        assert!(!handle.contains("5511"));
    }
}
