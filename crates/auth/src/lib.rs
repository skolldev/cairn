//! Tokens for https remotes, and how git gets to use them.
//!
//! A [`TokenStore`] keeps each [`Account`]'s token in the OS keyring and a list of the accounts
//! in a small index file, because keyrings can't be listed on every platform.
//!
//! git gets a token only by asking for it. [`Helper::config_args`] gives the `-c` arguments that
//! make Cairn the credential helper for the accounts it has tokens for, and for nothing else, so
//! every other remote keeps the user's own helpers. git then runs this same program again as
//! `cairn credential-helper <index> get`, and [`helper_mode`] answers on stdout. So a token is never
//! in an argument, a URL, the environment or a config file.
//!
//! **The app is its own helper**, rather than a second program beside it, for two reasons. macOS
//! ties a Keychain item to the program that saved it, and asks the user before another one may
//! read it. And nothing can be missing from a package, or from a `cargo run`. The price is that
//! `main` must call [`helper_mode`] before anything else, or git would open a window.
//!
//! When a remote refuses, [`auth_failure`] reads git's stderr for what went wrong and where.

mod account;
mod failure;
mod helper;
mod index;
mod inject;
mod secret;
mod store;

pub use account::{Account, AccountError};
pub use failure::{AuthFailure, AuthFailureKind, auth_failure};
pub use helper::{helper_mode, helper_mode_with, serve};
pub use index::{SavedToken, TokenStatus};
pub use inject::Helper;
pub use secret::{Secret, SecretError};
pub use store::{Credentials, Keyring, MemoryKeyring, OsKeyring, StoreError, TokenStore};
