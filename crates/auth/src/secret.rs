//! A token, kept out of logs.

use std::fmt;

/// A token. `Debug` never shows it and there is no `Display`: only [`expose`](Self::expose) does.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

/// Why a text can't be a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretError {
    Empty,
    /// It holds a line break or another control character, which git's credential protocol can't
    /// carry.
    ControlCharacter,
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SecretError::Empty => "the token is empty",
            SecretError::ControlCharacter => {
                "the token contains a line break or another control character"
            }
        })
    }
}

impl std::error::Error for SecretError {}

impl Secret {
    /// Takes a pasted token, without the blanks and line breaks around it.
    pub fn new(token: &str) -> Result<Self, SecretError> {
        let token = token.trim();
        if token.is_empty() {
            Err(SecretError::Empty)
        } else if token.chars().any(char::is_control) {
            Err(SecretError::ControlCharacter)
        } else {
            Ok(Self(token.to_owned()))
        }
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}
