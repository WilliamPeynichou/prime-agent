//! Optional command prefix for the kernel process, set by the embedding host.

use std::path::Path;

use anyhow::{anyhow, Context};

const WRAPPER_ENV: &str = "PRIME_AGENT_KERNEL_WRAPPER";

/// Command prefix from `PRIME_AGENT_KERNEL_WRAPPER` (a JSON array of strings).
/// The wrapper must `exec` the interpreter so the spawned pid stays the kernel pid.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct KernelWrapper(Vec<String>);

impl KernelWrapper {
    /// Read the wrapper from this process's environment. Unset or empty means
    /// no wrapper; any other malformed value is an error so the kernel never
    /// starts unsandboxed by accident. Ignored on Windows.
    pub(super) fn from_env() -> anyhow::Result<Option<Self>> {
        if cfg!(windows) {
            return Ok(None);
        }
        match std::env::var(WRAPPER_ENV) {
            Ok(raw) => Self::parse(&raw),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err(anyhow!("{WRAPPER_ENV} is not valid UTF-8"))
            }
        }
    }

    fn parse(raw: &str) -> anyhow::Result<Option<Self>> {
        if raw.is_empty() {
            return Ok(None);
        }
        let prefix: Vec<String> = serde_json::from_str(raw)
            .with_context(|| format!("{WRAPPER_ENV} must be a JSON array of strings"))?;
        if prefix.is_empty() {
            return Err(anyhow!("{WRAPPER_ENV} must not be an empty JSON array"));
        }
        Ok(Some(Self(prefix)))
    }

    /// `prefix[0] prefix[1..] <python> -m rlm.repl`.
    pub(super) fn command(&self, python: &Path) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.0[0]);
        command.args(&self.0[1..]).arg(python);
        command
    }
}

#[cfg(test)]
mod tests {
    use super::KernelWrapper;

    #[test]
    fn empty_value_means_no_wrapper() {
        assert_eq!(KernelWrapper::parse("").expect("empty"), None);
    }

    #[test]
    fn json_array_of_strings_is_the_prefix() {
        let parsed = KernelWrapper::parse(r#"["/bin/sandbox","--home","/h","--"]"#).expect("valid");
        assert_eq!(
            parsed,
            Some(KernelWrapper(
                ["/bin/sandbox", "--home", "/h", "--"]
                    .map(String::from)
                    .to_vec()
            ))
        );
    }

    #[test]
    fn anything_else_is_an_error() {
        for raw in [
            "[]",
            "not json",
            r#""/bin/sh""#,
            r#"["/bin/sh", 1]"#,
            "{}",
            " ",
        ] {
            assert!(
                KernelWrapper::parse(raw).is_err(),
                "{raw:?} must be rejected"
            );
        }
    }
}
