pub(crate) fn sensitive_text(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
        .any(|word| word.len() >= 16 && word.starts_with("sk-"))
}
