mod common;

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
    let run = SocketStarter { path }.session("m39", "a1", &log).unwrap();
    handle.join().unwrap();
    let logged = fs::read(&log).unwrap_or_default();
    (run, logged)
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
    let (path, handle) = serve(t.path(), b"factoryctl: exit 0\n");
    let log = t.path().join("log.jsonl");
    SocketStarter { path }.session("m39", "a1", &log).unwrap();
    assert_eq!(handle.join().unwrap(), "session m39 a1\n");

    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), b"factoryctl: exit 0\n");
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
        let err = starter.session(build, area, &log).unwrap_err();
        assert!(err.contains("request"), "{build:?} {area:?} gave {err}");
    }
    assert!(starter.doctor("m 39").unwrap_err().contains("request"));
}

#[test]
fn output_logged_verbatim() {
    let mut reply = Vec::new();
    reply.extend_from_slice(b"{\"type\":\"system\",\"subtype\":\"init\"}\n");
    reply.extend_from_slice(b"bytes \xff\xfe not utf-8\r\n");
    reply.extend_from_slice(b"\n");
    reply.extend_from_slice(b"{\"type\":\"result\",\"subtype\":\"success\"}\n");
    let output = reply.clone();
    reply.extend_from_slice(b"factoryctl: exit 0\n");
    let (run, logged) = session_with(&reply);
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(run.accepted, None);
    assert_eq!(logged, output);
}

#[test]
fn exit_line_only_when_last() {
    let (run, logged) = session_with(b"out 1\nfactoryctl: exit 0\nout 2\nfactoryctl: exit 1\n");
    assert_eq!(run.reply, SessionReply::Exited(1));
    assert_eq!(logged, b"out 1\nfactoryctl: exit 0\nout 2\n");

    // A fake exit line after the real one: the real one is then not last.
    let (run, logged) = session_with(b"out\nfactoryctl: exit 1\nfactoryctl: exit 0\n");
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(logged, b"out\nfactoryctl: exit 1\n");

    // An exit line with more output after it.
    let (run, logged) = session_with(b"factoryctl: exit 0\nout\n");
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, b"factoryctl: exit 0\nout\n");
}

#[test]
fn exit_line_must_be_exact() {
    for line in [
        "factoryctl: exit\n",
        "factoryctl: exit x\n",
        "factoryctl: exit 99999999999\n",
        "factoryctl: exit 0 \n",
        "factoryctl:  exit 0\n",
        "Factoryctl: exit 0\n",
        " factoryctl: exit 0\n",
        "factoryctl: exit 0\r\n",
    ] {
        let (run, logged) = session_with(format!("out\n{line}").as_bytes());
        assert_eq!(run.reply, SessionReply::Closed, "{line:?}");
        assert_eq!(logged, format!("out\n{line}").as_bytes(), "{line:?}");
    }
    let (run, _) = session_with(b"factoryctl: exit -1\n");
    assert_eq!(run.reply, SessionReply::Exited(-1));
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

    // As the final line.
    let (run, logged) = session_with(b"out\nfactoryctl: refused no such area\n");
    assert_eq!(run.reply, SessionReply::Refused("no such area".into()));
    assert_eq!(logged, b"out\n");

    // A refusal as the first line wins over a later exit line.
    let (run, logged) = session_with(b"factoryctl: refused changed\nout\nfactoryctl: exit 0\n");
    assert_eq!(run.reply, SessionReply::Refused("changed".into()));
    assert_eq!(logged, b"factoryctl: refused changed\nout\n");

    // A refusal in the middle is output.
    let (run, logged) = session_with(b"out\nfactoryctl: refused x\nfactoryctl: exit 0\n");
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(logged, b"out\nfactoryctl: refused x\n");
}

#[test]
fn accepted_noted() {
    let (run, logged) = session_with(
        b"factoryctl: accepted ~/.claude/settings.json ~/.gitconfig\nout\nfactoryctl: exit 0\n",
    );
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(
        run.accepted.as_deref(),
        Some("~/.claude/settings.json ~/.gitconfig")
    );
    assert_eq!(
        logged,
        b"factoryctl: accepted ~/.claude/settings.json ~/.gitconfig\nout\n"
    );

    // Anywhere but the first line it is session output.
    let (run, logged) = session_with(b"out\nfactoryctl: accepted x\nfactoryctl: exit 0\n");
    assert_eq!(run.accepted, None);
    assert_eq!(logged, b"out\nfactoryctl: accepted x\n");
}

#[test]
fn closed_without_exit() {
    let (run, logged) = session_with(b"out 1\nout 2\n");
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, b"out 1\nout 2\n");

    let (run, logged) = session_with(b"");
    assert_eq!(run.reply, SessionReply::Closed);
    assert!(logged.is_empty());

    // A partial last line is output, even when it reads as an exit line.
    let (run, logged) = session_with(b"out\nfactoryctl: exit 0");
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(logged, b"out\nfactoryctl: exit 0");
}

#[test]
fn socket_missing() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let starter = SocketStarter { path: path.clone() };
    let err = starter
        .session("m39", "a1", &t.path().join("log.jsonl"))
        .unwrap_err();
    assert!(err.contains(&path.display().to_string()), "{err}");
    let err = starter.doctor("m39").unwrap_err();
    assert!(err.contains(&path.display().to_string()), "{err}");
}

#[test]
fn doctor_lines_and_exit() {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(
        t.path(),
        b"ok claude auth\nfail \xff gh\nfactoryctl: exit 0\nfactoryctl: exit 1\n",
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
        &b"ok\n"[..],
        b"ok\nfactoryctl: exit 0",
        b"factoryctl: refused configuration changed\n",
    ] {
        let t = tempfile::tempdir().unwrap();
        let (path, handle) = serve(t.path(), reply);
        let got = SocketStarter { path }.doctor("m39");
        handle.join().unwrap();
        assert!(got.is_err(), "{reply:?} gave {got:?}");
    }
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
    let run = fake.session("m39", "a1", &log).unwrap();
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(fs::read_to_string(&log).unwrap(), "{\"type\":\"result\"}\n");
    assert!(fake.session("m39", "a2", &log).is_err());
    assert_eq!(fake.doctor("m39").unwrap(), (vec!["ok".to_string()], 0));
    assert_eq!(
        fake.calls(),
        vec![
            ("m39".to_string(), "a1".to_string()),
            ("m39".to_string(), "a2".to_string())
        ]
    );
}
