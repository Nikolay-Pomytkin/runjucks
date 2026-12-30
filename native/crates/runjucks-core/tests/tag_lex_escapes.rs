
use runjucks_core::tag_lex::{tokenize_tag_body, TagToken};

#[test]
fn string_escapes_are_decoded_like_nunjucks() {
    let t = tokenize_tag_body(r#"foo "a\"b", 'it\'s'"#).unwrap();
    assert_eq!(t[1], TagToken::String("a\"b".into()));
    assert_eq!(t[3], TagToken::String("it's".into()));

    let t = tokenize_tag_body(r#"foo "line\nbreak\ttab\r\\slash\%""#).unwrap();
    assert_eq!(t[1], TagToken::String("line\nbreak\ttab\r\\slash%".into()));
}

#[test]
fn escaped_quote_does_not_end_string_and_keeps_delimiters() {
    let t = tokenize_tag_body(r#"foo "a%} \" , b" , [1, 2]"#).unwrap();
    assert_eq!(t[1], TagToken::String("a%} \" , b".into()));
    assert_eq!(t[2], TagToken::Punct(','));
    assert_eq!(t[3], TagToken::Punct('['));
}

#[test]
fn trailing_backslash_before_end_is_kept() {
    // A backslash that escapes the closing quote keeps the quote inside the string.
    let t = tokenize_tag_body(r#""x\\""#).unwrap();
    assert_eq!(t, vec![TagToken::String("x\\".into())]);
    assert!(tokenize_tag_body(r#""x\"#).is_err());
}

#[test]
fn unicode_after_backslash_is_preserved() {
    let t = tokenize_tag_body(r#""\é""#).unwrap();
    assert_eq!(t, vec![TagToken::String("é".into())]);
}
