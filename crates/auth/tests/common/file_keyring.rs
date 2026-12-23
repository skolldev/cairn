//! A keyring that a test and the helper git starts can both open: one `key<TAB>token` a line.

use std::path::PathBuf;

use cairn_auth::{Keyring, Secret, StoreError, TokenStore};

pub struct FileKeyring(PathBuf);

/// The store at `index`, with its tokens in `<index>.tokens`.
pub fn store(index: PathBuf) -> TokenStore {
    let tokens = index.with_extension("tokens");
    TokenStore::with_keyring(index, FileKeyring(tokens))
}

impl FileKeyring {
    fn others(&self, key: &str) -> String {
        let text = std::fs::read_to_string(&self.0).unwrap_or_default();
        text.lines()
            .filter(|line| line.split('\t').next() != Some(key))
            .map(|line| format!("{line}\n"))
            .collect()
    }
}

impl Keyring for FileKeyring {
    fn get(&self, key: &str) -> Result<Option<Secret>, StoreError> {
        let text = std::fs::read_to_string(&self.0).unwrap_or_default();
        let token = text.lines().find_map(|line| {
            let (name, token) = line.split_once('\t')?;
            (name == key).then_some(token)
        });
        Ok(token.map(|token| Secret::new(token).unwrap()))
    }

    fn set(&self, key: &str, token: &Secret) -> Result<(), StoreError> {
        let line = format!("{key}\t{}\n", token.expose());
        std::fs::write(&self.0, self.others(key) + &line).unwrap();
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        std::fs::write(&self.0, self.others(key)).unwrap();
        Ok(())
    }
}
