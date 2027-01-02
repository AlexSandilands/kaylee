#!/usr/bin/env python3
"""Tests of `kaylee setup`, `status`, `restart`, `remove`, `finance` and the Remote Control supervisor, with fakes
for everything outside.

    python3 deploy/test/test_setup.py

They install the package's files in a temporary folder, with a home folder of their own there, and put fakes of
systemctl, sudo, claude and so on first in PATH. The scripts run in a pseudo-terminal, as they only ask in one.
Nothing on the machine is changed. Needs bash, tmux (only that it exists) and Python.
"""

import os
import pathlib
import pty
import re
import socket
import subprocess
import tempfile
import threading
import time
import unittest

REPO = pathlib.Path(__file__).resolve().parents[2]
VERSION = "1.2.3"

# One program that plays all the others, by the name it is called by. It logs each call, and keeps what is
# enabled, running and so on as files in $FAKE.
FAKE = r"""#!/bin/bash
name=${0##*/}
[[ $name == kaylee-server ]] || echo "$name $*" >>"$FAKE/calls"
case "$name $*" in
    "claude --version") echo "$(cat "$FAKE/claude-version") (Claude Code)" ;;
    "claude auth status") cat "$FAKE/claude-auth" ;;
    "t3 service status") [[ -e $FAKE/t3-service ]] && echo "  Status: installed" || echo "  Status: not installed" ;;
    "t3 service install") touch "$FAKE/t3-service" ;;
    "loginctl show-user "*) cat "$FAKE/linger" ;;
    "tailscale status --self --json") echo '{"Self": {"DNSName": "box.example.ts.net."}}' ;;
    "tailscale serve status --json") cat "$FAKE/serve" 2>/dev/null || echo '{}' ;;
    # What really runs as root is only what changes nothing outside the test's folder.
    "sudo /usr/bin/install "*) exec "$@" ;;
    "sudo /usr/bin/loginctl enable-linger "*) echo yes >"$FAKE/linger" ;;
    "sudo /usr/bin/tailscale funnel "*) echo '{"AllowFunnel": {}, "Proxy": "http://127.0.0.1:8765"}' >"$FAKE/serve" ;;
    "sudo /usr/bin/pacman "*) for name in protonmail-bridge-core pass age; do ln -sf claude "$HOME/.local/bin/$name"; done ;;
    "gpg "*" -o "*) while [[ $1 != -o ]]; do shift; done; echo locked >"$2" ;;
    "gpg --list-secret-keys"*) [[ -e $FAKE/key ]] ;;
    "gpg --quick-generate-key"*) touch "$FAKE/key" ;;
    "gpg "*" --decrypt "*) [[ ! -e $FAKE/wrong-passphrase ]] ;;
    "pass init "*) echo kaylee-mail >"$PASSWORD_STORE_DIR/.gpg-id" ;;
    "protonmail-bridge-core --cli") touch "$HOME/.config/kaylee/cert.pem" "$HOME/.config/kaylee/key.pem" ;;
    "tmux "*) exit 1 ;;
    "kaylee-server check")
        echo "ok      KAYLEE_PUBLIC_URL=$KAYLEE_PUBLIC_URL"
        # As the server does, it says that mail is locked while Proton's app does not answer.
        if [[ -n $KAYLEE_MAIL_USERNAME ]] && ! (exec 3<>"/dev/tcp/127.0.0.1/$KAYLEE_TEST_MAIL_PORT") 2>/dev/null; then
            echo "FAILED  mail: Mail is locked"
            exit 1
        fi
        [[ ! -e $FAKE/check-fails ]] ;;
    "kaylee-server t3-login")
        [[ ! -e $FAKE/t3-refuses ]] || exit 1
        touch "$FAKE/t3-login"
        echo '{"token": "x", "expires_at": 99999999999}' >"$HOME/.config/kaylee/t3-token"
        chmod 600 "$HOME/.config/kaylee/t3-token" ;;
    "kaylee-server projects")
        [[ -e $FAKE/no-projects ]] || echo "approved   garden  /home/me/garden"
        echo "machine    box  id-1, all projects  (sudo /usr/bin/kaylee approve-machine box id-1 scratch)" ;;
    # Kaylee Finance: its user, its settings, and its system units, whose state is kept as files in $FAKE.
    "getent passwd kaylee-finance") [[ -e $FAKE/finance-user ]] && echo "kaylee-finance:x:961:961::/var/lib/kaylee-finance:/usr/bin/nologin" ;;
    "sudo /usr/bin/systemd-sysusers "*) touch "$FAKE/finance-user" ;;
    "sudo /usr/bin/systemd-tmpfiles "*) ;;
    "kaylee-finance settings")
        [[ ! -e $FAKE/settings-wrong ]] || { echo "kaylee-finance: finance.toml: it names no [[account]]" >&2; exit 78; }
        echo "5 accounts to sync (1 card, 1 everyday, 3 savings)."
        [[ -e $FAKE/no-owner-uid ]] || echo "The read service answers user $(id -u)." ;;
    "kaylee-finance settings --facts") exec /usr/bin/python3 -Ic "$(cat "$FAKE/facts.py")" "$KAYLEE_TEST_ETC/finance.toml" ;;
    "sudo /usr/bin/systemctl start kaylee-finance-sync@check.service")
        # It has no timer, so systemd forgets a check that passed at once.
        [[ ! -e $FAKE/check-fails ]] ;;
    "sudo /usr/bin/systemctl start kaylee-finance-ibkr.service")
        [[ ! -e $FAKE/ibkr-fails ]] || exit 1
        # As systemd does: without a timer that is on, how the run ended is forgotten at once.
        [[ -e $FAKE/system-active-kaylee-finance-ibkr.timer ]] || exit 0
        printf 'Result=success\nExecMainStartTimestamp=@%s\nExecMainExitTimestamp=@%s\nExecMainStatus=%s\n' \
            "$(cat "$FAKE/ibkr-started" 2>/dev/null || date +%s)" "$(date +%s)" "$(cat "$FAKE/ibkr-code" 2>/dev/null || echo 0)" \
            >"$FAKE/show-kaylee-finance-ibkr.service" ;;
    "sudo /usr/bin/systemctl enable --now "*)
        for unit in "${@:4}"; do touch "$FAKE/system-enabled-$unit" "$FAKE/system-active-$unit"; done ;;
    "systemctl is-enabled --quiet "*) [[ -e $FAKE/system-enabled-${!#} ]] ;;
    "systemctl is-active --quiet "*) [[ -e $FAKE/system-active-${!#} ]] ;;
    "systemctl show --timestamp=unix "*)
        cat "$FAKE/show-${!#}" 2>/dev/null || printf 'Result=success\nExecMainExitTimestamp=\nExecMainStatus=0\n' ;;
    "systemctl "*)
        shift # --user
        verb=$1; shift
        unit=""
        for arg; do
            [[ $arg == *.service || $arg == protonmail-bridge ]] && unit=$arg
            [[ $arg == --quiet ]] && exec >/dev/null
        done
        [[ $unit != *.service ]] && unit=$unit.service
        [[ -e $FAKE/$verb-fails ]] && exit 1
        case "$verb" in
            enable) mkdir -p "$HOME/.config/systemd/user/default.target.wants"
                ln -sf "/usr/lib/systemd/user/$unit" "$HOME/.config/systemd/user/default.target.wants/$unit" ;;
            start | restart)
                # As when the guard's condition fails: systemd skips the start, and calls that a success.
                [[ $unit == protonmail-bridge.service && -e $FAKE/guard-skips ]] && exit 0
                touch "$FAKE/active-$unit"
                mkdir -p "$XDG_RUNTIME_DIR/kaylee-mcp"
                version=$(cat "$FAKE/version")
                [[ $unit == kaylee-mcp* && ! -e $FAKE/never-listens ]] && echo "$version" >"$XDG_RUNTIME_DIR/kaylee-mcp/version"
                [[ $unit == claude-rc* ]] && { i=${unit#*@}; echo "$version" >"$XDG_RUNTIME_DIR/claude-rc-${i%.service}.version"; }
                exit 0 ;;
            disable) rm -f "$FAKE/active-$unit" "$HOME/.config/systemd/user/default.target.wants/$unit" ;;
            is-active) [[ -e $FAKE/active-$unit ]] && echo active || { echo inactive; exit 3; } ;;
            is-enabled) [[ -L $HOME/.config/systemd/user/default.target.wants/$unit ]] && echo enabled || { echo disabled; exit 1; } ;;
            show) echo 0 ;;
        esac ;;
esac
"""

# `kaylee-finance settings --facts`, near enough: the program's own tests have the ways to write the file.
FACTS = """
import datetime, sys, tomllib
try:
    settings = tomllib.load(open(sys.argv[1], "rb"))
    dates = {**settings.get("redbark", {}), **settings.get("ibkr", {})}
    dates = {name: datetime.date.fromisoformat(dates[name]) for name in ("key_expires_on", "token_expires_on") if name in dates}
except (OSError, ValueError):
    sys.exit("kaylee-finance: finance.toml: it is wrong")
brokerages = [account.get("source", "redbark") for account in settings.get("account", []) if account["role"] == "brokerage"]
print("ibkr=" + ("yes" if "ibkr" in brokerages else "no"))
print("redbark_brokerage=" + ("yes" if "redbark" in brokerages else "no"))
for name, date in dates.items():
    print(f"{name}={date}")
"""

SIGNED_IN = '{"loggedIn": true, "authMethod": "claude.ai"}'

# What `setup rc` asks, in order: whether to turn on linger (as root), and whether to start the service.
RC_ALL = ["y", "y"]
# The settings that `setup mcp` asks for first: the public address (taking the suggestion), the AuthKit domain and
# the owner's id.
MCP_SETTINGS = ["", "https://name.authkit.app", "user_01ABC"]
# Then it asks, in order: the requests folder (as root, two commands, so two answers), T3's service, linger (as root),
# the sign-in to T3, the start, and Tailscale Funnel (as root). MCP_NO_FUNNEL says yes to all but the last; then the end
# of the input is a no.
MCP_NO_FUNNEL = [*MCP_SETTINGS, *["y"] * 6]
MCP_ALL = [*MCP_SETTINGS, *["y"] * 7]
# What `setup mail` asks, once the MCP server is set up: whether to open Proton's app, the password and user name
# from its `info`, and whether to add the settings.
MAIL_ALL = ["y", "secret", "me@example.com", "y"]


class ScriptTest(unittest.TestCase):
    """The package's files in a temporary folder, with fakes first in PATH, and a way to run its scripts."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.temp = pathlib.Path(temp.name).resolve()
        self.home = self.temp / "home"
        self.bin = self.home / ".local/bin"
        self.fake = self.temp / "fake"
        self.state = self.temp / "var/lib/kaylee"
        self.config = self.home / ".config/kaylee"
        self.etc = self.temp / "etc/kaylee"
        for folder in (self.bin, self.fake, self.state.parent, self.temp / "run"):
            folder.mkdir(parents=True)
        fake = self.bin / "claude"
        fake.write_text(FAKE)
        fake.chmod(0o755)
        for name in "t3 systemctl loginctl sudo tailscale gpg tmux pass protonmail-bridge-core getent".split():
            (self.bin / name).symlink_to("claude")
        self.set("claude-version", "2.1.400")
        self.set("claude-auth", SIGNED_IN)
        self.set("linger", "no")
        self.set("version", VERSION)
        subprocess.run([REPO / "packaging/install-files.sh", self.temp, VERSION, fake, fake], check=True)
        self.lib = self.temp / "usr/lib/kaylee"
        self.environment = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "HOME": str(self.home),
            "XDG_RUNTIME_DIR": str(self.temp / "run"),
            "FAKE": str(self.fake),
            "KAYLEE_TEST_STATE": str(self.state),
            "KAYLEE_TEST_ETC": str(self.etc),
            "KAYLEE_TEST_AGE": str(self.bin / "age"),
            "TERM": "dumb",
        }
        self.mail_app()

    def mail_app(self, *, listens=True):
        """A port of this test's own in place of the one of Proton's mail app, which may run on this machine. Without
        `listens`, connections are refused there until the socket that is returned listens."""
        app = socket.socket()
        self.addCleanup(app.close)
        app.bind(("127.0.0.1", 0))
        if listens:
            app.listen(128)
        self.environment["KAYLEE_TEST_MAIL_PORT"] = str(app.getsockname()[1])
        return app

    def set(self, name, text):
        (self.fake / name).write_text(text + "\n")

    def calls(self, start=""):
        file = self.fake / "calls"
        lines = file.read_text().splitlines() if file.exists() else []
        return [line for line in lines if line.startswith(start)]

    def forget_calls(self):
        (self.fake / "calls").unlink(missing_ok=True)

    def files(self):
        """Everything the scripts could have changed: the home folder and the state folder."""
        found = {}
        for root in (self.home, self.state):
            for path in sorted(root.rglob("*")) if root.exists() else []:
                meta = path.lstat()
                content = os.readlink(path) if path.is_symlink() else path.read_bytes() if path.is_file() else None
                found[str(path)] = (meta.st_mode, meta.st_mtime_ns, content)
        return found

    def run_script(self, command, answers=(), *, works=True, terminal=True):
        """Runs one command with these answers typed in advance, and no more after them. Returns what it printed."""
        words = command.split()
        if words[0] == "finance":
            # The kaylee command passes on only what follows the command's name.
            arguments = [self.lib / "finance.sh", *words[1:]]
        elif words[0] == "unlock-mail":
            arguments = [self.lib / "unlock-mail.sh", *words[1:]]
        else:
            arguments = [self.lib / ("setup.sh" if words[0] == "setup" else "service.sh"), *words]
        if terminal:
            ours, theirs = pty.openpty()
            os.write(ours, "".join(f"{answer}\n" for answer in answers).encode() + b"\x04" * 20)
            process = subprocess.Popen(
                arguments, env=self.environment, stdin=theirs, stdout=theirs, stderr=theirs, start_new_session=True
            )
            os.close(theirs)
            hangs = threading.Timer(60, process.kill)
            hangs.start()
            output = b""
            while True:
                try:
                    chunk = os.read(ours, 65536)
                except OSError:  # Linux says this when the other end is closed
                    break
                if not chunk:
                    break
                output += chunk
            os.close(ours)
            hangs.cancel()
            code = process.wait(30)
            text = output.decode().replace("\r\n", "\n")
        else:
            done = subprocess.run(
                arguments, env=self.environment, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30
            )
            code, text = done.returncode, done.stdout + done.stderr
        self.assertEqual(code == 0, works, f"`{command}` ended with {code}:\n{text}")
        return text

    def funnel_opened(self):
        return any("tailscale funnel" in call for call in self.calls())

    def mail_guard(self):
        return self.home / ".config/systemd/user/protonmail-bridge.service.d/10-only-when-unlocked.conf"

    def unlocked_before_the_app(self, calls):
        before = calls[: calls.index("protonmail-bridge-core --cli")]
        return any(call.startswith("gpg ") and " --decrypt " in call for call in before)

    def set_up(self):
        """Remote Control and the MCP server, both running, and the calls so far forgotten."""
        self.run_script("setup rc", RC_ALL)
        self.run_script("setup mcp", MCP_NO_FUNNEL)
        self.forget_calls()


class EverySetup(ScriptTest):
    """What holds for every part of `kaylee setup`."""

    def test_a_second_run_changes_nothing(self):
        self.run_script("setup rc", RC_ALL)
        self.run_script("setup mcp", MCP_NO_FUNNEL)
        before = self.files()
        self.forget_calls()
        # A "yes" to anything that it might still ask, so that a question would show.
        for command in ("setup rc", "setup mcp"):
            output = self.run_script(command, ["y"] * 5)
            self.assertNotIn("[y/N] ", output)
            self.assertNotIn("wrote", output)
        self.assertEqual(self.files(), before)
        self.assertEqual(self.calls("sudo"), [])
        changing = re.compile(r"systemctl --user (enable|disable|start|restart|stop|daemon-reload)")
        self.assertEqual([call for call in self.calls() if changing.match(call)], [])

    def test_without_a_terminal_nothing_runs_as_root(self):
        output = self.run_script("setup rc", terminal=False)
        self.assertIn("sudo /usr/bin/loginctl enable-linger", output)
        self.assertEqual(self.calls("sudo"), [])
        self.assertIn("there are no settings yet", self.run_script("setup mcp", terminal=False, works=False))
        self.assertFalse((self.config / "kaylee.env").exists())

    def test_existing_files_are_never_overwritten(self):
        mine = {
            self.config / "rc/kaylee.env": 'RC_FOLDER="$HOME/kaylee" # mine\n',
            self.config / "kaylee.env": "KAYLEE_PUBLIC_URL=https://mine.example/mcp\n",
            self.home / "kaylee/AGENTS.md": "mine\n",
            self.home / "kaylee/CLAUDE.md": "mine too\n",
        }
        for path, text in mine.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.run_script("setup rc", ["y"] * 5)
        self.assertIn("https://mine.example/mcp", self.run_script("setup mcp", ["y"] * 5))
        self.assertEqual({path: path.read_text() for path in mine}, mine)

    def test_an_older_unit_stops_the_setup(self):
        units = self.home / ".config/systemd/user"
        units.mkdir(parents=True)
        # Links into a checkout, also ones that point nowhere any more.
        for name in ("claude-rc@.service", "claude-rc@kaylee.service", "kaylee-mcp.service"):
            (units / name).symlink_to(self.temp / "checkout" / name)
        output = self.run_script("setup rc", ["y"] * 5, works=False)
        self.assertIn("systemctl --user disable --now claude-rc@kaylee.service", output)
        self.assertIn(f"rm -f {units}/claude-rc@.service {units}/claude-rc@kaylee.service\n", output)
        self.assertIn(f"rm -f {units}/kaylee-mcp.service\n", self.run_script("setup mcp", ["y"] * 5, works=False))
        self.assertFalse(self.config.exists())

        self.config.mkdir()
        (self.config / "kaylee.env").touch()
        output = self.run_script("status", works=False)
        self.assertIn(f"an older unit hides the packaged kaylee-mcp.service: {units}/kaylee-mcp.service", output)

    def test_a_service_that_does_not_start_is_not_called_done(self):
        for verb, wrong in (("enable", "starts at boot"), ("start", "started")):
            self.set(f"{verb}-fails", "")
            for command, answers in (("setup rc", []), ("setup mcp", MCP_SETTINGS)):
                with self.subTest(verb=verb, command=command):
                    (self.config / "kaylee.env").unlink(missing_ok=True)
                    output = self.run_script(command, [*answers, *["y"] * 6], works=False)
                    self.assertNotRegex(output, f"done   .*{wrong}")
                    self.assertFalse(self.funnel_opened())
            (self.fake / f"{verb}-fails").unlink()

    def test_wrong_arguments(self):
        wrong = ("setup", "setup all", "setup mcp x", "setup rc a b", "status x", "restart mcp x", "remove rc a b",
                 "setup finance x", "status finance x", "restart finance", "remove finance")
        for command in wrong:
            self.assertIn("usage", self.run_script(command, works=False), command)

    def test_the_example_files_are_complete(self):
        """Each file that setup copies is in the package, and the folder is not root's."""
        shared = {
            str(path.relative_to(self.temp / "usr/share/kaylee")) for path in self.temp.glob("usr/share/kaylee/**/*.*")
        }
        used = set(re.findall(r"\$SHARE/([\w./-]+\w)", (self.lib / "setup.sh").read_text()))
        self.assertEqual(used, shared)


class RemoteControlSetup(ScriptTest):
    """`kaylee setup rc`."""

    def test_rc_sets_everything_up(self):
        output = self.run_script("setup rc", ["yes", "y"])
        self.assertIn("sudo /usr/bin/loginctl enable-linger", output)
        self.assertEqual(len(self.calls("sudo")), 1)
        self.assertIn('RC_FOLDER="$HOME/kaylee"', (self.config / "rc/kaylee.env").read_text())
        self.assertIn("send_message", (self.home / "kaylee/AGENTS.md").read_text())
        self.assertEqual((self.home / "kaylee/CLAUDE.md").read_text(), "@AGENTS.md\n")
        self.assertIn("systemctl --user start claude-rc@kaylee.service", self.calls())
        self.assertIn("tmux -L kaylee attach -t '=claude-rc-kaylee'", output)

    def test_no_skips_the_root_command_and_the_start(self):
        for answer in ("n", "", "nope", "yesterday"):
            output = self.run_script("setup rc", [answer, answer])
            self.assertIn("Skipped", output)
            self.assertIn("Not started", output)
        self.assertEqual(self.calls("sudo"), [])
        self.assertEqual(self.calls("systemctl --user start"), [])

    def test_another_folder_is_left_as_it_is(self):
        env = self.config / "rc/work.env"
        env.parent.mkdir(parents=True)
        env.write_text(f'RC_FOLDER="{self.temp}/work"\n')
        self.assertIn("does not exist", self.run_script("setup rc work", works=False))
        (self.temp / "work").mkdir()
        self.run_script("setup rc work", RC_ALL)
        self.assertEqual(list((self.temp / "work").iterdir()), [])
        self.assertFalse((self.home / "kaylee").exists())
        self.assertIn("systemctl --user start claude-rc@work.service", self.calls())

    def test_rc_refuses_before_it_writes_anything(self):
        before = self.files()
        self.assertIn("invalid instance", self.run_script("setup rc ../x", works=False))
        self.set("claude-auth", '{"loggedIn": false}')
        self.assertIn("not signed in", self.run_script("setup rc", works=False))
        self.set("claude-auth", '{"loggedIn": true, "authMethod": "apiKey"}')
        self.assertIn("not signed in", self.run_script("setup rc", works=False))
        self.set("claude-auth", SIGNED_IN)
        self.set("claude-version", "2.1.99")
        self.assertIn("too old", self.run_script("setup rc", works=False))
        (self.bin / "claude").rename(self.bin / "fake")
        for name in ("systemctl", "loginctl", "sudo", "tmux"):
            (self.bin / name).unlink()
            (self.bin / name).symlink_to("fake")
        self.assertIn("was not found", self.run_script("setup rc", works=False))
        (self.bin / "fake").rename(self.bin / "claude")
        self.assertEqual(before.keys(), self.files().keys())


class McpSetup(ScriptTest):
    """`kaylee setup mcp`."""

    def test_mcp_sets_everything_up(self):
        answers = ["not an address", *MCP_ALL]
        output = self.run_script("setup mcp", answers)
        self.assertIn("does not look right", output)
        settings = self.config / "kaylee.env"
        self.assertEqual(settings.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.config.stat().st_mode & 0o777, 0o700)
        text = settings.read_text()
        for line in (
            "KAYLEE_PUBLIC_URL=https://box.example.ts.net/mcp",
            "KAYLEE_AUTHKIT_URL=https://name.authkit.app",
            "KAYLEE_OWNER_ID=user_01ABC",
            "#KAYLEE_PORT=8765",
        ):
            self.assertIn(f"\n{line}\n", text)
        self.assertEqual((self.state / "requests").stat().st_mode & 0o777, 0o700)
        self.assertEqual(self.state.stat().st_mode & 0o777, 0o755)
        roots = [call.split()[1] for call in self.calls("sudo")]
        self.assertEqual(roots, ["/usr/bin/install", "/usr/bin/install", "/usr/bin/loginctl", "/usr/bin/tailscale"])
        self.assertIn("ok      KAYLEE_PUBLIC_URL=https://box.example.ts.net/mcp", output)
        self.assertIn("t3 service install", self.calls())
        self.assertIn("systemctl --user start kaylee-mcp.service", self.calls())

    def test_each_root_command_is_shown_exactly(self):
        output = self.run_script("setup mcp", MCP_ALL)
        shown = re.findall(r"^    (sudo .*)$", output, re.M)
        self.assertEqual(shown, self.calls("sudo"))

    def test_mcp_goes_on_without_what_was_declined(self):
        # No to the requests folder (which skips its second command), T3's service, linger and the sign-in; yes to
        # the start; no to Funnel.
        self.run_script("setup mcp", [*MCP_SETTINGS, "n", "n", "n", "n", "y", "n"])
        self.assertEqual(self.calls("sudo"), [])
        self.assertNotIn("t3 service install", self.calls())
        self.assertIn("systemctl --user start kaylee-mcp.service", self.calls())

    def test_mcp_says_when_no_project_is_approved(self):
        hint = "No project is approved yet"
        self.assertNotIn(hint, self.run_script("setup mcp", MCP_ALL))
        # An approved machine is not a project.
        self.set("no-projects", "")
        self.assertIn(hint, self.run_script("setup mcp", ["y"] * 7))

    def test_mcp_does_not_start_when_a_check_fails(self):
        self.set("check-fails", "")
        output = self.run_script("setup mcp", MCP_ALL, works=False)
        self.assertIn("some checks failed", output)
        self.assertEqual(self.calls("systemctl --user start"), [])
        self.assertFalse(self.funnel_opened())

    def test_mcp_signs_in_to_t3_when_needed(self):
        done = self.fake / "t3-login"
        self.set("t3-refuses", "")
        output = self.run_script("setup mcp", MCP_ALL, works=False)
        self.assertIn("not signed in to T3", output)
        self.assertIn("a browser only if", output)
        self.assertEqual(self.calls("systemctl --user start"), [])
        (self.fake / "t3-refuses").unlink()
        self.run_script("setup mcp", ["y"] * 7)
        self.assertTrue(done.exists())
        # Not again while that lasts, but once it has ended, or when the file is damaged.
        done.unlink()
        self.assertIn("signed in to T3", self.run_script("setup mcp", ["y"] * 7))
        self.assertFalse(done.exists())
        for text in ('{"token": "x", "expires_at": 1}', "nonsense"):
            (self.config / "t3-token").write_text(text)
            self.run_script("setup mcp", ["y"] * 7)
            self.assertTrue(done.exists())
            done.unlink()

    def test_another_service_on_the_same_port_is_left_alone(self):
        self.set("serve", '{"Web": {"box.example.ts.net:443": {"Proxy": "http://127.0.0.1:3000"}}}')
        output = self.run_script("setup mcp", MCP_ALL)
        self.assertIn("already serves something else", output)
        self.assertFalse(self.funnel_opened())

    def test_a_server_that_stops_again_is_not_called_started(self):
        """For systemd it is active for a moment, for example when something else has its port."""
        self.set("never-listens", "")
        # The second time it counts as running already.
        for answers in (MCP_ALL, ["y"] * 7):
            output = self.run_script("setup mcp", answers, works=False)
            self.assertIn("did not start, or stopped again", output)
            self.assertNotRegex(output, "done   started|is running")
            self.assertFalse(self.funnel_opened())


class MailSetup(ScriptTest):
    """`kaylee setup mail`."""

    def test_mail(self):
        self.assertIn("kaylee setup mcp", self.run_script("setup mail", works=False))
        self.run_script("setup mcp", MCP_NO_FUNNEL)
        before = (self.config / "kaylee.env").read_text()
        dropin = self.mail_guard()
        dropin.parent.mkdir(parents=True)
        dropin.symlink_to(REPO / "deploy/systemd/protonmail-bridge.service.d/10-only-when-unlocked.conf")

        output = self.run_script("setup mail", ["y", "se cret", "me@example.com", "y"])
        self.assertNotIn("se cret", output.split("(it is not shown)")[1])
        self.assertFalse(dropin.is_symlink())
        self.assertIn("ExecCondition", dropin.read_text())
        password = self.config / "mail-password"
        self.assertEqual((password.read_text(), password.stat().st_mode & 0o777), ("se cret\n", 0o600))
        self.assertTrue((self.config / "mail-cert.pem").exists())
        self.assertFalse((self.config / "key.pem").exists())
        after = (self.config / "kaylee.env").read_text()
        self.assertTrue(after.startswith(before))
        self.assertIn("\nKAYLEE_MAIL_USERNAME=me@example.com\n", after)
        # The guard is there before Proton's app runs for the first time.
        calls = self.calls()
        self.assertLess(calls.index("systemctl --user daemon-reload"), calls.index("protonmail-bridge-core --cli"))
        self.assertTrue(self.unlocked_before_the_app(calls))

        files = self.files()
        output = self.run_script("setup mail", ["y"] * 5)
        self.assertNotIn("[y/N] ", output)
        ignored = str(self.home / ".local/share/kaylee-mail")

        def outside_the_keyring(found):
            return {path: what for path, what in found.items() if not path.startswith(ignored)}

        self.assertEqual(outside_the_keyring(self.files()), outside_the_keyring(files))

    def test_mail_asks_for_its_packages(self):
        self.run_script("setup mcp", MCP_NO_FUNNEL)
        # The system's programs without these two, which may be installed here.
        programs = self.temp / "programs"
        programs.mkdir()
        for name in ("pass", "protonmail-bridge-core"):
            (self.bin / name).unlink()
        for path in pathlib.Path("/usr/bin").iterdir():
            if path.name not in ("pass", "protonmail-bridge-core"):
                (programs / path.name).symlink_to(path)
        self.environment["PATH"] = f"{self.bin}:{programs}"
        self.run_script("setup mail", ["n"], works=False)
        self.assertEqual(self.calls("sudo /usr/bin/pacman"), [])
        self.run_script("setup mail", ["y", *MAIL_ALL])  # first the yes to installing them
        self.assertEqual(len(self.calls("sudo /usr/bin/pacman")), 1)
        self.assertTrue((self.config / "mail-password").exists())

    def test_mail_never_opens_the_app_with_a_locked_keyring(self):
        self.run_script("setup mcp", MCP_NO_FUNNEL)
        self.set("wrong-passphrase", "")
        output = self.run_script("setup mail", ["y"], works=False)
        self.assertIn("still locked", output)
        self.assertEqual(self.calls("protonmail-bridge-core"), [])
        # Going on later, maybe after a reboot: the keyring exists already, and is locked.
        (self.fake / "wrong-passphrase").unlink()
        self.forget_calls()
        output = self.run_script("setup mail", MAIL_ALL)
        self.assertIn("kept   the keyring", output)
        self.assertTrue(self.unlocked_before_the_app(self.calls()))

    def test_mail_waits_for_protons_app(self):
        self.run_script("setup mcp", MCP_NO_FUNNEL)
        app = self.mail_app(listens=False)
        over = threading.Event()

        def listen_a_second_after_the_start():
            while not (self.fake / "active-protonmail-bridge.service").exists():
                if over.wait(0.05):
                    return
            if not over.wait(1):
                app.listen(128)

        later = threading.Thread(target=listen_a_second_after_the_start)
        later.start()
        self.addCleanup(later.join)
        self.addCleanup(over.set)

        output = self.run_script("setup mail", MAIL_ALL)
        self.assertIn("Proton's mail app is running and answering.", output)
        self.assertIn("kaylee restart mcp", output)
        self.assertIn("After each reboot: kaylee unlock-mail", output)

    def test_mail_is_not_checked_when_protons_app_never_answers(self):
        self.run_script("setup mcp", MCP_NO_FUNNEL)
        self.mail_app(listens=False)
        self.environment["KAYLEE_TEST_MAIL_WAIT"] = "1"
        for command, answers in (("setup mail", MAIL_ALL), ("unlock-mail", [])):
            output = self.run_script(command, answers, works=False)
            self.assertIn("does not answer on port", output)
            self.assertIn("its unit is active.", output)
            self.assertIn("journalctl --user -u protonmail-bridge", output)
            self.assertNotIn("running and answering", output)
            # What the check would have printed.
            self.assertNotIn("KAYLEE_PUBLIC_URL=", output)
            self.assertEqual("run this again: kaylee setup mail" in output, command == "setup mail")

    def test_a_skipped_start_is_not_waited_for(self):
        self.mail_app(listens=False)
        self.set("guard-skips", "")
        started = time.monotonic()
        output = self.run_script("unlock-mail", works=False)
        self.assertLess(time.monotonic() - started, 10)  # not the 30 seconds that a slow start gets
        self.assertIn("its unit is inactive.", output)


class Services(ScriptTest):
    """`kaylee status`, `restart` and `remove`."""

    def test_status(self):
        self.assertIn("Nothing is set up yet", self.run_script("status"))
        self.set_up()
        output = self.run_script("status mcp")
        self.assertIn("All well", output)
        self.assertNotIn("is installed. To change over", output)
        # An update replaces the files, and the service keeps running the old version.
        (self.lib / "version").write_text("1.3.0\n")
        output = self.run_script("status mcp", terminal=False)
        self.assertIn("kaylee-mcp.service runs 1.2.3, and 1.3.0 is installed", output)
        self.assertIn("All well", output)
        (self.fake / "active-kaylee-mcp.service").unlink()
        self.assertIn("kaylee-mcp.service is inactive", self.run_script("status mcp", works=False))
        # The fake tmux has no sessions.
        self.assertIn("session claude-rc-kaylee is missing", self.run_script("status", works=False))

    def test_status_shows_the_t3_sign_in(self):
        self.set_up()
        file = self.config / "t3-token"

        def status(text, works=True):
            file.write_text(text)
            output = self.run_script("status mcp", works=works)
            self.assertNotIn("secret", output)
            return output

        def ends_in(days):
            return '{"token": "secret", "expires_at": %d}' % (time.time() + days * 86400 + 60)

        output = status(ends_in(11))
        self.assertIn("T3:       signed in, 11 days left", output)
        self.assertNotIn("kaylee t3-login", output)
        output = status(ends_in(3))
        self.assertIn("signed in, 3 days left", output)
        self.assertIn("note: Kaylee's T3 sign-in ends soon. To sign in again: kaylee t3-login", output)
        self.assertIn("PROBLEM: Kaylee's T3 sign-in has ended", status(ends_in(-1), works=False))
        for damaged in ("secret", '{"token": "secret"}', '{"token": "secret", "expires_at": "secret"}', '["secret"]', "",
                        ends_in(11).replace('"secret"', "1")):
            self.assertIn("sign-in is damaged, or others can read it", status(damaged, works=False))
        file.chmod(0o644)
        self.assertIn("sign-in is damaged, or others can read it", status(ends_in(11), works=False))
        file.unlink()
        self.assertIn("PROBLEM: Kaylee is not signed in to T3", self.run_script("status mcp", works=False))

    def test_status_sees_the_trust_prompt(self):
        self.set_up()
        fake = self.bin / "tmux"
        for shown, works in (("Trust /x? [y/N] ", False), ("Trust /x? [y/N] Y\n ✔ Connected", True)):
            fake.unlink()
            fake.write_text(f'#!/bin/sh\ncase "$*" in *capture-pane*) printf "%s\\n" "{shown}" ;; esac\n')
            fake.chmod(0o755)
            output = self.run_script("status rc", works=works)
            self.assertIn("attach -t '=claude-rc-kaylee'" if not works else "claude:   Connected", output)

    def test_status_reports_a_missing_mail_guard(self):
        self.set_up()
        self.run_script("setup mail", MAIL_ALL)
        guard = self.mail_guard()
        copy = self.temp / "guard.conf"
        guard.rename(copy)
        self.assertIn("PROBLEM: " + str(guard), self.run_script("status mcp", works=False))
        guard.symlink_to(copy)
        self.assertIn("is a link", self.run_script("status mcp"))
        copy.unlink()
        self.assertIn("PROBLEM: " + str(guard), self.run_script("status mcp", works=False))

    def test_restart(self):
        self.assertIn("nothing is set up", self.run_script("restart", works=False))
        self.set_up()
        for answers, terminal in ((["n"], True), ([], False)):
            output = self.run_script("restart", answers, works=False, terminal=terminal)
            self.assertIn("ends all Remote Control sessions", output)
            self.assertEqual(self.calls("systemctl --user restart"), [])
        self.run_script("restart mcp", terminal=False)
        self.assertEqual(self.calls("systemctl --user restart"), ["systemctl --user restart kaylee-mcp.service"])
        self.forget_calls()
        self.run_script("restart", ["y"])
        self.assertEqual(len(self.calls("systemctl --user restart")), 2)

    def test_remove(self):
        self.set_up()
        before = {path: what for path, what in self.files().items() if "systemd" not in path}
        self.assertIn("nothing was changed", self.run_script("remove", ["n"], works=False))
        self.assertEqual(self.calls("systemctl --user disable"), [])
        output = self.run_script("remove", ["y"])
        self.assertIn("stopped and disabled claude-rc@kaylee.service", output)
        self.assertIn("stopped and disabled kaylee-mcp.service", output)
        self.assertIn("sudo /usr/bin/pacman -Rns kaylee", output)
        self.assertIn("sudo /usr/bin/systemctl disable --now kaylee-finance-sync.timer", output)
        self.assertEqual(self.calls("sudo"), [])
        after = self.files()
        self.assertEqual({path: after.get(path) for path in before}, before)

    def test_what_was_removed_stays_stopped(self):
        self.set_up()
        self.run_script("remove mcp")
        self.assertIn("not in use", self.run_script("status mcp"))
        self.run_script("restart", ["y"])
        restarts = ["systemctl --user restart claude-rc@kaylee.service"]
        self.assertEqual(self.calls("systemctl --user restart"), restarts)
        self.run_script("remove rc", ["y"])
        for command in ("restart", "restart rc"):
            self.assertIn("or in use", self.run_script(command, ["y"], works=False))
        self.assertEqual(self.calls("systemctl --user restart"), restarts)
        # Somebody who names it means it.
        self.run_script("restart mcp")
        self.assertIn("systemctl --user restart kaylee-mcp.service", self.calls())


# What `setup finance` asks, in order: the settings (as root), age (as root), whether the key is installed, the
# check (as root) and the timers (as root). The package's hooks made the user and its folder already.
FINANCE_ALL = ["y"] * 6
FINANCE_TIMERS = (
    "kaylee-finance-sync.timer kaylee-finance-reread.timer kaylee-finance-holdings.timer kaylee-finance-backup.timer"
)


class FinanceSetup(ScriptTest):
    """`kaylee setup finance`, `kaylee status finance` and `kaylee finance`."""

    def setUp(self):
        super().setUp()
        self.set("finance-user", "")
        self.set("facts.py", FACTS)

    def ran(self, unit, hours_ago, result="success", code=0):
        """What systemd would say about the last run of a system unit."""
        at = int(time.time() - hours_ago * 3600)
        self.set(f"show-{unit}", f"Result={result}\nExecMainExitTimestamp=@{at}\nExecMainStatus={code}")

    def test_finance_sets_everything_up(self):
        output = self.run_script("setup finance", FINANCE_ALL)
        command = (
            'systemd-ask-password -n "Redbark key:" | sudo systemd-creds encrypt --name=redbark-api-key - '
            "/etc/credstore.encrypted/redbark-api-key"
        )
        self.assertIn(command, output)
        self.assertEqual(
            self.calls("sudo"),
            [
                f"sudo /usr/bin/install -D -m 644 {self.temp}/usr/share/kaylee/finance.toml {self.etc}/finance.toml",
                "sudo /usr/bin/pacman -S --needed age",
                "sudo /usr/bin/systemctl start kaylee-finance-sync@check.service",
                f"sudo /usr/bin/systemctl enable --now {FINANCE_TIMERS}",
                "sudo /usr/bin/systemctl enable --now kaylee-finance-serve.service",
            ],
        )
        self.assertIn("Kaylee's MCP server is not set up", output)
        self.assertIn("5 accounts to sync", output)
        self.assertIn("kaylee-finance-sync@backfill.service", output)
        self.assertEqual((self.etc / "finance.toml").read_text(), (REPO / "finance/example.toml").read_text())
        # Again, before any sync: only the key is asked for and checked once more.
        self.forget_calls()
        self.run_script("setup finance", ["y"] * 2)
        self.assertEqual(self.calls("sudo"), ["sudo /usr/bin/systemctl start kaylee-finance-sync@check.service"])
        # Once one has worked: nothing left to ask, and nothing runs as root.
        self.ran("kaylee-finance-sync@regular.service", 1)
        self.forget_calls()
        output = self.run_script("setup finance", ["y"] * 6)
        self.assertNotIn("[y/N] ", output)
        # But it still says how a new key goes in, as `kaylee status` sends people here for that.
        self.assertIn(command, output)
        self.assertEqual(self.calls("sudo"), [])

    def test_the_settings_are_never_overwritten(self):
        self.etc.mkdir(parents=True)
        (self.etc / "finance.toml").write_text("# mine\n")
        self.run_script("setup finance", ["y"] * 4)
        self.assertEqual((self.etc / "finance.toml").read_text(), "# mine\n")

    def test_without_a_terminal_nothing_runs_as_root(self):
        output = self.run_script("setup finance", terminal=False, works=False)
        self.assertIn("sudo /usr/bin/install -D -m 644", output)
        self.assertEqual(self.calls("sudo"), [])

    def test_a_machine_without_the_user_gets_it_first(self):
        (self.fake / "finance-user").unlink()
        self.run_script("setup finance", ["y"] * 7)
        made = ["sudo /usr/bin/systemd-sysusers kaylee-finance.conf", "sudo /usr/bin/systemd-tmpfiles --create kaylee-finance.conf"]
        self.assertEqual(self.calls("sudo")[:2], made)

    def test_wrong_settings_stop_it_before_the_key(self):
        self.set("settings-wrong", "")
        output = self.run_script("setup finance", FINANCE_ALL, works=False)
        self.assertIn(f"sudoedit {self.etc}/finance.toml", output)
        self.assertNotIn("systemd-creds", output)

    def test_a_failed_check_leaves_the_timers_off(self):
        self.set("check-fails", "")
        output = self.run_script("setup finance", FINANCE_ALL, works=False)
        self.assertIn("journalctl -u kaylee-finance-sync@check.service", output)
        self.assertEqual([call for call in self.calls("sudo") if "enable" in call], [])
        # Without a yes to the key, there is no check either.
        self.forget_calls()
        self.run_script("setup finance", ["n"], works=False)
        self.assertEqual(self.calls("sudo"), [])

    def test_the_tools_need_owner_uid_and_then_a_line_in_the_servers_settings(self):
        self.set("no-owner-uid", "")
        output = self.run_script("setup finance", FINANCE_ALL)
        self.assertIn(f"owner_uid = {os.getuid()}", output)
        self.assertIn("finance tools stay off", output)
        self.assertNotIn("kaylee-finance-serve", " ".join(self.calls("sudo")))
        self.ran("kaylee-finance-sync@regular.service", 1)

        (self.fake / "no-owner-uid").unlink()
        env = self.home / ".config/kaylee/kaylee.env"
        env.parent.mkdir(parents=True, exist_ok=True)
        env.write_text("KAYLEE_PORT=8765\n")
        self.run_script("setup finance", ["y", "n"])
        self.assertNotIn("KAYLEE_FINANCE_SOCKET", env.read_text())
        output = self.run_script("setup finance", ["y"])
        self.assertIn("every signed-in caller of Kaylee can read your bank data", output)
        self.assertEqual(env.read_text(), "KAYLEE_PORT=8765\n\nKAYLEE_FINANCE_SOCKET=/run/kaylee-finance/query.sock\n")
        self.assertIn("kept   the finance setting", self.run_script("setup finance"))

    def test_status(self):
        self.assertIn("not in use", self.run_script("status finance"))
        self.run_script("setup finance", FINANCE_ALL)
        expires = time.strftime("%Y-%m-%d", time.localtime(time.time() + 400 * 86400))
        settings = self.etc / "finance.toml"
        settings.write_text(settings.read_text().replace('#key_expires_on = "2027-12-19"', f'key_expires_on = "{expires}"'))
        self.ran("kaylee-finance-sync@regular.service", 1)
        self.ran("kaylee-finance-sync@reread.service", 20)
        self.ran("kaylee-finance-backup.service", 19)
        output = self.run_script("status finance")
        self.assertIn("sync:     60 minutes ago, ok", output)
        self.assertIn(f"key:      expires {expires}", output)
        self.assertIn("All well", output)
        self.assertIn("tools:    the read service is running", output)
        # The same in the whole status, where nothing else is set up.
        self.assertIn("== Kaylee Finance", self.run_script("status"))

        self.ran("kaylee-finance-sync@regular.service", 1, "exit-code", 77)
        self.assertIn("the last sync failed: Redbark refused the key", self.run_script("status finance", works=False))
        self.ran("kaylee-finance-sync@regular.service", 13)
        self.assertIn("one should have run since", self.run_script("status finance", works=False))
        self.ran("kaylee-finance-sync@regular.service", 1)

        # The holdings run shows only once an account is a brokerage, and says why it fails.
        self.assertNotIn("holdings:", self.run_script("status finance"))
        original = settings.read_text()
        settings.write_text(original + '\n[[account]]\nname = "IBKR"\nrole = "brokerage"\n')
        self.assertIn("holdings: has not run yet", self.run_script("status finance"))
        self.ran("kaylee-finance-sync@holdings.service", 2, "exit-code", 78)
        self.assertIn("Professional plan", self.run_script("status finance", works=False))
        self.ran("kaylee-finance-sync@holdings.service", 2)
        self.assertIn("All well", self.run_script("status finance"))
        settings.write_text(original)

        soon = time.strftime("%Y-%m-%d", time.localtime(time.time() + 10 * 86400))
        settings.write_text(settings.read_text().replace(expires, soon))
        output = self.run_script("status finance")
        self.assertIn(f"note: the Redbark key expires on {soon}", output)
        # Counted in whole days from today, so ten days ahead is ten, not nine.
        self.assertIn(f"expires {soon}, in 10 days", output)
        # Settings that the program refuses are a problem, in its words, and the rest of the status still runs.
        settings.write_text(settings.read_text().replace(soon, "2027-02-30"))
        output = self.run_script("status finance", works=False)
        self.assertIn("finance.toml: it is wrong. Correct it: sudoedit", output)
        self.assertNotIn("its expiry is not in", output)
        self.assertIn("tools:    the read service is running", output)
        # A key that ended yesterday has expired, a day ago, as the read service says.
        yesterday = time.strftime("%Y-%m-%d", time.localtime(time.time() - 86400))
        settings.write_text(settings.read_text().replace("2027-02-30", yesterday))
        output = self.run_script("status finance", works=False)
        self.assertIn(f"key:      expired {yesterday}, 1 days ago", output)
        self.assertIn(f"the Redbark key expired on {yesterday}", output)
        settings.write_text(settings.read_text().replace(yesterday, soon))

        self.set("serve", '{"AllowFunnel": {"box.example.ts.net:8790": true}}')
        self.assertIn("puts port 8790, the bank dashboard, on the internet", self.run_script("status finance", works=False))
        self.set("serve", '{"AllowFunnel": {"box.example.ts.net:443": true}}')
        self.run_script("status finance")

        # An update does not restart it, and it cannot read a database that a newer sync has updated.
        installed = int((self.lib / "kaylee-finance").stat().st_ctime)
        for started, old in ((installed - 60, True), (installed + 60, False)):
            self.set("show-kaylee-finance-serve.service", f"ExecMainStartTimestamp=@{started}")
            output = self.run_script("status finance")
            self.assertEqual("sudo /usr/bin/systemctl restart kaylee-finance-serve.service" in output, old, output)

        (self.fake / "system-active-kaylee-finance-serve.service").unlink()
        self.assertIn("kaylee-finance-serve.service is not running", self.run_script("status finance", works=False))
        (self.fake / "system-enabled-kaylee-finance-serve.service").unlink()
        self.assertIn("tools:    off", self.run_script("status finance"))

        (self.fake / "system-enabled-kaylee-finance-backup.timer").unlink()
        self.assertIn("kaylee-finance-backup.timer is off", self.run_script("status finance", works=False))

    def with_ibkr(self, expires="2099-01-01"):
        """Settings with an account that is read from Interactive Brokers."""
        self.etc.mkdir(parents=True, exist_ok=True)
        settings = (REPO / "finance/example.toml").read_text()
        for line in ("[ibkr]", 'query_id = "123456"', 'source = "ibkr"'):
            self.assertIn(f"#{line}\n", settings)
        start = settings.index('#[[account]]\n#name = "IBKR"')
        settings = settings[:start] + settings[start:].replace("#", "")
        settings = settings.replace("#[ibkr]", "[ibkr]").replace("#query_id", "query_id")
        settings = settings.replace('#token_expires_on = "2027-12-19"', f'token_expires_on = "{expires}"')
        settings = settings.replace('#key_expires_on = "2027-12-19"', 'key_expires_on = "2099-01-01"')
        (self.etc / "finance.toml").write_text(settings)

    def test_an_account_at_ibkr_is_set_up_too(self):
        command = (
            'systemd-ask-password -n "IBKR token:" | sudo systemd-creds encrypt --name=ibkr-flex-token - '
            "/etc/credstore.encrypted/ibkr-flex-token"
        )
        start = "sudo /usr/bin/systemctl start kaylee-finance-ibkr.service"
        enable = "sudo /usr/bin/systemctl enable --now kaylee-finance-ibkr.timer"
        # Nothing about it without such an account.
        self.assertNotIn("IBKR token", self.run_script("setup finance", FINANCE_ALL))
        self.assertNotIn("ibkr", " ".join(self.calls("sudo")))
        self.ran("kaylee-finance-sync@regular.service", 1)
        self.with_ibkr()
        os.utime(self.etc / "finance.toml", (time.time() - 3600,) * 2)
        # A run that fails is said. The timer is on by then, as systemd would forget the run without it.
        self.set("ibkr-fails", "")
        output = self.run_script("setup finance", ["y"] * 3)
        self.assertIn(command, output)
        self.assertIn("journalctl -u kaylee-finance-ibkr.service", output)
        self.assertIn("The IBKR account is not read yet", output)
        self.assertEqual(self.calls("sudo")[-2:], [enable, start])
        (self.fake / "ibkr-fails").unlink()
        # A run that found another sync at work read nothing, though systemd calls it a success.
        self.set("ibkr-code", "75")
        self.assertIn("Nothing was read with these settings", self.run_script("setup finance", ["y", "y"]))
        (self.fake / "ibkr-code").unlink()
        # `systemctl start` waits for a run that is going already. If that began before the settings changed, it read
        # the earlier ones.
        self.set("ibkr-started", str(int(time.time()) - 7200))
        self.assertIn("Nothing was read with these settings", self.run_script("setup finance", ["y", "y"]))
        (self.fake / "ibkr-started").unlink()
        # All in one go, as the first time.
        for name in ("system-enabled", "system-active"):
            (self.fake / f"{name}-kaylee-finance-ibkr.timer").unlink()
        (self.fake / "show-kaylee-finance-ibkr.service").unlink()
        self.assertIn("ok     the IBKR account was read", self.run_script("setup finance", ["y"] * 3))
        # Again: nothing to ask, and how a new token goes in.
        self.forget_calls()
        output = self.run_script("setup finance")
        self.assertNotIn("[y/N] ", output)
        self.assertIn(command, output)
        self.assertEqual(self.calls("sudo"), [])
        # The settings changed since that run started, perhaps to another query: it is read again. A run that had
        # started already when they changed read the earlier ones, though it ended later.
        now = int(time.time())
        for started, ended in ((now - 300, now - 200), (now - 120, now - 60)):
            os.utime(self.etc / "finance.toml", (now - 90, now - 90))
            self.set(
                "show-kaylee-finance-ibkr.service",
                f"Result=success\nExecMainStartTimestamp=@{started}\nExecMainExitTimestamp=@{ended}\nExecMainStatus=0",
            )
            self.forget_calls()
            self.run_script("setup finance", ["y", "y"])
            self.assertEqual(self.calls("sudo"), [start])

    def test_status_of_an_account_at_ibkr(self):
        self.run_script("setup finance", FINANCE_ALL)
        for unit in ("sync@regular", "sync@reread", "backup", "ibkr"):
            self.ran(f"kaylee-finance-{unit}.service", 1)
        self.with_ibkr()
        output = self.run_script("status finance", works=False)
        self.assertIn("kaylee-finance-ibkr.timer is off", output)
        # On from the next start of the host, but stopped now, it reads nothing either.
        self.set("system-enabled-kaylee-finance-ibkr.timer", "")
        self.assertIn("kaylee-finance-ibkr.timer is off", self.run_script("status finance", works=False))
        self.set("system-active-kaylee-finance-ibkr.timer", "")
        output = self.run_script("status finance")
        self.assertIn("ibkr:     60 minutes ago, ok", output)
        self.assertIn("token:    expires 2099-01-01", output)
        # Redbark has no brokerage account to read then.
        self.assertNotIn("holdings:", output)
        self.assertIn("All well", output)
        self.ran("kaylee-finance-ibkr.service", 1, "exit-code", 77)
        self.assertIn("IBKR refused the token", self.run_script("status finance", works=False))
        self.ran("kaylee-finance-ibkr.service", 1, "exit-code", 78)
        self.assertIn("Flex query need a fix", self.run_script("status finance", works=False))
        # Another sync held the lock: systemd calls it a success, but nothing was read.
        self.ran("kaylee-finance-ibkr.service", 1, code=75)
        output = self.run_script("status finance")
        self.assertIn("ibkr:     60 minutes ago, skipped", output)
        self.assertIn("the last ibkr did nothing", output)
        self.ran("kaylee-finance-ibkr.service", 1)
        self.with_ibkr(expires="2026-01-01")
        self.assertIn("the IBKR token expired on 2026-01-01", self.run_script("status finance", works=False))

    def test_the_ibkr_timer_is_stopped_for_a_restore_and_named_by_remove(self):
        token = "/etc/credstore.encrypted/ibkr-flex-token"
        self.run_script("setup rc", RC_ALL)
        self.forget_calls()
        # Without any finance settings, and no timer: but a token from before can still be there.
        output = self.run_script("remove", ["y"])
        self.assertNotIn("kaylee-finance-ibkr.timer", output)
        self.assertIn(f"sudo /usr/bin/rm -f {token} ", output)
        self.assertNotIn("error", output)
        self.with_ibkr()
        output = self.run_script("remove", ["y"])
        self.assertIn(f"disable --now {FINANCE_TIMERS} kaylee-finance-ibkr.timer kaylee-finance-serve.service", output)
        # Out of the settings, but with its timer still on.
        (self.etc / "finance.toml").unlink()
        self.set("system-enabled-kaylee-finance-ibkr.timer", "")
        output = self.run_script("remove", ["y"])
        self.assertIn("kaylee-finance-ibkr.timer", output)
        self.assertNotIn("error", output)
        (self.fake / "system-enabled-kaylee-finance-ibkr.timer").unlink()
        backup = "/var/lib/kaylee-finance/backups/finance-2027-01-31.db.age"
        self.assertIn("start kaylee-finance-ibkr.service", self.run_script("finance ibkr"))
        # Also a timer that runs now, but is off from the next start of the host.
        for state in ("enabled", "active"):
            self.set(f"system-{state}-kaylee-finance-ibkr.timer", "")
            output = self.run_script(f"finance restore {backup}")
            for verb in ("stop", "start"):
                self.assertIn(f"sudo /usr/bin/systemctl {verb} {FINANCE_TIMERS} kaylee-finance-ibkr.timer", output)
            (self.fake / f"system-{state}-kaylee-finance-ibkr.timer").unlink()
        self.assertEqual(self.calls("sudo"), [])

    def test_the_finance_commands_only_show_what_to_run(self):
        self.assertIn(
            "sudo /usr/bin/systemctl start kaylee-finance-sync@check.service", self.run_script("finance check")
        )
        backup = "/var/lib/kaylee-finance/backups/finance-2027-01-31.db.age"
        output = self.run_script(f"finance restore {backup}")
        self.assertIn(f"sudo cat \"$1\" | age -d -i <(systemd-ask-password", output)
        self.assertIn(f"sudo -u kaylee-finance {self.lib}/kaylee-finance restore' - {backup}", output)
        self.assertIn(f"sudo /usr/bin/systemctl stop {FINANCE_TIMERS}", output)
        self.assertIn(f"Start the timers again, and check:\n\n    sudo /usr/bin/systemctl start {FINANCE_TIMERS}\n", output)
        # With the read service on, step 1 stops it, so step 3 starts it again.
        self.set("system-enabled-kaylee-finance-serve.service", "")
        output = self.run_script(f"finance restore {backup}")
        self.assertIn(f"sudo /usr/bin/systemctl start {FINANCE_TIMERS} kaylee-finance-serve.service\n", output)
        for wrong in ("finance restore backups/x.age", "finance restore /x/$(id).age", "finance restore", "finance x"):
            self.run_script(wrong, works=False)
        self.assertEqual(self.calls("sudo"), [])
        # It only asks systemd; it changes nothing.
        self.assertEqual({call.split()[1] for call in self.calls("systemctl")}, {"is-enabled", "is-active"})


class Supervisor(unittest.TestCase):
    """rc-run.sh, which keeps Claude running, with a fake Claude that only waits."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = pathlib.Path(temp.name)
        (self.home / ".config/kaylee/rc").mkdir(parents=True)
        (self.home / ".config/kaylee/rc/test.env").write_text('RC_FOLDER="$HOME"\n')
        fake = self.home / ".local/bin/claude"
        fake.parent.mkdir(parents=True)
        fake.write_text(
            f"#!/bin/sh\ncase $1 in auth) echo '{SIGNED_IN}' ;; --version) echo 2.1.400 ;; *) exec sleep 60 ;; esac\n"
        )
        fake.chmod(0o755)
        self.files = [self.home / "run" / f"claude-rc-test.{kind}" for kind in ("pid", "version")]

    def start(self):
        process = subprocess.Popen(
            [REPO / "deploy/bin/rc-run.sh", "test"],
            env={
                "PATH": f"{self.home}/.local/bin:/usr/bin:/bin",
                "HOME": str(self.home),
                "XDG_RUNTIME_DIR": str(self.home / "run"),
            },
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(process.kill)
        for _ in range(100):
            if all(file.exists() and file.read_text() for file in self.files):
                return process
            time.sleep(0.1)
        self.fail("it did not start")

    def test_it_keeps_its_files_and_logs_outside_the_repo(self):
        process = self.start()
        self.assertEqual(self.files[1].read_text(), f"dev {process.pid}\n")
        process.terminate()
        self.assertEqual(process.wait(20), 0)
        self.assertEqual([file for file in self.files if file.exists()], [])
        self.assertIn("received SIGTERM", (self.home / ".local/state/kaylee/rc-test.log").read_text())

    def test_stopping_leaves_the_files_of_the_next_run(self):
        """After a quick restart, the next run has written its own before this one is done."""
        process = self.start()
        for file in self.files:
            file.write_text("1 2\n")
        process.terminate()
        self.assertEqual(process.wait(20), 0)
        self.assertEqual([file.read_text() for file in self.files], ["1 2\n", "1 2\n"])


class AsRoot(unittest.TestCase):
    def test_the_scripts_refuse_root(self):
        with tempfile.TemporaryDirectory() as temp:
            fake = pathlib.Path(temp) / "id"
            fake.write_text("#!/bin/sh\necho 0\n")
            fake.chmod(0o755)
            for script, command in (("setup.sh", "setup rc"), ("setup.sh", "setup mcp"), ("service.sh", "status")):
                done = subprocess.run(
                    [REPO / "deploy/bin" / script, *command.split()],
                    env={"PATH": f"{temp}:/usr/bin:/bin", "HOME": temp},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(done.returncode, 1)
                self.assertIn("run as root", done.stderr)


if __name__ == "__main__":
    unittest.main()
