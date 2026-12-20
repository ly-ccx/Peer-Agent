use regex::Regex;
use std::sync::LazyLock;

static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?ix)
 -----BEGIN[\x20A-Z]*PRIVATE\x20KEY-----(?s:.*)
 |authorization\s*:[^\r\n]*
 |bearer\s+[^\s,;]+
 |sk-[a-z0-9_-]{12,}|gh[pous]_[a-z0-9]{12,}|github_pat_[a-z0-9_]{16,}
 |xox[baprs]-[a-z0-9-]{10,}|AKIA[0-9A-Z]{16}
 |(?:--)?(?:[a-z0-9_-]*[_-])?(?:token|api[_-]?key|secret|password|passwd|cookie|aws_secret_access_key)
 ["']?\s*(?:[=:]\s*|\s+)(?:"[^"]*"?|'[^']*'?|[^\s&;,]+)
"#).unwrap()
});
pub fn redact_quiet_preview(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let safe = SECRETS.replace_all(raw, "[redacted]");
    let mut text = String::new();
    let mut space = false;
    let mut count = 0;
    for c in safe.chars() {
        if c.is_whitespace() || c.is_control() {
            space = !text.is_empty();
            continue;
        }
        if count + usize::from(space) >= max_chars {
            if count == max_chars {
                text.pop();
            }
            text.push('…');
            break;
        }
        if space {
            text.push(' ');
            count += 1;
            space = false
        }
        text.push(c);
        count += 1;
    }
    text
}
#[test]
fn secret_families() {
    for key in [
        "Bearer ",
        "Authorization: Basic ",
        "sk-",
        "sk-proj-",
        "sk-ant-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "-----BEGIN RSA PRIVATE KEY-----\n",
        "?token=",
        "--api-key ",
        "apikey=",
        "secret=",
        "password=",
        "passwd=",
        "access_token=",
        "refresh_token=",
        "client_secret=",
        "cookie=",
        "OPENAI_API_KEY=",
        "ANTHROPIC_API_KEY=",
        "GH_TOKEN=",
        "GITHUB_TOKEN=",
        "AWS_SECRET_ACCESS_KEY=",
    ] {
        assert_eq!(
            redact_quiet_preview(&format!("{key}ABCDEFGHIJKLMNOP"), 120).trim_start_matches('?'),
            "[redacted]",
            "{key}"
        );
    }
    assert_eq!(redact_quiet_preview("  中\n\t文abc", 4), "中 文…");
}
