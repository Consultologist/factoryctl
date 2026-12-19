mod common;

use common::fixture_build_declared;
use factoryctl::init::accounts::{Account, AccountSystem, init_accounts};
use factoryctl::init::install::Confirm;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Fake {
    group: bool,
    /// The groups a new account is found in after `add_user` (adduser-style extras).
    new_groups: Vec<String>,
    users: RefCell<BTreeMap<String, Account>>,
    lingering: RefCell<BTreeMap<String, bool>>,
    denied: RefCell<BTreeMap<(String, String), bool>>,
    calls: RefCell<Vec<String>>,
}

impl Fake {
    fn account(home: &str, locked: bool, groups: &[&str]) -> Account {
        Account {
            home: PathBuf::from(home),
            password_locked: locked,
            groups: groups.iter().map(|g| g.to_string()).collect(),
        }
    }
    fn with(self, name: &str, a: Account) -> Fake {
        self.users.borrow_mut().insert(name.to_string(), a);
        self
    }
    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
    fn log(&self, c: String) {
        self.calls.borrow_mut().push(c);
    }
    /// Everything in place, as the second run finds it.
    fn done() -> Fake {
        let f = Fake {
            group: true,
            ..Fake::default()
        }
        .with(
            "builder",
            Fake::account("/home/builder", true, &["builder"]),
        )
        .with(
            "driver",
            Fake::account("/home/driver", true, &["driver", "factoryctl-drivers"]),
        );
        f.lingering.borrow_mut().insert("driver".into(), true);
        for file in ["/etc/cron.deny", "/etc/at.deny"] {
            f.denied
                .borrow_mut()
                .insert((file.into(), "builder".into()), true);
        }
        f
    }
}

/// Only the calls that change something are logged.
impl AccountSystem for Fake {
    fn group_exists(&self, _: &str) -> Result<bool, String> {
        Ok(self.group)
    }
    fn add_group(&self, g: &str) -> Result<(), String> {
        self.log(format!("add_group {g}"));
        Ok(())
    }
    fn user(&self, u: &str) -> Result<Option<Account>, String> {
        Ok(self.users.borrow().get(u).cloned())
    }
    fn add_user(&self, u: &str, home: &Path) -> Result<(), String> {
        self.log(format!("add_user {u} {}", home.display()));
        let mut groups = vec![u.to_string()];
        groups.extend(self.new_groups.iter().cloned());
        self.users.borrow_mut().insert(
            u.to_string(),
            Account {
                home: home.to_path_buf(),
                password_locked: false,
                groups,
            },
        );
        Ok(())
    }
    fn lock_password(&self, u: &str) -> Result<(), String> {
        self.log(format!("lock_password {u}"));
        Ok(())
    }
    fn add_to_group(&self, u: &str, g: &str) -> Result<(), String> {
        self.log(format!("add_to_group {u} {g}"));
        Ok(())
    }
    fn lingering(&self, u: &str) -> Result<bool, String> {
        Ok(*self.lingering.borrow().get(u).unwrap_or(&false))
    }
    fn set_lingering(&self, u: &str, on: bool) -> Result<(), String> {
        self.log(format!("set_lingering {u} {on}"));
        Ok(())
    }
    fn denied(&self, f: &Path, u: &str) -> Result<Option<bool>, String> {
        Ok(self
            .denied
            .borrow()
            .get(&(f.display().to_string(), u.to_string()))
            .copied())
    }
    fn deny(&self, f: &Path, u: &str) -> Result<(), String> {
        self.log(format!("deny {} {u}", f.display()));
        Ok(())
    }
}

fn run(sys: &Fake, answers: Option<&str>) -> (Result<(), String>, String) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = fixture_build_declared(tmp.path());
    let mut out = Vec::new();
    let r = match answers {
        Some(a) => {
            let mut cur = Cursor::new(a.as_bytes().to_vec());
            init_accounts(sys, &cfg, &[], &mut Confirm::Ask(&mut cur), &mut out)
        }
        None => init_accounts(sys, &cfg, &[], &mut Confirm::NoTerminal, &mut out),
    };
    (r, String::from_utf8(out).unwrap())
}

#[test]
fn fresh_server_makes_everything() {
    let f = Fake::default();
    let (r, out) = run(&f, None);
    r.unwrap();
    assert_eq!(
        f.calls(),
        [
            "add_group factoryctl-drivers",
            "add_user builder /home/builder",
            "add_user driver /home/driver",
            "lock_password builder",
            "lock_password driver",
            "add_to_group driver factoryctl-drivers",
            "set_lingering driver true",
            "deny /etc/cron.deny builder",
        ]
    );
    for want in [
        "the group factoryctl-drivers",
        "the account builder",
        "the account driver",
        "driver's lingering on",
        "/etc/cron.deny",
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
}

#[test]
fn fresh_server_with_a_terminal_asks_nothing() {
    let f = Fake::default();
    let (r, out) = run(&f, Some(""));
    r.unwrap();
    assert!(!out.contains("[y/N]"), "{out}");
    assert_eq!(f.calls().len(), 8);
}

#[test]
fn second_run_changes_nothing() {
    let f = Fake::done();
    let (r, out) = run(&f, None);
    r.unwrap();
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    assert!(
        out.contains("The accounts are as the config declares: nothing to change."),
        "{out}"
    );
}

#[test]
fn builder_lingering_is_turned_off_when_on() {
    let f = Fake::done();
    f.lingering.borrow_mut().insert("builder".into(), true);
    let (r, _) = run(&f, Some("y\n"));
    r.unwrap();
    assert_eq!(f.calls(), ["set_lingering builder false"]);
}

fn driver_unlocked() -> Fake {
    let f = Fake::done();
    f.users.borrow_mut().insert(
        "driver".into(),
        Fake::account("/home/driver", false, &["driver"]),
    );
    f
}

#[test]
fn existing_account_changes_ask() {
    let f = driver_unlocked();
    let (r, out) = run(&f, Some("y\n"));
    r.unwrap();
    assert!(out.contains("lock driver's password"), "{out}");
    assert!(out.contains("add driver to factoryctl-drivers"), "{out}");
    assert!(out.contains("[y/N]"), "{out}");
    assert_eq!(
        f.calls(),
        [
            "lock_password driver",
            "add_to_group driver factoryctl-drivers"
        ]
    );
}

#[test]
fn declined_changes_nothing() {
    let f = driver_unlocked();
    let (r, _) = run(&f, Some("n\n"));
    assert_eq!(r.unwrap_err(), "nothing was changed");
    assert!(f.calls().is_empty());
}

#[test]
fn no_terminal_refuses_naming_both_changes() {
    let f = driver_unlocked();
    let (r, _) = run(&f, None);
    let e = r.unwrap_err();
    assert!(e.contains("lock driver's password"), "{e}");
    assert!(e.contains("add driver to factoryctl-drivers"), "{e}");
    assert!(e.contains("run it at a terminal"), "{e}");
    assert!(f.calls().is_empty());
}

#[test]
fn other_home_stops() {
    let f = Fake::done().with("builder", Fake::account("/srv/builder", true, &["builder"]));
    let (r, _) = run(&f, Some("y\n"));
    let e = r.unwrap_err();
    assert!(
        e.contains("/srv/builder") && e.contains("/home/builder"),
        "{e}"
    );
    assert!(f.calls().is_empty());
}

#[test]
fn shared_group_stops() {
    let f = Fake::done().with(
        "builder",
        Fake::account("/home/builder", true, &["builder", "staff"]),
    );
    f.users.borrow_mut().insert(
        "driver".into(),
        Fake::account(
            "/home/driver",
            true,
            &["driver", "staff", "factoryctl-drivers"],
        ),
    );
    let (r, _) = run(&f, Some("y\n"));
    let e = r.unwrap_err();
    assert!(e.contains("staff"), "{e}");
    assert!(e.contains("remove one of them from it"), "{e}");
    assert!(f.calls().is_empty());
}

#[test]
fn builder_in_the_drivers_group_stops() {
    let f = Fake::done().with(
        "builder",
        Fake::account("/home/builder", true, &["builder", "factoryctl-drivers"]),
    );
    let (r, _) = run(&f, Some("y\n"));
    assert!(r.unwrap_err().contains("factoryctl-drivers"));
    assert!(f.calls().is_empty());
}

fn deny_file(f: &Fake, file: &str, has_builder: bool) {
    f.denied
        .borrow_mut()
        .insert((file.into(), "builder".into()), has_builder);
}

#[test]
fn at_is_left_alone_when_neither_file_exists() {
    let f = Fake::done();
    f.denied.borrow_mut().clear();
    deny_file(&f, "/etc/cron.deny", true);
    let (r, out) = run(&f, None);
    r.unwrap();
    assert!(f.calls().is_empty(), "{:?}", f.calls());
    assert!(out.contains("nothing to change"), "{out}");
}

#[test]
fn at_deny_that_exists_gets_the_builder() {
    let f = Fake::done();
    deny_file(&f, "/etc/at.deny", false);
    let (r, _) = run(&f, Some("y\n"));
    r.unwrap();
    assert_eq!(f.calls(), ["deny /etc/at.deny builder"]);
}

#[test]
fn allow_file_listing_the_builder_stops_before_any_change() {
    for (allow, tool) in [("/etc/cron.allow", "cron"), ("/etc/at.allow", "at")] {
        let f = Fake::default();
        deny_file(&f, allow, true);
        let (r, _) = run(&f, None);
        let e = r.unwrap_err();
        assert!(
            e.contains(allow) && e.contains("remove the line `builder`"),
            "{tool}: {e}"
        );
        assert!(f.calls().is_empty(), "{:?}", f.calls());
    }
}

#[test]
fn allow_file_without_the_builder_needs_nothing_for_that_tool() {
    let f = Fake::done();
    f.denied.borrow_mut().clear();
    deny_file(&f, "/etc/cron.allow", false);
    deny_file(&f, "/etc/at.allow", false);
    let (r, _) = run(&f, None);
    r.unwrap();
    assert!(f.calls().is_empty(), "{:?}", f.calls());
}

#[test]
fn accounts_made_into_a_shared_group_stop_naming_it_and_what_was_done() {
    let f = Fake {
        new_groups: vec!["users".into()],
        ..Fake::default()
    };
    let (r, out) = run(&f, None);
    let e = r.unwrap_err();
    assert!(
        e.contains("users") && e.contains("After making the accounts"),
        "{e}"
    );
    assert!(
        e.contains("made the account builder") && e.contains("The rest was not done"),
        "{e}"
    );
    assert!(out.contains("Did: made the account driver."), "{out}");
    assert!(
        !f.calls().iter().any(|c| c.starts_with("lock_password")),
        "{:?}",
        f.calls()
    );
}

#[test]
fn closing_line_does_not_claim_group_membership_unchanged() {
    let f = Fake::default();
    let (r, out) = run(&f, None);
    r.unwrap();
    assert!(!out.contains("any group membership"), "{out}");
    assert!(out.contains("no user was removed from a group"), "{out}");
}

#[test]
fn refuses_without_root() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .args(["init", "accounts", "m39"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("sudo"), "{err}");
    assert!(err.contains("the accounts"), "{err}");
}

/// R1: a line added to a deny file that exists asks, even for a build account just made. The one
/// question comes before any change: `n` makes nothing, not even the accounts.
#[test]
fn fresh_server_with_an_existing_deny_file_asks_once() {
    for file in ["/etc/cron.deny", "/etc/at.deny"] {
        let f = Fake::default();
        deny_file(&f, file, false);
        let (r, out) = run(&f, Some("y\n"));
        r.unwrap();
        assert_eq!(out.matches("[y/N]").count(), 1, "{file}: {out}");
        assert!(out.contains(&format!("deny builder in {file}")), "{out}");
        let calls = f.calls();
        assert_eq!(
            calls.first().map(String::as_str),
            Some("add_group factoryctl-drivers")
        );
        assert!(calls.contains(&format!("deny {file} builder")), "{calls:?}");

        let f = Fake::default();
        deny_file(&f, file, false);
        let (r, _) = run(&f, Some("n\n"));
        assert_eq!(r.unwrap_err(), "nothing was changed");
        assert!(f.calls().is_empty(), "{file}: {:?}", f.calls());

        let f = Fake::default();
        deny_file(&f, file, false);
        let (r, _) = run(&f, None);
        let e = r.unwrap_err();
        assert!(e.contains(&format!("deny builder in {file}")), "{e}");
        assert!(e.contains("run it at a terminal"), "{e}");
        assert!(f.calls().is_empty(), "{file}: {:?}", f.calls());
    }
}

/// A driver user that already existed gets the group only in what it starts afterwards: the
/// step to take is printed. A driver just made gets no such note.
#[test]
fn join_of_an_existing_driver_says_to_restart_its_user_manager() {
    let f = driver_unlocked();
    let (r, out) = run(&f, Some("y\n"));
    r.unwrap();
    for want in [
        "driver's running processes, its user manager included, are not in factoryctl-drivers",
        "log driver out of every session and in again",
        "sudo systemctl restart user@$(id -u driver).service",
    ] {
        assert!(out.contains(want), "{want}: {out}");
    }
    let f = Fake::default();
    let (r, out) = run(&f, None);
    r.unwrap();
    assert!(!out.contains("user manager"), "{out}");
}

/// E3: `check_pair` across every config (read when several builds return): an account that is
/// a driver user in one config and the build user in another, or a build user shared by two,
/// is refused before anything changes; distinct accounts and a shared driver user are not.
#[test]
fn accounts_across_configs() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = fixture_build_declared(tmp.path());
    let other = |build: &str, driver: &str| {
        let mut c = cfg.clone();
        c.name = "par".into();
        c.build_user = build.into();
        c.driver_user = driver.into();
        c
    };
    let rows = [
        ("distinct accounts", other("builder2", "driver2"), None),
        ("a shared driver user", other("builder2", "driver"), None),
        (
            "this driver is par's build user",
            other("driver", "driver2"),
            Some("accounts.driver.user of m39 is accounts.build.user of par"),
        ),
        (
            "this build user is par's driver user",
            other("builder2", "builder"),
            Some("accounts.build.user of m39 is accounts.driver.user of par"),
        ),
        (
            "a shared build user",
            other("builder", "driver2"),
            Some("accounts.build.user of m39 is accounts.build.user of par"),
        ),
    ];
    for (name, o, want) in rows {
        let f = Fake::done();
        let mut out = Vec::new();
        let r = init_accounts(&f, &cfg, &[o], &mut Confirm::NoTerminal, &mut out);
        match (r, want) {
            (Ok(()), None) => {}
            (Err(e), Some(w)) => {
                assert!(
                    e.contains(w) && e.contains("Nothing was changed"),
                    "{name}: {e}"
                );
                assert!(f.calls().is_empty(), "{name}: {:?}", f.calls());
            }
            (r, _) => panic!("{name}: got {r:?}"),
        }
    }
}
