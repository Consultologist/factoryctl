#!/bin/bash
# Runs inside a fresh ubuntu:26.04 container, as root: check.sh <deb> main|rmfail, or
# check.sh <deb> upgrade <0.1.0-deb>, or check.sh <deb> upgrade-0.2.0 <0.2.0-deb>,
# or check.sh <deb> upgrade-0.2.1 <0.2.1-deb>, or check.sh <deb> upgrade-0.2.2 <0.2.2-deb>,
# or check.sh <deb> upgrade-0.3.0 <0.3.0-deb>, or check.sh <deb> upgrade-0.4.0 <0.4.0-deb>
# Prints "PASS <row>" or "FAIL <row>: <why>"; exits 1 if any row failed.
set -u
deb=$(readlink -f "$1")
mode=${2:-main}
src=$(cd "$(dirname "$0")/../.." && pwd)
export DEBIAN_FRONTEND=noninteractive
fails=0
# The version the upgrade rows expect the new package to be.
newv=0.5.0
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1: $2"; fails=$((fails + 1)); }
# row <name> <why-on-failure> <command...>
row() { local n=$1 w=$2; shift 2; if "$@" >/dev/null 2>&1; then pass "$n"; else fail "$n" "$w"; fi; }
mode_of() { stat -c '%a %U:%G' "$1" 2>/dev/null; }
has() { grep -qF -- "$2" <<<"$1"; }

# The image drops man pages and docs from packages; the rows need them.
rm -f /etc/dpkg/dpkg.cfg.d/excludes /etc/dpkg/dpkg.cfg.d/docker-*
# Twice, a minute apart: one try failed on 2026-12-15 (probably a mirror mid-update; apt's output
# was hidden then, so that is to verify). A failure now shows apt's last lines.
tools() {
    apt-get update -qq 2>&1 \
        && apt-get install -y -qq gh git openssh-client procps systemd debconf lintian man-db 2>&1
}
if ! tout=$(tools) && ! { sleep 60; tout=$(tools); }; then
    printf '%s\n' "$tout" | tail -n 20
    fail setup "apt-get could not install the tools"
    exit 1
fi
# The minimised image diverts man to a stub; the real man-db binary is wanted.
if [ -n "$(dpkg-divert --list /usr/bin/man)" ]; then rm -f /usr/bin/man; dpkg-divert --quiet --remove --rename /usr/bin/man; fi

install_apt() { apt-get install -y "$deb"; }
install_dpkg() { dpkg -i "$deb"; }
install_with() { "install_$1"; }

# Back to a state with the package purged, no files, no group, no fake process.
reset() {
    pkill -x factoryctl 2>/dev/null
    [ -e /usr/bin/pgrep.off ] && mv /usr/bin/pgrep.off /usr/bin/pgrep
    dpkg -P factoryctl >/dev/null 2>&1
    rm -rf /etc/factoryctl /var/lib/factoryctl /run/factoryctl-drivers
    getent group factoryctl-drivers >/dev/null && groupdel factoryctl-drivers
    return 0
}
state() {
    mkdir -p /etc/factoryctl/builds /var/lib/factoryctl/x /etc/factoryctl/claude-code/x
    echo 'k = 1' >/etc/factoryctl/builds/x.toml
    echo '{}' >/etc/factoryctl/claude-code/x/managed-settings.json
    echo b >/var/lib/factoryctl/x/b
    id tester >/dev/null 2>&1 || useradd -M tester
    usermod -aG factoryctl-drivers tester
}

if [ "$mode" = rmfail ]; then
    # /var/lib/factoryctl/x is a mount point here, so removing it fails with EBUSY.
    for m in apt dpkg; do
        out=$(install_with $m 2>&1) || { fail "purge_rm_failure_keeps_group_$m" "install failed"; continue; }
        state
        echo 'factoryctl factoryctl/purge-data boolean true' | debconf-set-selections
        out=$(dpkg -P factoryctl 2>&1)
        if getent group factoryctl-drivers >/dev/null && has "$out" "kept the group" \
            && has "$out" "could not remove all"; then
            pass "purge_rm_failure_keeps_group_$m"
        else
            fail "purge_rm_failure_keeps_group_$m" "group or message missing: $out"
        fi
        reset
        mkdir -p /var/lib/factoryctl/x
    done
    echo "rows failed: $fails"
    [ "$fails" -eq 0 ]
    exit
fi

if [ "$mode" = upgrade ] || [ "$mode" = upgrade-0.2.0 ] || [ "$mode" = upgrade-0.2.1 ] \
    || [ "$mode" = upgrade-0.2.2 ] || [ "$mode" = upgrade-0.3.0 ] || [ "$mode" = upgrade-0.4.0 ]; then
    # check.sh <deb> upgrade <0.1.0-deb>, check.sh <deb> upgrade-0.2.0 <0.2.0-deb>,
    # check.sh <deb> upgrade-0.2.1 <0.2.1-deb>, check.sh <deb> upgrade-0.2.2 <0.2.2-deb>,
    # check.sh <deb> upgrade-0.3.0 <0.3.0-deb> and check.sh <deb> upgrade-0.4.0 <0.4.0-deb>
    # (all six modes run this block): the new preinst
    # refuses an upgrade while a factoryctl driver or session runs. The fake driver is 0.1.0's own binary, blocked reading its config
    # (a FIFO); the other fakes are a copied bash running a script named after their first
    # argument, started from a /usr/bin/factoryctl that is then put back, so their executable
    # shows as "(deleted)".
    old=$(readlink -f "$3")
    oldver=$(dpkg-deb -f "$old" Version)
    newver=$(dpkg-deb -f "$deb" Version)
    # The version, the status and the installed binary's hash (the hash tells two builds of
    # one version apart, as when this branch's version was still 0.1.0).
    binsum() { dpkg-deb --fsys-tarfile "$1" | tar -xO ./usr/bin/factoryctl | sha256sum | cut -c1-64; }
    want_old="$oldver ii  $(binsum "$old")"
    want_new="$newver ii  $(binsum "$deb")"
    [ "$want_old" != "$want_new" ] || { fail setup "the two packages hold the same binary"; exit 1; }
    installed() {
        echo "$(dpkg-query -W -f '${Version} ${db:Status-Abbrev}' factoryctl 2>/dev/null) $(sha256sum </usr/bin/factoryctl 2>/dev/null | cut -c1-64)"
    }
    fifo=/etc/factoryctl/builds/t.toml
    fake_pid=
    stop_fake() {
        [ -n "$fake_pid" ] && kill -9 "$fake_pid" 2>/dev/null && wait "$fake_pid" 2>/dev/null
        fake_pid=
        pkill -9 -x factoryctl 2>/dev/null
        rm -f "$fifo"
        return 0
    }
    # The 0.1.0 driver, blocked opening the build's config.
    fake_run() {
        mkdir -p /etc/factoryctl/builds && rm -f "$fifo" && mkfifo "$fifo"
        /usr/bin/factoryctl "$@" </dev/null >/dev/null 2>&1 &
        fake_pid=$!
        sleep 1
    }
    # A process whose executable was /usr/bin/factoryctl, with the given arguments: a copied
    # bash running a script named after the first one, the real binary then put back.
    fake_copy() {
        mkdir -p /tmp/fk && printf 'while :; do sleep 1; done\n' >"/tmp/fk/$1"
        ln -f /usr/bin/factoryctl /usr/bin/factoryctl.keep
        cp /usr/bin/bash /usr/bin/factoryctl.fake && mv -f /usr/bin/factoryctl.fake /usr/bin/factoryctl
        (cd /tmp/fk && exec /usr/bin/factoryctl "$@") </dev/null >/dev/null 2>&1 &
        fake_pid=$!
        sleep 1
        mv -f /usr/bin/factoryctl.keep /usr/bin/factoryctl
    }
    # Exits 0 when the upgrade was refused, naming the process as "factoryctl <sub>, build <b>"
    # with the advice for <b> (or <build> when <b> is ?), with no control byte but newline and
    # tab in the output, and 0.1.0 is installed unchanged. refused_naming <pid> <sub> <b>
    refused_naming() {
        local pid=$1 sub=$2 b=$3 adv out msg rc=0
        adv=$b; [ "$b" = '?' ] && adv='<build>'
        out=$(apt-get install -y --reinstall "$deb" 2>&1) || rc=$?
        [ "$rc" -ne 0 ] || { echo "the upgrade worked: $out"; return 1; }
        [ "$(installed)" = "$want_old" ] || { echo "installed: $(installed)"; return 1; }
        dpkg --verify factoryctl || { echo "0.1.0's files changed"; return 1; }
        # The preinst's lines; apt runs dpkg on a terminal, which ends each line with \r\n.
        msg=$(sed -n '/factoryctl: a build is running/,/^dpkg/p' <<<"$out")
        [ -n "$msg" ] || { echo "no message: $out"; return 1; }
        if tr -d '\n\t\r' <<<"$msg" | LC_ALL=C grep -q '[[:cntrl:]]'; then
            echo "a control byte in the message: $(printf '%s' "$msg" | od -c | head -40)"; return 1
        fi
        if has "$out" "owned" || has "$out" "abort x"; then echo "a piece of the argument was printed: $out"; return 1; fi
        if has "$out" "a build is running" && has "$out" "process $pid, user root: factoryctl $sub, build $b" \
            && has "$out" "factoryctl stop abort $adv" \
            && has "$out" "systemctl --user stop factoryctl-driver@$adv"; then return 0; fi
        echo "message: $out"
        return 1
    }
    # upgrade_case <name> <fake: run|copy> <sub> <build shown> [args...]
    upgrade_case() {
        local n=$1 kind=$2 sub=$3 b=$4 why; shift 4
        if [ "$kind" = run ]; then fake_run "$@"; else fake_copy "$@"; fi
        if ! kill -0 "$fake_pid" 2>/dev/null; then fail "$n" "the fake process is not running"
        elif why=$(refused_naming "$fake_pid" "$sub" "$b"); then pass "$n"
        else fail "$n" "$why"; fi
        stop_fake
    }

    oldlabel=0.1.0; [ "$mode" = upgrade-0.2.0 ] && oldlabel=0.2.0; [ "$mode" = upgrade-0.2.1 ] && oldlabel=0.2.1
    [ "$mode" = upgrade-0.2.2 ] && oldlabel=0.2.2
    [ "$mode" = upgrade-0.3.0 ] && oldlabel=0.3.0
    [ "$mode" = upgrade-0.4.0 ] && oldlabel=0.4.0
    if out=$(apt-get install -y "$old" 2>&1) && [ "$(installed)" = "$want_old" ]; then pass "installs_$oldlabel"
    else fail "installs_$oldlabel" "$out"; exit 1; fi
    if [ "$mode" = upgrade-0.2.0 ]; then
        # The 0.2.0 driver (blocked reading its config) stops the upgrade to the new version.
        upgrade_case refuses_upgrade_while_driver_runs run run t run foreground t
        # upgrade_from_0_2_0: a 0.2.0 server's files come through unchanged (contents, owners,
        # modes), the baseline still format 2 (the owner accepts the config once, afterwards).
        reset
        if ! out=$(apt-get install -y "$old" 2>&1) || [ "$(installed)" != "$want_old" ]; then
            fail upgrade_from_0_2_0 "0.2.0 did not install: $out"
        else
            mkdir -p /etc/factoryctl/credentials/u /var/lib/factoryctl/u /etc/factoryctl/claude-code/u
            printf 'format = 2\n# a 0.2.0 build config\n' >/etc/factoryctl/builds/u.toml
            chown root:factoryctl-drivers /etc/factoryctl/credentials/u && chmod 0710 /etc/factoryctl/credentials/u
            printf 'not-a-real-token\n' >/etc/factoryctl/credentials/u/claude-token
            chmod 0600 /etc/factoryctl/credentials/u/claude-token
            printf '{"format":2,"fingerprint":"x","nonce":"00"}\n' >/var/lib/factoryctl/u/baseline.json
            printf '{"hooks":{},"model":"build-own"}\n' >/etc/factoryctl/claude-code/u/managed-settings.json
            files="/etc/factoryctl/builds/u.toml /etc/factoryctl/credentials/u/claude-token
                /var/lib/factoryctl/u/baseline.json /etc/factoryctl/claude-code/u/managed-settings.json"
            dirs="/etc/factoryctl /etc/factoryctl/builds /etc/factoryctl/credentials
                /etc/factoryctl/credentials/u /var/lib/factoryctl /var/lib/factoryctl/u
                /etc/factoryctl/claude-code /etc/factoryctl/claude-code/u"
            snap() {
                # shellcheck disable=SC2086
                { sha256sum $files; for f in $files $dirs; do echo "$f $(mode_of "$f")"; done; } 2>&1
            }
            before=$(snap)
            out=$(apt-get install -y "$deb" 2>&1); rc=$?
            after=$(snap)
            if [ $rc -ne 0 ] || [ "$(installed)" != "$want_new" ]; then
                fail upgrade_from_0_2_0 "the upgrade failed (status $rc, installed $(installed)): $out"
            elif [ "${newver%%-*}" != "$newv" ] || ! has "$(factoryctl version 2>&1)" "factoryctl $newv "; then
                fail upgrade_from_0_2_0 "version $newver, '$(factoryctl version 2>&1)'"
            elif [ "$before" != "$after" ]; then
                fail upgrade_from_0_2_0 "changed: $before / $after"
            else pass upgrade_from_0_2_0; fi
        fi
        reset
        echo "rows failed: $fails"
        [ "$fails" -eq 0 ]
        exit
    fi
    if [ "$mode" = upgrade-0.2.1 ]; then
        # The 0.2.1 driver (blocked reading its config) stops the upgrade to the new version.
        upgrade_case refuses_upgrade_while_driver_runs run run t run foreground t
        # upgrade_from_0_2_1: a 0.2.1 server's files come through unchanged (contents, owners,
        # modes), the baseline format 3 (no new format, so no accept config).
        reset
        if ! out=$(apt-get install -y "$old" 2>&1) || [ "$(installed)" != "$want_old" ]; then
            fail upgrade_from_0_2_1 "0.2.1 did not install: $out"
        else
            mkdir -p /etc/factoryctl/credentials/u /var/lib/factoryctl/u /etc/factoryctl/claude-code/u
            printf 'format = 2\n# a 0.2.1 build config\n' >/etc/factoryctl/builds/u.toml
            chown root:factoryctl-drivers /etc/factoryctl/credentials/u && chmod 0710 /etc/factoryctl/credentials/u
            printf 'not-a-real-token\n' >/etc/factoryctl/credentials/u/claude-token
            chmod 0600 /etc/factoryctl/credentials/u/claude-token
            printf '{"format":3,"fingerprint":"x","nonce":"00"}\n' >/var/lib/factoryctl/u/baseline.json
            printf '{"hooks":{},"model":"build-own"}\n' >/etc/factoryctl/claude-code/u/managed-settings.json
            files="/etc/factoryctl/builds/u.toml /etc/factoryctl/credentials/u/claude-token
                /var/lib/factoryctl/u/baseline.json /etc/factoryctl/claude-code/u/managed-settings.json"
            dirs="/etc/factoryctl /etc/factoryctl/builds /etc/factoryctl/credentials
                /etc/factoryctl/credentials/u /var/lib/factoryctl /var/lib/factoryctl/u
                /etc/factoryctl/claude-code /etc/factoryctl/claude-code/u"
            snap() {
                # shellcheck disable=SC2086
                { sha256sum $files; for f in $files $dirs; do echo "$f $(mode_of "$f")"; done; } 2>&1
            }
            before=$(snap)
            out=$(apt-get install -y "$deb" 2>&1); rc=$?
            after=$(snap)
            if [ $rc -ne 0 ] || [ "$(installed)" != "$want_new" ]; then
                fail upgrade_from_0_2_1 "the upgrade failed (status $rc, installed $(installed)): $out"
            elif [ "${newver%%-*}" != "$newv" ] || ! has "$(factoryctl version 2>&1)" "factoryctl $newv "; then
                fail upgrade_from_0_2_1 "version $newver, '$(factoryctl version 2>&1)'"
            elif [ "$before" != "$after" ]; then
                fail upgrade_from_0_2_1 "changed: $before / $after"
            else pass upgrade_from_0_2_1; fi
        fi
        reset
        echo "rows failed: $fails"
        [ "$fails" -eq 0 ]
        exit
    fi
    if [ "$mode" = upgrade-0.2.2 ]; then
        # The 0.2.2 driver (blocked reading its config) stops the upgrade to the new version.
        upgrade_case refuses_upgrade_while_driver_runs run run t run foreground t
        # upgrade_from_0_2_2: a 0.2.2 server's files come through unchanged (contents, owners,
        # modes): a format-2 build config, the accounts, a credentials folder, a format-3 baseline,
        # and the build's managed settings and session units, written by 0.2.2's own init.
        reset
        u=/etc/systemd/system/factoryctl-session-m39
        ms=/etc/factoryctl/claude-code/m39/managed-settings.json
        if ! out=$(apt-get install -y "$old" 2>&1) || [ "$(installed)" != "$want_old" ]; then
            fail upgrade_from_0_2_2 "0.2.2 did not install: $out"
        else
            for a in builder driver; do id "$a" >/dev/null 2>&1 || useradd -m -U "$a"; done
            usermod -aG factoryctl-drivers driver
            mkdir -p /etc/factoryctl/credentials/m39 /var/lib/factoryctl/m39 /etc/systemd/system
            rm -f "$u.socket" "$u@.service"
            install -m 0644 "$src/tests/package/m39-format-2.toml" /etc/factoryctl/builds/m39.toml
            chown root:factoryctl-drivers /etc/factoryctl/credentials/m39 && chmod 0710 /etc/factoryctl/credentials/m39
            printf 'not-a-real-token\n' >/etc/factoryctl/credentials/m39/claude-token
            chmod 0600 /etc/factoryctl/credentials/m39/claude-token
            printf '{"format":3,"fingerprint":"x","nonce":"00"}\n' >/var/lib/factoryctl/m39/baseline.json
            # 0.2.2's own init writes the units and the managed settings (new files, so no terminal
            # is needed).
            iout=$(factoryctl init settings m39 </dev/null 2>&1 && factoryctl init units m39 </dev/null 2>&1); irc=$?
            files="/etc/factoryctl/builds/m39.toml /etc/factoryctl/credentials/m39/claude-token
                /var/lib/factoryctl/m39/baseline.json $ms $u.socket $u@.service"
            dirs="/etc/factoryctl /etc/factoryctl/builds /etc/factoryctl/credentials
                /etc/factoryctl/credentials/m39 /var/lib/factoryctl /var/lib/factoryctl/m39
                /etc/factoryctl/claude-code /etc/factoryctl/claude-code/m39"
            snap() {
                # shellcheck disable=SC2086
                { sha256sum $files; for f in $files $dirs; do echo "$f $(mode_of "$f")"; done
                  getent group factoryctl-drivers; } 2>&1
            }
            before=$(snap)
            out=$(apt-get install -y "$deb" 2>&1); rc=$?
            after=$(snap)
            if [ $irc -ne 0 ]; then
                fail upgrade_from_0_2_2 "0.2.2's init settings or init units failed: $iout"
            elif [ $rc -ne 0 ] || [ "$(installed)" != "$want_new" ]; then
                fail upgrade_from_0_2_2 "the upgrade failed (status $rc, installed $(installed)): $out"
            elif [ "${newver%%-*}" != "$newv" ] || ! has "$(factoryctl version 2>&1)" "factoryctl $newv "; then
                fail upgrade_from_0_2_2 "version $newver, '$(factoryctl version 2>&1)'"
            elif [ "$before" != "$after" ] || ! has "$before" ":driver"; then
                fail upgrade_from_0_2_2 "changed: $before / $after"
            else pass upgrade_from_0_2_2; fi

            # doctor_names_the_conversion: the format-2 config is refused, with every change named
            # and the docs' section that shows them.
            dout=$(timeout 300 factoryctl doctor m39 2>&1); drc=$?
            if [ $drc -ne 0 ] && has "$dout" "format = 2 is factoryctl 0.2's config" \
                && has "$dout" "Then set format = 3." && has "$dout" "Converting a format 2 config" \
                && has "$dout" "[build] deploy_key" && has "$dout" "Remove [home] deploy_keys and [home] credentials"; then
                pass doctor_names_the_conversion
            else fail doctor_names_the_conversion "status $drc: $dout"; fi

            # The conversion, as the admin makes it (docs/05): the same build in format 3.
            install -m 0644 "$src/tests/fixtures/m39.toml" /etc/factoryctl/builds/m39.toml

            # doctor_names_init_tool: with the config converted, doctor names init tool for the
            # missing /etc/factoryctl/factoryctl.toml and the journal's settings.
            dout=$(timeout 300 factoryctl doctor m39 2>&1); drc=$?
            if [ $drc -ne 0 ] && has "$dout" "tool config: factoryctl's own config cannot be used" \
                && has "$dout" "Write it with sudo factoryctl init tool" \
                && has "$dout" "journal settings: /etc/systemd/journald@factoryctl.conf is missing" \
                && has "$dout" "Run sudo factoryctl init tool"; then
                pass doctor_names_init_tool
            else fail doctor_names_init_tool "status $drc: $dout"; fi

            # units_rendered_again and settings_rendered_again: since 0.4.0 the unit binds the
            # build's own Claude Code and the managed hook names the build, so what the new version
            # renders from the converted config differs from what 0.2.2 wrote: without a terminal,
            # init refuses the changed file (exit 1) and shows the new line, writing nothing. The
            # upgrade from 0.3.0 (its own mode) runs both.
            uout=$(factoryctl init units m39 </dev/null 2>&1); urc=$?
            if [ $urc -eq 1 ] && has "$uout" "+BindReadOnlyPaths=/opt/factoryctl/claude/2.1.330/usr/bin/claude:/usr/bin/claude" \
                && has "$uout" "$u.socket is unchanged."; then
                pass units_rendered_again
            else fail units_rendered_again "status $urc: $uout"; fi
            sout=$(factoryctl init settings m39 </dev/null 2>&1); src_rc=$?
            if [ $src_rc -eq 1 ] && has "$sout" "/usr/bin/factoryctl guard m39"; then
                pass settings_rendered_again
            else fail settings_rendered_again "status $src_rc: $sout"; fi
        fi
        reset
        userdel -r builder >/dev/null 2>&1; userdel -r driver >/dev/null 2>&1
        rm -f "$u.socket" "$u@.service"
        echo "rows failed: $fails"
        [ "$fails" -eq 0 ]
        exit
    fi
    if [ "$mode" = upgrade-0.3.0 ]; then
        # The 0.3.0 driver (blocked reading its config) stops the upgrade to the new version.
        upgrade_case refuses_upgrade_while_driver_runs run run t run foreground t
        # upgrade_from_0_3_0: a 0.3.0 server's files come through unchanged (contents, owners,
        # modes): its format-3 build config (tests/fixtures/m39.toml without claude_version, which
        # is v0.3.0's fixture), the accounts, a credentials folder, a format-3 baseline, and the
        # managed settings and session units 0.3.0's own init wrote. Then what the upgrade asks
        # for (docs/08, "Upgrading from 0.3.0 to 0.4.0"), each refused until it is done.
        reset
        u=/etc/systemd/system/factoryctl-session-m39
        ms=/etc/factoryctl/claude-code/m39/managed-settings.json
        cfg=/etc/factoryctl/builds/m39.toml
        bind="BindReadOnlyPaths=/opt/factoryctl/claude/2.1.330/usr/bin/claude:/usr/bin/claude"
        if ! out=$(apt-get install -y "$old" 2>&1) || [ "$(installed)" != "$want_old" ]; then
            fail upgrade_from_0_3_0 "0.3.0 did not install: $out"
        else
            for a in builder driver; do id "$a" >/dev/null 2>&1 || useradd -m -U "$a"; done
            usermod -aG factoryctl-drivers driver
            mkdir -p /etc/factoryctl/credentials/m39 /var/lib/factoryctl/m39 /etc/systemd/system
            rm -f "$u.socket" "$u@.service"
            grep -v '^claude_version' "$src/tests/fixtures/m39.toml" >"$cfg" && chmod 0644 "$cfg"
            chown root:factoryctl-drivers /etc/factoryctl/credentials/m39 && chmod 0710 /etc/factoryctl/credentials/m39
            printf 'not-a-real-token\n' >/etc/factoryctl/credentials/m39/claude-token
            chmod 0600 /etc/factoryctl/credentials/m39/claude-token
            printf '{"format":3,"fingerprint":"x","nonce":"00"}\n' >/var/lib/factoryctl/m39/baseline.json
            # 0.3.0's own init writes the units and the managed settings (new files, so no terminal
            # is needed).
            iout=$(factoryctl init settings m39 </dev/null 2>&1 && factoryctl init units m39 </dev/null 2>&1); irc=$?
            files="$cfg /etc/factoryctl/credentials/m39/claude-token
                /var/lib/factoryctl/m39/baseline.json $ms $u.socket $u@.service"
            dirs="/etc/factoryctl /etc/factoryctl/builds /etc/factoryctl/credentials
                /etc/factoryctl/credentials/m39 /var/lib/factoryctl /var/lib/factoryctl/m39
                /etc/factoryctl/claude-code /etc/factoryctl/claude-code/m39"
            snap() {
                # shellcheck disable=SC2086
                { sha256sum $files; for f in $files $dirs; do echo "$f $(mode_of "$f")"; done
                  getent group factoryctl-drivers; } 2>&1
            }
            before=$(snap)
            out=$(apt-get install -y "$deb" 2>&1); rc=$?
            after=$(snap)
            if [ $irc -ne 0 ]; then
                fail upgrade_from_0_3_0 "0.3.0's init settings or init units failed: $iout"
            elif [ $rc -ne 0 ] || [ "$(installed)" != "$want_new" ]; then
                fail upgrade_from_0_3_0 "the upgrade failed (status $rc, installed $(installed)): $out"
            elif [ "${newver%%-*}" != "$newv" ] || ! has "$(factoryctl version 2>&1)" "factoryctl $newv "; then
                fail upgrade_from_0_3_0 "version $newver, '$(factoryctl version 2>&1)'"
            elif [ "$before" != "$after" ] || ! has "$before" ":driver"; then
                fail upgrade_from_0_3_0 "changed: $before / $after"
            else pass upgrade_from_0_3_0; fi

            # server_lock_after_upgrade: the upgrade's postinst made the server lock (0.4.0).
            sl=/run/factoryctl-drivers/server.lock
            if [ "$(mode_of /run/factoryctl-drivers)" = "1770 root:factoryctl-drivers" ] && [ -f "$sl" ] \
                && [ ! -L "$sl" ] && [ "$(mode_of "$sl")" = "660 root:factoryctl-drivers" ]; then
                pass server_lock_after_upgrade
            else fail server_lock_after_upgrade "$(mode_of /run/factoryctl-drivers) $(mode_of "$sl")"; fi

            # claude_version_named: 0.3.0's config is refused, naming the missing key and docs/08's
            # step, never "missing field".
            sout=$(factoryctl setup m39 2>&1); src_rc=$?
            if [ $src_rc -eq 1 ] && has "$sout" "[sessions] claude_version is missing" \
                && has "$sout" "Upgrading from 0.3.0 to 0.4.0" && ! has "$sout" "missing field"; then
                pass claude_version_named
            else fail claude_version_named "status $src_rc: $sout"; fi

            # guard_refuses_without_claude_version: until then the guard refuses every call.
            gout=$(echo '{}' | factoryctl guard m39 2>&1); grc=$?
            if [ $grc -eq 2 ] && has "$gout" "claude_version"; then
                pass guard_refuses_without_claude_version
            else fail guard_refuses_without_claude_version "status $grc: $gout"; fi

            # The admin's edit (docs/08 step): the key set to a tested version.
            sed -i '/^\[sessions\]/a claude_version = "2.1.330"' "$cfg"

            # doctor_needs_init_settings_and_units: 0.3.0's managed hook names no build and its unit
            # binds no Claude Code: doctor fails both, naming init settings and init units (the root
            # step refuses the hook at every session, and the unit runs the package's claude).
            dout=$(timeout 300 factoryctl doctor m39 2>&1); drc=$?
            msl=$(grep -E '^[^ ]+ managed settings(:|$)' <<<"$dout"); ul=$(grep -E '^[^ ]+ units(:|$)' <<<"$dout")
            if [ $drc -ne 0 ] && has "$msl" "✗" && has "$msl" "init settings m39" \
                && has "$ul" "✗" && has "$ul" "init units m39"; then
                pass doctor_needs_init_settings_and_units
            else fail doctor_needs_init_settings_and_units "status $drc: $dout"; fi

            # init_shows_the_new_hook_and_bind: without a terminal, init refuses each changed file,
            # showing what it would write: the hook naming the build, the unit's bind.
            sout=$(factoryctl init settings m39 </dev/null 2>&1); src_rc=$?
            uout=$(factoryctl init units m39 </dev/null 2>&1); urc=$?
            if [ $src_rc -eq 1 ] && has "$sout" "/usr/bin/factoryctl guard m39" \
                && [ $urc -eq 1 ] && has "$uout" "+$bind"; then
                pass init_shows_the_new_hook_and_bind
            else fail init_shows_the_new_hook_and_bind "settings $src_rc: $sout / units $urc: $uout"; fi

            # doctor_after_init: once init writes them (the old files removed, so no terminal is
            # needed), doctor passes both rows.
            rm -f "$ms" "$u.socket" "$u@.service"
            # init units reloads systemd (#145). None runs in this container, so it may instead
            # exit 1 saying the reload failed, with the units written.
            iout=$(factoryctl init settings m39 </dev/null 2>&1); irc=$?
            if [ $irc -eq 0 ]; then
                uout=$(factoryctl init units m39 </dev/null 2>&1); urc=$?
                if ! { [ $urc -eq 0 ] && has "$uout" "Reloaded systemd"; } \
                    && ! { [ $urc -eq 1 ] && has "$uout" "the unit files are written"; }; then
                    irc=1
                fi
                iout+=$'\n'"$uout"
            fi
            dout=$(timeout 300 factoryctl doctor m39 2>&1)
            msl=$(grep -E '^[^ ]+ managed settings(:|$)' <<<"$dout"); ul=$(grep -E '^[^ ]+ units(:|$)' <<<"$dout")
            if [ $irc -eq 0 ] && has "$msl" "✓" && has "$ul" "✓" && grep -qxF "$bind" "$u@.service" \
                && grep -qF '"/usr/bin/factoryctl guard m39"' "$ms"; then
                pass doctor_after_init
            else fail doctor_after_init "init $irc: $iout / $msl / $ul"; fi
        fi
        reset
        userdel -r builder >/dev/null 2>&1; userdel -r driver >/dev/null 2>&1
        rm -f "$u.socket" "$u@.service"
        echo "rows failed: $fails"
        [ "$fails" -eq 0 ]
        exit
    fi
    if [ "$mode" = upgrade-0.4.0 ]; then
        # The 0.4.0 driver (blocked reading its config) stops the upgrade to the new version.
        upgrade_case refuses_upgrade_while_driver_runs run run t run foreground t
        # upgrade_from_0_4_0: a 0.4.0 server's files come through unchanged (contents, owners,
        # modes): its build config (tests/fixtures/m39.toml, which is v0.4.0's fixture), the
        # accounts, a credentials folder, a format-3 baseline, a template, and the managed
        # settings and session units 0.4.0's own init wrote. 0.5.0 also depends on acl and curl,
        # which the upgrade installs (docs/08, "Upgrading from 0.4.0 to 0.5.0").
        reset
        u=/etc/systemd/system/factoryctl-session-m39
        ms=/etc/factoryctl/claude-code/m39/managed-settings.json
        cfg=/etc/factoryctl/builds/m39.toml
        tpl=/etc/factoryctl/templates/m39
        if ! out=$(apt-get install -y "$old" 2>&1) || [ "$(installed)" != "$want_old" ]; then
            fail upgrade_from_0_4_0 "0.4.0 did not install: $out"
        else
            for a in builder driver; do id "$a" >/dev/null 2>&1 || useradd -m -U "$a"; done
            usermod -aG factoryctl-drivers driver
            mkdir -p /etc/factoryctl/credentials/m39 /var/lib/factoryctl/m39 /etc/systemd/system "$tpl/.claude"
            rm -f "$u.socket" "$u@.service"
            cp "$src/tests/fixtures/m39.toml" "$cfg" && chmod 0644 "$cfg"
            chown root:factoryctl-drivers /etc/factoryctl/credentials/m39 && chmod 0710 /etc/factoryctl/credentials/m39
            printf 'not-a-real-token\n' >/etc/factoryctl/credentials/m39/claude-token
            chmod 0600 /etc/factoryctl/credentials/m39/claude-token
            printf '{"format":3,"fingerprint":"x","nonce":"00"}\n' >/var/lib/factoryctl/m39/baseline.json
            printf '{"model":"a-model"}\n' >"$tpl/.claude/settings.json" && chmod 0644 "$tpl/.claude/settings.json"
            # 0.4.0's own init writes the units and the managed settings (new files, so no terminal
            # is needed).
            iout=$(factoryctl init settings m39 </dev/null 2>&1 && factoryctl init units m39 </dev/null 2>&1); irc=$?
            # acl and curl are new dependencies: taken out first where nothing else needs them
            # (dpkg refuses otherwise), so that the upgrade has to bring them.
            for p in acl curl; do
                dpkg -r "$p" >/dev/null 2>&1
                if [ "$(dpkg-query -W -f '${db:Status-Abbrev}' "$p" 2>/dev/null)" = "ii " ]; then
                    echo "  note: $p was installed before the upgrade"
                fi
            done
            files="$cfg /etc/factoryctl/credentials/m39/claude-token
                /var/lib/factoryctl/m39/baseline.json $tpl/.claude/settings.json $ms $u.socket $u@.service"
            dirs="/etc/factoryctl /etc/factoryctl/builds /etc/factoryctl/credentials
                /etc/factoryctl/credentials/m39 /var/lib/factoryctl /var/lib/factoryctl/m39
                /etc/factoryctl/templates $tpl $tpl/.claude
                /etc/factoryctl/claude-code /etc/factoryctl/claude-code/m39"
            snap() {
                # shellcheck disable=SC2086
                { sha256sum $files; for f in $files $dirs; do echo "$f $(mode_of "$f")"; done
                  getent group factoryctl-drivers; } 2>&1
            }
            before=$(snap)
            out=$(apt-get install -y "$deb" 2>&1); rc=$?
            after=$(snap)
            if [ $irc -ne 0 ]; then
                fail upgrade_from_0_4_0 "0.4.0's init settings or init units failed: $iout"
            elif [ $rc -ne 0 ] || [ "$(installed)" != "$want_new" ]; then
                fail upgrade_from_0_4_0 "the upgrade failed (status $rc, installed $(installed)): $out"
            elif [ "${newver%%-*}" != "$newv" ] || ! has "$(factoryctl version 2>&1)" "factoryctl $newv "; then
                fail upgrade_from_0_4_0 "version $newver, '$(factoryctl version 2>&1)'"
            elif [ "$before" != "$after" ] || ! has "$before" ":driver"; then
                fail upgrade_from_0_4_0 "changed: $before / $after"
            else pass upgrade_from_0_4_0; fi

            # acl_curl_after_upgrade: the upgrade installed, or kept, acl and curl (0.5.0).
            pk=$(dpkg-query -W -f '${Package} ${db:Status-Abbrev}\n' acl curl 2>&1)
            if grep -qx 'acl ii ' <<<"$pk" && grep -qx 'curl ii ' <<<"$pk"; then
                pass acl_curl_after_upgrade
            else fail acl_curl_after_upgrade "$pk"; fi

            # units_and_settings_unchanged: 0.5.0 renders what 0.4.0 wrote, so init writes nothing
            # (and reloads nothing) and needs no terminal: no unit or settings change is asked for.
            sout=$(factoryctl init settings m39 </dev/null 2>&1); src_rc=$?
            uout=$(factoryctl init units m39 </dev/null 2>&1); urc=$?
            if [ $src_rc -eq 0 ] && [ $urc -eq 0 ] && has "$sout" "$ms is unchanged." \
                && has "$uout" "$u.socket is unchanged." && has "$uout" "$u@.service is unchanged." \
                && [ "$before" = "$(snap)" ]; then
                pass units_and_settings_unchanged
            else fail units_and_settings_unchanged "settings $src_rc: $sout / units $urc: $uout"; fi
        fi
        reset
        userdel -r builder >/dev/null 2>&1; userdel -r driver >/dev/null 2>&1
        rm -f "$u.socket" "$u@.service"
        echo "rows failed: $fails"
        [ "$fails" -eq 0 ]
        exit
    fi
    upgrade_case upgrade_refused_while_running_run run run t run foreground t
    upgrade_case upgrade_refused_while_running_color_separate run run t --color never run foreground t
    upgrade_case upgrade_refused_while_running_color_joined run run t --color=never run foreground t
    upgrade_case upgrade_refused_while_running_session copy session '?' session
    # A build name with an escape sequence, or a newline, is shown as ? and never printed raw.
    upgrade_case upgrade_refused_escape_in_build copy run '?' run foreground $'t\e]0;owned\a\e[2J'
    upgrade_case upgrade_refused_newline_in_build copy run '?' run foreground $'t\nfactoryctl stop abort x'

    # upgrade_refused_when_systemctl_fails: systemd seems to run, but systemctl cannot answer.
    mkdir -p /run/systemd/system
    out=$(apt-get install -y --reinstall "$deb" 2>&1); rc=$?
    rmdir /run/systemd/system
    if [ $rc -ne 0 ] && [ "$(installed)" = "$want_old" ] && has "$out" "cannot tell whether a session runs"; then
        pass upgrade_refused_when_systemctl_fails
    else fail upgrade_refused_when_systemctl_fails "status $rc, installed $(installed): $out"; fi

    # upgrade_works_when_none_running: a factoryctl command that is neither run nor session (here
    # `log follow`, blocked reading the config) does not stop the upgrade.
    fake_run --color never log follow t
    if ! kill -0 "$fake_pid" 2>/dev/null; then fail upgrade_works_when_none_running "the fake process is not running"
    elif out=$(apt-get install -y --reinstall "$deb" 2>&1) && [ "$(installed)" = "$want_new" ]; then pass upgrade_works_when_none_running
    else fail upgrade_works_when_none_running "$out"; fi
    stop_fake

    # reinstall_without_systemd: a reinstall runs the check too; with no systemd it skips the units.
    if [ ! -d /run/systemd/system ] && out=$(apt-get install -y --reinstall "$deb" 2>&1) \
        && [ "$(installed)" = "$want_new" ]; then pass reinstall_without_systemd
    else fail reinstall_without_systemd "$out"; fi

    # vanished_pid: factoryctl processes start and end throughout the scan; the reinstall works.
    ( end=$((SECONDS + 30)); while [ $SECONDS -lt $end ]; do /usr/bin/factoryctl version >/dev/null 2>&1; done ) &
    churn=$!
    rc=0
    for _ in 1 2 3; do apt-get install -y --reinstall "$deb" >/dev/null 2>&1 || rc=1; done
    kill "$churn" 2>/dev/null; wait "$churn" 2>/dev/null
    if [ $rc -eq 0 ] && [ "$(installed)" = "$want_new" ]; then pass vanished_pid; else fail vanished_pid "a reinstall failed"; fi

    # install_not_checked: a first install works while a factoryctl run process exists (its
    # binary deleted by the purge).
    fake_run run foreground t
    dpkg -P factoryctl >/dev/null 2>&1
    if ! kill -0 "$fake_pid" 2>/dev/null; then fail install_not_checked "the fake process is not running"
    elif out=$(apt-get install -y "$deb" 2>&1) && [ "$(installed)" = "$want_new" ]; then pass install_not_checked
    else fail install_not_checked "$out"; fi
    stop_fake

    # upgrade_from_0_1_0: a 0.1.0 server's files, written before the upgrade, come through it
    # unchanged (contents, owners, modes, the group's members), and the new version adds its
    # settings folder without touching the server's own /etc/claude-code.
    reset
    if ! out=$(apt-get install -y "$old" 2>&1) || [ "$(installed)" != "$want_old" ]; then
        fail upgrade_from_0_1_0 "0.1.0 did not install: $out"
    else
        mkdir -p /etc/factoryctl/credentials/u /var/lib/factoryctl/u /etc/claude-code
        printf 'format = 1\n# a 0.1.0 build config\n' >/etc/factoryctl/builds/u.toml
        chown root:factoryctl-drivers /etc/factoryctl/credentials/u && chmod 0710 /etc/factoryctl/credentials/u
        printf 'not-a-real-token\n' >/etc/factoryctl/credentials/u/claude-token
        chmod 0600 /etc/factoryctl/credentials/u/claude-token
        printf '{"format":2,"fingerprint":"x","nonce":"00"}\n' >/var/lib/factoryctl/u/baseline.json
        printf '{"hooks":{},"model":"admin-own"}\n' >/etc/claude-code/managed-settings.json
        id tester >/dev/null 2>&1 || useradd -M tester
        usermod -aG factoryctl-drivers tester
        files="/etc/factoryctl/builds/u.toml /etc/factoryctl/credentials/u/claude-token
            /var/lib/factoryctl/u/baseline.json /etc/claude-code/managed-settings.json"
        dirs="/etc/factoryctl /etc/factoryctl/builds /etc/factoryctl/credentials
            /etc/factoryctl/credentials/u /var/lib/factoryctl /var/lib/factoryctl/u /etc/claude-code"
        snap() {
            # shellcheck disable=SC2086
            { sha256sum $files; for f in $files $dirs; do echo "$f $(mode_of "$f")"; done
              getent group factoryctl-drivers; } 2>&1
        }
        before=$(snap)
        out=$(apt-get install -y "$deb" 2>&1); rc=$?
        after=$(snap)
        if [ $rc -ne 0 ] || [ "$(installed)" != "$want_new" ]; then
            fail upgrade_from_0_1_0 "the upgrade failed (status $rc, installed $(installed)): $out"
        elif [ "${newver%%-*}" != "$newv" ] || ! has "$(factoryctl version 2>&1)" "factoryctl $newv "; then
            fail upgrade_from_0_1_0 "version $newver, '$(factoryctl version 2>&1)'"
        elif [ "$before" != "$after" ] || ! has "$before" tester; then
            fail upgrade_from_0_1_0 "changed: $before / $after"
        elif [ "$(mode_of /etc/factoryctl/claude-code)" != "755 root:root" ]; then
            fail upgrade_from_0_1_0 "/etc/factoryctl/claude-code: $(mode_of /etc/factoryctl/claude-code)"
        else pass upgrade_from_0_1_0; fi
    fi
    reset
    rm -rf /etc/claude-code

    echo "rows failed: $fails"
    [ "$fails" -eq 0 ]
    exit
fi

# installs
if out=$(install_apt 2>&1); then pass installs; else fail installs "$out"; exit 1; fi

# binary
ver=$(dpkg-deb -f "$deb" Version)
if [ "$(mode_of /usr/bin/factoryctl)" = "755 root:root" ] && has "$(factoryctl version 2>&1)" "${ver%%-*}"; then
    pass binary
else fail binary "mode $(mode_of /usr/bin/factoryctl), version '$(factoryctl version 2>&1)' vs $ver"; fi

# no_test_version: the .deb is built without `test-versions`, so the stub 0.0.0-test is not
# among the tested versions it ships
vout="$(factoryctl version 2>&1)
$(factoryctl version --json 2>&1)"
if has "$vout" "tested with Claude Code " && has "$vout" '"tested_claude_codes"' && ! has "$vout" "0.0.0-test"; then
    pass no_test_version
else fail no_test_version "$vout"; fi

# no_test_github: the .deb is built without `test-github`, so its binary does not know the
# variable that names a file to read GitHub's meta from
gbin=$(mktemp)
if dpkg-deb --fsys-tarfile "$deb" | tar -xO ./usr/bin/factoryctl >"$gbin" && [ -s "$gbin" ]; then
    hits=$(grep -c FACTORYCTL_TEST_GITHUB_META "$gbin")
    if [ "$hits" = 0 ]; then pass no_test_github
    else fail no_test_github "the binary holds FACTORYCTL_TEST_GITHUB_META (grep -c: $hits)"; fi
else fail no_test_github "no binary could be read out of $deb"; fi
rm -f "$gbin"

# depends_acl_curl: init checkouts sets ACLs (acl) and stage config and init checkouts read
# GitHub's host keys (curl) (0.5.0)
deps=$(dpkg-deb -f "$deb" Depends)
if grep -qE '(^|, )acl(,|$)' <<<"$deps" && grep -qE '(^|, )curl(,|$)' <<<"$deps"; then pass depends_acl_curl
else fail depends_acl_curl "$deps"; fi

# group
gid=$(getent group factoryctl-drivers | cut -d: -f3)
if [ -n "$gid" ] && [ "$gid" -lt 1000 ]; then pass group; else fail group "gid '${gid}'"; fi

# folders
if [ "$(mode_of /etc/factoryctl)" = "755 root:root" ] && [ "$(mode_of /etc/factoryctl/builds)" = "755 root:root" ] \
    && [ "$(mode_of /var/lib/factoryctl)" = "700 root:root" ] \
    && [ "$(mode_of /etc/factoryctl/credentials)" = "710 root:factoryctl-drivers" ] \
    && [ "$(mode_of /etc/factoryctl/claude-code)" = "755 root:root" ]; then
    pass folders
else fail folders "$(mode_of /etc/factoryctl) $(mode_of /etc/factoryctl/builds) $(mode_of /var/lib/factoryctl) $(mode_of /etc/factoryctl/credentials) $(mode_of /etc/factoryctl/claude-code)"; fi

# server_lock: one build running at a time (0.4.0, #80): the folder sticky, the file root's, both
# factoryctl-drivers', made by the tmpfiles.d file
sl=/run/factoryctl-drivers/server.lock
if [ "$(mode_of /run/factoryctl-drivers)" = "1770 root:factoryctl-drivers" ] && [ -f "$sl" ] && [ ! -L "$sl" ] \
    && [ "$(mode_of "$sl")" = "660 root:factoryctl-drivers" ]; then
    pass server_lock
else fail server_lock "$(mode_of /run/factoryctl-drivers) $(mode_of "$sl")"; fi

# driver_unit
u=/usr/lib/systemd/user/factoryctl-driver@.service
if [ "$(mode_of $u)" = "644 root:root" ] && grep -qx 'ExecStart=/usr/bin/factoryctl run foreground %i' $u \
    && grep -qx 'KillMode=mixed' $u; then pass driver_unit; else fail driver_unit "$(mode_of $u)"; fi

# journal_socket_drop_in: the journal namespace's sockets root's alone and kept open (0.3.0, #94)
j="/usr/lib/systemd/system/systemd-journald@factoryctl.socket.d/factoryctl.conf"
if [ "$(mode_of "$j")" = "644 root:root" ] && cmp -s "$j" "$src/packaging/systemd/systemd-journald@factoryctl.socket.d/factoryctl.conf" \
    && grep -qx 'SocketMode=0600' "$j" && grep -qx 'StopWhenUnneeded=no' "$j"; then
    pass journal_socket_drop_in
else fail journal_socket_drop_in "$(mode_of "$j")"; fi

# journal_varlink_drop_in: the namespace's varlink socket, a unit of its own, root's alone too (0.4.0, #130)
j="/usr/lib/systemd/system/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf"
if [ "$(mode_of "$j")" = "644 root:root" ] && cmp -s "$j" "$src/packaging/systemd/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf" \
    && grep -qx 'SocketMode=0600' "$j"; then
    pass journal_varlink_drop_in
else fail journal_varlink_drop_in "$(mode_of "$j")"; fi

# man
if man -w factoryctl 2>/dev/null | grep -q '\.gz$' \
    && man -w factoryctl-stop-abort 2>/dev/null | grep -q '\.gz$' && MANWIDTH=200 man factoryctl 2>/dev/null | col -b | grep -q 'EXIT STATUS'; then
    pass man
else fail man "pages or EXIT STATUS missing"; fi

# lintian
lout=$(lintian --fail-on error "$deb" 2>&1); lrc=$?
while IFS= read -r l; do echo "  lintian: $l"; done <<<"$lout"
if [ $lrc -eq 0 ]; then pass lintian; else fail lintian "errors"; fi

# docs
if ls /usr/share/doc/factoryctl/docs/*.md >/dev/null 2>&1 && [ -f /usr/share/doc/factoryctl/README.md ]; then pass docs; else fail docs "missing"; fi

# examples_match
ok=1
for f in /usr/share/doc/factoryctl/examples/*; do
    b=$(basename "$f")
    [ "$b" = README ] && { cmp -s "$f" "$src/packaging/examples/README" || ok=0; continue; }
    cmp -s "$f" "$src/packaging/systemd/$b" || { ok=0; echo "  differs: $b"; }
done
ls /usr/share/doc/factoryctl/examples/*.in >/dev/null 2>&1 || ok=0
if [ $ok -eq 1 ]; then pass examples_match; else fail examples_match "a file differs or is missing"; fi

# completions
if [ -f /usr/share/bash-completion/completions/factoryctl ] && [ -f /usr/share/zsh/vendor-completions/_factoryctl ] \
    && [ -f /usr/share/fish/vendor_completions.d/factoryctl.fish ] \
    && bash -c 'source /usr/share/bash-completion/completions/factoryctl && complete -p factoryctl' >/dev/null 2>&1; then
    pass completions
else fail completions "file missing or bash cannot load"; fi

# folders_created_once: all five creation-only folders keep a tightened mode over a reinstall
fo="/etc/factoryctl /etc/factoryctl/builds /var/lib/factoryctl /etc/factoryctl/credentials /etc/factoryctl/claude-code"
chmod 0750 /etc/factoryctl /etc/factoryctl/builds; chmod 0700 /etc/factoryctl/credentials; chmod 0500 /var/lib/factoryctl
chmod 0711 /etc/factoryctl/claude-code
t0=$(stat -c %Z /usr/bin/factoryctl); sleep 1
if ! rout=$(apt-get install -y --reinstall "$deb" 2>&1) || ! tout=$(systemd-tmpfiles --create 2>&1); then
    fail folders_created_once "reinstall or tmpfiles failed: ${rout:-}${tout:-}"
elif [ "$(stat -c %Z /usr/bin/factoryctl)" = "$t0" ]; then
    fail folders_created_once "the reinstall did not replace the binary"
else
    got=$(for d in $fo; do stat -c %a "$d"; done | tr '\n' ' ')
    if [ "$got" = "750 750 500 700 711 " ]; then pass folders_created_once; else fail folders_created_once "modes after: $got"; fi
fi
chmod 0755 /etc/factoryctl /etc/factoryctl/builds /etc/factoryctl/claude-code; chmod 0700 /var/lib/factoryctl
chmod 0710 /etc/factoryctl/credentials

# server_lock_repaired: unlike the five folders, the server lock's folder and file are put back
# as the package makes them by `systemd-tmpfiles --create` (as at every boot): no ":" on them
chmod 0777 /run/factoryctl-drivers; rm -f /run/factoryctl-drivers/server.lock
if ! tout=$(systemd-tmpfiles --create factoryctl.conf 2>&1); then
    fail server_lock_repaired "tmpfiles failed: $tout"
elif [ "$(mode_of /run/factoryctl-drivers)" = "1770 root:factoryctl-drivers" ] \
    && [ "$(mode_of /run/factoryctl-drivers/server.lock)" = "660 root:factoryctl-drivers" ]; then
    pass server_lock_repaired
else fail server_lock_repaired "$(mode_of /run/factoryctl-drivers) $(mode_of /run/factoryctl-drivers/server.lock)"; fi

# reinstall_keeps_state
state
before=$( (cat /etc/factoryctl/builds/x.toml /var/lib/factoryctl/x/b /etc/factoryctl/claude-code/x/managed-settings.json; getent group factoryctl-drivers; mode_of /etc/factoryctl/builds; mode_of /var/lib/factoryctl; mode_of /etc/factoryctl/credentials; mode_of /etc/factoryctl/claude-code) 2>&1)
apt-get install -y --reinstall "$deb" >/dev/null 2>&1; irc=$?
after=$( (cat /etc/factoryctl/builds/x.toml /var/lib/factoryctl/x/b /etc/factoryctl/claude-code/x/managed-settings.json; getent group factoryctl-drivers; mode_of /etc/factoryctl/builds; mode_of /var/lib/factoryctl; mode_of /etc/factoryctl/credentials; mode_of /etc/factoryctl/claude-code) 2>&1)
if [ $irc -eq 0 ] && [ "$before" = "$after" ] && has "$before" tester; then pass reinstall_keeps_state; else fail reinstall_keeps_state "install status $irc, changed: $before / $after"; fi

# existing_group_kept (a group made before the package is installed)
apt-get remove -y factoryctl >/dev/null 2>&1; reset
groupadd -g 1500 factoryctl-drivers
install_apt >/dev/null 2>&1; irc=$?
if [ $irc -eq 0 ] && [ "$(getent group factoryctl-drivers | cut -d: -f3)" = 1500 ]; then pass existing_group_kept; else fail existing_group_kept "install status $irc or gid changed"; fi

# remove_and_purge_keep_state
state
apt-get remove -y factoryctl >/dev/null 2>&1
out=$(apt-get purge -y factoryctl 2>&1)
if [ ! -e /usr/bin/factoryctl ] && [ -f /etc/factoryctl/builds/x.toml ] && [ -f /var/lib/factoryctl/x/b ] \
    && [ -f /etc/factoryctl/claude-code/x/managed-settings.json ] && getent group factoryctl-drivers >/dev/null && has "$out" "factoryctl: kept /etc/factoryctl"; then
    pass remove_and_purge_keep_state
else fail remove_and_purge_keep_state "$out"; fi
reset

# Purge rows, twice: after apt-get install and after dpkg -i.
# purge_case <method> <true|false|none> <expect: removed|kept|running|unknown> [running|nopgrep]
purge_case() {
    local m=$1 ans=$2 expect=$3 extra=${4:-} name out
    name="purge_${ans}_${expect}_${m}"
    reset
    case $ans in true|false) echo "factoryctl factoryctl/purge-data boolean $ans" | debconf-set-selections;; esac
    install_with "$m" >/dev/null 2>&1 || { fail "$name" "install failed"; return; }
    state
    if [ "$extra" = running ]; then
        # (a copied bash, as sleep is a multi-call binary here); comm is the file name
        mkdir -p /tmp/fake && cp /usr/bin/bash /tmp/fake/factoryctl
        (cd /tmp && exec -a 'factoryctl run foreground x' /tmp/fake/factoryctl -c 'while :; do sleep 1; done') >/dev/null 2>&1 &
        sleep 1
        pgrep -x factoryctl >/dev/null || { fail "$name" "fake process not found"; return; }
    fi
    [ "$extra" = nopgrep ] && mv /usr/bin/pgrep /usr/bin/pgrep.off
    out=$(dpkg -P factoryctl 2>&1)
    local present=1
    [ -e /etc/factoryctl/builds/x.toml ] && [ -e /var/lib/factoryctl/x/b ] \
        && [ -e /etc/factoryctl/claude-code/x/managed-settings.json ] && getent group factoryctl-drivers >/dev/null || present=0
    local gone=0
    [ ! -e /etc/factoryctl ] && [ ! -e /var/lib/factoryctl ] && ! getent group factoryctl-drivers >/dev/null && gone=1
    case $expect in
        removed) [ $gone -eq 1 ] && has "$out" "removed /etc/factoryctl and /var/lib/factoryctl" && has "$out" "removed the group" && { pass "$name"; return; } ;;
        kept) [ $present -eq 1 ] && has "$out" "factoryctl: kept /etc/factoryctl" && { pass "$name"; return; } ;;
        running) [ $present -eq 1 ] && has "$out" "a factoryctl process is running" && has "$out" "nothing was removed" && { pass "$name"; return; } ;;
        unknown) [ $present -eq 1 ] && has "$out" "cannot tell whether a build is running" && { pass "$name"; return; } ;;
    esac
    fail "$name" "present=$present gone=$gone out: $out"
}
for m in apt dpkg; do
    purge_case $m true removed
    purge_case $m false kept
    purge_case $m none kept
    purge_case $m true running running
    purge_case $m true unknown nopgrep
done
reset

echo "rows failed: $fails"
[ "$fails" -eq 0 ]
