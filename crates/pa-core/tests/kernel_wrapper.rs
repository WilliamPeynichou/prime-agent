//! The kernel runs behind `PRIME_AGENT_KERNEL_WRAPPER` when the host sets it:
//! a seatbelt profile that denies one file must apply to Python reads and to
//! `bash()` children alike, and a malformed value must fail the start. The
//! variable is process-global, so everything runs in one test of this binary.
#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use pa_core::kernel::bootstrap::build_rlm_bootstrap_code;
use pa_core::kernel::manager::{KernelStartOptions, ReplKernelManager};
use pa_core::kernel::shared::{
    ExecuteOptions, ExecuteStatus, HostRequestHandlers, KernelManagerOptions, KernelShutdownOptions,
};
use serde_json::{json, Value};

const WRAPPER_ENV: &str = "PRIME_AGENT_KERNEL_WRAPPER";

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
    eprintln!("kernel python not found; skipping live kernel wrapper test");
    None
}

fn manager(python: PathBuf, cwd: &Path) -> ReplKernelManager {
    ReplKernelManager::new(KernelManagerOptions {
        python: Some(python),
        cwd: Some(cwd.to_path_buf()),
        env: HashMap::new(),
        session_id: Some("kernel-wrapper-test".to_string()),
        host_handlers: HostRequestHandlers::new(),
        python_skills: Vec::new(),
        on_background_work_settled: None,
        snapshot: None,
        bootstrap_code: Some(build_rlm_bootstrap_code(&[])),
        stderr_log_path: None,
    })
}

#[tokio::test]
async fn kernel_and_bash_children_run_inside_the_host_wrapper() {
    let Some(python) = kernel_python() else {
        return;
    };
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().canonicalize().expect("canonical temp dir");
    let secret = root.join("secret.txt");
    let allowed = root.join("allowed.txt");
    std::fs::write(&secret, "secret").expect("write secret");
    std::fs::write(&allowed, "allowed").expect("write allowed");

    let wrapper = root.join("wrapper.sh");
    let profile = format!(
        "(version 1)(allow default)(deny file-read* (literal \"{}\"))",
        secret.display()
    );
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\nexec /usr/bin/sandbox-exec -p '{profile}' \"$@\"\n"),
    )
    .expect("write wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod wrapper");

    std::env::set_var(WRAPPER_ENV, "not a json array");
    let rejected = manager(python.clone(), &root)
        .start(KernelStartOptions::default())
        .await
        .expect_err("a malformed wrapper must fail the start");
    assert!(
        rejected.to_string().contains(WRAPPER_ENV),
        "unexpected error: {rejected}"
    );

    std::env::set_var(WRAPPER_ENV, json!([wrapper]).to_string());
    let kernel = manager(python, &root);
    kernel
        .start(KernelStartOptions::default())
        .await
        .expect("wrapped kernel must start");
    let bootstrap = build_rlm_bootstrap_code(&[]);
    let booted = kernel
        .execute(&bootstrap, ExecuteOptions::default())
        .await
        .expect("bootstrap");
    assert_eq!(booted.status, ExecuteStatus::Ok, "{}", booted.stderr);

    let probe = format!(
        r#"
import json

def read_in_python(path):
    try:
        return open(path).read()
    except PermissionError:
        return "denied"

async def read_in_bash(path):
    result = await bash("cat '" + path + "'")
    return result.output.strip() if result.exit_code == 0 else "denied"

print(json.dumps({{
    "python": [read_in_python("{secret}"), read_in_python("{allowed}")],
    "bash": [await read_in_bash("{secret}"), await read_in_bash("{allowed}")],
}}))
"#,
        secret = secret.display(),
        allowed = allowed.display(),
    );
    let result = kernel
        .execute(&probe, ExecuteOptions::default())
        .await
        .expect("probe");
    assert_eq!(result.status, ExecuteStatus::Ok, "{}", result.stderr);
    let observed: Value = serde_json::from_str(result.stdout.trim()).expect("probe JSON");
    assert_eq!(
        observed,
        json!({
            "python": ["denied", "allowed"],
            "bash": ["denied", "allowed"],
        })
    );

    std::env::remove_var(WRAPPER_ENV);
    kernel
        .shutdown(KernelShutdownOptions::default())
        .await
        .expect("shutdown");
}
