use crate::settings::Provider;
use keyring::{Entry, Error};

fn entry(provider: Provider) -> Result<Entry, &'static str> {
    Entry::new("AerraVoice", provider.name()).map_err(|_| "credential_store_unavailable")
}

fn stored(provider: Provider) -> Result<Option<String>, &'static str> {
    match entry(provider)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(Error::NoEntry) => Ok(None),
        Err(_) => Err("credential_store_unavailable"),
    }
}

pub fn get(provider: Provider) -> Result<Option<String>, &'static str> {
    let credential = stored(provider)?;
    #[cfg(debug_assertions)]
    return Ok(credential.or_else(|| {
        std::env::var(provider.env_var())
            .ok()
            .filter(|key| !key.trim().is_empty())
    }));
    #[cfg(not(debug_assertions))]
    Ok(credential)
}

pub fn import(provider: Provider, key: &str) -> Result<(), &'static str> {
    if stored(provider)?.is_none() {
        set(provider, key)?;
    }
    Ok(())
}

pub fn set(provider: Provider, key: &str) -> Result<(), &'static str> {
    let key = key.trim();
    if key.is_empty() || key.bytes().any(|byte| byte.is_ascii_control()) {
        return Err("invalid_key");
    }
    entry(provider)?
        .set_password(key)
        .map_err(|_| "credential_store_unavailable")
}

pub fn delete(provider: Provider) -> Result<(), &'static str> {
    match entry(provider)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err("credential_store_unavailable"),
    }
}
