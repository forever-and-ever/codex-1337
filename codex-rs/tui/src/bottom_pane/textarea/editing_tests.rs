use super::*;
use pretty_assertions::assert_eq;

#[test]
fn target_element_insertion_preserves_adjacent_elements() {
    let mut textarea = TextArea::new();
    textarea.insert_str("before ");
    textarea.insert_element("[old]");
    textarea.insert_str(" after");
    textarea.set_cursor("before ".len());
    let target = textarea.edit_target();
    textarea.insert_element_at_target(target, "[new]");
    assert_eq!(
        (
            textarea.text(),
            textarea.cursor(),
            textarea.element_payloads()
        ),
        (
            "before [new][old] after",
            "before [new]".len(),
            vec!["[new]".to_string(), "[old]".to_string()]
        ),
    );
}

#[test]
fn target_text_preserves_vim_replace_and_backspace_recovery() {
    let mut textarea = TextArea::new();
    textarea.insert_str("abc");
    textarea.set_cursor(/*pos*/ 0);
    textarea.set_vim_enabled(/*enabled*/ true);
    textarea.input(KeyCode::Char('R').into());
    let target = textarea.edit_target();
    textarea.insert_str_at_target(target, "界");
    assert_eq!((textarea.text(), textarea.cursor()), ("界bc", "界".len()));
    textarea.input(KeyCode::Backspace.into());
    assert_eq!((textarea.text(), textarea.cursor()), ("abc", 0));
}
