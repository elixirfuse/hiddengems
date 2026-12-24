use super::*;

fn value(input: &str) -> serde_json::Value {
    repair_parse(input).expect("repairs")
}

#[test]
fn valid_json_passes_through_unchanged() {
    for input in ["{}", r#"{"a": 1}"#, "[1, 2]", "\"bare\"", "42", "null"] {
        assert_eq!(repair(input).unwrap(), input);
    }
}

#[test]
fn fences_and_surrounding_prose_are_removed() {
    assert_eq!(
        value("Sure!\n```json\n{\"a\": [1, 2]}\n```\nHope that helps"),
        serde_json::json!({"a": [1, 2]})
    );
    assert_eq!(
        value("Here you go: {\"a\": true} — regards"),
        serde_json::json!({"a": true})
    );
    // Tilde fences too, and the payload keeps its own fence-content strings.
    assert_eq!(
        value("~~~\n{\"s\": \"ok\"}\n~~~"),
        serde_json::json!({"s": "ok"})
    );
}

#[test]
fn trailing_commas_are_dropped() {
    assert_eq!(value("{\"a\": [1, 2,],}"), serde_json::json!({"a": [1, 2]}));
    assert_eq!(value("{\"a\": 1 ,\n  }"), serde_json::json!({"a": 1}));
}

#[test]
fn single_quotes_unquoted_keys_and_python_literals_are_normalized() {
    assert_eq!(
        value("{'name': 'it\\'s fine', enabled: True, missing: None, flag: False}"),
        serde_json::json!({"name": "it's fine", "enabled": true, "missing": null, "flag": false})
    );
    // Double quotes inside single-quoted strings stay escaped in JSON form.
    assert_eq!(
        value("{'q': 'say \"hi\"'}"),
        serde_json::json!({"q": "say \"hi\""})
    );
}

#[test]
fn truncated_documents_are_closed() {
    assert_eq!(value("{\"a\": [1, 2"), serde_json::json!({"a": [1, 2]}));
    // A truncated key completes as `": null"`; a truncated value slot gets `null`.
    assert_eq!(
        value("{\"a\": 1, \"b"),
        serde_json::json!({"a": 1, "b": null})
    );
    assert_eq!(
        value("{\"a\": {\"b\": [1"),
        serde_json::json!({"a": {"b": [1]}})
    );
    assert_eq!(value("{\"a\":"), serde_json::json!({"a": null}));
    assert_eq!(value("[{\"k\": \"tru"), serde_json::json!([{"k": "tru"}]));
    // Array elements after a comma are values, never keys.
    assert_eq!(value("[\"x\", \"y"), serde_json::json!(["x", "y"]));
    // Truncation right after a separator must not keep the comma.
    assert_eq!(value("{\"a\": 1, "), serde_json::json!({"a": 1}));
}

#[test]
fn unrepairable_output_is_a_loud_provider_error() {
    let error = repair("no json here at all").unwrap_err();
    assert!(matches!(error, Error::Provider(ref e) if e.message.contains("unrepairable")));
    let error = repair("Just a sentence, sorry.").unwrap_err();
    assert!(matches!(error, Error::Provider(_)));
}

#[test]
fn truncation_after_a_nested_value_keeps_everything_received() {
    assert_eq!(
        value(r#"{"a": {"b": 1}, "c": [1, 2"#),
        serde_json::json!({"a": {"b": 1}, "c": [1, 2]})
    );
    assert_eq!(
        value(r#"{"answer": "see [doc: a] and also"#),
        serde_json::json!({"answer": "see [doc: a] and also"})
    );
}

#[test]
fn brackets_inside_strings_do_not_end_the_payload() {
    assert_eq!(
        value("Result: {'note': 'it\\'s a } brace', 'ok': True} as asked [1]"),
        serde_json::json!({"note": "it's a } brace", "ok": true})
    );
}

/// A prose answer with a citation is not structured output.
#[test]
fn a_bracket_in_prose_is_not_a_payload() {
    for prose in [
        "Costs rose 4% [2], see appendix.",
        "[2] says that costs rose.",
    ] {
        assert!(repair(prose).is_err(), "{prose}: {:?}", repair(prose));
    }
    assert_eq!(
        value("Costs [1] are:\n{\"total\": 4}"),
        serde_json::json!({"total": 4})
    );
    assert_eq!(value("The ids:\n[1, 2,]\nDone."), serde_json::json!([1, 2]));
}
