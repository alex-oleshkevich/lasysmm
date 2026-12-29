use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use keyring::{Entry, Error};

const APP: &str = "lasysmm";

/// `LASYSMM_KEYS_FILE` заменяет ключницу системы: только для проверок с поддельными ключами.
fn test_file() -> Option<PathBuf> {
    std::env::var_os("LASYSMM_KEYS_FILE").map(PathBuf::from)
}

fn entry(account: &str) -> Result<Entry> {
    Entry::new(APP, account).map_err(|_| no_keychain())
}

fn no_keychain() -> anyhow::Error {
    anyhow!("Системное хранилище паролей недоступно")
}

pub fn read(account: &str) -> Result<Option<String>> {
    if let Some(path) = test_file() {
        return Ok(read_file(&path).remove(account));
    }
    match entry(account)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(Error::NoEntry) => Ok(None),
        // Текст ошибки библиотеки может нести сам ключ.
        Err(_) => Err(no_keychain()),
    }
}

pub fn save(account: &str, key: &str) -> Result<()> {
    if let Some(path) = test_file() {
        let mut keys = read_file(&path);
        keys.insert(account.into(), key.into());
        return Ok(std::fs::write(path, serde_json::to_vec(&keys)?)?);
    }
    entry(account)?.set_password(key).map_err(|_| no_keychain())
}

pub fn delete(account: &str) -> Result<()> {
    if let Some(path) = test_file() {
        let mut keys = read_file(&path);
        keys.remove(account);
        return Ok(std::fs::write(path, serde_json::to_vec(&keys)?)?);
    }
    match entry(account)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err(no_keychain()),
    }
}

fn read_file(path: &PathBuf) -> BTreeMap<String, String> {
    std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// Ключ — одно слово без пробелов: иначе он сломает заголовок запроса.
pub fn clean(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_graphic())).then(|| text.into())
}
