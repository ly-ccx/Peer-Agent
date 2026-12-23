//! Only the host can map a current owner input to ordinary decision answers.
use crate::{ProjectError, provider::TurnExecutionState, vnext::context::OwnerReply};
use serde_json::{Value, json};

fn choice(g: &Value, raw: &str) -> Option<Value> {
    let number = g["number"].as_i64()?;
    let raw = raw.trim();
    let text = if raw.starts_with('#') {
        raw.strip_prefix(&format!("#{number} "))?
    } else {
        raw
    };
    let text = text.trim_end_matches('。');
    if !ordinary(g, text) {
        return None;
    }
    if matches!(
        text,
        "撤销拍板" | "撤回这个问题" | "取消这个问题" | "撤销这个问题"
    ) {
        return Some(Value::Null);
    }
    let questions = g["questions"].as_array()?;
    if questions.is_empty() || g["worker"] != false {
        return None;
    }
    let replies = text.split(['，', '；', ',', ';']).collect::<Vec<_>>();
    if replies.len() != questions.len() {
        return None;
    }
    let mut answers = Vec::new();
    for (i, (q, part)) in questions.iter().zip(replies).enumerate() {
        let part = part.trim();
        let label = format!("第{}题", i + 1);
        let ordinal = [
            "第一题",
            "第二题",
            "第三题",
            "第四题",
            "第五题",
            "第六题",
            "第七题",
            "第八题",
        ]
        .get(i)?;
        let explicit = part
            .strip_prefix(&label)
            .or_else(|| part.strip_prefix(ordinal));
        let text = if questions.len() == 1 {
            explicit.unwrap_or(part)
        } else {
            explicit?
        };
        answers.push(preference(q, text.trim())?);
    }
    Some(Value::Array(answers))
}
fn sensitive(value: &str) -> bool {
    let lower = value.to_lowercase();
    [
        "批准",
        "授权",
        "审批",
        "允许",
        "同意",
        "权限",
        "确认执行",
        "删除",
        "清理",
        "废纸篓",
        "移除",
        "覆盖",
        "改写",
        "凭据",
        "密码",
        "口令",
        "密钥",
        "令牌",
        "验证码",
        "支付",
        "发出",
        "发送",
        "上传",
        "推送",
        "发布",
        "部署",
        "合并",
        "执行",
        "运行",
        "购买",
        "付款",
        "外部",
        "验收",
        "签收",
        "提交",
        "访问",
        "写入",
        "联网",
        "安装",
        "重启",
        "sudo",
        "token",
        "secret",
        "password",
        "credential",
        "keychain",
        "approve",
        "permission",
        "authorize",
        "grant",
        "allow",
        "delete",
        "trash",
        "remove",
        "clean",
        "publish",
        "deploy",
        "send",
        "pay",
        "upload",
        "execute",
        "accept",
        "autonomous_",
    ]
    .iter()
    .any(|word| lower.contains(word))
}
fn ordinary(g: &Value, text: &str) -> bool {
    if g["worker"] != false
        || sensitive(text)
        || sensitive(g["context"].as_str().unwrap_or_default())
        || crate::memory_secret_reason(text).is_some()
        || text.contains(['\n', '\r', '?', '？', '“', '”', '"', '>', '`', '#'])
    {
        return false;
    }
    g["questions"].as_array().is_some_and(|qs| {
        !qs.is_empty()
            && qs.iter().all(|q| {
                let Some(prompt) = q["prompt"].as_str() else {
                    return false;
                };
                !sensitive(prompt)
                    && !sensitive(&q["options"].to_string())
                    && !sensitive(q["context"].as_str().unwrap_or_default())
                    && [
                        "报告", "语言", "格式", "展示", "方案", "优先", "顺序", "主题", "标题",
                        "名称", "时间", "日期", "风格", "颜色", "方向", "内容", "重点", "排序",
                        "预算", "布局", "范围", "方式", "分类", "版本", "选项", "哪种", "哪个",
                        "哪一", "几天", "几点", "名称", "命名", "比较", "分析", "侧重", "周期",
                        "计划", "地点",
                    ]
                    .iter()
                    .any(|w| prompt.contains(w))
            })
    })
}
fn preference(q: &Value, text: &str) -> Option<Value> {
    for prefix in ["我的答复是", "我的回答是", "答复：", "回答：", "答案是"] {
        if let Some(value) = text.strip_prefix(prefix) {
            let value = value.trim();
            if q["allowFreeText"] == false
                || value.is_empty()
                || value.len() > 1500
                || [
                    "或",
                    "也许",
                    "可能",
                    "如果",
                    "不确定",
                    "随便",
                    "他说",
                    "转述",
                    "不要",
                    "再说",
                    "都行",
                ]
                .iter()
                .any(|w| value.contains(w))
            {
                return None;
            }
            return Some(json!({"questionId":q["questionId"],"text":value}));
        }
    }
    let answer = ["我选择", "选择", "我选", "选", "就用"]
        .iter()
        .find_map(|p| text.strip_prefix(p))?
        .trim();
    let mut found = None;
    for (index, o) in q["options"].as_array()?.iter().enumerate() {
        if answer == o["label"].as_str()? || ["A", "B", "C", "D"].get(index) == Some(&answer) {
            if found.is_some() {
                return None;
            }
            found = Some(json!({"questionId":q["questionId"],"optionId":o["id"]}));
        }
    }
    found
}
fn binding<'a>(r: &'a OwnerReply, args: &Value) -> Option<&'a Value> {
    if args["input_id"] != r.input || (r.gates.len() != 1 && !r.text.trim().starts_with('#')) {
        return None;
    }
    let mut matches = r.gates.iter().filter(|g| {
        args["gate_id"] == g["gateId"]
            && args["matter_id"] == g["matterId"]
            && args["expected_version"] == g["expectedVersion"]
            && args["revision"] == g["expectedMatterVersion"]
    });
    let g = matches.next()?;
    (r.gates
        .iter()
        .filter(|other| other["number"] == g["number"])
        .count()
        == 1)
        .then_some(g)
}
pub(super) fn execute(
    home: &std::path::Path,
    state: &mut TurnExecutionState,
    args: &Value,
) -> Result<Value, ProjectError> {
    let denied = || ProjectError::code("PERMISSION_DENIED");
    let t = state
        .logical
        .as_ref()
        .filter(|t| match &t.task {
            Some((id, _)) => args["matter_id"] == *id,
            None => t.roster_user,
        })
        .ok_or_else(denied)?;
    let r = t.owner_reply.as_ref().ok_or_else(denied)?;
    if !state.holds_lease
        || state.kind != "user"
        || state.autonomous_wake
        || state.current_input_id != r.input
        || state.workspace_id != r.workspace
        || state.conversation_id != r.logical
        || t.logical != r.logical
        || state.current_input_anchors.len() != 1
    {
        return Err(denied());
    }
    let g = binding(r, args).ok_or_else(denied)?;
    let answers = choice(g, &r.text).ok_or_else(denied)?;
    t.check()?;
    let op = crate::sha256_json(&json!(["owner-citation", r.workspace, r.logical, r.input]));
    let p = json!({"version":1,"workspaceId":r.workspace,"operationId":op,"matterId":g["matterId"],"gateId":g["gateId"],"expectedVersion":g["expectedVersion"],"expectedMatterVersion":g["expectedMatterVersion"],"answers":answers});
    let result = crate::matter::MatterService::new(home)
        .cite_owner_gate(&p, r)
        .unwrap_or_else(|e| e);
    if result["ok"] == true {
        t.publish_commit(&result);
        state.matter_changes.push(result.clone());
    }
    Ok(result)
}

#[test]
fn explicit_preference_does_not_grant_approval_or_consume_ambiguous_text() {
    let mut g = json!({"number":42,"worker":false,"questions":[{"questionId":"q","prompt":"报告使用哪种语言？","options":[{"id":"a","label":"中文"},{"id":"b","label":"英文"}]}]});
    assert_eq!(choice(&g, "#42 我选英文。").unwrap()[0]["optionId"], "b");
    for text in [
        "好的",
        "#42 不选英文",
        "#41 选英文",
        "有人说 #42 选英文",
        "#42 选英文吗？",
        "#42 选英文，发出去",
        "我选 B 或 A",
    ] {
        assert!(choice(&g, text).is_none());
    }
    g["questions"][0]["allowFreeText"] = json!(true);
    g["questions"][0]["prompt"] = "先分析哪个主题？".into();
    assert_eq!(choice(&g, "我选 B").unwrap()[0]["optionId"], "b");
    assert_eq!(
        choice(&g, "我的答复是磁盘容量").unwrap()[0]["text"],
        "磁盘容量"
    );
    assert_eq!(choice(&g, "撤销拍板"), Some(Value::Null));
    assert!(choice(&g, "答复：清理磁盘").is_none());
    g["questions"][0]["prompt"] = "是否批准发布？".into();
    assert!(choice(&g, "#42 选 B").is_none());
}
