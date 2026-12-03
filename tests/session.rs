mod common;

use common::no_watch;

use factoryctl::events::SessionEndReason;
use factoryctl::session::*;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

/// A socket in `dir` that accepts one connection, reads the request line, writes `reply`
/// and closes. The handle returns the request line as received (with its `\n`).
fn serve(dir: &Path, reply: &[u8]) -> (PathBuf, JoinHandle<String>) {
    let path = dir.join("session-m39.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let reply = reply.to_vec();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut writer = stream;
        writer.write_all(&reply).unwrap();
        request
    });
    (path, handle)
}

/// Runs one session against a served reply; returns the run and the log's bytes.
fn session_with(reply: &[u8]) -> (SessionRun, Vec<u8>) {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), reply);
    let log = t.path().join("area-a1.jsonl");
    let run = SocketStarter { path }
        .session("m39", "a1", &[], &log, &no_watch)
        .unwrap();
    handle.join().unwrap();
    let logged = fs::read(&log).unwrap_or_default();
    (run, logged)
}

const READY: &[u8] = b"factoryctl: ready\n";

/// `body` after the root step's `ready` line.
fn ready(body: &[u8]) -> Vec<u8> {
    [READY, body].concat()
}

#[test]
fn default_socket_path() {
    assert_eq!(
        SocketStarter::for_build("m39").path,
        PathBuf::from("/run/factoryctl/session-m39.sock")
    );
}

#[test]
fn request_line_exact() {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), &ready(b"factoryctl: exit 0\n"));
    let log = t.path().join("log.jsonl");
    SocketStarter { path }
        .session("m39", "a1", &[], &log, &no_watch)
        .unwrap();
    assert_eq!(handle.join().unwrap(), "session m39 a1\n");

    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), &ready(b"factoryctl: exit 0\n"));
    SocketStarter { path }.doctor("m39").unwrap();
    assert_eq!(handle.join().unwrap(), "doctor m39\n");
}

#[test]
fn request_words_checked_before_connecting() {
    let t = tempfile::tempdir().unwrap();
    let starter = SocketStarter {
        path: t.path().join("absent.sock"),
    };
    let log = t.path().join("log.jsonl");
    for (build, area) in [
        ("m39", "a1\nsession m39 a2"),
        ("m39 x", "a1"),
        ("", "a1"),
        ("m39", ""),
        ("m39", "a\t1"),
    ] {
        // Refused before anything is sent: no session ran.
        match starter
            .session(build, area, &[], &log, &no_watch)
            .unwrap_err()
        {
            StartError::NotConnected(err) => {
                assert!(err.contains("request"), "{build:?} {area:?} gave {err}")
            }
            other => panic!("{build:?} {area:?}: want NotConnected, got {other:?}"),
        }
    }
    assert!(starter.doctor("m 39").unwrap_err().contains("request"));
}

#[test]
fn output_logged_verbatim() {
    let mut output = Vec::new();
    output.extend_from_slice(b"{\"type\":\"system\",\"subtype\":\"init\"}\n");
    output.extend_from_slice(b"bytes \xff\xfe not utf-8\r\n");
    output.extend_from_slice(b"\n");
    output.extend_from_slice(b"factory\n");
    output.extend_from_slice(b"{\"type\":\"result\",\"subtype\":\"success\"}\n");
    let reply = ready(&[&output[..], b"factoryctl: exit 0\n"].concat());
    let (run, logged) = session_with(&reply);
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(run.accepted, None);
    assert_eq!(logged, ready(&output));
}

#[test]
fn first_line_is_mandatory() {
    let rows: Vec<(&str, &[u8])> = vec![
        (
            "plain output first",
            b"{\"type\":\"system\"}\nout\nfactoryctl: exit 0\n",
        ),
        ("exit first", b"factoryctl: exit 0\n"),
        (
            "exit first, then exit",
            b"factoryctl: exit 0\nfactoryctl: exit 0\n",
        ),
        (
            "ready with text",
            b"factoryctl: ready now\nfactoryctl: exit 0\n",
        ),
        (
            "ready with cr",
            b"factoryctl: ready\r\nfactoryctl: exit 0\n",
        ),
        (
            "accepted without paths",
            b"factoryctl: accepted\nfactoryctl: exit 0\n",
        ),
        (
            "accepted with a nonce, no paths",
            b"factoryctl: accepted 0123456789abcdef0123456789abcdef\nfactoryctl: exit 0\n",
        ),
        (
            "accepted with a nonce, empty paths",
            b"factoryctl: accepted 0123456789abcdef0123456789abcdef \nfactoryctl: exit 0\n",
        ),
        (
            "accepted with a nonce, blank paths",
            b"factoryctl: accepted 0123456789abcdef0123456789abcdef   \nfactoryctl: exit 0\n",
        ),
        (
            "accepted without a nonce",
            b"factoryctl: accepted ~/.claude/settings.json\nfactoryctl: exit 0\n",
        ),
        (
            "accepted, nonce in upper case",
            b"factoryctl: accepted 0123456789ABCDEF0123456789ABCDEF x\nfactoryctl: exit 0\n",
        ),
        (
            "accepted, nonce too short",
            b"factoryctl: accepted 0123456789abcdef0123456789abcde x\nfactoryctl: exit 0\n",
        ),
        ("partial ready", b"factoryctl: ready"),
        ("empty line first", b"\nfactoryctl: exit 0\n"),
    ];
    let mut failures = Vec::new();
    for (name, reply) in rows {
        let (run, logged) = session_with(reply);
        if run.reply != SessionReply::Closed || run.accepted.is_some() {
            failures.push(format!("{name}: got {run:?}"));
        }
        if logged != reply {
            failures.push(format!(
                "{name}: logged {:?}",
                String::from_utf8_lossy(&logged)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

#[test]
fn exit_line_only_when_last() {
    let (run, logged) = session_with(&ready(
        b"out 1\nfactoryctl: exit 0\nout 2\nfactoryctl: exit 1\n",
    ));
    assert_eq!(run.reply, SessionReply::Exited(1));
    assert_eq!(logged, ready(b"out 1\nfactoryctl: exit 0\nout 2\n"));

    // A fake exit line after the real one: the real one is then not last.
    let (run, logged) = session_with(&ready(b"out\nfactoryctl: exit 1\nfactoryctl: exit 0\n"));
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(logged, ready(b"out\nfactoryctl: exit 1\n"));

    // An exit line with more output after it.
    let (run, logged) = session_with(&ready(b"factoryctl: exit 0\nout\n"));
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, ready(b"factoryctl: exit 0\nout\n"));
}

#[test]
fn exit_line_must_be_exact() {
    let mut failures = Vec::new();
    for line in [
        "factoryctl: exit\n",
        "factoryctl: exit x\n",
        "factoryctl: exit 99999999999\n",
        "factoryctl: exit 0 \n",
        "factoryctl:  exit 0\n",
        "Factoryctl: exit 0\n",
        " factoryctl: exit 0\n",
        "factoryctl: exit 0\r\n",
        "factoryctl: exit +5\n",
        "factoryctl: exit 007\n",
        "factoryctl: exit -0\n",
        "factoryctl: exit 00\n",
    ] {
        let reply = ready(format!("out\n{line}").as_bytes());
        let (run, logged) = session_with(&reply);
        if run.reply != SessionReply::Closed || logged != reply {
            failures.push(format!("{line:?}: got {run:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
    let (run, _) = session_with(&ready(b"factoryctl: exit -1\n"));
    assert_eq!(run.reply, SessionReply::Exited(-1));
    let (run, _) = session_with(&ready(b"factoryctl: exit 2147483647\n"));
    assert_eq!(run.reply, SessionReply::Exited(i32::MAX));
}

#[test]
fn refused_reply() {
    // The root step refused: the only line, then the connection closes.
    let (run, logged) =
        session_with(b"factoryctl: refused configuration changed: ~/.claude/settings.json\n");
    assert_eq!(
        run.reply,
        SessionReply::Refused("configuration changed: ~/.claude/settings.json".into())
    );
    assert!(logged.is_empty());

    // As the final line: advisory only (the session could have written it), never the root
    // step's refusal.
    let (run, logged) = session_with(&ready(b"out\nfactoryctl: refused no such area\n"));
    assert_eq!(run.reply, SessionReply::LateRefused("no such area".into()));
    assert_eq!(logged, ready(b"out\n"));

    // A refusal as the first line wins over a later exit line.
    let (run, logged) = session_with(b"factoryctl: refused changed\nout\nfactoryctl: exit 0\n");
    assert_eq!(run.reply, SessionReply::Refused("changed".into()));
    assert_eq!(logged, b"factoryctl: refused changed\nout\n");

    // A refusal in the middle is output.
    let (run, logged) = session_with(&ready(b"out\nfactoryctl: refused x\nfactoryctl: exit 0\n"));
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(logged, ready(b"out\nfactoryctl: refused x\n"));
}

const NONCE: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn accepted_noted() {
    let line = format!("factoryctl: accepted {NONCE} ~/.claude/settings.json ~/.gitconfig\n");
    let (run, logged) = session_with(format!("{line}out\nfactoryctl: exit 0\n").as_bytes());
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(
        run.accepted,
        Some(Accepted {
            nonce: NONCE.into(),
            paths: "~/.claude/settings.json ~/.gitconfig".into()
        })
    );
    assert_eq!(logged, format!("{line}out\n").into_bytes());

    // Anywhere but the first line it is session output.
    let late = format!("out\nfactoryctl: accepted {NONCE} x\nfactoryctl: exit 0\n");
    let (run, logged) = session_with(&ready(late.as_bytes()));
    assert_eq!(run.accepted, None);
    assert_eq!(
        logged,
        ready(format!("out\nfactoryctl: accepted {NONCE} x\n").as_bytes())
    );
}

/// `accepted <nonce> <paths>`: the nonce is the first word, the paths the rest (which may be
/// the text `no change`). With no paths it is not the root step's line: `Closed`.
#[test]
fn accepted_line_parses_nonce() {
    let (run, _) = session_with(
        format!("factoryctl: accepted {NONCE} no change\nfactoryctl: exit 0\n").as_bytes(),
    );
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(
        run.accepted,
        Some(Accepted {
            nonce: NONCE.into(),
            paths: "no change".into()
        })
    );
    let (run, _) =
        session_with(format!("factoryctl: accepted {NONCE}\nfactoryctl: exit 0\n").as_bytes());
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(run.accepted, None);
}

#[test]
fn closed_without_exit() {
    let (run, logged) = session_with(&ready(b"out 1\nout 2\n"));
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, ready(b"out 1\nout 2\n"));

    // Only the ready line.
    let (run, logged) = session_with(READY);
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, READY);

    let (run, logged) = session_with(b"");
    assert_eq!(run.reply, SessionReply::Closed);
    assert!(logged.is_empty());

    // A partial last line is output, even when it reads as an exit line.
    let (run, logged) = session_with(&ready(b"out\nfactoryctl: exit 0"));
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, ready(b"out\nfactoryctl: exit 0"));
}

#[test]
fn long_lines_streamed() {
    // A 1 MiB line without a newline, then the exit line.
    let big = vec![b'x'; 1 << 20];
    let reply = ready(&[&big[..], b"\nfactoryctl: exit 0\n"].concat());
    let (run, logged) = session_with(&reply);
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(logged, ready(&[&big[..], b"\n"].concat()));

    // A control-shaped line longer than 4096 bytes is output.
    let long = format!("factoryctl: exit 0{}\n", " ".repeat(5000));
    let reply = ready(&[long.as_bytes(), b"factoryctl: exit 3\n"].concat());
    let (run, logged) = session_with(&reply);
    assert_eq!(run.reply, SessionReply::Exited(3));
    assert_eq!(logged, ready(long.as_bytes()));

    // A control-shaped last line longer than 4096 bytes does not count.
    let long = format!("factoryctl: refused {}\n", "r".repeat(5000));
    let reply = ready(long.as_bytes());
    let (run, logged) = session_with(&reply);
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, reply);

    // A huge partial last line.
    let reply = ready(&[b"factoryctl: ", &big[..]].concat());
    let (run, logged) = session_with(&reply);
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, reply);
}

/// One session against a server that writes `reply` and closes without reading the request:
/// on Linux the client's read after the reply gets ECONNRESET (as the real service does after
/// a refusal by its root step). The run and the log.
fn session_reset_after(reply: &'static [u8]) -> (SessionRun, String) {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // Wait until the request is in this socket's queue, unread, then close.
        thread::sleep(std::time::Duration::from_millis(200));
        stream.write_all(reply).unwrap();
        drop(stream);
    });
    let log = t.path().join("log.jsonl");
    let run = SocketStarter { path }
        .session("m39", "a1", &[], &log, &no_watch)
        .unwrap();
    handle.join().unwrap();
    (run, fs::read_to_string(&log).unwrap_or_default())
}

#[test]
fn read_error_is_closed_and_noted() {
    let (run, logged) = session_reset_after(b"factoryctl: ready\nout\n");
    assert_eq!(run.reply, SessionReply::Closed);
    assert!(logged.starts_with("factoryctl: ready\n"), "{logged:?}");
    assert!(
        logged.contains("factoryctl-driver: reading the session socket failed"),
        "{logged:?}"
    );
}

#[test]
fn reset_after_refusal_not_noted() {
    // The real service after its root step refuses: the refusal, the advisory exit line, then
    // a reset (the request was never read). The expected end of a refused session: no note.
    let (run, logged) =
        session_reset_after(b"factoryctl: refused no baseline\nfactoryctl: exit -1\n");
    assert_eq!(run.reply, SessionReply::Refused("no baseline".into()));
    assert!(!logged.contains("factoryctl-driver:"), "{logged:?}");
    assert_eq!(logged, "factoryctl: refused no baseline\n");

    // The refusal alone, then a reset: as a refusal that closed cleanly.
    let (run, logged) = session_reset_after(b"factoryctl: refused changed\n");
    assert_eq!(run.reply, SessionReply::Refused("changed".into()));
    assert_eq!(logged, "");
}

#[test]
fn socket_missing() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let starter = SocketStarter { path: path.clone() };
    let log = t.path().join("log.jsonl");
    match starter
        .session("m39", "a1", &[], &log, &no_watch)
        .unwrap_err()
    {
        StartError::NotConnected(err) => {
            assert!(err.contains(&path.display().to_string()), "{err}")
        }
        other => panic!("want NotConnected, got {other:?}"),
    }
    assert!(!log.exists(), "no log for a session that never connected");
    let err = starter.doctor("m39").unwrap_err();
    assert!(err.contains(&path.display().to_string()), "{err}");
}

#[test]
fn doctor_lines_and_exit() {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(
        t.path(),
        &ready(b"ok claude auth\nfail \xff gh\nfactoryctl: exit 0\nfactoryctl: exit 1\n"),
    );
    let (lines, code) = SocketStarter { path }.doctor("m39").unwrap();
    handle.join().unwrap();
    assert_eq!(
        lines,
        vec![
            "ok claude auth".to_string(),
            "fail \u{fffd} gh".to_string(),
            "factoryctl: exit 0".to_string(),
        ]
    );
    assert_eq!(code, 1);
}

#[test]
fn doctor_without_exit_is_err() {
    for reply in [
        &b"factoryctl: ready\nok\n"[..],
        b"factoryctl: ready\nok\nfactoryctl: exit 0",
        b"factoryctl: refused configuration changed\n",
        b"ok\nfactoryctl: exit 0\n",
    ] {
        let t = tempfile::tempdir().unwrap();
        let (path, handle) = serve(t.path(), reply);
        let got = SocketStarter { path }.doctor("m39");
        handle.join().unwrap();
        assert!(got.is_err(), "{reply:?} gave {got:?}");
    }
}

#[test]
fn doctor_times_out() {
    assert_eq!(DOCTOR_TIMEOUT, std::time::Duration::from_secs(120));
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"factoryctl: ready\n").unwrap();
        // Hold the connection open, silent, until the client has given up.
        let _ = rx.recv();
    });
    let starter = SocketStarter { path };
    let err = starter
        .doctor_within("m39", std::time::Duration::from_millis(200))
        .unwrap_err();
    tx.send(()).unwrap();
    handle.join().unwrap();
    assert!(err.contains("no answer"), "{err}");
}

#[test]
fn end_reason_table() {
    let rows: Vec<(&str, SessionReply, &str, SessionEndReason)> = vec![
        (
            "exit 0",
            SessionReply::Exited(0),
            "",
            SessionEndReason::Finished,
        ),
        (
            "exit 0 with a limit result",
            SessionReply::Exited(0),
            r#"{"type":"result","subtype":"success","is_error":true,"result":"usage limit reached"}"#,
            SessionEndReason::Finished,
        ),
        (
            "result success",
            SessionReply::Exited(1),
            r#"{"type":"result","subtype":"success","is_error":false,"result":"done"}"#,
            SessionEndReason::Failed,
        ),
        (
            "usage-limit result",
            SessionReply::Exited(1),
            "{\"type\":\"system\",\"subtype\":\"init\"}\n\
             {\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"result\":\"Claude AI usage LIMIT reached|1700000000\"}",
            SessionEndReason::UsageLimit,
        ),
        (
            "limit in the subtype",
            SessionReply::Exited(1),
            r#"{"type":"result","subtype":"error_rate_limit","is_error":false}"#,
            SessionEndReason::UsageLimit,
        ),
        (
            "an earlier limit result, a later plain failure",
            SessionReply::Exited(1),
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"result\":\"usage limit\"}\n\
             {\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"result\":\"crashed\"}",
            SessionEndReason::Failed,
        ),
        (
            "api_retry with rate_limit",
            SessionReply::Exited(1),
            "{\"type\":\"system\",\"subtype\":\"api_retry\",\"attempt\":1,\"error\":\"rate_limit\"}\n\
             not json\n\
             {\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"result\":\"crashed\"}",
            SessionEndReason::UsageLimit,
        ),
        (
            "api_retry with another error",
            SessionReply::Exited(1),
            r#"{"type":"system","subtype":"api_retry","attempt":1,"error":"server_error"}"#,
            SessionEndReason::Failed,
        ),
        (
            "plain failure",
            SessionReply::Exited(1),
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"crashed"}"#,
            SessionEndReason::Failed,
        ),
        (
            "empty log",
            SessionReply::Exited(2),
            "",
            SessionEndReason::Failed,
        ),
        (
            "refused",
            SessionReply::Refused("configuration changed".into()),
            r#"{"type":"result","subtype":"success","is_error":true,"result":"usage limit"}"#,
            SessionEndReason::Failed,
        ),
        (
            "late refused",
            SessionReply::LateRefused("no such area".into()),
            r#"{"type":"result","subtype":"success","is_error":true,"result":"usage limit"}"#,
            SessionEndReason::Failed,
        ),
        (
            "closed",
            SessionReply::Closed,
            r#"{"type":"result","subtype":"success","is_error":true,"result":"usage limit"}"#,
            SessionEndReason::Failed,
        ),
    ];
    let t = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (i, (name, reply, log, want)) in rows.iter().enumerate() {
        let path = t.path().join(format!("log-{i}.jsonl"));
        fs::write(&path, format!("{log}\n")).unwrap();
        let got = end_reason(reply, &path);
        if got != *want {
            failures.push(format!("{name}: want {want:?}, got {got:?}"));
        }
    }
    assert_eq!(
        end_reason(&SessionReply::Exited(1), &t.path().join("absent.jsonl")),
        SessionEndReason::Failed
    );
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

#[test]
fn fake_starter_scripts_and_records() {
    let t = tempfile::tempdir().unwrap();
    let fake = common::FakeStarter::new();
    fake.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: None,
        },
        &["{\"type\":\"result\"}"],
    );
    fake.push_doctor(Ok((vec!["ok".into()], 0)));
    let log = t.path().join("log.jsonl");
    let run = fake.session("m39", "a1", &[], &log, &no_watch).unwrap();
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(fs::read_to_string(&log).unwrap(), "{\"type\":\"result\"}\n");
    assert!(fake.session("m39", "a2", &[], &log, &no_watch).is_err());
    assert_eq!(fake.doctor("m39").unwrap(), (vec!["ok".to_string()], 0));
    assert_eq!(
        fake.calls(),
        vec![
            ("m39".to_string(), "a1".to_string()),
            ("m39".to_string(), "a2".to_string())
        ]
    );
}

/// `end_reason` reads the log with a bounded reader: a line over 1 MiB is skipped, never held
/// whole, and the lines after it are still read.
#[test]
fn end_reason_skips_huge_lines() {
    let t = tempfile::tempdir().unwrap();
    let limit = r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"usage limit reached"}"#;
    // A 3 MiB line (a success result, padded), then the failed one: the failed one is read.
    let huge = format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"result":"{}"}}"#,
        "x".repeat(3 * 1024 * 1024)
    );
    let path = t.path().join("a.jsonl");
    fs::write(&path, format!("{huge}\n{limit}\n")).unwrap();
    assert_eq!(
        end_reason(&SessionReply::Exited(1), &path),
        SessionEndReason::UsageLimit
    );
    // The other way round: the huge line is skipped, so it is not the last result read.
    let path = t.path().join("b.jsonl");
    fs::write(&path, format!("{limit}\n{huge}\n")).unwrap();
    assert_eq!(
        end_reason(&SessionReply::Exited(1), &path),
        SessionEndReason::UsageLimit
    );
}

/// A failure once the request was sent (here, the session log cannot be opened) may come after
/// the session started: `AfterConnect`, never retried as if no session ran.
#[test]
fn failure_after_connect_is_after_connect() {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), &ready(b"factoryctl: exit 0\n"));
    let log = t.path().join("no-such-folder").join("log.jsonl");
    match (SocketStarter { path }).session("m39", "a1", &[], &log, &no_watch) {
        Err(StartError::AfterConnect(e)) => assert!(e.contains("session log"), "{e}"),
        other => panic!("want AfterConnect, got {other:?}"),
    }
    let _ = handle.join();
}

/// A connection whose steps fail as scripted: the write timeout's `n`-th set (from 1), or the
/// write. Records what was written and how often the timeout was set.
struct FakeConn {
    fail_timeout_at: Option<usize>,
    fail_write: bool,
    timeouts: std::cell::Cell<usize>,
    written: Vec<u8>,
}

impl FakeConn {
    fn new(fail_timeout_at: Option<usize>, fail_write: bool) -> FakeConn {
        FakeConn {
            fail_timeout_at,
            fail_write,
            timeouts: std::cell::Cell::new(0),
            written: Vec::new(),
        }
    }
}

impl Write for FakeConn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.fail_write {
            return Err(std::io::Error::other("broken pipe"));
        }
        self.written.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Conn for FakeConn {
    fn set_write_timeout(&self, _: Option<std::time::Duration>) -> std::io::Result<()> {
        let n = self.timeouts.get() + 1;
        self.timeouts.set(n);
        if self.fail_timeout_at == Some(n) {
            return Err(std::io::Error::other("setsockopt failed"));
        }
        Ok(())
    }
}

/// Only a session that never reached the service is retried: every step before the request
/// is written and flushed is `NotConnected`; once it is, every later error (clearing the write
/// timeout included) is `AfterConnect`.
#[test]
fn send_request_classifies_each_step() {
    // (name, fail the n-th timeout set, fail the write, want AfterConnect)
    let rows = [
        ("setting the write timeout", Some(1), false, false),
        ("writing the request", None, true, false),
        (
            "clearing the write timeout after sending",
            Some(2),
            false,
            true,
        ),
    ];
    for (name, fail_timeout_at, fail_write, after) in rows {
        let mut conn = FakeConn::new(fail_timeout_at, fail_write);
        let got = send_request(&mut conn, "session m39 a1\n", "the socket");
        match (got, after) {
            (Err(StartError::AfterConnect(e)), true)
            | (Err(StartError::NotConnected(e)), false) => {
                assert!(e.contains("the socket"), "row {name}: {e}")
            }
            (other, _) => panic!("row {name}: got {other:?}"),
        }
    }
    let mut conn = FakeConn::new(None, false);
    send_request(&mut conn, "session m39 a1\n", "the socket").unwrap();
    assert_eq!(conn.written, b"session m39 a1\n");
    assert_eq!(conn.timeouts.get(), 2);
}

/// The session log is the driver user's alone: created `0600`.
#[test]
fn session_log_created_0600() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), &ready(b"out\nfactoryctl: exit 0\n"));
    let log = t.path().join("area-a1.jsonl");
    SocketStarter { path }
        .session("m39", "a1", &[], &log, &no_watch)
        .unwrap();
    handle.join().unwrap();
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn exit_three_is_not_a_refusal() {
    // claude may exit 3, as the root step does when it refuses: only the first line tells them apart.
    let (run, _) = session_with(&ready(b"out\nfactoryctl: exit 3\n"));
    assert_eq!(run.reply, SessionReply::Exited(3));
    // ExecStopPost runs after a refused ExecStartPre as well: the refusal wins.
    let (run, _) = session_with(b"factoryctl: refused x\nfactoryctl: exit 3\n");
    assert_eq!(run.reply, SessionReply::Refused("x".into()));
}

/// The root step accepted a pending request on the doctor connection (a request that appeared
/// after the pending check): the change is accepted but not logged, so it is an error, never a
/// pass, whatever the exit code.
#[test]
fn doctor_reply_with_accepted_is_an_error() {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(
        t.path(),
        b"factoryctl: accepted 0123456789abcdef0123456789abcdef no change\n\
          \xe2\x9c\x93 claude login\n\xe2\x9c\x93 gh login\nfactoryctl: exit 0\n",
    );
    let got = SocketStarter { path }.doctor("m39");
    handle.join().unwrap();
    let err = got.unwrap_err();
    assert!(err.contains("accepted the pending accept request"), "{err}");
    assert!(err.contains("0123456789abcdef0123456789abcdef"), "{err}");
    assert!(err.contains("the driver's log does not show it"), "{err}");
    assert!(!err.contains("log show"), "{err}");
    assert!(err.contains("factoryctl accept config m39"), "{err}");
}

/// A server that sends `ready` and some output, then never replies again: the driver's watch
/// turns `Some(Abort)` at its second call, so the session returns `Interrupted(Abort)` within
/// three `WATCH_EVERY`, the server sees the connection shut down, and the log ends with the
/// driver's note.
#[test]
fn watch_ends_a_silent_session() {
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut writer = stream;
        writer.write_all(b"factoryctl: ready\nworking").unwrap();
        // Never another byte: wait for the driver to hang up (read gives 0 at its shutdown).
        let mut rest = Vec::new();
        let n = reader.read_to_end(&mut rest).unwrap();
        (request, n)
    });
    let log = t.path().join("area-a1.jsonl");
    let calls = AtomicUsize::new(0);
    let watch = || {
        let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
        (n >= 2).then_some(Interrupt::Abort)
    };
    let started = std::time::Instant::now();
    let run = SocketStarter { path }
        .session("m39", "a1", &[], &log, &watch)
        .unwrap();
    let took = started.elapsed();
    assert_eq!(run.reply, SessionReply::Interrupted(Interrupt::Abort));
    assert!(took < WATCH_EVERY * 3, "took {took:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let (request, after) = handle.join().unwrap();
    assert_eq!(request, "session m39 a1\n");
    assert_eq!(after, 0, "the server saw the connection shut down");
    let logged = fs::read_to_string(&log).unwrap();
    assert_eq!(
        logged,
        "factoryctl: ready\nworking\nfactoryctl-driver: the driver ended the session (abort)\n"
    );
}

#[test]
fn interrupted_session_is_aborted() {
    let t = tempfile::tempdir().unwrap();
    let log = t.path().join("log.jsonl");
    for i in [Interrupt::Abort, Interrupt::Signal] {
        assert_eq!(
            end_reason(&SessionReply::Interrupted(i), &log),
            SessionEndReason::Aborted
        );
    }
}

/// A server that sends `ready`, then a line every 200 ms for as long as it can: no read ever
/// times out, yet the watch is still looked at once `WATCH_EVERY` has passed. Its first call
/// gives `Some(Abort)`, so the session returns `Interrupted(Abort)` within about three
/// `WATCH_EVERY`, the watch is called once only, and the server sees the connection shut down
/// both ways (its writes fail, its read gives the end).
#[test]
fn watch_ends_a_chatty_session() {
    use std::io::Read;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut writer = stream;
        writer.write_all(b"factoryctl: ready\n").unwrap();
        // Bounded so a broken driver cannot keep the test running forever.
        let until = Instant::now() + WATCH_EVERY * 10;
        let mut write_failed = false;
        while Instant::now() < until {
            if writer.write_all(b"{\"type\":\"assistant\"}\n").is_err() {
                write_failed = true;
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
        let mut rest = Vec::new();
        let after = reader.read_to_end(&mut rest).unwrap_or(usize::MAX);
        (request, write_failed, after)
    });
    let log = t.path().join("area-a1.jsonl");
    let (tx, rx) = mpsc::channel();
    let driver = thread::spawn(move || {
        let calls = AtomicUsize::new(0);
        let watch = || {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(Interrupt::Abort)
        };
        let started = Instant::now();
        let run = SocketStarter { path }.session("m39", "a1", &[], &log, &watch);
        let _ = tx.send((run, started.elapsed(), calls.load(Ordering::SeqCst)));
    });
    let (run, took, calls) = rx
        .recv_timeout(WATCH_EVERY * 3)
        .expect("the session did not end within three WATCH_EVERY");
    driver.join().unwrap();
    assert_eq!(
        run.unwrap().reply,
        SessionReply::Interrupted(Interrupt::Abort)
    );
    assert!(took >= WATCH_EVERY, "watched too early: {took:?}");
    assert!(took < WATCH_EVERY * 3, "took {took:?}");
    assert_eq!(calls, 1);
    let (request, write_failed, after) = server.join().unwrap();
    assert_eq!(request, "session m39 a1\n");
    assert!(write_failed, "the server's writes still succeeded");
    assert_eq!(after, 0, "the server saw the connection shut down");
}

// ---- 0.2.0, Task 16: the request with the owner's unread rulings ----

fn rl(id: u64, text: &str) -> Ruling {
    Ruling {
        id,
        text: text.into(),
    }
}

/// The request with rulings is the line, then exactly the body's bytes: what the service reads
/// is the JSON of the rulings, by the length the line gives, whatever the text holds.
#[test]
fn rulings_request_framed() {
    let rulings = [
        rl(3, "a\nsession m39 a1\nfactoryctl: exit 0"),
        rl(7, "\"é\""),
    ];
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let len: usize = line.trim_end().rsplit(' ').next().unwrap().parse().unwrap();
        let mut body = vec![0; len];
        std::io::Read::read_exact(&mut reader, &mut body).unwrap();
        let mut writer = stream;
        writer
            .write_all(b"factoryctl: ready\nfactoryctl: exit 0\n")
            .unwrap();
        (line, body)
    });
    let log = t.path().join("log");
    let run = SocketStarter { path }
        .session("m39", "a1", &rulings, &log, &no_watch)
        .unwrap();
    assert_eq!(run.reply, SessionReply::Exited(0));
    let (line, body) = handle.join().unwrap();
    let want = rulings_body(&rulings).unwrap();
    assert_eq!(line, format!("session m39 a1 rulings {}\n", want.len()));
    assert_eq!(body, want);
    let back: Vec<Ruling> = serde_json::from_slice(&body).unwrap();
    assert_eq!(back, rulings);
    // The log never holds the text.
    assert!(!String::from_utf8_lossy(&fs::read(&log).unwrap()).contains("session m39 a1"));
}

/// Rulings whose body would be over the limit are never sent, nor cut.
#[test]
fn rulings_over_the_limit_never_sent() {
    let text = "x".repeat(MAX_RULINGS_BODY);
    let got = session_request("m39", "a1", &[rl(1, &text)]);
    assert!(got.is_err_and(|e| e.contains("131072") && !e.contains("xxxx")));
    let t = tempfile::tempdir().unwrap();
    let starter = SocketStarter {
        path: t.path().join("none.sock"),
    };
    match starter.session(
        "m39",
        "a1",
        &[rl(1, &text)],
        &t.path().join("log"),
        &no_watch,
    ) {
        Err(StartError::NotConnected(e)) => assert!(e.contains("131072"), "{e}"),
        other => panic!("want NotConnected, got {other:?}"),
    }
}

/// A service that never reads the request (the root step never does): the driver still gets its
/// answer (B3), whether its write fails or times out, with a send buffer smaller than the
/// request. A refusal stays a refusal; an accept request the root step acted on is never lost.
/// A service that closes having sent nothing is `NotConnected`, as before.
#[test]
fn a_peer_that_does_not_read() {
    let nonce = "0123456789abcdef0123456789abcdef";
    let accepted = format!("factoryctl: accepted {nonce} first baseline\n");
    // (name, answer, close after, want)
    type Want = fn(&Result<SessionRun, StartError>) -> bool;
    let rows: Vec<(&str, String, u64, Want)> = vec![
        (
            "refused, then closed at once",
            "factoryctl: refused changed\n".to_string(),
            0,
            |r| {
                matches!(
                    r,
                    Ok(SessionRun {
                        reply: SessionReply::Refused(_),
                        ..
                    })
                )
            },
        ),
        (
            "accepted, then closed at once",
            accepted.clone(),
            0,
            |r| matches!(r, Ok(SessionRun { accepted: Some(a), .. }) if a.paths == "first baseline"),
        ),
        (
            "accepted, held open past the write's time limit, then closed",
            accepted.clone(),
            1500,
            |r| {
                matches!(
                    r,
                    Ok(SessionRun {
                        accepted: Some(_),
                        ..
                    })
                )
            },
        ),
        ("nothing sent, closed", String::new(), 0, |r| {
            matches!(r, Err(StartError::NotConnected(_)))
        }),
    ];
    let rulings = [rl(1, &"r".repeat(100_000))];
    for (name, answer, hold_ms, want) in rows {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("session-m39.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Never reads; a small receive buffer, so the request cannot fit.
            let _ = nix::sys::socket::setsockopt(&stream, nix::sys::socket::sockopt::RcvBuf, &4096);
            stream.write_all(answer.as_bytes()).unwrap();
            thread::sleep(std::time::Duration::from_millis(hold_ms));
        });
        let log = t.path().join("log");
        let send = SendOptions {
            buffer: 4096,
            timeout: std::time::Duration::from_millis(500),
        };
        let got = SocketStarter { path }.session_with("m39", "a1", &rulings, &log, &no_watch, send);
        handle.join().unwrap();
        assert!(want(&got), "{name}: {got:?}");
        if got.is_ok() {
            let logged = String::from_utf8_lossy(&fs::read(&log).unwrap()).into_owned();
            assert!(
                logged.contains("the service's answer was read all the same"),
                "{name}: {logged}"
            );
            assert!(!logged.contains("rrrr"), "{name}: the text is in the log");
        }
    }
}

/// What the kernel gives for the send buffer asked for: Linux doubles the value, up to twice
/// `net.core.wmem_max`; never nothing.
#[test]
fn send_buffer_is_read_back() {
    let given = send_buffer_given().unwrap();
    assert!(given > 0);
}
