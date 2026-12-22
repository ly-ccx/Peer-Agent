use crate::{
    rpc::conversation::ReplyDetails,
    ui::{i18n::UiStrings, icons::runtime_brand_label},
};
impl ReplyDetails {
    pub(super) fn rows(
        &self,
        strings: UiStrings,
        kind: Option<&str>,
        fallback: &str,
    ) -> Vec<(&'static str, String)> {
        let zh = strings.locale.is_zh();
        let mut rows = Vec::new();
        let mut push = |cn, en, value: Option<String>| {
            if let Some(v) = value.filter(|s| !s.trim().is_empty()) {
                rows.push((if zh { cn } else { en }, v));
            }
        };
        let engine = Some(
            kind.filter(|k| !k.is_empty())
                .map(runtime_brand_label)
                .unwrap_or_else(|| {
                    if zh {
                        "未记录".into()
                    } else {
                        "Not recorded".into()
                    }
                }),
        );
        push("执行引擎", "Engine", engine);
        push("模型", "Model", self.model.clone());
        push(
            "思考力度",
            "Reasoning",
            self.effort
                .as_deref()
                .filter(|s| {
                    matches!(
                        *s,
                        "auto"
                            | "default"
                            | "minimal"
                            | "none"
                            | "off"
                            | "low"
                            | "medium"
                            | "med"
                            | "high"
                            | "xhigh"
                            | "max"
                            | "extra_high"
                            | "ultra"
                            | "persistent"
                    )
                })
                .map(|s| strings.effort_display_label(s)),
        );
        push(
            "输入 Token",
            "Input tokens",
            self.input.map(|n| n.to_string()),
        );
        push(
            "输出 Token",
            "Output tokens",
            self.output.map(|n| n.to_string()),
        );
        push("缓存读取", "Cache read", self.read.map(|n| n.to_string()));
        push("缓存写入", "Cache write", self.write.map(|n| n.to_string()));
        push("估算费用", "Estimated cost", self.cost.clone());
        push(
            "耗时",
            "Duration",
            self.duration
                .map(|ms| format!("{}.{:03} s", ms / 1000, ms % 1000)),
        );
        push(
            "本地时间",
            "Local time",
            Some(self.time.clone().unwrap_or_else(|| fallback.into())),
        );
        if rows.is_empty() {
            rows.push((
                if zh { "状态" } else { "Status" },
                if zh {
                    "暂无更多信息"
                } else {
                    "No further details"
                }
                .into(),
            ));
        }
        rows
    }
}
