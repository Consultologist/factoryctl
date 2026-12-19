use factoryctl::guard::reading::{INNER, Reading, Token, simplified};
use std::time::{Duration, Instant};

/// Compares with runs of whitespace made one space: `simplified` promises the words, not the gaps.
fn check_all(cases: &[(&str, &str)]) {
    let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut wrong = Vec::new();
    for (cmd, want) in cases {
        let got = squeeze(&simplified(cmd));
        if got != squeeze(want) {
            wrong.push(format!("{cmd:?}: want {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Cases that must come back exactly as they went in, gaps included.
fn check_unchanged(cases: &[&str]) {
    for cmd in cases {
        assert_eq!(simplified(cmd), *cmd);
    }
}

#[test]
fn a_redirection_becomes_a_space() {
    check_all(&[
        ("git 2>/dev/null push x", "git push x"),
        ("git 2> /dev/null push x", "git push x"),
        ("git >>a push x", "git push x"),
        ("git &>a push x", "git push x"),
        ("git <a push x", "git push x"),
        ("git 2>&1 push x", "git push x"),
        ("git {fd}>a push x", "git push x"),
        ("git >|a push x", "git push x"),
        ("git <>a push x", "git push x"),
        ("git <<<a push x", "git push x"),
        ("git <<< \"a b\" push x", "git push x"),
        ("git &>>a push x", "git push x"),
        ("git >&a push x", "git push x"),
        ("git >& a push x", "git push x"),
        ("git 0<&- push x", "git push x"),
        ("git <<E push x\nbody\nE", "git push x\nbody\nE"),
        ("git <<-'E' push x\nbody\nE", "git push x\nbody\nE"),
        // No gap is needed on either side, and several can follow each other.
        ("git>a push x", "git push x"),
        ("git 2>&1>a push x", "git push x"),
        ("git 2>a 3>b push x", "git push x"),
        // The target is one word, whatever it is made of.
        ("git >\"a b\"c push x", "git push x"),
        ("git >a\\ b push x", "git push x"),
        ("git >$(echo a b) push x", "git push x"),
        ("git > >(cat > b) push x", "git push x"),
        // A descriptor kept in an array.
        ("git {a[0]}>b push x", "git push x"),
        ("git {a[$(echo 2)]}>b push x", "git push x"),
        ("git {a[0]} >b push x", "git {a[0]} push x"),
        // A number is a descriptor only as a word of its own.
        ("git a2>b push x", "git a2 push x"),
        // In a subshell, and after another command.
        ("(git 2>a push x)", "(git push x)"),
        ("true && git 2>a push x; echo", "true && git push x; echo"),
        ("git > é push ü", "git push ü"),
    ]);
}

#[test]
fn a_line_continuation_is_a_gap() {
    check_all(&[
        ("git \\\n2>a push x", "git push x"),
        ("git 2>\\\n/dev/null push x", "git push x"),
        ("git $x\\\n push x", "git push x"),
        ("git \\\n  push x", "git push x"),
    ]);
}

#[test]
fn a_line_continuation_that_touches_a_word_is_removed() {
    check_all(&[
        ("git push x\\\n --force", "git push x --force"),
        ("git pu\\\nsh x", "git push x"),
        ("git push \"a\\\nb\" x", "git push \"ab\" x"),
        ("{git,\\\npush}", "git push"),
        ("{git,\\\n{push,x}\\\n}\\\n --force", "git push x --force"),
        ("git 2\\\n>a push x", "git push x"),
        ("git {fd}\\\n>a push x", "git push x"),
    ]);
    // In single quotes and after an escaped backslash it is text, and it ends a comment.
    check_unchanged(&[
        "git push 'a\\\nb'",
        "git push $'a\\\nb'",
        "git push a\\\\\nb",
        "true # a\\\ngit push",
    ]);
}

#[test]
fn a_hash_inside_a_word_is_no_comment() {
    check_all(&[
        (
            "git $(true $(true)#b) 2>/dev/null push --force",
            "git push --force",
        ),
        (
            "v=$(echo $(echo a)#b); git 2>/dev/null push --force",
            "v=$(echo $(echo a)#b); git push --force",
        ),
        (
            "v=$(( $(echo 16)#ff )); git 2>/dev/null push --force",
            "v=$(( $(echo 16)#ff )); git push --force",
        ),
        (
            "git $(true a\\ #b) 2>/dev/null push --force",
            "git push --force",
        ),
        (
            "git $(true $(true)#b) push --force\n)",
            "git push --force\n)",
        ),
        ("git $(true a\\;#b) push x", "git push x"),
        ("git $(true <(true)#b) push x", "git push x"),
        ("git $(true ${x}#b `x`#b \"x\"#b $x#b) push x", "git push x"),
        ("git $(true a\\\n#b) push x", "git push x"),
        // These are comments, and the `)` in them closes nothing.
        ("git $(# it's )\n) push x", "git push x"),
        ("git $(a;# it's )\n) push x", "git push x"),
        ("git $((a) # it's )\n) push x", "git push x"),
        ("git $((a)# it's )\n) push x", "git push x"),
        ("git $(a \\\n# it's )\n) push x", "git push x"),
        ("git $(a # b\n# it's )\n) push x", "git push x"),
    ]);
}

#[test]
fn a_word_that_is_only_an_expansion_becomes_a_space() {
    check_all(&[
        ("git $(true) push x", "git push x"),
        ("git `true` push x", "git push x"),
        ("git \"$(echo \")\")\" push x", "git push x"),
        ("git $x push x", "git push x"),
        ("git ${x:-a b} push x", "git push x"),
        ("git \"$x\" push x", "git push x"),
        ("git \"$(a b)\" push x", "git push x"),
        ("git \"`a b`\" push x", "git push x"),
        ("git $((1 + (2))) push x", "git push x"),
        ("git $@ $1 $? push x", "git push x"),
        ("git $(a $(b \"$(c)\")) push x", "git push x"),
        ("git ${x:-\"}\"} push x", "git push x"),
        ("git \"${x#'}'}\" push x", "git push x"),
        ("git `a \\`b\\`` push x", "git push x"),
        ("git $(a # it's )\n) push x", "git push x"),
        // Expansions side by side, and empty quotes beside one, can still be nothing.
        ("git $x$(true) push x", "git push x"),
        ("git \"\"$x push x", "git push x"),
        ("$x git push x", "git push x"),
    ]);
}

#[test]
fn a_brace_list_becomes_its_parts() {
    check_all(&[
        ("git {push,--force,origin,x}", "git push --force origin x"),
        ("{git,{push,origin},main}", "git push origin main"),
        ("{{git,push},x}", "git push x"),
        ("{git,,push}", "git push"),
        ("{git,$x,\"$(true)\",push}", "git push"),
        ("{git,\"a,b\",c\\,d}", "git \"a,b\" c\\,d"),
        ("{git,$(a b,c)d,push}", "git $(a b,c)d push"),
        ("{git,{},push}", "git {} push"),
        ("{git,pu{sh,},x}", "git pu{sh,} x"),
        ("{git,push}>a x", "git push x"),
        // What is joined to a list is read as empty when it can be.
        ("git {push,--force}''", "git push --force"),
        ("git ''{push,--force}", "git push --force"),
        ("{git,push}$x a", "git push a"),
        ("$(true){git,\"$x\"{push,a}$x}\"\"", "git push a"),
        // `#` from a list starts no comment.
        ("{true,#}; git 2>a push x", "true #; git push x"),
    ]);
}

#[test]
fn what_stays_as_written() {
    check_unchanged(&[
        "",
        "git commit -m \"a > b\"",
        "git commit -m 'a > b $x {a,b}'",
        "git push origin $sha:refs/heads/a",
        "git log @{u}",
        "awk '{print $1, $2}'",
        "diff <(a) <(b)",
        "diff <(a > b) >(c 2>d)",
        "pu$(true)sh",
        "a\"$x\"",
        "\"$x\"a",
        "\"$x b\"",
        "$10",
        "'$x'",
        "\\$x",
        "\"\\$x\"",
        "$'a\\'$x'",
        "$\"a\"",
        "echo $ \"$\" a$",
        "echo a \\> b",
        "echo {} {a} {1..3} {print",
        "echo a{b,c} {a,b}{c,d} {a,b}$x{c,d} {a,b},c ,{a,b} {a,b}'c' {{a,b}} \"{a,b}\" {a\\,b}",
        "f() { git push; }",
        "echo a  b\n\techo c",
        "git status # it's > $x {a,b}",
    ]);
}

#[test]
fn an_apostrophe_in_a_comment_hides_nothing_after_it() {
    check_all(&[("true # it's\ngit 2>a push x", "true # it's\ngit push x")]);
}

#[test]
fn what_does_not_balance_stays_as_written() {
    check_unchanged(&[
        "git push 'x > y",
        "git push $(echo x",
        "git push \"x > y",
        "git push ${x > y",
        "git push `x > y",
        "git push $'x > y",
        "git push <(x > y",
        "git push > \"x > y",
        "git {push,--force",
        "git {push,{--force}",
        "git push \\",
    ]);
    // What came before the unbalanced word is still read.
    check_all(&[("git 2>a push $(echo > b", "git push $(echo > b")]);
}

#[test]
fn a_huge_command_is_read_in_time() {
    for unit in ["$(", "\"", "{a,", ">", "{a[", "a\\\n"] {
        let cmd = unit.repeat(4 * 1024 * 1024 / unit.len());
        let started = Instant::now();
        let read = simplified(&cmd);
        let took = started.elapsed();
        assert!(read.len() <= cmd.len());
        // Enough for a slow machine's debug build, and not for work that is not linear. The
        // guard's own deadline is held to by `guard_run`, in a release build.
        assert!(took < Duration::from_secs(20), "{unit:?} took {took:?}");
    }
}

/// The lines of a reading, gaps squeezed and what stands between its texts left out.
fn lines(reading: &Reading) -> Vec<String> {
    reading
        .simplified()
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty() && l != "; ;")
        .collect()
}

/// A reading's words, `?` before an unreadable one and `;` for the end of a command.
fn words(reading: &Reading) -> String {
    let words: Vec<String> = reading
        .words()
        .map(|token| match token {
            Token::Word {
                text, unreadable, ..
            } => {
                format!("{}{text}", if unreadable { "?" } else { "" })
            }
            Token::End => ";".to_string(),
        })
        .collect();
    words.join(" ")
}

#[test]
fn the_inside_of_an_expansion_is_a_text_of_its_own() {
    for (cmd, want) in [
        ("a=$(git 2>b push)", &["git push", "a=$(git 2>b push)"][..]),
        ("$(a $(b) c) d", &["b", "a c", "d"]),
        ("x$(a y$(b) c) d", &["b", "a y$() c", "x$(a y$(b) c) d"]),
        ("a <(b 2>c) > >(d)", &["b", "d", "a <(b 2>c)"]),
        ("`a \"$(b)\"`", &["b", "a"]),
        // Of `${…}`, what follows the name.
        ("a ${HOME} ${#b} ${!c} ${d:-$(e)}", &["e", ":-$()", "a"]),
    ] {
        assert_eq!(lines(&Reading::careful(cmd)), want, "{cmd}");
    }
    assert_eq!(
        lines(&Reading::careful("a '$(b)' # $(c)")),
        ["a '$(b)' # $(c)"]
    );
}

#[test]
fn the_blunt_reading_knows_no_quotes() {
    for (cmd, want) in [
        ("a 'b 2>c d' \\e", &["a b d e"][..]),
        ("a 'b\\\n2>c' d", &["a b2 d"]),
        ("# a 2>b c", &["# a c"]),
        ("a '$(b 2>c d)'", &["b d", "a"]),
        ("cat <<'E'\nit's\nE\na 2>b c", &["cat", "its", "E", "a c"]),
        // Where expansions do not balance, the rest is read without them.
        ("a '$(' 2>b c $d e", &["a $( c e"]),
        ("a '${' 2>b c", &["a ${ c"]),
        ("a '`' 2>b c", &["a ` c"]),
    ] {
        assert_eq!(lines(&Reading::blunt(cmd)), want, "{cmd}");
    }
}

#[test]
fn a_whole_word_has_no_quotes_and_no_blanks() {
    for (cmd, want) in [
        ("a \"b c\" 'd' e\\ f", "a b~c d e~f"),
        ("\"a\" 2>\"b c\" \"d\"", "a   d"),
        ("a 'b\tc\nd\u{a0}e' f\u{2003}g", "a b~c~d~e f~g"),
        ("a 'b;c&d|e(f)g<h>i`j'", "a b~c~d~e~f~g~h~i~j"),
        ("a \"\" {b,\"c d\"} e", "a   b c~d e"),
        ("a x\\\ny # it's", "a xy # it's"),
    ] {
        let got = Reading::careful(cmd).simplified_whole_words();
        assert_eq!(got.replace(INNER, "~"), want, "{cmd}");
    }
}

/// The targets that can be written, each with its expansions whole.
#[test]
fn the_targets_of_redirections() {
    for (cmd, want) in [
        ("a > b 2>>'c d' &>e\\ f >|g", &["b", "c d", "e f", "g"][..]),
        ("a >$(b \"$(c d)\")/e", &["$(b $(c d))/e"]),
        ("a > `b c`/d >${e:-f g}/h", &["`b c`/d", "${e:-f g}/h"]),
        ("x=$(a >$(b c)/d)", &["$()/d"]),
        ("a >\\\nb\\\nc", &["bc"]),
        ("a 1<>b", &["b"]),
        ("a <b <<c <<<d '>e' # >f", &[]),
    ] {
        let got: Vec<String> = Reading::careful(cmd).targets().collect();
        assert_eq!(got, want, "{cmd}");
    }
    let got: Vec<String> = Reading::blunt("a '> $(b c)/d'").targets().collect();
    assert_eq!(got, ["$(b c)/d"]);
}

/// What the flat scan cannot follow is marked, and the text after it is still read.
#[test]
fn a_cut_word_or_redirection_is_marked() {
    let cut = |cmd: &str| -> Vec<String> {
        Reading::blunt(cmd)
            .words()
            .filter_map(|token| match token {
                Token::Word {
                    text, cut: true, ..
                } => Some(text),
                _ => None,
            })
            .collect()
    };
    assert_eq!(cut("$( a >$(b) c"), ["$", ">$"]);
    assert_eq!(cut("$( a 2> >(b) c"), ["$", "2> "]);
    assert_eq!(cut("$( a >b $c"), ["$"]);
    assert_eq!(cut("a >$(b) >c $d"), [""; 0]);
    // Each part of a brace list is cut as it is itself, and none is left out.
    assert_eq!(cut("$( {`a,b`,c}"), ["$", "`a", "b`"]);
    assert_eq!(words(&Reading::blunt("$( {`a,b`,c}")), "?$ ; ?`a ?b` c ;");
    assert!(
        Reading::blunt("$( a >$(b) c")
            .simplified()
            .ends_with("(b) c")
    );
}

#[test]
fn words_say_whether_they_can_be_read() {
    for (cmd, want) in [
        ("a 2>b 'c d' e\\ f", "a c d e f ;"),
        (
            "a $b \"$(c \"$d\")\" e$f '$g'",
            "c ?$d ; a ?$b ?$(c $d) ?e$f $g ;",
        ),
        ("a; b | c # d\ne", "a ; b ; c ; e ;"),
        (
            "{a,b,$c} {d} e{f,} g{1..2} {}",
            "?a b ?$c {d} ?e{f,} ?g{1..2} {} ;",
        ),
        ("a 'b", "a ; ;"),
    ] {
        assert_eq!(words(&Reading::careful(cmd)), want, "{cmd}");
    }
    assert_eq!(words(&Reading::blunt("a 'b $c'")), "a b ?$c ;");
    assert_eq!(words(&Reading::blunt("a $(b")), "a ?$ ; b ;");
}

/// The bound is far over what a linear scan takes unoptimized, and far under what any other does.
#[test]
fn a_huge_command_is_read_in_time_both_ways() {
    let size = 4 * 1024 * 1024;
    let mut cmds: Vec<String> = ["$(", "\"", "`$(", "{a[$(", ">$(", "`a` "]
        .iter()
        .map(|unit| unit.repeat(size / unit.len()))
        .collect();
    let deep = size / "$(a )".len();
    cmds.push("$(a ".repeat(deep) + &")".repeat(deep));
    std::thread::scope(|threads| {
        for cmd in &cmds {
            threads.spawn(move || {
                for read in [Reading::careful, Reading::blunt] {
                    let started = Instant::now();
                    let reading = read(cmd);
                    reading.simplified();
                    reading.simplified_whole_words();
                    reading.words().count();
                    reading.targets().count();
                    let took = started.elapsed();
                    let start = cmd.get(..8).unwrap_or_default();
                    // A debug build on GitHub's runner took about half of 60 seconds (#97):
                    // the bound is for work that is not linear, not for a slow machine.
                    assert!(took < Duration::from_secs(180), "{start:?} took {took:?}");
                }
            });
        }
    });
}
