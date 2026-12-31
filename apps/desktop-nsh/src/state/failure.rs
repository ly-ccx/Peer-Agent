//! Failure copy is selected from known facts only. Free-form provider messages
//! are neither presentation copy nor clipboard data.
#[derive(Clone)]
pub(crate) struct Failure {
    pub title: &'static str,
    pub detail: &'static str,
    pub copy: String,
    pub unknown: bool,
}

pub(crate) fn command_block_message(
    detail: peer_contract::projection::CommandBlockDetail,
    zh: bool,
) -> String {
    use peer_contract::projection::{CommandBlockReason as Reason, CommandRejection as Response};
    let (cn, en) = match detail.reason {
        Reason::AttachmentMutation => (
            "命令可能修改只读附件。",
            "The command could change a read-only attachment.",
        ),
        Reason::ReadRootChanged => (
            "无法确认引用的文件夹仍是原目录。",
            "The referenced folder could no longer be verified.",
        ),
        Reason::ReadRootMutation => (
            "命令可能修改只读引用目录。",
            "The command could modify a read-only folder reference.",
        ),
        Reason::ProtectedOperand => (
            "命令指定的目标受保护。",
            "The command specified a protected target.",
        ),
        Reason::TargetNotAllowed => (
            "本机策略未允许访问解析后的目标。",
            "Local policy did not permit access to the resolved target.",
        ),
        Reason::UnverifiedOperation => (
            "命令可能涉及敏感资源，Peer 无法确认具体操作范围。",
            "Peer could not verify the scope of a potentially sensitive command.",
        ),
    };
    let (sent, sent_en) = match detail.response {
        Response::RejectOnce => (
            "已向引擎返回「仅拒绝本次」。",
            "The engine was sent a one-time rejection.",
        ),
        Response::RejectAlways => (
            "引擎未提供单次拒绝选项，已返回「始终拒绝」。",
            "The engine offered no one-time rejection. Peer sent its reject-always option.",
        ),
        Response::Cancelled => (
            "引擎未提供拒绝选项，已取消该授权请求。",
            "The engine offered no rejection option. Peer cancelled this permission request.",
        ),
    };
    if zh {
        format!("{cn}{sent}")
    } else {
        format!("{en} {sent_en}")
    }
}

pub(crate) fn handoff_message(
    issue: peer_contract::projection::HandoffIssue,
    zh: bool,
) -> (&'static str, &'static str) {
    use peer_contract::projection::HandoffIssue::*;
    let (cn, detail, en, info) = match issue {
        HistoryUnavailable => (
            "交接暂停，上文未能核实",
            "会话记录已保留。未用截断的上文继续，请检查记录是否完整或访问权限是否有变化。",
            "Handoff paused. History could not be verified.",
            "The conversation is saved. Check for missing records or changed access. No excerpt was substituted.",
        ),
        SourceIsolation => (
            "原引擎无法关闭工具，交接已暂停",
            "目标模型容纳不下这次请求。原文已保留，没有重复执行任务。可选择上下文更长的模型。",
            "Handoff paused. Tools cannot be disabled on the original engine.",
            "The request exceeds the target window. The text is saved and the task was not repeated. You can select a larger window.",
        ),
        SourceUnavailable => (
            "原模型不可用，交接已暂停",
            "目标模型容纳不下这次请求。未能确认原模型或原账号仍可用，已保留原文。可恢复原模型或选择上下文更长的模型。",
            "Handoff paused. The original model is unavailable.",
            "The request exceeds the target window. Restore access to the original model or select a larger window. The original text is saved.",
        ),
        SummaryFailed => (
            "原模型未能生成可用摘要",
            "原文已保留。没有用其他模型代压，也没有再次发送任务。",
            "The original model could not produce a usable summary.",
            "The original text is saved. No other model summarized it and the task was not resent.",
        ),
        SummaryUnconfirmed => (
            "无法确认压缩结果，交接已暂停",
            "会话记录已保留。为避免重复请求，未再次压缩。请先查看执行记录。",
            "Handoff paused. Summary status is unconfirmed.",
            "The conversation is saved. Review the execution record. No second summary request was made.",
        ),
        SummaryTooLarge => (
            "压缩一次后仍超出上下文窗口",
            "已保留原文，没有再次压缩。请选择上下文更长的模型，或缩小本次请求的范围。",
            "The request still exceeds the context window.",
            "The original text is saved. No second compression was attempted. Select a larger window or narrow the request.",
        ),
        TransportLimit => (
            "请求超过引擎的传输上限",
            "原文已保留。传输受限无法证明模型超窗，Peer 没有因此压缩或重发。",
            "The engine's transport limit was reached.",
            "The original text is saved. This does not establish a context overflow. No automatic compression or resend followed.",
        ),
        TargetUnconfirmed => (
            "交接后未收到完整答复",
            "无法确认目标模型在执行前因超窗拒收。原消息已保留，未自动重发。请先查看执行记录。",
            "No complete answer after handoff.",
            "A context rejection before execution could not be verified. The message is saved. Review the execution record before sending again.",
        ),
    };
    if zh { (cn, detail) } else { (en, info) }
}

pub(crate) fn present(code: &str, diagnostic: &str, task: bool, zh: bool) -> Failure {
    let key = code.trim().to_ascii_lowercase();
    let unknown = matches!(
        key.as_str(),
        "execution_outcome_unknown"
            | "outcome_unknown"
            | "awaiting_outcome"
            | "effect_unknown"
            | "submit_timeout"
            | "submit_protocol_error"
            | "submit_disconnected"
            | "model_timeout"
            | "runtime_protocol_timeout"
            | "upstream_timeout"
            | "unknown"
    );
    let mut known = true;
    let (cn, en) = match key.as_str() {
        "timeline_failed" | "historical_source_unavailable" => (
            "暂时读不到会话记录，消息已保留。",
            "Conversation history is unavailable. Your message is saved.",
        ),
        "lease_expired" | "execution_interrupted" => (
            "回复已中断，请先核对记录。",
            "The reply was interrupted. Check the record first.",
        ),
        "submit_timeout" | "submit_protocol_error" | "submit_disconnected" => {
            ("还不能确认是否已发送。", "Delivery is unconfirmed.")
        }
        "attachment_unsupported" | "attachment_missing" => (
            "附件不可用，原消息已保留。",
            "An attachment is unavailable. Your original message is saved.",
        ),
        "submit_backpressure" => (
            "本机服务正忙，可原地重试。",
            "The local service is busy. Retry in place.",
        ),
        value if value.starts_with("submit_rpc_") => (
            "本机服务拒绝了这次发送请求。",
            "The local service rejected this send request.",
        ),
        "git_path_not_found"
        | "directory_unavailable"
        | "file_unavailable"
        | "path_unavailable" => (
            "这次没能读取指定位置，请确认文件或目录仍在且可访问。",
            "Check that the file or folder still exists and can be read.",
        ),
        "worktree_requires_git_repo" => (
            "当前目录不是 Git 仓库，请选择代码仓库来创建独立工作区。",
            "Select a Git repository for the separate workspace.",
        ),
        "git_not_repository" => (
            "当前目录不是 Git 仓库，请确认所选目录。",
            "The selected folder is not a Git repository.",
        ),
        "git_unavailable" => (
            "找不到 Git，请检查是否已安装。",
            "Check that Git is installed.",
        ),
        "git_repository_untrusted" => (
            "Git 尚未信任此仓库，请核对仓库来源。",
            "Git does not trust this repository. Check its source.",
        ),
        "invalid_target_repo" | "needs-target" => {
            ("请选择要使用的代码仓库。", "Choose the repository to use.")
        }
        "base_ref_unresolved" => (
            "找不到指定的分支或提交，请核对起点。",
            "Check the selected branch or commit.",
        ),
        "base_changed" => (
            "起点已变化，请重新确认。",
            "Confirm the changed starting point.",
        ),
        "runtime_prompt_too_large" => (
            "本轮内容过长，未发给引擎。",
            "The request was too large to send to the engine.",
        ),
        "runtime_control_http_unavailable" => (
            "引擎不支持本轮工具连接，消息尚未发送。请检查引擎设置。",
            "The engine does not support this tool connection. Check its settings. Your message was not sent.",
        ),
        "runtime_control_discovery_timeout" => (
            "等待引擎确认工具超时，消息尚未发送。请检查引擎连接。",
            "The engine did not confirm its tools in time. Check the connection. Your message was not sent.",
        ),
        "runtime_control_unavailable" | "runtime_control_mcp_unavailable" => (
            "本轮授权工具不可用，消息尚未发送。请检查权限和引擎设置。",
            "No authorized tools are available for this turn. Check permissions and engine settings. Your message was not sent.",
        ),
        "runtime_control_empty" | "runtime_control_approval_unavailable" => (
            "当前执行引擎没有可用的授权工具，消息尚未发送。",
            "The engine has no authorized tools for this turn. Your message was not sent.",
        ),
        "read_only_shell_denied" | "unsupported_syntax" => (
            "这条命令不支持只读检查。",
            "This command cannot run as a read-only check.",
        ),
        "process_visibility_denied" => (
            "这次检查不能查看进程信息。",
            "Process details are unavailable for this check.",
        ),
        "path_denied" | "protected_tool_target_denied" => (
            "该目录不在本次允许范围内。",
            "This folder is outside the allowed scope.",
        ),
        "permission_denied" | "git_read_permission_denied" | "file_read_permission_denied" => {
            ("这次操作未获允许。", "This action was not approved.")
        }
        "permission_policy_changed" => (
            "权限已变化，请重新核对。",
            "Access changed. Check the current permissions.",
        ),
        "read_scope_changed" => (
            "读取位置已变化，请重新核对。",
            "Check the changed read location.",
        ),
        "model_timeout" | "upstream_timeout" | "runtime_protocol_timeout" => (
            "等待回复超时，请先核对记录。",
            "The reply timed out. Check the record first.",
        ),
        "engine_error" => (
            "执行引擎出错，回复未完成。",
            "The engine stopped before completing the reply.",
        ),
        "invalid_frame" => (
            "收到的回复格式异常，无法完整显示。",
            "The reply could not be read in full.",
        ),
        "model_transport_failed" | "model_stream_interrupted" => (
            "连接中断，请检查网络。",
            "The connection was interrupted. Check your network.",
        ),
        "oauth_failed" => (
            "订阅登录未就绪。请在设置的「模型提供商」中核对原账号。原消息已保留，未自动重发。",
            "Check the original account under Model Providers in Settings. Your message was kept and was not resent.",
        ),
        "model_auth_rejected" => (
            "登录未通过，请检查账号设置。",
            "Check your sign-in settings.",
        ),
        "acp_execution_stopped" => (
            "消息已送达，执行中断",
            "Message delivered. Execution stopped.",
        ),
        "protected_command_denied" => (
            "本机拦截了命令，回复中断",
            "Local policy blocked a command. Reply interrupted.",
        ),
        "acp_tool_denied" => (
            "工具未获授权，回复中断",
            "Tool access denied. Reply interrupted.",
        ),
        "acp_command_denied" => (
            "命令被拦截，回复中断",
            "Command blocked. Reply interrupted.",
        ),
        "model_effort_rejected" => (
            "模型不接受这个思考档位，请重新选择。",
            "This model rejected the reasoning level. Choose another.",
        ),
        "model_mismatch" => (
            "当前模型已变化，请核对模型设置。",
            "Check the selected model.",
        ),
        "config_lock_busy" => (
            "模型设置正在更新，请稍后再试。",
            "Model settings are busy. Try again later.",
        ),
        "model_http_rejected" => (
            "模型未接受这次请求，请检查输入和附件。",
            "Check the message and attachments.",
        ),
        "autonomous_retry_limit_reached" | "autonomous_chain_limit" => (
            "已暂停自动重试，请确认是否继续检查这个任务。",
            "Automatic retries paused. Review whether to continue.",
        ),
        "user_cancelled" | "cancelled" | "canceled" => ("已取消", "Cancelled"),
        "interrupted" => ("本轮已中断。", "This turn was interrupted."),
        "engine_interrupted" => (
            "执行引擎中途中断。",
            "The execution engine stopped mid-turn.",
        ),
        "host_shutdown" => (
            "本地服务重启中断。",
            "Interrupted by a local service restart.",
        ),
        "host_lease_takeover" => (
            "工作区租约切换中断。",
            "Interrupted by a workspace lease switch.",
        ),
        "host_handoff_replaced" => (
            "旧执行已被新的接力任务替代。",
            "Replaced by a newer handoff run.",
        ),
        "lease_lost" => (
            "执行租约已失效，已安全停止。",
            "Execution lease expired; stopped safely.",
        ),
        "authority_changed" | "runtime_authority_changed" => (
            "运行授权已变更，已安全停止。",
            "Runtime authorization changed; stopped safely.",
        ),
        "policy_revoked" => (
            "权限策略已收紧或变更，已安全停止。",
            "Access policy tightened or changed; stopped safely.",
        ),
        "authority_check_unavailable" => (
            "运行授权暂时无法验证，已安全停止。",
            "Runtime authorization could not be verified; stopped safely.",
        ),
        "watcher_lost" => (
            "授权监听中断，已安全停止。",
            "Authorization watcher disconnected; stopped safely.",
        ),
        "approval_interleaved" | "runtime_approval_interleaved" => (
            "审批请求并发超出上限，已安全中断。",
            "Too many concurrent approval requests; stopped safely.",
        ),
        "approval_expired" | "runtime_approval_expired" => (
            "审批等待超时，已安全中断。",
            "Approval timed out; stopped safely.",
        ),
        "missing_delivery" | "missing_delivery_report" => (
            "本轮未收到完整交付报告。",
            "No complete delivery report was submitted.",
        ),
        _ if unknown => (
            "还无法确认上次执行结果，请先核对。",
            "Check the previous result before proceeding.",
        ),
        _ => {
            known = false;
            if task {
                ("这次子任务没能顺利完成。", "The task did not finish.")
            } else {
                ("这次没能完成回复。", "The reply did not finish.")
            }
        }
    };
    let title = if !known {
        super::delivery::translated(code, zh)
    } else {
        None
    }
    .unwrap_or(if zh { cn } else { en });
    let detail = if unknown {
        if zh {
            "上次操作可能已经生效。请核对已有记录和实际结果，避免重复执行。"
        } else {
            "The action may have taken effect. Check the records before repeating it."
        }
    } else if matches!(
        key.as_str(),
        "user_cancelled"
            | "cancelled"
            | "canceled"
            | "interrupted"
            | "engine_interrupted"
            | "host_shutdown"
            | "host_lease_takeover"
            | "host_handoff_replaced"
            | "lease_lost"
            | "authority_changed"
            | "runtime_authority_changed"
            | "approval_interleaved"
            | "runtime_approval_interleaved"
            | "approval_expired"
            | "runtime_approval_expired"
    ) {
        if zh {
            "本次执行已提前停止。如需继续，请先查看已有记录，再重新派发。"
        } else {
            "This execution stopped early. Review existing records before running again."
        }
    } else if matches!(key.as_str(), "missing_delivery" | "missing_delivery_report") {
        if zh {
            "执行已结束，但未提交可验收的交付报告。请核对过程记录后决定是否补交或重跑。"
        } else {
            "Execution ended without a delivery report. Check the trace before retrying."
        }
    } else if key == "runtime_prompt_too_large" {
        if zh {
            "正文和上下文合并后超出传输上限。请缩短消息或分段发送。"
        } else {
            "The message and its context exceeded the request limit. Shorten the message or send it in parts."
        }
    } else if key == "acp_execution_stopped" {
        if zh {
            "引擎已停止，未完成回复。请先核对过程记录，避免重复已执行的操作。"
        } else {
            "The engine stopped before finishing its reply. Check the activity to avoid repeating completed actions."
        }
    } else if key == "protected_command_denied" {
        if zh {
            "本机保护规则拦截了命令，无法通过弹窗放行。引擎结束时没有给出答复。执行记录已保留，原任务未重发。"
        } else {
            "A local rule blocked a command that cannot be approved in a prompt. The engine ended without an answer. The activity was kept and the original task was not resent."
        }
    } else if key == "acp_tool_denied" {
        if zh {
            "本轮已停止，不会自动重发。此前的操作可能已生效。你可以让助手只继续未完成的步骤。"
        } else {
            "This turn stopped and won’t be sent again automatically. Earlier actions may have taken effect. You can ask the assistant to continue only the unfinished steps."
        }
    } else if key == "acp_command_denied" {
        if zh {
            "引擎已收到消息。本机权限拦下了一条命令，引擎未返回正文。请核对执行记录和原消息。"
        } else {
            "The engine received the message. A local permission blocked a command and the engine returned no answer. Check the activity and the original message."
        }
    } else if key == "model_effort_rejected" {
        if zh {
            "请求已到达模型服务，未生成回复。请在输入框下方更换思考档位，再手动发送原文。"
        } else {
            "The provider received the request but generated no reply. Change the reasoning level below the editor, then send the original message manually."
        }
    } else if key == "submit_backpressure" {
        if zh {
            "发送前本机服务繁忙，这条消息没有入队。"
        } else {
            "The local service was busy. This message was not queued."
        }
    } else if key.starts_with("submit_rpc_") || key == "submit_failed" {
        if zh {
            "入队阶段：本机服务未接受当前发送请求。请检查工作区状态、附件或引擎配置后重试。"
        } else {
            "Admission stage: the local service declined the send request. Check workspace status, attachments, or engine settings before retrying."
        }
    } else if matches!(
        key.as_str(),
        "model_auth_rejected"
            | "oauth_failed"
            | "runtime_acp_auth_required"
            | "runtime_auth_required"
            | "model_mismatch"
    ) {
        if zh {
            "引擎授权阶段：所选外部引擎或模型凭据未就绪。请打开「检查引擎设置」确认登录状态与可用模型。"
        } else {
            "Engine auth stage: the selected external engine or model credentials are not ready. Open engine settings to verify sign-in and model availability."
        }
    } else if matches!(
        key.as_str(),
        "model_timeout"
            | "upstream_timeout"
            | "runtime_protocol_timeout"
            | "model_transport_failed"
            | "model_stream_interrupted"
            | "model_http_rejected"
    ) {
        if zh {
            "模型通道阶段：消息已送达本机服务，但在等待上游模型响应时发生异常。请检查网络或模型渠道后重试。"
        } else {
            "Model channel stage: the local service received your message, but upstream model execution failed. Check network or model channel settings and retry."
        }
    } else if matches!(
        key.as_str(),
        "git_path_not_found" | "directory_unavailable" | "file_unavailable" | "path_unavailable"
    ) {
        if zh {
            "本次检查未覆盖该位置。请确认它是否已移动或清理，再选择仍可访问的位置继续。"
        } else {
            "The check missed this location. Check whether it moved and select an accessible location."
        }
    } else if task {
        if zh {
            "请先核对任务记录中已完成的部分，再向主持助手说明还需要继续的工作。"
        } else {
            "Review what finished and tell the lead assistant what remains."
        }
    } else if zh {
        "未收到完整回复。请核对已完成的操作和原消息，再决定是否重新发送。"
    } else {
        "Review completed actions and your message before resending."
    };
    // The extra stop proof only affects presentation. Keep the recorded cause in copied diagnostics.
    let cause = match key.as_str() {
        "acp_execution_stopped" => "execution_interrupted",
        _ if known => &key,
        _ => "unknown",
    };
    let mut copy = format!("causeCode={cause}");
    let id = diagnostic.strip_prefix("diag-").unwrap_or(diagnostic);
    let uuid = id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        });
    // Core also issues 128-bit ULIDs in Crockford base32.
    let ulid = id.len() == 26
        && id.as_bytes()[0] <= b'7'
        && id
            .bytes()
            .all(|c| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&c));
    if uuid
        || ulid
        || diagnostic.starts_with("diag-")
            && !id.is_empty()
            && id.len() <= 20
            && id.bytes().all(|c| c.is_ascii_digit())
    {
        copy.push_str(&format!("\ndiagnosticId={diagnostic}"));
    }
    Failure {
        title,
        detail,
        copy,
        unknown,
    }
}

#[cfg(test)]
mod r42_tests {
    use super::*;

    #[test]
    fn non_user_interruption_codes_never_render_as_cancelled() {
        for code in [
            "engine_interrupted",
            "host_shutdown",
            "host_lease_takeover",
            "host_handoff_replaced",
            "lease_lost",
            "authority_changed",
            "approval_interleaved",
            "approval_expired",
        ] {
            let f = present(code, "", true, true);
            assert!(
                !f.title.contains("已取消"),
                "{code} must not render as 已取消: {}",
                f.title
            );
            assert!(!f.unknown);
        }
        let user = present("user_cancelled", "", true, true);
        assert_eq!(user.title, "已取消");
    }
}

#[test]
fn diagnostics_only_copy_known_fields() {
    let real = "01MAGJZ5X3CR4W92N1RFJW76VD";
    assert!(
        present("model_timeout", real, false, true)
            .copy
            .ends_with(real)
    );
    let f = present("git_path_not_found", "", true, true);
    assert!(!f.title.contains("git_") && !f.detail.contains("git_"));
    assert_eq!(f.copy, "causeCode=git_path_not_found");
    assert_eq!(
        present("secret /path", "diag-sk-private", true, true).copy,
        "causeCode=unknown"
    );
    assert!(
        present("model_timeout", "diag-7788", false, true)
            .copy
            .ends_with("diagnosticId=diag-7788")
    );
}

#[test]
fn oversized_prompt_is_distinct_from_an_unconfirmed_write() {
    let rejected = present("runtime_prompt_too_large", "", true, true);
    assert!(!rejected.unknown);
    assert!(rejected.title.contains("未发给引擎"));
    assert!(rejected.detail.contains("缩短"));
    assert!(
        present("runtime_prompt_too_large", "", false, false)
            .detail
            .contains("Shorten")
    );
    assert!(present("runtime_protocol_timeout", "", true, true).unknown);
}

#[test]
fn r41_cancelled_unknown_and_missing_delivery_copy() {
    let c_zh = present("CANCELLED", "", true, true);
    assert_eq!(c_zh.title, "已取消");
    assert!(!c_zh.unknown);
    assert_eq!(present("cancelled", "", true, false).title, "Cancelled");

    let u_zh = present("execution_outcome_unknown", "", true, true);
    assert!(u_zh.unknown);
    assert_eq!(u_zh.title, "还无法确认上次执行结果，请先核对。");

    let m_zh = present("missing_delivery", "", true, true);
    assert!(!m_zh.unknown);
    assert_eq!(m_zh.title, "本轮未收到完整交付报告。");
    assert!(
        present("missing_delivery", "", true, false)
            .title
            .contains("delivery report")
    );

    let i_zh = present("interrupted", "", true, true);
    assert!(!i_zh.unknown);
    assert_eq!(i_zh.title, "本轮已中断。");
}

#[cfg(test)]
#[test]
fn protected_command_details_distinguish_target_from_unverified_operation() {
    use peer_contract::projection::{
        CommandBlockDetail as Detail, CommandBlockReason as R, CommandRejection as D,
    };
    for zh in [true, false] {
        let message = |reason, response| command_block_message(Detail { reason, response }, zh);
        let unknown = message(R::UnverifiedOperation, D::RejectOnce);
        assert!(unknown.contains(if zh {
            "无法确认"
        } else {
            "could not verify"
        }));
        assert!(!unknown.contains(if zh {
            "目标受保护"
        } else {
            "protected target"
        }));
        assert!(
            message(R::ProtectedOperand, D::RejectAlways).contains(if zh {
                "始终拒绝"
            } else {
                "reject-always"
            })
        );
        assert!(message(R::ReadRootChanged, D::Cancelled).contains(if zh {
            "已取消该授权请求"
        } else {
            "cancelled this permission request"
        }));
    }
}
