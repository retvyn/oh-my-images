#![no_main]

use libfuzzer_sys::fuzz_target;
use omi_drivers::ai::{
    extract_gemini_text, parse_tags_from_text, sanitize_filename_suggestion,
    validate_enhance_image_payload,
};
use omi_svc_media::ai_task::{plan_chat_actions, validate_chat_plan_actions};

fuzz_target!(|data: &[u8]| {
    let _gemini = extract_gemini_text(data);
    let _img = validate_enhance_image_payload(data);

    if let Ok(text) = std::str::from_utf8(data) {
        let tags = parse_tags_from_text(text);
        assert!(tags.len() <= 12);
        for t in &tags {
            assert!(t.len() <= 64);
            assert!(!t.contains('<') && !t.contains('>') && !t.contains('`'));
            assert!(!t.chars().any(char::is_control));
        }

        if let Some(stem) = sanitize_filename_suggestion(text) {
            assert!(!stem.is_empty() && stem.len() <= 64);
            assert!(!stem.starts_with('-') && !stem.ends_with('-') && !stem.contains("--"));
            assert!(
                stem.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            );
        }

        let sample_ids = [
            String::from("01900000-0000-7000-8000-000000000001"),
            text.to_string(),
        ];
        for ids in [&[][..], &sample_ids[..]] {
            if let Ok(plan) = plan_chat_actions(text, ids) {
                assert!(
                    validate_chat_plan_actions(&serde_json::Value::Array(plan.actions)).is_ok()
                );
            }
        }
    }
});
