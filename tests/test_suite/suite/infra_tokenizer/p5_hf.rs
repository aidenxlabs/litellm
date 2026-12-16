//! Pinned Hugging Face tokenizers (plan P5 Task 6). The pinned `gpt2/tokenizer.json` is committed
//! under `fixtures/tokenizer/hf` (`fixtures/tokenizer/hf/gpt2/SOURCE.md`, ruling 270).

use std::path::PathBuf;

use litellm_infra_tokenizer::{
    HF_TOKENIZERS, HfTokenizer, TokenizerError, builtin_names, load_builtin,
};
use litellm_ports::tokenizer::Tokenizer;

/// The directory that holds the pinned files, as `HfTokenizer::load` and `load_builtin` read it.
fn pinned_dir() -> PathBuf {
    litellm_test_suite::fixture_path("tokenizer/hf")
}

fn gpt2() -> HfTokenizer {
    HfTokenizer::load(&HF_TOKENIZERS[0], &pinned_dir()).unwrap()
}

#[test]
fn hf_count_matches_the_golden_file() {
    let tokenizer = gpt2();
    let text = std::fs::read_to_string(litellm_test_suite::fixture_path(
        "tokenizer/hf/gpt2/texts.jsonl",
    ))
    .unwrap();
    let mut rows = 0;
    for line in text.lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let input = row["text"].as_str().unwrap();
        let ids = row["ids"].as_array().unwrap();
        assert_eq!(
            tokenizer.count(input).unwrap(),
            ids.len() as u64,
            "{input:?}"
        );
        rows += 1;
    }
    assert!(rows > 0);
    assert_eq!(tokenizer.name(), "gpt2");
}

#[test]
fn hf_counts_hold_byte_level_bpe_properties() {
    let tokenizer = gpt2();
    assert_eq!(tokenizer.count("").unwrap(), 0);
    for text in [
        "你好，世界",
        "😀🎉",
        "mixed 中文 and emoji 😀",
        "line\nbreak\ttab",
    ] {
        let count = tokenizer.count(text).unwrap();
        assert!(
            (1..=text.len() as u64).contains(&count),
            "{text:?} counted {count}"
        );
    }
    let word = tokenizer.count(" hello").unwrap();
    let long = " hello".repeat(20_000);
    assert_eq!(tokenizer.count(&long).unwrap(), 20_000 * word);
}

#[test]
fn special_token_spelling_counts_as_ordinary_text() {
    let tokenizer = gpt2();
    assert!(tokenizer.count("<|endoftext|>").unwrap() > 1);
}

#[test]
fn hf_load_rejects_a_file_with_the_wrong_sha256() {
    let dir = pinned_dir();
    let pin = &HF_TOKENIZERS[0];
    let tampered = litellm_test_suite::dist_dir("hf_wrong_sha256").unwrap();
    let target = tampered.join(pin.file);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let mut bytes = std::fs::read(dir.join(pin.file)).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x20;
    std::fs::write(&target, bytes).unwrap();
    let Err(TokenizerError::Encode(message)) = HfTokenizer::load(pin, &tampered) else {
        panic!("a file that is not the pinned one must not load");
    };
    assert!(message.contains("sha256"), "{message}");
}

/// Any file but the pinned one is refused, whatever it holds; no download is needed to show it.
#[test]
fn a_file_that_is_not_the_pinned_one_is_refused_and_named_by_its_digest() {
    let pin = &HF_TOKENIZERS[0];
    let dir = litellm_test_suite::dist_dir("hf_unpinned_file").unwrap();
    let target = dir.join(pin.file);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, br#"{"version":"1.0","model":{"type":"BPE"}}"#).unwrap();

    let Err(TokenizerError::Encode(message)) = HfTokenizer::load(pin, &dir) else {
        panic!("a file that is not the pinned one must not load");
    };

    assert!(message.starts_with("gpt2: sha256: "), "{message}");
    assert!(
        message.ends_with(&format!("is not the pinned {}", pin.sha256)),
        "{message}"
    );
    let loaded = load_builtin(Some(&dir)).unwrap();
    assert!(!loaded.tokenizers.contains_key(pin.name));
    assert_eq!(loaded.unavailable.len(), 1);
}

#[test]
fn hf_load_missing_file_fails_closed_not_to_o200k() {
    let empty = litellm_test_suite::dist_dir("hf_missing_file").unwrap();
    let pin = &HF_TOKENIZERS[0];
    assert!(HfTokenizer::load(pin, &empty).is_err());
    for dir in [Some(empty.as_path()), None] {
        let loaded = load_builtin(dir).unwrap();
        assert_eq!(
            loaded
                .unavailable
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>(),
            [pin.name]
        );
        assert!(!loaded.tokenizers.contains_key(pin.name));
        assert!(loaded.tokenizers.contains_key("o200k_base"));
        assert!(loaded.tokenizers.contains_key("cl100k_base"));
    }
}

#[test]
fn builtin_names_is_the_single_source_for_spec_validation_and_startup() {
    let names = builtin_names();
    assert_eq!(names, ["o200k_base", "cl100k_base", "gpt2"]);
    let loaded = load_builtin(Some(&pinned_dir())).unwrap();
    assert!(loaded.unavailable.is_empty());
    let mut served: Vec<_> = loaded.tokenizers.keys().copied().collect();
    let mut listed = names;
    served.sort_unstable();
    listed.sort_unstable();
    assert_eq!(served, listed);
}

/// `hello world` is `[31373, 995]` in the publisher's own test (`fixtures/tokenizer/hf/gpt2/SOURCE.md`);
/// decoding gives the text back, and an id the vocabulary lacks is refused, never skipped.
#[test]
fn hf_encode_gives_the_documented_ids_and_decode_reverses_them() {
    let tokenizer = gpt2();
    let ids = tokenizer.encode("hello world").unwrap();
    assert_eq!(ids, [31373, 995]);
    assert_eq!(tokenizer.decode(&ids).unwrap(), "hello world");
    let unknown = u32::MAX;
    assert!(matches!(
        tokenizer.decode(&[31373, unknown]),
        Err(TokenizerError::UnknownToken(id)) if id == unknown
    ));
}
