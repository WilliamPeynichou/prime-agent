//! The runtime probe runs the kernel venv's interpreter on the host. When the
//! host sets `PRIME_AGENT_KERNEL_WRAPPER`, that spawn must go through the
//! wrapper too: the kernel can write the venv, so an unwrapped probe would
//! execute planted code outside the sandbox. The variable is process-global,
//! so everything runs in one test of this binary.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use pa_core::kernel::{ensure_kernel_python, EnsureKernelPythonOptions};
use serde_json::json;

fn kernel_python() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("PA_CORE_KERNEL_PYTHON") {
        let explicit = PathBuf::from(explicit);
        assert!(explicit.exists(), "PA_CORE_KERNEL_PYTHON not found");
        return Some(explicit);
    }
    let candidate =
        PathBuf::from(std::env::var_os("HOME")?).join(".prime/agent/kernel-venv/bin/python");
    if candidate.exists() {
        return Some(candidate);
    }
    eprintln!("kernel python not found; skipping live host wrapper test");
    None
}

fn options() -> EnsureKernelPythonOptions {
    EnsureKernelPythonOptions {
        python_skills: Vec::new(),
        on_progress: Some(std::sync::Arc::new(|_| {})),
    }
}

#[tokio::test]
async fn runtime_probe_runs_behind_the_host_wrapper() {
    let Some(python) = kernel_python() else {
        return;
    };
    let dir = tempfile::tempdir().expect("temp dir");
    let log = dir.path().join("wrapped.log");
    let wrapper = dir.path().join("wrapper.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\nexec \"$@\"\n",
            log.display()
        ),
    )
    .expect("write wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod wrapper");

    std::env::set_var("PRIME_AGENT_KERNEL_PYTHON", &python);
    std::env::set_var("PRIME_AGENT_KERNEL_WRAPPER", json!([wrapper]).to_string());
    let resolved = ensure_kernel_python(options()).await;
    std::env::set_var("PRIME_AGENT_KERNEL_WRAPPER", "not a json array");
    let rejected = ensure_kernel_python(options()).await;
    std::env::remove_var("PRIME_AGENT_KERNEL_WRAPPER");

    assert_eq!(resolved.expect("wrapped probe"), python);
    let spawned: BTreeSet<String> = std::fs::read_to_string(&log)
        .expect("the probe must have gone through the wrapper")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        spawned,
        BTreeSet::from([python.to_string_lossy().into_owned()])
    );
    let error = rejected.expect_err("a malformed wrapper must fail before any probe");
    assert!(
        error.to_string().contains("PRIME_AGENT_KERNEL_WRAPPER"),
        "unexpected error: {error}"
    );
}
