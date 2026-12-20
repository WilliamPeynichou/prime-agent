//! Optional command prefix for every host process that executes the kernel
//! venv (the kernel itself, the runtime probe, `uv` against the venv), set by
//! the embedding host.

use std::ffi::OsStr;

use anyhow::{anyhow, Context};

const WRAPPER_ENV: &str = "PRIME_AGENT_KERNEL_WRAPPER";

/// Command prefix from `PRIME_AGENT_KERNEL_WRAPPER` (a JSON array of strings).
/// The wrapper must `exec` the program so the spawned pid stays the process pid.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct KernelWrapper(Vec<String>);

impl KernelWrapper {
    /// Read the wrapper from this process's environment. Unset or empty means
    /// no wrapper; any other malformed value is an error so nothing that runs
    /// kernel-writable code starts unsandboxed by accident. Ignored on Windows.
    pub(crate) fn from_env() -> anyhow::Result<Option<Self>> {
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

    /// `prefix[0] prefix[1..] <program>`, or plain `<program>` without a wrapper.
    pub(crate) fn command(wrapper: Option<&Self>, program: &OsStr) -> std::process::Command {
        match wrapper {
            Some(Self(prefix)) => {
                let mut command = std::process::Command::new(&prefix[0]);
                command.args(&prefix[1..]).arg(program);
                command
            }
            None => std::process::Command::new(program),
        }
    }
}

/// A command for `program` wrapped per the current environment. Use for every
/// host spawn that executes the kernel venv's interpreter or `uv` against it.
pub(crate) fn host_command(program: impl AsRef<OsStr>) -> anyhow::Result<std::process::Command> {
    Ok(KernelWrapper::command(
        KernelWrapper::from_env()?.as_ref(),
        program.as_ref(),
    ))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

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

    #[test]
    fn command_puts_the_program_after_the_prefix() {
        let wrapper = KernelWrapper::parse(r#"["/bin/sandbox","--"]"#).expect("valid");
        let command = KernelWrapper::command(wrapper.as_ref(), OsStr::new("/venv/bin/python"));
        assert_eq!(command.get_program(), "/bin/sandbox");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--", "/venv/bin/python"]
        );
    }
}
