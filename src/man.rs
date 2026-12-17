//! The hand-written sections of the top man page. The rest of every page is generated from the
//! clap definitions (`factoryctl::cli`), by `examples/mangen`.

/// roff for the sections `clap_mangen` cannot know: COMMANDS RUN BY OTHER PROGRAMS, EXIT STATUS,
/// FILES, ENVIRONMENT and SEE ALSO. The exit codes are those of docs/04-commands.md.
pub fn extra_sections() -> &'static str {
    r#".SH "COMMANDS RUN BY OTHER PROGRAMS"
These commands have no page and no completion, because they are not run by hand.
.TP
\fBsession\fR
Run by systemd, for each connection to a build's session socket: the session service's wrapper.
It is not run by hand.
.TP
\fBguard\fR
Run by Claude Code, from the managed settings, before every tool call: the hook that refuses what a session may not do.
It is not run by hand.
.PP
They are described in /usr/share/doc/factoryctl/docs/04\-commands.md.
.SH "EXIT STATUS"
.TP
\fB0\fR
Success. For \fBrun\fR: every area is built, or the build stopped on the stop file (\fBstop session\fR, \fBstop area\fR or \fBstop abort\fR).
.TP
\fB1\fR
The command did not succeed: for \fBdoctor\fR, a check failed; for any command, an error it could not handle. For \fBrun\fR: the driver received SIGTERM or SIGINT, and ended the running session first.
.TP
\fB2\fR
A usage error: an unknown command or mode, or a missing or wrong argument.
.TP
\fB3\fR
\fBrun\fR needs the owner: a block, a pull request the gate refused, a changed build\-user configuration, a failed tamper check, or another condition the driver stopped for and named in its log.
.TP
\fB4\fR
\fBrun\fR: an area is still unfinished after its sessions, counted across runs; \fBgrant sessions\fR gives it more.
.TP
\fB5\fR
\fBrun\fR: the setup is wrong; one of the checks before the loop failed, and the message names what to fix.
.SH FILES
.TP
\fI/etc/factoryctl/builds/<build>.toml\fR
A build's configuration, owned by root so that a session cannot weaken its own protection.
.TP
\fI/etc/factoryctl/credentials/\fR
The credential folders of the builds (a folder for each build), loaded into each session by systemd.
.TP
\fI/var/lib/factoryctl/\fR
The root\-owned baselines of the builds' session configuration.
.SH ENVIRONMENT
.TP
\fBNO_COLOR\fR
When set and not empty, \fB\-\-color auto\fR writes no colour.
.SH "SEE ALSO"
\fBfactoryctl\-run\fR(1), \fBfactoryctl\-doctor\fR(1), \fBfactoryctl\-setup\fR(1), \fBfactoryctl\-stop\fR(1), \fBfactoryctl\-init\fR(1)
"#
}
