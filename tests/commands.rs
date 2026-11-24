mod common;

use factoryctl::commands::{ColorChoice, Style};

#[test]
fn style_resolve_table() {
    use ColorChoice::*;
    // (name, choice, terminal, NO_COLOR, colour)
    let rows = [
        ("auto on a terminal", Auto, true, None, true),
        ("auto piped", Auto, false, None, false),
        ("auto, NO_COLOR=1", Auto, true, Some("1"), false),
        ("auto, NO_COLOR empty", Auto, true, Some(""), true),
        ("always piped", Always, false, None, true),
        ("always, NO_COLOR=1", Always, false, Some("1"), true),
        ("never on a terminal", Never, true, None, false),
    ];
    for (name, choice, tty, no_color, want) in rows {
        assert_eq!(
            Style::resolve(choice, tty, no_color).color,
            want,
            "row {name}"
        );
    }
}

#[test]
fn style_paints_only_when_on() {
    assert_eq!(Style { color: false }.red("x"), "x");
    assert_eq!(Style { color: true }.red("x"), "\x1b[31mx\x1b[0m");
}
