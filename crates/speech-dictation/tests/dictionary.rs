use speech_core::{SessionId, TranscriptUpdate::Partial};
use speech_dictation::{Dictation, Dictionary, Entry, Error, MAX_DICTIONARY_BYTES, Mode};

const DICTIONARY: &str = r#"{
  "entries": [
    {"preferred":"Rust", "aliases":["rust"], "asr_hints":["Rust"]},
    {"preferred":"PyTorch", "aliases":["pytorch"], "asr_hints":["PyTorch", "Rust"],
      "pronunciation":"pie torch", "category":"library", "project":"training"},
    {"preferred":"rustc", "aliases":["rust compiler"], "project":"build"},
    {"preferred":"RustLang", "aliases":["rust"], "project":"build"}
  ]
}"#;

#[test]
fn scoped_display_hints_and_spoken_forms_are_independent_and_round_trip() -> Result<(), Error> {
    let dict = Dictionary::from_json(DICTIONARY)?;
    assert_eq!(Dictionary::from_json(&dict.to_json()?)?, dict);
    assert_eq!(dict.entries()[1].category.as_deref(), Some("library"));
    let training = Some("training");
    assert_eq!(dict.asr_hints(None), ["Rust"]);
    assert_eq!(dict.asr_hints(training), ["Rust", "PyTorch"]);
    assert_eq!(dict.asr_hints(Some("other")), ["Rust"]);
    let raw = "用pytorch和rust";
    assert_eq!(dict.clean(raw, None)?, "用pytorch和Rust");
    let display = dict.clean(raw, training)?;
    assert_eq!(display, "用PyTorch和Rust");
    assert_eq!(dict.spoken_input(&display, training)?, "用pie torch和Rust");
    assert_eq!(dict.spoken_input(&display, None)?, display);
    assert_eq!(dict.spoken_input(raw, training)?, raw);
    assert_eq!(dict.clean("pie torch", training)?, "pie torch");
    assert_eq!(
        dict.clean("rust compiler and rust", Some("build"))?,
        "rustc and RustLang"
    );
    assert_eq!(
        dict.clean("rust compiler and rust", training)?,
        "Rust compiler and Rust"
    );
    let mut d = Dictation::new(SessionId(1), Mode::Clean, &dict, training)?;
    d.apply(SessionId(1), 1, Partial(raw))?;
    assert_eq!(d.text(), display);
    assert_eq!(d.raw().provisional(), raw);
    Ok(())
}

#[test]
fn clean_preserves_negation_names_identifiers_units_and_backtick_code() -> Result<(), Error> {
    let dict = Dictionary::from_json(DICTIONARY)?;
    let raw = "嗯，不要把 rust 的 timeout 改成 50 ms";
    let id = SessionId(1);
    let mut clean = Dictation::new(id, Mode::default(), &dict, None)?;
    clean.apply(id, 1, Partial(raw))?;
    assert_eq!(clean.text(), "不要把 Rust 的 timeout 改成 50 ms");
    assert_eq!(clean.raw().provisional(), raw);
    let mut verbatim = Dictation::new(id, Mode::Verbatim, &dict, None)?;
    verbatim.apply(id, 1, Partial(raw))?;
    assert_eq!(verbatim.text(), raw);
    for text in [
        "不要改李明的 timeout_ms，保留 5 mg/mL 和 v2.1。",
        "Don't change Jean-Luc's 50 ms timeout or Rusty Smith's trust.",
        "rust_timeout my_rust rust1 trusty crust rust-lang rust::Vec rust.toml src/rust foo.rust rust()",
        "`let rust = false; // rust !` 和 ```fn rust() { `rust` }```",
        "https://rust.example/rust alex@rust.org #rust",
        "if !rust && timeout_ms != 50",
        "嗯，",
    ] {
        assert_eq!(dict.clean(text, None)?, text);
    }
    assert_eq!(
        dict.clean("Um, do not change rust !", None)?,
        "do not change Rust!"
    );
    assert_eq!(
        dict.clean("呃， rust ，别删 ` rust ` 。", None)?,
        "Rust，别删 ` rust `。"
    );
    Ok(())
}

#[test]
fn invalid_or_oversized_dictionary_is_rejected_before_use() {
    for json in [
        r#"{}"#,
        r#"{"entries":[{"preferred":"   "}]}"#,
        r#"{"entries":[{"preferred":"API", "pronunciation":""}]}"#,
        r#"{"entries":[{"preferred":"API", "aliases":["x\ny"]}]}"#,
        r#"{"entries":[{"preferred":"API", "porject":"private"}]}"#,
        r#"{"entries":[{"preferred":"API", "project":""}]}"#,
    ] {
        assert_eq!(Dictionary::from_json(json), Err(Error::InvalidDictionary));
    }
    let duplicate = r#"{"entries":[{"preferred":"API"},{"preferred":"other","aliases":["API"]}]}"#;
    assert_eq!(
        Dictionary::from_json(duplicate),
        Err(Error::DuplicateSpelling)
    );
    assert_eq!(
        Dictionary::from_json(&" ".repeat(MAX_DICTIONARY_BYTES + 1)),
        Err(Error::DictionaryLimit)
    );
    assert_eq!(
        Dictionary::new(vec![Entry {
            preferred: "X".repeat(129),
            ..Entry::default()
        }]),
        Err(Error::DictionaryLimit)
    );
    assert_eq!(
        Dictionary::new(vec![Entry::default(); 257]),
        Err(Error::DictionaryLimit)
    );
}

#[test]
fn clean_expansion_failure_retains_raw_and_reports_fallback() -> Result<(), Error> {
    let dict = Dictionary::new(vec![Entry {
        preferred: "L".repeat(128),
        aliases: vec!["x".into()],
        ..Entry::default()
    }])?;
    let raw = "x ".repeat(1024);
    assert_eq!(dict.clean(&raw, None), Err(Error::TextLimit));
    let mut d = Dictation::new(SessionId(1), Mode::Clean, &dict, None)?;
    let update = d.apply(SessionId(1), 1, Partial(&raw))?;
    assert!(update.cleanup_fallback);
    assert_eq!(d.text(), raw);
    assert_eq!(d.raw().provisional(), raw);
    Ok(())
}
