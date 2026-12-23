//! The resumed-session kernel-state notice (`ipython_state_restored`).
//!
//! A resumed session spawns a fresh Python kernel: without a snapshot, the
//! model would believe it still has access to variables, imports, and
//! helpers it defined in the earlier run. The kernel's namespace snapshot
//! (the dill payload in the session's artifact dir) revives them, and the
//! provisioner's `on_restore` seam reports the outcome here so the model is
//! told what came back BEFORE the first turn instead of discovering the
//! gap a turn later.
//!
//! Relationship to the compaction notice (`ipython_state`, #230): two
//! separate surfaces, one shared snapshot machinery. `ipython_state` fires
//! after a compaction on a kernel that SURVIVED the compaction (same
//! process, live namespace, pruning disclosure); `ipython_state_restored`
//! fires when a NEW kernel booted and revived the namespace from disk (a
//! resume, or a fresh session opened over a snapshot-carrying artifact
//! dir). Both read the same per-session snapshot dir and the same
//! `snapshot`/`list_names` kernel requests, but the compaction notice
//! never restores (the kernel never died) and the restore notice never
//! prunes (the fresh kernel owns nothing to prune).
//!
//! TS reference: `agent-session.ts` `_onIpythonStateRestored` (the
//! `onRestore` callback of `IpythonKernelProvisioner`), delivered through
//! `sendCustomMessage(..., { deliverAs: "nextTurn" })`.

use pa_types::session::CustomMessage;

use crate::kernel::state_snapshot::RestoreResult;

/// The notice's `customType` (TS `IPYTHON_STATE_RESTORED_CUSTOM_TYPE`).
pub const IPYTHON_STATE_RESTORED_CUSTOM_TYPE: &str = "ipython_state_restored";

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

/// The notice text (TS `_onIpythonStateRestored`'s builder): the
/// `[python-state-restored]` header, the revived-or-fresh line, and the
/// failed-names disclosure.
#[must_use]
pub fn notice_content(result: &RestoreResult) -> String {
    let mut lines = vec!["[python-state-restored]".to_string(), String::new()];
    if result.restored.is_empty() {
        lines.push(
            "Your previous Python kernel state could not be revived; the kernel is starting fresh, so re-create any variables, imports, or loaded data you need.".to_string(),
        );
    } else {
        lines.push(format!(
            "Your Python kernel state was revived from your previous session. These names are available again: {}.",
            super::ipython_state::listed_names(&result.restored)
        ));
    }
    if !result.failed.is_empty() {
        lines.push(format!(
            "These could not be restored and must be recreated if needed: {}.",
            result
                .failed
                .iter()
                .map(|skip| skip.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    lines.join("\n")
}

/// Puts the boot notices that wait in `rows` in front of the first result of
/// `execute`. A kernel that boots with the first cell of a turn settles after
/// that turn was admitted: its notices came with the next one, long after the
/// cells that needed them.
pub(crate) fn with_boot_notices(
    execute: crate::tools::tool_definition::ExecuteFn,
    rows: std::sync::Arc<std::sync::Mutex<Vec<CustomMessage>>>,
) -> crate::tools::tool_definition::ExecuteFn {
    std::sync::Arc::new(move |id, params, signal, on_update| {
        let run = execute(id, params, signal, on_update);
        let rows = std::sync::Arc::clone(&rows);
        Box::pin(async move {
            let mut result = run.await?;
            let waiting: Vec<CustomMessage> = rows
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(..)
                .collect();
            for row in waiting.iter().rev() {
                let notice = format!("{}\n\n", row.content.text());
                result.content.insert(
                    0,
                    crate::tools::tool_definition::ToolContentBlock::text(notice),
                );
            }
            Ok(result)
        })
    })
}

/// The next-turn notice row: display true, `details.restored` flagging
/// whether anything revived (TS `sendCustomMessage` with
/// `deliverAs: "nextTurn"` — the row rides the next admitted turn ahead of
/// its prompt).
#[must_use]
pub fn notice_message(result: &RestoreResult) -> CustomMessage {
    CustomMessage {
        custom_type: IPYTHON_STATE_RESTORED_CUSTOM_TYPE.to_string(),
        content: pa_types::ai::UserContent::Text(notice_content(result)),
        display: true,
        details: Some(serde_json::json!({
            "restored": !result.restored.is_empty(),
        })),
        timestamp: now_millis(),
        rest: serde_json::Map::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::state_snapshot::SnapshotSkip;

    fn restore(restored: Vec<&str>, failed: Vec<(&str, &str)>) -> RestoreResult {
        RestoreResult {
            restored: restored.into_iter().map(str::to_string).collect(),
            failed: failed
                .into_iter()
                .map(|(name, reason)| SnapshotSkip {
                    name: name.to_string(),
                    reason: reason.to_string(),
                })
                .collect(),
            path: std::path::PathBuf::from("/tmp/art/kernel-state.dill"),
        }
    }

    #[test]
    fn revived_notice_lists_names() {
        let message = notice_message(&restore(vec!["data", "helper"], vec![]));
        assert_eq!(message.custom_type, "ipython_state_restored");
        assert!(message.display);
        assert_eq!(
            message.details,
            Some(serde_json::json!({ "restored": true }))
        );
        let pa_types::ai::UserContent::Text(content) = &message.content else {
            panic!("text content");
        };
        assert_eq!(
            content,
            "[python-state-restored]\n\nYour Python kernel state was revived from your previous session. These names are available again: data, helper."
        );
    }

    #[test]
    fn empty_restore_notifies_fresh_kernel() {
        let message = notice_message(&restore(vec![], vec![]));
        assert_eq!(
            message.details,
            Some(serde_json::json!({ "restored": false }))
        );
        let pa_types::ai::UserContent::Text(content) = &message.content else {
            panic!("text content");
        };
        assert_eq!(
            content,
            "[python-state-restored]\n\nYour previous Python kernel state could not be revived; the kernel is starting fresh, so re-create any variables, imports, or loaded data you need."
        );
    }

    #[test]
    fn failed_names_get_the_recreate_line() {
        let message = notice_message(&restore(vec!["data"], vec![("sock", "cannot pickle")]));
        let pa_types::ai::UserContent::Text(content) = &message.content else {
            panic!("text content");
        };
        assert!(
            content.ends_with("These could not be restored and must be recreated if needed: sock.")
        );
    }

    #[tokio::test]
    async fn a_boot_during_a_turn_is_told_with_the_first_result() {
        use crate::tools::tool_definition::ToolExecutionResult;
        let rows = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let boots = std::sync::Arc::clone(&rows);
        // The kernel boots while the first cell runs.
        let execute = with_boot_notices(
            std::sync::Arc::new(move |_id, params, _signal, _on_update| {
                if params["boots"] == true {
                    boots
                        .lock()
                        .unwrap()
                        .push(notice_message(&restore(vec!["data"], vec![])));
                }
                Box::pin(async { Ok(ToolExecutionResult::text("42")) })
            }),
            rows,
        );
        let texts = |result: ToolExecutionResult| -> Vec<String> {
            let texts = result.content.iter().filter_map(|block| block.as_text());
            texts.map(str::to_string).collect()
        };
        let first = execute("a", serde_json::json!({ "boots": true }), None, None)
            .await
            .unwrap();
        let first = texts(first);
        assert!(first[0].starts_with("[python-state-restored]") && first[1] == "42");
        let second = execute("b", serde_json::json!({ "boots": false }), None, None)
            .await
            .unwrap();
        assert_eq!(texts(second), ["42"]);
    }
}
