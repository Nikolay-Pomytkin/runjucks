use runjucks_core::value::value_to_string;
use serde_json::json;

#[test]
fn null_is_empty_string() {
    assert_eq!(value_to_string(&json!(null)), "");
}

#[test]
fn bool_number_string() {
    assert_eq!(value_to_string(&json!(true)), "true");
    assert_eq!(value_to_string(&json!(false)), "false");
    assert_eq!(value_to_string(&json!(42)), "42");
    assert_eq!(value_to_string(&json!(-1.5)), "-1.5");
    assert_eq!(value_to_string(&json!("café")), "café");
}

#[test]
fn array_and_object_use_js_tostring() {
    // Nunjucks output uses JS `toString`: arrays join with commas, objects → "[object Object]".
    assert_eq!(value_to_string(&json!([1, 2])), "1,2");
    assert_eq!(value_to_string(&json!({"a": 1})), "[object Object]");
}

#[test]
fn safe_string_marker_exposes_val_and_length() {
    use runjucks_core::value::{mark_safe, safe_string_attr};
    let s = mark_safe("<b>é</b>".to_string());
    assert_eq!(safe_string_attr(&s, "val"), Some(json!("<b>é</b>")));
    assert_eq!(safe_string_attr(&s, "length"), Some(json!(8)));
    assert_eq!(safe_string_attr(&s, "nope"), None);
    // Plain objects with a `val` key are not SafeStrings.
    assert_eq!(safe_string_attr(&json!({ "val": "x" }), "val"), None);
}

#[test]
fn date_marker_displays_tostring_and_dumps_iso() {
    use runjucks_core::value::{date_display, date_dump_json};
    let d = json!({ "__runjucks_date": "Wed Dec 31 1969 19:00:00 GMT-0500 (Eastern Standard Time)", "__runjucks_date_iso": "1970-01-01T00:00:00.000Z" });
    assert_eq!(
        date_display(&d),
        Some("Wed Dec 31 1969 19:00:00 GMT-0500 (Eastern Standard Time)")
    );
    assert_eq!(value_to_string(&d), "Wed Dec 31 1969 19:00:00 GMT-0500 (Eastern Standard Time)");
    assert_eq!(date_dump_json(&d).as_deref(), Some("\"1970-01-01T00:00:00.000Z\""));
    let invalid = json!({ "__runjucks_date": "Invalid Date", "__runjucks_date_iso": null });
    assert_eq!(value_to_string(&invalid), "Invalid Date");
    assert_eq!(date_dump_json(&invalid).as_deref(), Some("null"));
    // Ordinary objects are not dates.
    assert_eq!(date_display(&json!({ "a": 1 })), None);
}

#[test]
fn nonfinite_markers_render_like_js() {
    use runjucks_core::value::nonfinite_value;
    assert_eq!(value_to_string(&nonfinite_value(f64::NAN).unwrap()), "NaN");
    assert_eq!(value_to_string(&nonfinite_value(f64::INFINITY).unwrap()), "Infinity");
    assert_eq!(value_to_string(&nonfinite_value(f64::NEG_INFINITY).unwrap()), "-Infinity");
}
