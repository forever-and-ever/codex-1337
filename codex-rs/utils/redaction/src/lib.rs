use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;

static OPENAI_KEY_REGEX: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"sk-[A-Za-z0-9]{20,}"));
static AWS_ACCESS_KEY_ID_REGEX: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"\bAKIA[0-9A-Z]{16}\b"));
static BEARER_TOKEN_REGEX: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"(?i:\bBearer)[ \t]+[A-Za-z0-9._~+/-]{16,}=*"));
static SECRET_ASSIGNMENT_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(r#"(?i)\b(api[_-]?key|token|secret|password)\b(\s*[:=]\s*)(["']?)[^\s"']{8,}"#)
});
static COMMAND_SECRET_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(concat!(
        r"[\w+.-]+://[^\s/?#]*@\S*",
        r"|(?<escape>\\[nrt]|\b)(?:sk-|github_pat_|gh[pousr]_)[A-Za-z0-9_-]{20,}",
        r"|(?i)\b(?<assignment>(?:[a-z0-9]+[_-])*",
        r"(?:api[_-]?key|secret[_-]?access[_-]?key|(?:_?auth)?token|_auth|secret|(?:pg)?password)",
        r#"\b["']?[ \t]*[:=]\s*)[^\r\n]*"#,
    ))
});

/// Mask common credential formats in user-visible text.
pub fn redact_secrets(mut input: String) -> String {
    for (pattern, replacement) in [
        (&BEARER_TOKEN_REGEX, "Bearer [REDACTED_SECRET]"),
        (&OPENAI_KEY_REGEX, "[REDACTED_SECRET]"),
        (&AWS_ACCESS_KEY_ID_REGEX, "[REDACTED_SECRET]"),
        (&SECRET_ASSIGNMENT_REGEX, "$1$2$3[REDACTED_SECRET]"),
    ] {
        if let Cow::Owned(redacted) = pattern.replace_all(&input, replacement) {
            input = redacted;
        }
    }
    input
}

/// Redact command text and diagnostics before recording them in history.
/// Headers and shell arguments can contain multiple credentials or quoted values.
pub fn redact_command_history(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("authorization:")
        || lower.contains("cookie:")
        || lower.contains("sshpass")
        || lower.contains("--password")
        || lower
            .split_whitespace()
            .any(|arg| matches!(arg.trim_matches(['\'', '"']), "--token" | "--api-key"))
        || lower.contains("--user=")
        || (lower.contains("curl")
            && lower.split_whitespace().any(|arg| {
                matches!(arg, "--user" | "--cookie")
                    || arg.starts_with("--cookie=")
                    || arg.starts_with("-u")
                    || arg.starts_with("-b")
            }))
    {
        return "[REDACTED_SECRET]".to_string();
    }

    let redacted = BEARER_TOKEN_REGEX.replace_all(text, "Bearer [REDACTED_SECRET]");
    let redacted = AWS_ACCESS_KEY_ID_REGEX.replace_all(&redacted, "[REDACTED_SECRET]");
    if !redacted.contains(['=', ':', '_']) && !redacted.contains("sk-") {
        return redacted.into_owned();
    }

    // `env` prints values with spaces unquoted. Mask through the end of
    // the assignment line so the next diagnostic stays visible.
    COMMAND_SECRET_REGEX
        .replace_all(&redacted, "$escape$assignment[REDACTED_SECRET]")
        .into_owned()
}

#[expect(
    clippy::panic,
    reason = "Invalid built-in patterns must stop redaction rather than expose credentials"
)]
fn compile_regex(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(err) => panic!("invalid regex pattern `{pattern}`: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn redacts_supported_bearer_tokens() {
        let cases = [
            (
                "Bearer abcde+fghijklmnopqrstuvwxyz012345",
                "Bearer [REDACTED_SECRET]",
            ),
            (
                "Bearer abcdefghijklmnop+secret_suffix",
                "Bearer [REDACTED_SECRET]",
            ),
            (
                "Bearer sk-abcdefghijklmnopqrst+secret_suffix",
                "Bearer [REDACTED_SECRET]",
            ),
            (
                "Bearer AKIAABCDEFGHIJKLMNOP/~secret_suffix",
                "Bearer [REDACTED_SECRET]",
            ),
            (
                "Bearer AbcdefghijklMN09._~+/-==; echo done",
                "Bearer [REDACTED_SECRET]; echo done",
            ),
            (
                "authorization: bEaReR\tabcdefghijklmnop",
                "authorization: Bearer [REDACTED_SECRET]",
            ),
            ("Bearer   abcdefghijklmnop", "Bearer [REDACTED_SECRET]"),
        ];

        for (input, expected) in cases {
            assert_eq!(redact_secrets(input.to_string()), expected);
        }
    }

    #[test]
    fn avoids_bearer_false_positives() {
        let cases = [
            "Bearer of good news",
            "Bearer abcdefghijklmno",
            "NotABearer abcdefghijklmnop",
            "Bearerabcdefghijklmnop",
            "Bearer\nabcdefghijklmnop",
            "Bearer\u{a0}abcdefghijklmnop",
            "Bearer abcdefghijklmno\u{212a}",
        ];

        for input in cases {
            assert_eq!(redact_secrets(input.to_string()), input);
        }
    }
}
