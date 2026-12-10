include!("../../tools/local_catalogs.rs");

fn main() {
    embed_local_catalogs(&[
        ("event-text-orders.json", "[]"),
        (
            "item-ocr-text.json",
            r#"{"cards":[],"simplifiedChars":{},"gearEffects":[],"maskBodies":[],"maskMarks":[]}"#,
        ),
        ("patterns.json", "{}"),
        ("power_receipts.json", r#"{"templates":[]}"#),
        ("treasury-prompt-v3-111.json", "[]"),
        ("mask-ocr-patterns.json", "[]"),
    ]);
}
