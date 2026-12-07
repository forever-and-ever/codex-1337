use std::path::Path;

use super::Invocation;
use super::InvocationText;
use codex_protocol::user_input::TextElement;
use codex_user_input::ResolvedUserInput;

#[test]
fn only_literal_command_syntax_in_author_prose_can_open_a_gate() {
    for text in [
        "$papers",
        "Find it with $papers.",
        "Use $papers: find the source.",
        "Use **$papers**.",
        "Don't use another tool; use $papers.",
        "It says '$shopping' but use $papers.",
        "> Example '$shopping'\n\nUse $papers instead.",
        "Example: \x60'$shopping\x60; use $papers.",
    ] {
        assert!(InvocationText::new(text, &[]).mentions("papers"), "{text}");
    }
    for text in [
        r"Find it with \$papers.",
        "\x60$papers\x60",
        "\x60\x60\x60text\n$papers\n\x60\x60\x60",
        "> Copied text:\n$papers",
        "    $papers",
        "\x22I can't run **$papers**\x22",
        "'I can't run $papers'",
        "'Quoted \x60'\x60 example $papers'",
        "[$papers](/tmp/SKILL.md)",
        "> quoted $papers\n>\n> copied again",
        "“$papers” or ‘$papers’",
        "&#36;papers",
        "value$papers",
        "$$papers",
        "$papers-plus",
        "$papers:other",
        "$papers.txt",
    ] {
        assert!(!InvocationText::new(text, &[]).mentions("papers"), "{text}");
    }
    let text = "πasted: $papers, but type $shopping";
    let end = text.find(',').unwrap_or_default();
    let elements = [TextElement::verbatim((0..end).into())];
    let prompt = InvocationText::new(text, &elements);
    assert!(!prompt.mentions("papers"));
    assert!(prompt.mentions("shopping"));
}

#[test]
fn only_unambiguous_picker_evidence_survives_companion_prose() {
    let path = Path::new("/trusted/shopping/SKILL.md");
    let picker = |path: &Path| ResolvedUserInput::Skill {
        name: "shopping".into(),
        path: path.to_path_buf(),
    };
    let check = |text: &str, selected| {
        Invocation::new(&[ResolvedUserInput::text(text.into()), selected])
            .accepts("shopping", |candidate| candidate == path)
    };
    assert!(check("Budget: $50; keep $PATH.", picker(path)));
    assert!(!check("Budget: $50; example: '$shopping'.", picker(path)));
    assert!(!check(
        "Quote: '[$alias](/trusted/shopping/SKILL.md)'.",
        picker(path)
    ));
    assert!(!check(
        "Use $shopping.",
        picker(Path::new("/repo/SKILL.md"))
    ));
}
