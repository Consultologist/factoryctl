use factoryctl::guard::reading::simplified;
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
fn a_line_continuation_is_joined_wherever_bash_joins_it() {
    check_all(&[
        ("git 1\\\n2>a push x", "git push x"),
        ("git {f\\\nd}>a push x", "git push x"),
        ("git {a[0]\\\n}>a push x", "git push x"),
        ("git {a[0]}\\\n>b push x", "git push x"),
        ("git &\\\n>a push x", "git push x"),
        ("git >\\\n>a push x", "git push x"),
        ("git 2>\\\n&1 push x", "git push x"),
        ("git $\\\n(true) push x", "git push x"),
        ("git $\\\n{x} push x", "git push x"),
        ("git $\\\n\\\nx push x", "git push x"),
        ("git $x\\\ny push x", "git push x"),
        ("git \"$\\\n(true \"it's\")\" pu\\\nsh x", "git push x"),
        ("gi\\\nt push x", "git push x"),
        ("git `true a\\\nb` push x", "git push x"),
        // The comment ends at its newline, so what follows is live.
        ("true # a\\\ngit 2>a push x", "true # a\\\ngit push x"),
    ]);
    check_unchanged(&[
        "git $'a\\\nb' 'c\\\nd'",
        "true; # a\\\ngit push x",
        "echo x$(a # b\\\n)",
    ]);
}

#[test]
fn a_here_document_is_joined_as_bash_joins_it() {
    check_all(&[
        // Quoted: the body is text, and its apostrophe opens nothing.
        (
            "cat <<'E'\na' b\\\nE\ngi\\\nt 'push' x",
            "cat a' b\\\nE\ngit 'push' x",
        ),
        ("cat <<'E'\na\\\nE\ngi\\\nt push x", "cat a\\\nE git push x"),
        ("cat <<\\E\na\\\nE\ngi\\\nt push x", "cat a\\\nE git push x"),
        (
            "cat <<-\"E\"\n\ta\\\n\tE\ngi\\\nt push x",
            "cat a\\\n E git push x",
        ),
        // Not quoted: lines are joined before the delimiter is looked for.
        ("cat <<E\na\\\nE\nE\ngi\\\nt push x", "cat aE E git push x"),
        ("cat <<E\\\nF\na\nEF\ngi\\\nt push x", "cat a EF git push x"),
        (
            "cat <\\\n<E\na\\\\\nE\ngi\\\nt push x",
            "cat a\\\\\nE git push x",
        ),
        // Two on one line.
        (
            "cat <<A; cat <<'B'\na\\\nb\nA\nc\\\nd\nB\ngi\\\nt push x",
            "cat ; cat ab A c\\\nd B git push x",
        ),
        // In an expansion, where a `)` may follow the delimiter.
        ("git $(cat <<'E'\na\\\nE\n) pu\\\nsh x", "git push x"),
        ("git $(cat <<'E'\na\\\nE) pu\\\nsh x", "git push x"),
        // A shift and a here-string have no body.
        (
            "v=$((1<<2))\n# a\\\ngit 2>a push x",
            "v=$((1<<2))\n# a\\\ngit push x",
        ),
        (
            "((1<<2))\n# a\\\ngit 2>a push x",
            "(( ))\n# a\\\ngit push x",
        ),
        ("cat <<<E\n# a\\\ngit 2>a push x", "cat\n# a\\\ngit push x"),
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
    const SIZE: usize = 4 * 1024 * 1024;
    let units = [
        "$(", "\"", "{a,", ">", "{a[", "a\\\n", "\\\n", "$\\\n", "<\\\n", "<<a\n", "<<a ", "<<$(",
    ];
    let mut cases: Vec<(&str, String)> = units
        .iter()
        .map(|unit| (*unit, unit.repeat(SIZE / unit.len())))
        .collect();
    let deep = SIZE / 5;
    cases.push(("<<$( closed", "<<$(".repeat(deep) + &")".repeat(deep)));
    for (name, cmd) in cases {
        // With a line continuation, the text is also joined; with a newline, its here-documents
        // are read.
        for cmd in [format!("\\\n{cmd}\n"), cmd] {
            let started = Instant::now();
            let read = simplified(&cmd);
            let took = started.elapsed();
            assert!(read.len() <= cmd.len());
            assert!(took < Duration::from_secs(2), "{name:?} took {took:?}");
        }
    }
}
