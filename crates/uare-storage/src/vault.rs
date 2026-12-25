use keyring::Entry;

use crate::StorageError;

pub const KEYRING_SERVICE: &str = "uAre.desktop";
pub const KEYRING_ACCOUNT: &str = "provider.default.api_key";

fn entry() -> Result<Entry, StorageError> {
    Ok(Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)?)
}

pub fn save_api_key(api_key: &str) -> Result<(), StorageError> {
    entry()?.set_password(api_key)?;
    Ok(())
}

pub fn load_api_key() -> Result<Option<String>, StorageError> {
    match entry()?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub fn has_api_key() -> bool {
    matches!(load_api_key(), Ok(Some(key)) if !key.trim().is_empty())
}

pub fn delete_api_key() -> Result<(), StorageError> {
    match entry()?.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}
