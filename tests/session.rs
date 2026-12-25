mod common;

use common::no_watch;

use factoryctl::events::SessionEndReason;
use factoryctl::fingerprint::sha256_hex;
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
        .session("m39", "a1", &Body::default(), &log, &no_watch, &fixed_now)
        .unwrap();
    handle.join().unwrap();
    let logged = fs::read(&log).unwrap_or_default();
    (run, logged)
}

/// The driver's clock, fixed (0.2.2, #58).
fn fixed_now() -> String {
    "2026-12-15T19:31:48Z".to_string()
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
        .session("m39", "a1", &Body::default(), &log, &no_watch, &fixed_now)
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
            .session(build, area, &Body::default(), &log, &no_watch, &fixed_now)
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
            paths: "~/.claude/settings.json ~/.gitconfig".into(),
            received: fixed_now(),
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
            paths: "no change".into(),
            received: fixed_now(),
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
        .session("m39", "a1", &Body::default(), &log, &no_watch, &fixed_now)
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
        .session("m39", "a1", &Body::default(), &log, &no_watch, &fixed_now)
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

/// The driver's watched `doctor` before a stop for the owner (0.2.0, Task 11): its lines and
/// exit code; the root step's `accepted` line kept for the driver to spend; a silent service
/// is `TimedOut` at the request's limit; the watch ends it as `Interrupted`.
#[test]
fn doctor_watched_rows() {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(
        t.path(),
        &ready(b"\xe2\x9c\x97 signing: x\nfactoryctl: exit 1\n"),
    );
    let run = SocketStarter { path }.doctor_watched("m39", &no_watch, &fixed_now);
    assert_eq!(handle.join().unwrap(), "doctor m39\n");
    assert_eq!(run.accepted, None);
    assert_eq!(run.result, Ok((vec!["✗ signing: x".to_string()], 1)));

    let t = tempfile::tempdir().unwrap();
    let nonce = "0123456789abcdef0123456789abcdef";
    let (path, handle) = serve(
        t.path(),
        format!("factoryctl: accepted {nonce} ~/.claude/x\nfactoryctl: exit 0\n").as_bytes(),
    );
    let run = SocketStarter { path }.doctor_watched("m39", &no_watch, &fixed_now);
    handle.join().unwrap();
    assert_eq!(
        run.accepted,
        Some(Accepted {
            nonce: nonce.to_string(),
            paths: "~/.claude/x".to_string(),
            received: fixed_now(),
        })
    );
    assert_eq!(run.result, Ok((vec![], 0)));

    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), b"factoryctl: refused not yours\n");
    let run = SocketStarter { path }.doctor_watched("m39", &no_watch, &fixed_now);
    handle.join().unwrap();
    assert_eq!(
        run.result,
        Err(DoctorFailure::Refused("not yours".to_string()))
    );

    // 0.2.0, Task 15 (C8): a `refused` last line after `ready` is the build user's side's own,
    // advisory: its own type, never the root step's.
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), &ready(b"factoryctl: refused nope\n"));
    let run = SocketStarter { path }.doctor_watched("m39", &no_watch, &fixed_now);
    handle.join().unwrap();
    assert_eq!(
        run.result,
        Err(DoctorFailure::LateRefused("nope".to_string()))
    );
    // And `doctor` (run's and doctor's) words the two apart.
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), &ready(b"factoryctl: refused nope\n"));
    let e = SocketStarter { path }.doctor("m39").unwrap_err();
    handle.join().unwrap();
    assert!(
        e.starts_with(factoryctl::session::DOCTOR_LATE_REFUSED),
        "{e}"
    );
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), b"factoryctl: refused not yours\n");
    let e = SocketStarter { path }.doctor("m39").unwrap_err();
    handle.join().unwrap();
    assert!(e.starts_with(factoryctl::session::DOCTOR_REFUSED), "{e}");

    // Silent after `ready`: timed out at the limit; and the watch saying `abort`.
    for (watch, want) in [
        (None, DoctorFailure::TimedOut),
        (
            Some(Interrupt::Abort),
            DoctorFailure::Interrupted(Interrupt::Abort),
        ),
    ] {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("session-m39.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(b"factoryctl: ready\n").unwrap();
            let _ = rx.recv();
        });
        let w = move || watch;
        let started = std::time::Instant::now();
        let run = SocketStarter { path }.doctor_watched_within(
            "m39",
            &w,
            &fixed_now,
            std::time::Duration::from_millis(300),
        );
        tx.send(()).unwrap();
        handle.join().unwrap();
        assert_eq!(run.result, Err(want));
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
}

// ---- why a session ended (0.2.0, Task 11): made-up values in the shapes Claude Code 2.1.330
// wrote against the stand-in (tests/claude-api/evidence/) ----

const INIT: &str = r#"{"type":"system","subtype":"init","cwd":"/home/builder/Projects/x","session_id":"s","tools":["Bash"],"model":"claude-x","permissionMode":"bypassPermissions"}"#;

/// `n` turns of work: an `assistant` object with a tool call and no `error`, and its result.
fn work(n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!(
            "{{\"type\":\"assistant\",\"parent_tool_use_id\":null,\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"t{i}\",\"name\":\"Bash\",\"input\":{{\"command\":\"true\"}}}}]}}}}\n\
             {{\"type\":\"rate_limit_event\",\"rate_limit_info\":{{\"status\":\"allowed\",\"isUsingOverage\":false}}}}\n\
             {{\"type\":\"user\",\"parent_tool_use_id\":null,\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"t{i}\"}}]}}}}\n"
        ));
    }
    s
}

/// A `rate_limit_event` with `info` as its `rate_limit_info`.
fn event(info: &str) -> String {
    format!("{{\"type\":\"rate_limit_event\",\"rate_limit_info\":{info}}}\n")
}

/// The main session's failed turn: an `assistant` object with `error`.
fn failed(error: &str) -> String {
    format!(
        "{{\"type\":\"assistant\",\"parent_tool_use_id\":null,\"error\":\"{error}\",\"is_api_error_message\":true,\"api_error_status\":429,\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"API Error: it says limit and login\"}}]}}}}\n"
    )
}

/// The last `result` of a failure.
const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"terminal_reason":"api_error","num_turns":1,"duration_ms":1000,"result":"API Error: usage limit, log in again"}"#;

const WEEKLY: &str = r#"{"status":"rejected","resetsAt":1796357013,"rateLimitType":"seven_day","overageStatus":"rejected","overageDisabledReason":"org_level_disabled_until","isUsingOverage":false}"#;

/// The session's log as the driver writes it: the root step's first line, stderr, the body, and
/// a driver's note.
fn logged(body: &str) -> String {
    format!(
        "factoryctl: ready\nsome stderr line\n{INIT}\n{body}{RESULT}\nfactoryctl-driver: a note\n"
    )
}

fn limit(at: Option<i64>, kind: &str) -> SessionStop {
    SessionStop::UsageLimit {
        resets_at: at,
        kind: kind.to_string(),
    }
}

fn account(error: AccountError) -> SessionStop {
    SessionStop::Account { error }
}

/// Every row of the first table, each alone and after 39 turns of work; every documented error
/// name and one that does not exist; the event's fields; and every way to `Other`. `end_reason`
/// gives the matching word, and `worked` is whether a turn without an error came.
#[test]
fn session_stop_rows() {
    use AccountError::*;
    let busy = event(r#"{"status":"rejected","isUsingOverage":false}"#);
    let retry = "{\"type\":\"system\",\"subtype\":\"api_retry\",\"attempt\":1,\"max_retries\":10,\"retry_delay_ms\":500,\"error\":\"overloaded\",\"error_status\":529}\n";
    // (name, the body before the result, want)
    let mut base: Vec<(String, String, SessionStop)> = vec![
        (
            "weekly limit".into(),
            event(WEEKLY) + &failed("rate_limit"),
            limit(Some(1796357013), "seven_day"),
        ),
        (
            "five-hour limit".into(),
            event(&WEEKLY.replace("seven_day", "five_hour")) + &failed("rate_limit"),
            limit(Some(1796357013), "five_hour"),
        ),
        (
            "servers busy: rejected, but no rateLimitType".into(),
            busy.clone() + &failed("rate_limit"),
            SessionStop::Service,
        ),
        ("500".into(), failed("server_error"), SessionStop::Service),
        (
            "529 (overloaded only on api_retry)".into(),
            retry.to_string() + &failed("server_error"),
            SessionStop::Service,
        ),
        (
            "overloaded".into(),
            failed("overloaded"),
            SessionStop::Service,
        ),
        (
            "rate_limit with no event".into(),
            failed("rate_limit"),
            SessionStop::Service,
        ),
    ];
    for (name, error) in [
        ("authentication_failed", AuthenticationFailed),
        ("oauth_org_not_allowed", OauthOrgNotAllowed),
        ("account_on_hold", AccountOnHold),
        ("billing_error", BillingError),
        ("model_not_found", ModelNotFound),
        ("cloud_credential_error", CloudCredentialError),
    ] {
        base.push((name.into(), failed(name), account(error)));
    }
    for name in [
        "invalid_request",
        "max_output_tokens",
        "unknown",
        "no_such_error_name",
    ] {
        base.push((name.into(), failed(name), SessionStop::Other));
    }
    let mut rows: Vec<(String, SessionReply, String, SessionStop, bool)> = Vec::new();
    for (name, body, want) in &base {
        rows.push((
            name.clone(),
            SessionReply::Exited(1),
            logged(body),
            want.clone(),
            false,
        ));
        rows.push((
            format!("{name}, after 39 turns of work"),
            SessionReply::Exited(1),
            logged(&(work(39) + body)),
            want.clone(),
            true,
        ));
    }
    let ev = |info: &str| event(info) + &failed("rate_limit");
    let more: Vec<(&str, String, SessionStop, bool)> = vec![
        (
            "a limit after an earlier extra-usage event",
            event(r#"{"status":"allowed_warning","isUsingOverage":true,"overageStatus":"allowed"}"#) + &work(1) + &ev(WEEKLY),
            limit(Some(1796357013), "seven_day"),
            true,
        ),
        ("extra usage in use on the last event", ev(&WEEKLY.replace("\"isUsingOverage\":false", "\"isUsingOverage\":true")), SessionStop::Service, false),
        ("extra usage allowed", ev(&WEEKLY.replace("\"overageStatus\":\"rejected\"", "\"overageStatus\":\"allowed\"")), SessionStop::Service, false),
        (
            "extra usage allowed with a warning",
            ev(&WEEKLY.replace("\"overageStatus\":\"rejected\"", "\"overageStatus\":\"allowed_warning\"")),
            SessionStop::Service,
            false,
        ),
        ("status allowed", ev(&WEEKLY.replace("\"status\":\"rejected\"", "\"status\":\"allowed\"")), SessionStop::Service, false),
        ("credits_required", ev(&WEEKLY.replace("\"isUsingOverage\":false", "\"isUsingOverage\":false,\"errorCode\":\"credits_required\"")), account(CreditsRequired), false),
        (
            "credits_required on the event itself",
            "{\"type\":\"rate_limit_event\",\"errorCode\":\"credits_required\",\"rate_limit_info\":{\"status\":\"rejected\"}}\n".to_string() + &failed("rate_limit"),
            account(CreditsRequired),
            false,
        ),
        (
            "unknown fields",
            ev(&WEEKLY.replace("\"isUsingOverage\":false", "\"isUsingOverage\":false,\"newField\":{\"a\":1}")),
            limit(Some(1796357013), "seven_day"),
            false,
        ),
        ("resetsAt missing", ev(&WEEKLY.replace("\"resetsAt\":1796357013,", "")), limit(None, "seven_day"), false),
        ("resetsAt a string", ev(&WEEKLY.replace("1796357013", "\"1796357013\"")), limit(None, "seven_day"), false),
        ("resetsAt a fraction", ev(&WEEKLY.replace("1796357013", "1796357013.5")), limit(None, "seven_day"), false),
        ("resetsAt negative", ev(&WEEKLY.replace("1796357013", "-5")), limit(None, "seven_day"), false),
        ("rateLimitType missing", ev(&WEEKLY.replace("\"rateLimitType\":\"seven_day\",", "")), SessionStop::Service, false),
        ("rateLimitType null", ev(&WEEKLY.replace("\"seven_day\"", "null")), SessionStop::Service, false),
        ("rateLimitType too long", ev(&WEEKLY.replace("seven_day", &"a".repeat(33))), SessionStop::Other, false),
        ("rateLimitType of 32", ev(&WEEKLY.replace("seven_day", &"a".repeat(32))), limit(Some(1796357013), &"a".repeat(32)), false),
        ("rateLimitType with other characters", ev(&WEEKLY.replace("seven_day", "Seven-Day")), SessionStop::Other, false),
        ("rateLimitType empty", ev(&WEEKLY.replace("seven_day", "")), SessionStop::Other, false),
        ("rateLimitType a number", ev(&WEEKLY.replace("\"seven_day\"", "7")), SessionStop::Other, false),
        ("an error followed by an assistant without one", failed("rate_limit") + &work(1), SessionStop::Other, true),
        (
            "a subagent's error after the main session's last turn",
            ev(WEEKLY) + "{\"type\":\"assistant\",\"parent_tool_use_id\":\"t1\",\"error\":\"authentication_failed\"}\n",
            limit(Some(1796357013), "seven_day"),
            false,
        ),
        (
            "a subagent's turn without an error is work",
            "{\"type\":\"assistant\",\"parent_tool_use_id\":\"t1\",\"message\":{\"content\":[]}}\n".to_string() + &failed("server_error"),
            SessionStop::Service,
            true,
        ),
        (
            "a subagent's error alone decides nothing",
            "{\"type\":\"assistant\",\"parent_tool_use_id\":\"t1\",\"error\":\"server_error\"}\n".to_string(),
            SessionStop::Other,
            false,
        ),
        ("a null error is no error", "{\"type\":\"assistant\",\"error\":null}\n".to_string(), SessionStop::Other, true),
        ("an error that is not a string", "{\"type\":\"assistant\",\"error\":{\"a\":1}}\n".to_string(), SessionStop::Other, false),
        ("broken JSON", failed("server_error") + "{\"type\":\"assistant\",\n", SessionStop::Other, false),
        ("an object of no known type, ignored", failed("server_error") + "{}\n", SessionStop::Service, false),
        ("lines around it, skipped", "not json\n   {indented, skipped}\nfactoryctl: exit 1\n".to_string() + &failed("server_error"), SessionStop::Service, false),
    ];
    for (name, body, want, worked) in more {
        rows.push((
            name.into(),
            SessionReply::Exited(1),
            logged(&body),
            want,
            worked,
        ));
    }
    // Each way to `Other` that is not in the body.
    let other: Vec<(&str, SessionReply, String, bool)> = vec![
        (
            "no result",
            SessionReply::Exited(1),
            format!("factoryctl: ready\n{}", failed("server_error")),
            false,
        ),
        (
            "is_error false",
            SessionReply::Exited(1),
            logged(&failed("server_error")).replace("\"is_error\":true", "\"is_error\":false"),
            false,
        ),
        (
            "is_error missing",
            SessionReply::Exited(1),
            logged(&failed("server_error")).replace("\"is_error\":true,", ""),
            false,
        ),
        (
            "another terminal_reason",
            SessionReply::Exited(1),
            logged(&failed("server_error")).replace(
                "\"terminal_reason\":\"api_error\"",
                "\"terminal_reason\":\"max_turns\"",
            ),
            false,
        ),
        (
            "text that only says limit or login",
            SessionReply::Exited(1),
            format!(
                "{INIT}\n{{\"type\":\"assistant\",\"error\":null,\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"usage limit reached, please log in\"}}]}}}}\n{RESULT}\n"
            ),
            true,
        ),
        (
            "an over-long line starting with {",
            SessionReply::Exited(1),
            logged(
                &(failed("server_error") + "{\"x\":\"" + &"y".repeat(1024 * 1024 + 10) + "\"}\n"),
            ),
            false,
        ),
        (
            "refused",
            SessionReply::Refused("no".into()),
            logged(&ev(WEEKLY)),
            false,
        ),
        (
            "late refused",
            SessionReply::LateRefused("no".into()),
            logged(&ev(WEEKLY)),
            false,
        ),
        ("closed", SessionReply::Closed, logged(&ev(WEEKLY)), false),
        (
            "closed after work",
            SessionReply::Closed,
            logged(&work(2)),
            true,
        ),
        (
            "interrupted",
            SessionReply::Interrupted(Interrupt::Abort),
            logged(&ev(WEEKLY)),
            false,
        ),
    ];
    for (name, reply, log, worked) in other {
        rows.push((name.into(), reply, log, SessionStop::Other, worked));
    }
    // Exit 0 is `Finished` whatever the log says.
    rows.push((
        "exit 0 with a limit".into(),
        SessionReply::Exited(0),
        logged(&ev(WEEKLY)),
        SessionStop::Finished,
        false,
    ));
    rows.push((
        "exit 0 with work".into(),
        SessionReply::Exited(0),
        logged(&work(1)),
        SessionStop::Finished,
        true,
    ));
    // The organisation's settings could not load (0.2.0, Task 13): with
    // `forceRemoteSettingsRefresh`, Claude Code 2.1.330 exits 1 before any request, with this
    // one line on stderr and no stream-json at all (tests/claude-api, rows `settings-500`,
    // `settings-stall`). Only that ending, its first sentence at the start of a line, is an
    // outage; a near miss, or the sentence in a session that started, changes nothing.
    let refused = "Your organization requires remote managed settings to load, but they could not be loaded. Run `claude auth login` to re-authenticate, check your network connection, or contact your administrator.\n";
    let alone = |line: &str| format!("factoryctl: ready\n{line}factoryctl: exit 1\n");
    rows.push((
        "the organisation's settings could not load".into(),
        SessionReply::Exited(1),
        alone(refused),
        SessionStop::Service,
        false,
    ));
    rows.push((
        "the same, other advice after the sentence".into(),
        SessionReply::Exited(1),
        alone("Your organization requires remote managed settings to load, but they could not be loaded. Ask someone.\n"),
        SessionStop::Service,
        false,
    ));
    rows.push((
        "the same, no exit line or ready line".into(),
        SessionReply::Exited(1),
        refused.to_string(),
        SessionStop::Service,
        false,
    ));
    for (name, line) in [
        (
            "the sentence cut short",
            "Your organization requires remote managed settings to load.\n",
        ),
        (
            "the sentence's first half only",
            "Your organization requires remote managed settings to load, but\n",
        ),
        (
            "the sentence in lower case",
            "your organization requires remote managed settings to load, but they could not be loaded.\n",
        ),
        (
            "the sentence spelt otherwise",
            "Your organisation requires remote managed settings to load, but they could not be loaded.\n",
        ),
        ("the sentence indented", &format!("  {refused}")),
        ("the sentence after a prefix", &format!("Error: {refused}")),
        (
            "another start-up failure",
            "Error: could not read the managed settings\n",
        ),
        ("nothing at all", ""),
    ] {
        rows.push((
            format!("near miss: {name}"),
            SessionReply::Exited(1),
            alone(line),
            SessionStop::Other,
            false,
        ));
    }
    let near: Vec<(&str, SessionReply, String, SessionStop, bool)> = vec![
        (
            "the sentence, then a session that started",
            SessionReply::Exited(1),
            format!("factoryctl: ready\n{refused}{INIT}\nfactoryctl: exit 1\n"),
            SessionStop::Other,
            false,
        ),
        (
            "the sentence in a session that worked and failed otherwise",
            SessionReply::Exited(1),
            logged(&(refused.to_string() + &work(1) + &failed("invalid_request"))),
            SessionStop::Other,
            true,
        ),
        (
            "the sentence in a tool's result",
            SessionReply::Exited(1),
            format!(
                "factoryctl: ready\n{{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"content\":\"{}\"}}]}}}}\nfactoryctl: exit 1\n",
                refused.trim_end().replace('`', "")
            ),
            SessionStop::Other,
            false,
        ),
        (
            "the sentence, exit 2",
            SessionReply::Exited(2),
            alone(refused),
            SessionStop::Other,
            false,
        ),
        (
            "the sentence, exit 0",
            SessionReply::Exited(0),
            alone(refused),
            SessionStop::Finished,
            false,
        ),
        (
            "the sentence, closed",
            SessionReply::Closed,
            alone(refused),
            SessionStop::Other,
            false,
        ),
        (
            "the sentence, late refused",
            SessionReply::LateRefused("no".into()),
            alone(refused),
            SessionStop::Other,
            false,
        ),
        (
            "the sentence, interrupted",
            SessionReply::Interrupted(Interrupt::Abort),
            alone(refused),
            SessionStop::Other,
            false,
        ),
    ];
    for (name, reply, log, want, worked) in near {
        rows.push((name.into(), reply, log, want, worked));
    }
    // An over-long line that does not start with `{` is skipped.
    rows.push((
        "an over-long stderr line, skipped".into(),
        SessionReply::Exited(1),
        logged(&("x".repeat(1024 * 1024 + 10) + "\n" + &failed("server_error"))),
        SessionStop::Service,
        false,
    ));
    let t = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (i, (name, reply, log, want, worked)) in rows.iter().enumerate() {
        let path = t.path().join(format!("log-{i}.jsonl"));
        fs::write(&path, log).unwrap();
        let got = session_end(reply, &path);
        if got.stop != *want {
            failures.push(format!("{name}: want {want:?}, got {:?}", got.stop));
        }
        let want_worked = *worked;
        if got.worked != want_worked {
            failures.push(format!(
                "{name}: want worked {want_worked}, got {}",
                got.worked
            ));
        }
        // The flag is set exactly for that ending: `Service` from a log with no JSON at all.
        let flag = *want == SessionStop::Service && !log.contains('{');
        if got.settings_not_loaded != flag {
            failures.push(format!(
                "{name}: want settings_not_loaded {flag}, got {}",
                got.settings_not_loaded
            ));
        }
        if session_stop(reply, &path) != got.stop {
            failures.push(format!("{name}: session_stop differs from session_end"));
        }
        let word = match (reply, want) {
            (SessionReply::Interrupted(_), _) => SessionEndReason::Aborted,
            (_, SessionStop::Finished) => SessionEndReason::Finished,
            (_, SessionStop::UsageLimit { .. }) => SessionEndReason::UsageLimit,
            (_, SessionStop::Service) => SessionEndReason::Service,
            (_, SessionStop::Account { .. }) => SessionEndReason::Account,
            (_, SessionStop::Other) => SessionEndReason::Failed,
        };
        if end_reason(reply, &path) != word {
            failures.push(format!(
                "{name}: want the word {word:?}, got {:?}",
                end_reason(reply, &path)
            ));
        }
    }
    // A log that cannot be read.
    let absent = t.path().join("absent.jsonl");
    assert_eq!(
        session_stop(&SessionReply::Exited(1), &absent),
        SessionStop::Other
    );
    assert_eq!(
        session_stop(&SessionReply::Exited(0), &absent),
        SessionStop::Finished
    );
    assert_eq!(
        end_reason(&SessionReply::Exited(1), &absent),
        SessionEndReason::Failed
    );
    let dir = t.path().join("a-folder");
    fs::create_dir(&dir).unwrap();
    assert_eq!(
        session_stop(&SessionReply::Exited(1), &dir),
        SessionStop::Other
    );
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

/// Each `AccountError`'s name is Claude Code's.
#[test]
fn account_error_names() {
    use AccountError::*;
    let names: Vec<&str> = [
        AuthenticationFailed,
        OauthOrgNotAllowed,
        AccountOnHold,
        BillingError,
        ModelNotFound,
        CloudCredentialError,
        CreditsRequired,
    ]
    .iter()
    .map(|e| e.as_str())
    .collect();
    assert_eq!(
        names,
        [
            "authentication_failed",
            "oauth_org_not_allowed",
            "account_on_hold",
            "billing_error",
            "model_not_found",
            "cloud_credential_error",
            "credits_required"
        ]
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
            unjournaled: None,
        },
        &["{\"type\":\"result\"}"],
    );
    fake.push_doctor(Ok((vec!["ok".into()], 0)));
    let log = t.path().join("log.jsonl");
    let run = fake
        .session("m39", "a1", &Body::default(), &log, &no_watch, &fixed_now)
        .unwrap();
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(fs::read_to_string(&log).unwrap(), "{\"type\":\"result\"}\n");
    assert!(
        fake.session("m39", "a2", &Body::default(), &log, &no_watch, &fixed_now)
            .is_err()
    );
    assert_eq!(fake.doctor("m39").unwrap(), (vec!["ok".to_string()], 0));
    assert_eq!(
        fake.calls(),
        vec![
            ("m39".to_string(), "a1".to_string()),
            ("m39".to_string(), "a2".to_string())
        ]
    );
}

/// A failure once the request was sent (here, the session log cannot be opened) may come after
/// the session started: `AfterConnect`, never retried as if no session ran.
#[test]
fn failure_after_connect_is_after_connect() {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), &ready(b"factoryctl: exit 0\n"));
    let log = t.path().join("no-such-folder").join("log.jsonl");
    match (SocketStarter { path }).session(
        "m39",
        "a1",
        &Body::default(),
        &log,
        &no_watch,
        &fixed_now,
    ) {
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
        .session("m39", "a1", &Body::default(), &log, &no_watch, &fixed_now)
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
        .session("m39", "a1", &Body::default(), &log, &watch, &fixed_now)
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
        let run =
            SocketStarter { path }.session("m39", "a1", &Body::default(), &log, &watch, &fixed_now);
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

/// A plan as the driver sends it, its hash the text's.
fn sent_plan(text: &str, changed: bool) -> SentPlan {
    SentPlan {
        path: "docs/plans/area-a1.md".into(),
        sha256: sha256_hex(text.as_bytes()),
        text: text.into(),
        changed,
    }
}

/// Sends `body` to a service that reads the line and then as many bytes as it announces: the line,
/// those bytes, and the session's log.
fn sent(body: &Body) -> (String, Vec<u8>, String) {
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
        .session("m39", "a1", body, &log, &no_watch, &fixed_now)
        .unwrap();
    assert_eq!(run.reply, SessionReply::Exited(0));
    let (line, body) = handle.join().unwrap();
    (line, body, fs::read_to_string(&log).unwrap())
}

/// The request is the line, then exactly the bytes it announces: one JSON object, with `plan` only
/// when there is one and `rulings` always, whatever the texts hold.
#[test]
fn body_request_framed() {
    let plan = sent_plan("# Plan\nsession m39 a1\n\"\u{e9}\"\n", true);
    let rulings = vec![
        rl(3, "a\nsession m39 a1\nfactoryctl: exit 0"),
        rl(7, "\"\u{e9}\""),
    ];
    let plan_json = format!(
        r##"{{"path":"docs/plans/area-a1.md","sha256":"{}","text":"# Plan\nsession m39 a1\n\"é\"\n","changed":true}}"##,
        plan.sha256
    );
    let rulings_json =
        r#"[{"id":3,"text":"a\nsession m39 a1\nfactoryctl: exit 0"},{"id":7,"text":"\"é\""}]"#;
    for (plan, rulings, want) in [
        (
            Some(plan.clone()),
            vec![],
            format!(r#"{{"plan":{plan_json},"rulings":[]}}"#),
        ),
        (
            None,
            rulings.clone(),
            format!(r#"{{"rulings":{rulings_json}}}"#),
        ),
        (
            Some(plan),
            rulings,
            format!(r#"{{"plan":{plan_json},"rulings":{rulings_json}}}"#),
        ),
    ] {
        let body = Body { plan, rulings };
        let (line, got, log) = sent(&body);
        assert_eq!(String::from_utf8(got.clone()).unwrap(), want);
        assert_eq!(line, format!("session m39 a1 body {}\n", want.len()));
        assert_eq!(serde_json::from_slice::<Body>(&got).unwrap(), body);
        // The log never holds the texts.
        assert!(!log.contains("session m39 a1"), "{log}");
    }
}

/// A body at the limit is sent whole; one byte over is `TooLong` with both sizes, never sent nor
/// cut, and quotes neither text.
#[test]
fn body_over_the_limit_never_sent() {
    let body = |len: usize| Body {
        plan: Some(sent_plan(&"p".repeat(len), false)),
        rulings: vec![rl(1, "rrrr")],
    };
    let around = serde_json::to_vec(&body(0)).unwrap().len();
    let full = MAX_BODY - around;
    let request = session_request("m39", "a1", &body(full)).unwrap();
    assert!(request.starts_with("session m39 a1 body 131072\n{"));

    let over = body(full + 1);
    let rulings = r#"[{"id":1,"text":"rrrr"}]"#.len();
    let plan = serde_json::to_vec(&over.plan).unwrap().len();
    let got = session_request("m39", "a1", &over).unwrap_err();
    assert_eq!(
        got,
        TooLong {
            plan,
            rulings,
            limit: 131072
        }
    );
    let t = tempfile::tempdir().unwrap();
    let starter = SocketStarter {
        path: t.path().join("none.sock"),
    };
    let log = t.path().join("log");
    match starter.session("m39", "a1", &over, &log, &no_watch, &fixed_now) {
        Err(StartError::NotConnected(e)) => {
            for want in [plan, rulings, 131072] {
                assert!(e.contains(&want.to_string()), "{want}: {e}");
            }
            assert!(!e.contains("pppp") && !e.contains("rrrr"), "{e}");
        }
        other => panic!("want NotConnected, got {other:?}"),
    }
}

/// `Debug` shows what names a plan and a ruling, and lengths: never a text.
#[test]
fn body_debug_has_no_text() {
    let body = Body {
        plan: Some(sent_plan("SECRET-PLAN", true)),
        rulings: vec![rl(42, "SECRET-RULING")],
    };
    let shown = format!("{body:?}");
    assert!(!shown.contains("SECRET"), "{shown}");
    for want in [
        "docs/plans/area-a1.md",
        &sha256_hex(b"SECRET-PLAN"),
        "text_bytes: 11",
        "changed: true",
        "id: 42",
        "text_bytes: 13",
    ] {
        assert!(shown.contains(want), "no {want:?} in {shown}");
    }
}

/// What a plan leaves for the rulings: the limit less the length of the request's body with this
/// plan and no rulings, `changed` as it is longest. So the largest plan that has room fits whether
/// it was changed or not, and one byte more does not.
#[test]
fn room_for_rulings_measures_the_request() {
    let path = "docs/plans/area-a1.md";
    let room = |text: &str| room_for_rulings("m39", "a1", path, text);
    let body = |text: &str| Body {
        plan: Some(sent_plan(text, false)),
        rulings: vec![],
    };
    let around = serde_json::to_vec(&body("")).unwrap().len();
    assert_eq!(room("\"x\n"), Ok(MAX_BODY - around - 5));
    let full = "x".repeat(MAX_BODY - around);
    assert_eq!(room(&full), Ok(0));
    for changed in [false, true] {
        let sent = Body {
            plan: Some(sent_plan(&full, changed)),
            rulings: vec![],
        };
        assert!(session_request("m39", "a1", &sent).is_ok(), "{changed}");
    }
    let over = format!("{full}x");
    assert_eq!(
        room(&over),
        Err(session_request("m39", "a1", &body(&over)).unwrap_err())
    );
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
    let body = Body {
        plan: None,
        rulings: vec![rl(1, &"r".repeat(100_000))],
    };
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
        let got = SocketStarter { path }
            .session_with("m39", "a1", &body, &log, &no_watch, &fixed_now, send);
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

/// The root step's refusal words (0.2.0, Task 15, review M2): `<word>: <text>` for the refusals the
/// driver stops on with their own reason; any other text has none.
#[test]
fn refusal_words() {
    use factoryctl::session::{refusal_word, worded_refusal};
    for w in ["builds_clash", "user_manager", "groups"] {
        assert_eq!(refusal_word(&worded_refusal(w, "the text: more")), Some(w));
    }
    // 0.4.0 (choice 9): `builds_clash` replaced `several_builds`, which the root step no longer
    // says.
    assert_eq!(refusal_word("several_builds: the text"), None);
    assert_eq!(
        refusal_word("the build user's configuration changed: ~/.x"),
        None
    );
    assert_eq!(refusal_word("several build configs: a, b"), None);
    assert_eq!(refusal_word("user_manager"), None);
}

/// 0.2.2 (#58): the client stamps the `accepted` line with the clock it is given, the moment it
/// reads the line (the root step ran before the session).
#[test]
fn accepted_line_is_stamped() {
    let (run, _) = session_with(
        format!("factoryctl: accepted {NONCE} x\nout\nfactoryctl: exit 0\n").as_bytes(),
    );
    assert_eq!(run.accepted.unwrap().received, "2026-12-15T19:31:48Z");
}

// ---- the update request (0.3.0, #72) ----

const FROM: &str = "1111111111111111111111111111111111111111";
const TO: &str = "2222222222222222222222222222222222222222";

/// One update against a served reply.
fn update_with(reply: &[u8]) -> Result<UpdateRun, StartError> {
    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(t.path(), reply);
    let run = SocketStarter { path }.update("m39", "03", &no_watch, &fixed_now);
    assert_eq!(handle.join().unwrap(), "update m39 03\n");
    run
}

/// Each answer is written as one control line and read back as it was, escaped.
#[test]
fn update_answers_read_back() {
    let rows = [
        (
            Updated::Moved {
                from: FROM.into(),
                to: TO.into(),
            },
            format!("factoryctl: updated {FROM} {TO}\n"),
        ),
        (Updated::Current, "factoryctl: update current\n".to_string()),
        (
            Updated::FetchFailed("git fetch failed (exit 128): a / b".into()),
            "factoryctl: update fetch-failed git fetch failed (exit 128): a / b\n".to_string(),
        ),
        (
            Updated::NotMoved("main is not clean".into()),
            "factoryctl: update not-moved main is not clean\n".to_string(),
        ),
        (
            Updated::WorktreeFailed(
                "git worktree add failed (exit 128): fatal: '/w/m39-area-03' already exists".into(),
            ),
            "factoryctl: update worktree-failed git worktree add failed (exit 128): fatal: \
             '/w/m39-area-03' already exists\n"
                .to_string(),
        ),
    ];
    for (answer, line) in rows {
        assert_eq!(answer.line(), line);
        // Output lines before it (a failed prune's) are not the answer.
        for before in ["", "update: git worktree prune failed (exit 1): x\n"] {
            let reply = ready(format!("{before}{line}factoryctl: exit 0\n").as_bytes());
            assert_eq!(
                update_with(&reply),
                Ok(UpdateRun {
                    accepted: None,
                    answer: Ok(answer.clone()),
                    unjournaled: None,
                    worktree: None,
                }),
                "{line}"
            );
        }
    }
    let why = format!("\x1b[31m{}", "x".repeat(2 * MAX_CONTROL_LINE));
    let line = Updated::NotMoved(why).line();
    assert!(line.len() <= MAX_CONTROL_LINE && line.ends_with("…\n"));
    let reply = ready(format!("{line}factoryctl: exit 0\n").as_bytes());
    let run = update_with(&reply).unwrap();
    assert!(
        matches!(&run.answer, Ok(Updated::NotMoved(w)) if w.starts_with("\\x1b[31mx")),
        "{run:?}"
    );
}

/// The root step's refusal is its own error, never an answer: nothing of the build user's ran.
/// What it accepted is kept, whatever came after.
#[test]
fn update_refused_and_accepted_by_the_root_step() {
    assert_eq!(
        update_with(b"factoryctl: refused groups: shared\nfactoryctl: exit -1\n"),
        Err(StartError::Refused("groups: shared".into()))
    );
    let nonce = "0123456789abcdef0123456789abcdef";
    for (rest, answered) in [
        ("factoryctl: update current\nfactoryctl: exit 0\n", true),
        ("factoryctl: refused no\nfactoryctl: exit 1\n", false),
        ("", false),
    ] {
        let run =
            update_with(format!("factoryctl: accepted {nonce} ~/.claude/x\n{rest}").as_bytes())
                .unwrap();
        assert_eq!(
            run.accepted,
            Some(Accepted {
                nonce: nonce.to_string(),
                paths: "~/.claude/x".to_string(),
                received: fixed_now(),
            }),
            "{rest:?}"
        );
        assert_eq!(run.answer.is_ok(), answered, "{rest:?}: {run:?}");
    }
}

/// Anything but one of the four lines, then `exit 0`, is no answer: never `Current`.
/// The line the wrapper writes just before its answer, naming what the update did to the area's
/// worktree (final review, item 4), is kept as `worktree`, escaped; any other line there is not.
#[test]
fn update_keeps_what_it_did_to_the_worktree() {
    let current = "factoryctl: update current\n";
    let rows: [(&str, Option<&str>); 4] = [
        (
            "update: worktree /w/m39-area-03: made, on a new local branch\n",
            Some("update: worktree /w/m39-area-03: made, on a new local branch"),
        ),
        (
            "update: worktree /w/m39-area-03: found\x1b[2J and left as it is\n",
            Some("update: worktree /w/m39-area-03: found\\x1b[2J and left as it is"),
        ),
        ("update: git worktree prune failed (exit 1): x\n", None),
        ("", None),
    ];
    for (before, want) in rows {
        let reply = ready(format!("{before}{current}factoryctl: exit 0\n").as_bytes());
        let run = update_with(&reply).unwrap();
        assert_eq!(run.answer, Ok(Updated::Current), "{before:?}");
        assert_eq!(run.worktree.as_deref(), want, "{before:?}");
    }
}

#[test]
fn update_without_an_answer_is_an_error() {
    let current = "factoryctl: update current\n";
    let rows: Vec<(&str, String, &str)> = vec![
        ("nothing", String::new(), "without an exit line"),
        ("no exit line", current.into(), "without an exit line"),
        (
            "only an exit line",
            "factoryctl: exit 0\n".into(),
            "gave no answer",
        ),
        (
            "exit 1 after an answer",
            format!("{current}factoryctl: exit 1\n"),
            "exit 1",
        ),
        (
            "killed after an answer",
            format!("{current}factoryctl: exit -1\n"),
            "exit -1",
        ),
        (
            "refused, then the exit line systemd adds",
            "factoryctl: refused no gh\\x1b token\nfactoryctl: exit 1\n".into(),
            "refused no gh\\x1b token",
        ),
        (
            "refused last",
            "factoryctl: refused no token\n".into(),
            "no token",
        ),
        (
            "output after it",
            format!("{current}more\nfactoryctl: exit 0\n"),
            "gave no answer",
        ),
        (
            "text after current",
            "factoryctl: update current x\nfactoryctl: exit 0\n".into(),
            "gave no answer",
        ),
        (
            "not a control line",
            "update current\nfactoryctl: exit 0\n".into(),
            "gave no answer",
        ),
        (
            "an unknown word",
            "factoryctl: update done\nfactoryctl: exit 0\n".into(),
            "gave no answer",
        ),
        (
            "no why",
            "factoryctl: update not-moved \nfactoryctl: exit 0\n".into(),
            "gave no answer",
        ),
        (
            "a raw control character",
            "factoryctl: update not-moved \x1b[31m\nfactoryctl: exit 0\n".into(),
            "gave no answer",
        ),
        (
            "a raw tab",
            "factoryctl: update not-moved a\tb\nfactoryctl: exit 0\n".into(),
            "gave no answer",
        ),
        (
            "a short id",
            format!("factoryctl: updated 1111111 {TO}\nfactoryctl: exit 0\n"),
            "gave no answer",
        ),
        (
            "an upper-case id",
            format!(
                "factoryctl: updated {} {TO}\nfactoryctl: exit 0\n",
                "A".repeat(40)
            ),
            "gave no answer",
        ),
        (
            "one id",
            format!("factoryctl: updated {FROM}\nfactoryctl: exit 0\n"),
            "gave no answer",
        ),
        (
            "three ids",
            format!("factoryctl: updated {FROM} {TO} {TO}\nfactoryctl: exit 0\n"),
            "gave no answer",
        ),
        (
            "moved to the same",
            format!("factoryctl: updated {FROM} {FROM}\nfactoryctl: exit 0\n"),
            "gave no answer",
        ),
    ];
    let mut bad = Vec::new();
    for (name, rest, has) in rows {
        let run = update_with(&ready(rest.as_bytes())).unwrap();
        match &run.answer {
            Err(e) if e.contains(has) && !e.chars().any(char::is_control) => {}
            other => bad.push(format!("{name}: {other:?}")),
        }
    }
    let run = update_with(&ready(
        b"factoryctl: update not-moved \xff\nfactoryctl: exit 0\n",
    ))
    .unwrap();
    if run.answer.is_ok() {
        bad.push(format!("not UTF-8: {run:?}"));
    }
    let run = update_with(b"factoryctl: update current\nfactoryctl: exit 0\n").unwrap();
    if run.answer.is_ok() {
        bad.push(format!("no first line: {run:?}"));
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A service that never answers: the limit ends it, and so does the driver's watch; both are
/// errors, with what the root step accepted kept. Nothing to connect to: not connected.
#[test]
fn update_ends_at_its_limit_and_on_the_watch() {
    assert_eq!(UPDATE_TIMEOUT, std::time::Duration::from_secs(600));
    let nonce = "0123456789abcdef0123456789abcdef";
    for (watch, has) in [
        (None, "no answer within"),
        (
            Some(Interrupt::Abort),
            "the driver ended the update (abort)",
        ),
        (
            Some(Interrupt::Signal),
            "the driver ended the update (signal)",
        ),
    ] {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("session-m39.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .write_all(
                    format!("factoryctl: accepted {nonce} no change\nfactoryctl: update current\n")
                        .as_bytes(),
                )
                .unwrap();
            let _ = rx.recv();
        });
        let w = move || watch;
        let started = std::time::Instant::now();
        let run = SocketStarter { path }
            .update_within(
                "m39",
                "03",
                &w,
                &fixed_now,
                std::time::Duration::from_millis(300),
            )
            .unwrap();
        tx.send(()).unwrap();
        handle.join().unwrap();
        assert!(run.accepted.is_some_and(|a| a.nonce == nonce));
        assert!(
            run.answer.as_ref().is_err_and(|e| e.contains(has)),
            "{:?}",
            run.answer
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
    let t = tempfile::tempdir().unwrap();
    let starter = SocketStarter {
        path: t.path().join("absent.sock"),
    };
    for (build, area) in [
        ("m39", "03"),
        ("m39 03", "03"),
        ("", "03"),
        ("m39", "0 3"),
        ("m39", ""),
    ] {
        let got = starter.update(build, area, &no_watch, &fixed_now);
        assert!(
            matches!(got, Err(StartError::NotConnected(_))),
            "{build:?} {area:?}: {got:?}"
        );
    }
}

/// A last line over a control line's limit is no answer and no reason, whatever it starts with: an
/// error that says so and quotes none of it. One of exactly the limit is read.
#[test]
fn update_answer_bounded() {
    let long = "longer than a control line";
    for (head, exit) in [
        ("factoryctl: update not-moved ", 0),
        ("factoryctl: refused ", 1),
    ] {
        for (bytes, whole) in [
            (MAX_CONTROL_LINE, true),
            (MAX_CONTROL_LINE + 1, false),
            (200_000, false),
        ] {
            // The line's `\n` counts.
            let why = "x".repeat(bytes - head.len() - 1);
            let reply = ready(format!("{head}{why}\nfactoryctl: exit {exit}\n").as_bytes());
            let answer = update_with(&reply).unwrap().answer;
            let ok = match &answer {
                Ok(Updated::NotMoved(w)) => whole && exit == 0 && *w == why,
                Err(e) if whole => exit == 1 && e.ends_with(&why),
                Err(e) => e.contains(long) && !e.contains("xxx"),
                Ok(_) => false,
            };
            let mut shown = format!("{answer:?}");
            shown.truncate(120);
            assert!(ok, "{head}, {bytes} bytes: {shown}");
        }
    }
}

/// A service that answered and closed before the request was written: its first line is read all
/// the same, so neither a refusal nor what the root step accepted is lost. Nothing read at all:
/// not connected.
#[test]
fn update_first_line_read_after_a_failed_write() {
    let nonce = "0123456789abcdef0123456789abcdef";
    let run = |reply: &str| {
        let (ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        theirs.write_all(reply.as_bytes()).unwrap();
        drop(theirs);
        SocketStarter {
            path: PathBuf::from("x.sock"),
        }
        .update_on(
            ours,
            "m39",
            "03",
            &no_watch,
            &fixed_now,
            std::time::Duration::from_secs(5),
        )
    };
    assert_eq!(
        run("factoryctl: refused groups: shared\nfactoryctl: exit -1\n"),
        Err(StartError::Refused("groups: shared".into()))
    );
    let got = run(&format!("factoryctl: accepted {nonce} no change\n")).unwrap();
    assert!(got.accepted.is_some_and(|a| a.nonce == nonce));
    assert!(got.answer.is_err(), "{:?}", got.answer);
    let got = run("");
    assert!(matches!(got, Err(StartError::NotConnected(_))), "{got:?}");
}

// ---- tokens and cost (0.3.0, #82): the last `result` line of the log ----

/// A recorded row's stream-json, as Claude Code 2.1.330 wrote it against the stand-in.
fn recorded(row: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/claude-api/evidence/2.1.330")
        .join(row)
        .join("stdout.jsonl");
    fs::read_to_string(path).unwrap()
}

/// `text` as a session log, the root step's line and a driver's note around it.
fn usage_in(text: &str) -> Option<factoryctl::state::Usage> {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("area-07-20261123T120000Z.jsonl");
    fs::write(
        &log,
        format!("factoryctl: ready\n{text}factoryctl-driver: a note\n"),
    )
    .unwrap();
    usage_of(&log)
}

fn usage(
    input: u64,
    output: u64,
    cache_read: u64,
    cache_written: u64,
    cost_usd: f64,
    models: &[&str],
) -> factoryctl::state::Usage {
    factoryctl::state::Usage {
        input,
        output,
        cache_read,
        cache_written,
        cost_usd,
        models: models.iter().map(|m| m.to_string()).collect(),
        more_models: 0,
    }
}

/// The recorded logs: a session that worked, one of two requests (the `result` sums them), one
/// the service refused (nothing used, a known zero), and sessions ended before any `result`
/// (unknown, never zero).
#[test]
fn usage_of_recorded_logs() {
    let sonnet = ["claude-sonnet-5-5"];
    for (row, want) in [
        ("ok", Some(usage(1, 2, 0, 0, 2.2e-05, &sonnet))),
        ("w1", Some(usage(1, 2, 0, 0, 2.2e-05, &sonnet))),
        ("after-ok", Some(usage(2, 4, 0, 0, 4.4e-05, &sonnet))),
        ("after-weekly", Some(usage(1, 2, 0, 0, 2.2e-05, &sonnet))),
        ("weekly", Some(usage(0, 0, 0, 0, 0.0, &[]))),
        ("500", Some(usage(0, 0, 0, 0, 0.0, &[]))),
        ("w4", None),
        ("w5", None),
        ("w7", None),
    ] {
        assert_eq!(usage_in(&recorded(row)), want, "row {row}");
    }
}

/// A made-up `result` line in 2.1.330's shape, with `fields` in place of its figures.
fn result_line(fields: &str) -> String {
    format!(
        "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"terminal_reason\":\"completed\",{fields}}}\n"
    )
}

const FIGURES: &str = r#""total_cost_usd":1.25,"usage":{"input_tokens":10,"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"output_tokens":40},"modelUsage":{"claude-sonnet-5-5":{"costUSD":1.0},"claude-haiku-5":{"costUSD":0.25}}"#;

/// Every way to unknown: no `result` line, a broken one, a figure missing, negative, fractional,
/// not a number or huge, a model's name that cannot be shown; and the last `result` line counts,
/// not an earlier one, while a broken line after it makes it unknown.
#[test]
fn usage_of_rows() {
    let good = usage(
        10,
        40,
        30,
        20,
        1.25,
        &["claude-haiku-5", "claude-sonnet-5-5"],
    );
    let with = |from: &str, to: &str| {
        let f = FIGURES.replacen(from, to, 1);
        assert_ne!(f, FIGURES, "{from} not in the figures");
        result_line(&f)
    };
    let many: Vec<String> = (0..21).map(|n| format!("\"m{n}\":{{}}")).collect();
    let rows: Vec<(&str, String, Option<factoryctl::state::Usage>)> = vec![
        ("the figures", result_line(FIGURES), Some(good.clone())),
        ("nothing at all", String::new(), None),
        ("no result line", format!("{INIT}\n{}", work(2)), None),
        (
            "a broken result line",
            "{\"type\":\"result\",\"usage\":\n".into(),
            None,
        ),
        (
            "a result that is not an object",
            "{\"type\":\"result\"} trailing\n".into(),
            None,
        ),
        (
            "an earlier result, then the last one",
            result_line(&FIGURES.replace("1.25", "9.5")) + &result_line(FIGURES),
            Some(good.clone()),
        ),
        (
            "the last result, then a broken line that may have been one",
            result_line(FIGURES) + "{\"type\":\"res\n",
            None,
        ),
        (
            "the last result, then lines of another kind",
            result_line(FIGURES) + &work(1),
            Some(good.clone()),
        ),
        ("no cost", with(r#""total_cost_usd":1.25,"#, ""), None),
        ("a negative cost", with("1.25", "-1.25"), None),
        ("a cost as text", with("1.25", "\"1.25\""), None),
        ("a cost above 10^6", with("1.25", "1000000.5"), None),
        (
            "a cost of exactly 10^6",
            with("1.25", "1000000"),
            Some(factoryctl::state::Usage {
                cost_usd: 1_000_000.0,
                ..good.clone()
            }),
        ),
        ("no usage", with(r#""usage":{"#, r#""usage_was":{"#), None),
        (
            "usage not an object",
            with(r#""usage":{"#, r#""usage":7,"x":{"#),
            None,
        ),
        ("no input count", with(r#""input_tokens":10,"#, ""), None),
        ("no output count", with(r#","output_tokens":40"#, ""), None),
        (
            "no cache read count",
            with(r#""cache_read_input_tokens":30,"#, ""),
            None,
        ),
        (
            "no cache written count",
            with(r#""cache_creation_input_tokens":20,"#, ""),
            None,
        ),
        ("a negative count", with(":10,", ":-10,"), None),
        ("a fractional count", with(":10,", ":10.5,"), None),
        ("a count as text", with(":10,", ":\"10\","), None),
        ("a count above 10^12", with(":10,", ":1000000000001,"), None),
        (
            "a count of exactly 10^12",
            with(":10,", ":1000000000000,"),
            Some(factoryctl::state::Usage {
                input: 1_000_000_000_000,
                ..good.clone()
            }),
        ),
        (
            "no modelUsage",
            with(r#""modelUsage":"#, r#""model_usage_was":"#),
            None,
        ),
        (
            "modelUsage not an object",
            with(
                r#""modelUsage":{"claude-sonnet-5-5":{"costUSD":1.0},"claude-haiku-5":{"costUSD":0.25}}"#,
                r#""modelUsage":["claude-sonnet-5-5"]"#,
            ),
            None,
        ),
        (
            "a model's name with a control character",
            with("claude-haiku-5", "claude\\u001bhaiku"),
            None,
        ),
        (
            "a model's name with a space",
            with("claude-haiku-5", "claude haiku"),
            None,
        ),
        (
            "a model's name of 101 characters",
            with("claude-haiku-5", &"m".repeat(101)),
            None,
        ),
        (
            "21 models",
            with(
                r#""claude-sonnet-5-5":{"costUSD":1.0},"claude-haiku-5":{"costUSD":0.25}"#,
                &many.join(","),
            ),
            None,
        ),
        (
            "no model (nothing was asked)",
            with(
                r#""claude-sonnet-5-5":{"costUSD":1.0},"claude-haiku-5":{"costUSD":0.25}"#,
                "",
            ),
            Some(factoryctl::state::Usage {
                models: Vec::new(),
                ..good.clone()
            }),
        ),
    ];
    for (name, text, want) in rows {
        assert_eq!(usage_in(&text), want, "row {name}: {text}");
    }
    // A log that cannot be read, and one that is not there.
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(usage_of(dir.path()), None);
    assert_eq!(usage_of(&dir.path().join("missing.jsonl")), None);
    // A line longer than the longest line read: unknown.
    let long = result_line(&format!(
        "{FIGURES},\"result\":\"{}\"",
        "x".repeat(1024 * 1024)
    ));
    assert_eq!(usage_in(&long), None);
}

// ---- the root step's `unjournaled` line (0.3.0, #94) ----

const UNJOURNALED: &[u8] = b"factoryctl: unjournaled no journal socket\n";

/// Directly before the root step's first line, `unjournaled <why>` is the root step's own: kept
/// beside a decision that stands (`ready`, `accepted`), and folded into a refusal's reason, which
/// says it. It is not written to the log: the driver notes it.
#[test]
fn unjournaled_before_the_first_line_is_the_root_steps() {
    let (run, log) = session_with(&[UNJOURNALED, &ready(b"out\nfactoryctl: exit 0\n")].concat());
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(run.unjournaled.as_deref(), Some("no journal socket"));
    assert_eq!(log, b"factoryctl: ready\nout\n");

    let nonce = "0123456789abcdef0123456789abcdef";
    let accepted = format!("factoryctl: accepted {nonce} ~/.gitconfig (changed)\n");
    let (run, _) =
        session_with(&[UNJOURNALED, accepted.as_bytes(), b"factoryctl: exit 0\n"].concat());
    assert_eq!(run.unjournaled.as_deref(), Some("no journal socket"));
    assert_eq!(run.accepted.unwrap().nonce, nonce);

    let (run, _) = session_with(&[UNJOURNALED, b"factoryctl: refused no baseline\n"].concat());
    assert_eq!(
        run.reply,
        SessionReply::Refused(
            "no baseline (this decision was not written to factoryctl's journal: no journal \
             socket)"
                .into()
        )
    );
    assert_eq!(run.unjournaled, None);
    // The journal's own refusal says why already.
    let (run, _) = session_with(
        &[
            UNJOURNALED,
            b"factoryctl: refused journal: not written: no journal socket\n",
        ]
        .concat(),
    );
    assert_eq!(
        run.reply,
        SessionReply::Refused("journal: not written: no journal socket".into())
    );
    assert_eq!(refusal_word("journal: x"), Some("journal"));
}

/// Anywhere else `unjournaled` is the session's own text (ruling F20): never believed. After the
/// first line it is output; twice, alone, empty or holding a raw control it is not the root
/// step's, and the reply is a failed session.
#[test]
fn unjournaled_anywhere_else_is_not_believed() {
    let (run, log) = session_with(&ready(
        b"factoryctl: unjournaled forged\nfactoryctl: exit 0\n",
    ));
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(run.unjournaled, None);
    assert_eq!(log, b"factoryctl: ready\nfactoryctl: unjournaled forged\n");

    let (run, _) = session_with(&ready(b"factoryctl: unjournaled forged\n"));
    assert_eq!(run.reply, SessionReply::Closed);
    assert_eq!(run.unjournaled, None);

    for reply in [
        &[UNJOURNALED, UNJOURNALED, READY, b"factoryctl: exit 0\n"].concat()[..],
        UNJOURNALED,
        &[
            b"factoryctl: unjournaled \n",
            READY,
            b"factoryctl: exit 0\n",
        ]
        .concat(),
        &[
            b"factoryctl: unjournaled a\tb\n",
            READY,
            b"factoryctl: exit 0\n",
        ]
        .concat(),
        &[
            b"factoryctl: unjournaled a\x1bb\n",
            READY,
            b"factoryctl: exit 0\n",
        ]
        .concat(),
        &[b"factoryctl: unjournaled\n", READY, b"factoryctl: exit 0\n"].concat(),
    ] {
        let (run, _) = session_with(reply);
        assert_eq!(run.reply, SessionReply::Closed, "{reply:?}");
        assert_eq!(run.accepted, None, "{reply:?}");
    }
}

/// The update and doctor readers read it as the session's does (ruling F20).
#[test]
fn unjournaled_in_update_and_doctor_replies() {
    let run = update_with(
        &[
            UNJOURNALED,
            READY,
            b"factoryctl: update current\nfactoryctl: exit 0\n",
        ]
        .concat(),
    )
    .unwrap();
    assert_eq!(run.answer, Ok(Updated::Current));
    assert_eq!(run.unjournaled.as_deref(), Some("no journal socket"));
    // After the first line: not believed, and not an answer either.
    let run = update_with(&ready(
        b"factoryctl: unjournaled forged\nfactoryctl: update current\nfactoryctl: exit 0\n",
    ))
    .unwrap();
    assert_eq!(run.unjournaled, None);
    assert_eq!(run.answer, Ok(Updated::Current));
    // A refusal says it.
    match update_with(&[UNJOURNALED, b"factoryctl: refused groups: shared\n"].concat()) {
        Err(StartError::Refused(why)) => assert_eq!(
            why,
            "groups: shared (this decision was not written to factoryctl's journal: no journal \
             socket)"
        ),
        other => panic!("{other:?}"),
    }

    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(
        t.path(),
        &[UNJOURNALED, READY, b"ok claude login\nfactoryctl: exit 0\n"].concat(),
    );
    let (lines, note) = SocketStarter { path }.doctor_noted("m39");
    handle.join().unwrap();
    assert_eq!(lines, Ok((vec!["ok claude login".to_string()], 0)));
    assert_eq!(note.as_deref(), Some("no journal socket"));

    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(
        t.path(),
        &[UNJOURNALED, READY, b"ok\nfactoryctl: exit 0\n"].concat(),
    );
    let run = SocketStarter { path }.doctor_watched("m39", &no_watch, &fixed_now);
    handle.join().unwrap();
    assert_eq!(run.result, Ok((vec!["ok".to_string()], 0)));
    assert_eq!(run.unjournaled.as_deref(), Some("no journal socket"));

    let t = tempfile::tempdir().unwrap();
    let (path, handle) = serve(
        t.path(),
        &[UNJOURNALED, b"factoryctl: refused not yours\n"].concat(),
    );
    let (got, note) = SocketStarter { path }.doctor_noted("m39");
    handle.join().unwrap();
    assert_eq!(
        got.unwrap_err(),
        format!(
            "{DOCTOR_REFUSED}not yours (this decision was not written to factoryctl's journal: \
             no journal socket)"
        )
    );
    assert_eq!(note, None);
}
