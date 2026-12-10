use std::sync::LazyLock;

pub(crate) static PATTERNS: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/mask-ocr-patterns.json"
    )))
    .expect("valid local mask receipt fragments")
});
