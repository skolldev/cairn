//! Reading git's stderr for a remote that wouldn't let it in. The errors git itself makes are also
//! tested on real runs, in `git.rs`. What servers say comes from their documentation and from logs
//! in public bug reports.

use cairn_auth::AuthFailureKind::*;
use cairn_auth::{AuthFailure, AuthFailureKind, auth_failure};

#[track_caller]
fn assert_failure(stderr: &str, kind: AuthFailureKind, url: Option<&str>, host: Option<&str>) {
    let expected = AuthFailure {
        url: url.map(str::to_owned),
        host: host.map(str::to_owned),
        kind,
    };
    assert_eq!(auth_failure(stderr), Some(expected), "{stderr}");
}

#[test]
fn https_errors_name_the_remote_and_the_reason() {
    let github = Some("https://github.com/a/b/");
    let host = Some("github.com");
    assert_failure(
        "remote: Invalid username or token. Password authentication is not supported for Git operations.\n\
         fatal: Authentication failed for 'https://github.com/a/b/'\n",
        Rejected,
        github,
        host,
    );
    assert_failure(
        "fatal: could not read Username for 'https://github.com': terminal prompts disabled\n",
        NoCredentials,
        Some("https://github.com"),
        host,
    );
    assert_failure(
        "fatal: could not read Password for 'https://octo@github.com': terminal prompts disabled\n",
        NoCredentials,
        Some("https://github.com"),
        host,
    );
    assert_failure(
        "fatal: unable to get password from user\n",
        NoCredentials,
        None,
        None,
    );
    assert_failure(
        "remote: Repository not found.\nfatal: repository 'https://github.com/a/b/' not found\n",
        NotFound,
        github,
        host,
    );
    assert_failure(
        "remote: Write access to repository not granted.\n\
         fatal: unable to access 'https://github.com/a/b/': The requested URL returned error: 403\n",
        Forbidden,
        github,
        host,
    );
}

#[test]
fn azure_devops_own_message_is_joined_with_the_remote_git_names_after_it() {
    let url = "https://dev.azure.com/org/project/_git/repo/";
    assert_failure(
        &format!(
            "remote: TF401019: The Git repository with name or identifier repo does not exist or \
             you do not have permissions for the operation you are attempting.\n\
             fatal: repository '{url}' not found\n"
        ),
        NotFound,
        Some(url),
        Some("dev.azure.com"),
    );
    assert_failure(
        &format!(
            "remote: 001f# service=git-receive-pack\n\
             remote: TF401027: You need the Git 'GenericContribute' permission to perform this \
             action. Details: identity 'x', scope 'repository'.\n\
             fatal: unable to access '{url}': The requested URL returned error: 403\n"
        ),
        Forbidden,
        Some(url),
        Some("dev.azure.com"),
    );
}

#[test]
fn ssh_errors_are_told_apart_from_https_ones() {
    let rest = "fatal: Could not read from remote repository.\n\n\
                Please make sure you have the correct access rights\nand the repository exists.\n";
    assert_failure(
        &format!("git@github.com: Permission denied (publickey).\r\n{rest}"),
        SshKeyRefused,
        None,
        Some("github.com"),
    );
    assert_failure(
        &format!("me@host.example: Permission denied (gssapi-keyex,publickey,password).\n{rest}"),
        SshKeyRefused,
        None,
        Some("host.example"),
    );
    assert_failure(
        &format!("remote: Public key authentication failed.\n{rest}"),
        SshKeyRefused,
        None,
        None,
    );
    assert_failure(
        &format!("Host key verification failed.\r\n{rest}"),
        SshHostKey,
        None,
        None,
    );
}

#[test]
fn an_error_after_progress_and_other_remotes_is_found() {
    assert_failure(
        "From https://github.com/a/b\n * [new branch]      x -> origin/x\n\
         Receiving objects:  50% (1/2)\rfatal: Authentication failed for 'https://example.com/r/'\n\
         error: could not fetch other\n",
        Rejected,
        Some("https://example.com/r/"),
        Some("example.com"),
    );
}

#[test]
fn a_password_in_the_url_is_left_out() {
    assert_failure(
        "fatal: Authentication failed for 'https://me:hunter2@example.com/it's/'\n",
        Rejected,
        Some("https://example.com/it's/"),
        Some("example.com"),
    );
}

#[test]
fn other_failures_are_not_about_authentication() {
    for stderr in [
        "",
        "fatal: unable to access 'https://github.com/a/': Could not resolve host: github.com\n",
        "fatal: unable to access 'https://github.com/a/': The requested URL returned error: 500\n",
        "fatal: repository '/tmp/gone' does not exist\n",
        "fatal: Could not read from remote repository.\n",
        "error: unable to create file x: Permission denied\n",
        "/bin/sh: ./hook: Permission denied (os error 13).\n",
        "remote: we once saw fatal: Authentication failed for 'https://github.com/'\n",
        " ! [rejected]        main -> main (non-fast-forward)\n",
    ] {
        assert_eq!(auth_failure(stderr), None, "{stderr}");
    }
}
