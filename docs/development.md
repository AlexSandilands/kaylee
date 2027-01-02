# Development

The installed Kaylee uses nothing from a checkout of this repo, so editing files and switching branches here does not
affect it. A change reaches a machine through a [release](releases.md). How the code is laid out, and how to keep it
that way: [architecture.md](architecture.md).

## Trying a checkout

To run a checkout next to an installed Kaylee, with its own settings, logs, tmux socket and port, all in `.dev/`:

```sh
deploy/dev.sh rc         # Remote Control; stop it with: deploy/dev.sh rc-stop
deploy/dev.sh mcp        # the MCP server, on port 8766
```

Its Remote Control runs as tmux session `claude-rc-dev` on the socket `kaylee-dev`, apart from the installed one's
`claude-rc-<instance>` sessions on `kaylee`.

## Checks

CI runs these, and so should you before a commit, for what you changed:

```sh
(cd mcp/kaylee && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
(cd finance && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
python3 deploy/test/test_setup.py
shellcheck -x -P SCRIPTDIR deploy/*.sh deploy/bin/*.sh packaging/*.sh .github/scripts/*.sh
mkdir -p /tmp/kaylee-package
docker run --rm -v "$PWD":/src:ro -v /tmp/kaylee-package:/out -w /src archlinux:base-devel packaging/in-container.sh 0.0.0
docker run --rm -v "$PWD":/src:ro -w /src archlinux:base-devel .github/scripts/pacman-repo-test.sh
docker run --rm -v "$PWD":/src:ro -w /src archlinux:base-devel .github/scripts/install-arch-test.sh
```

The `in-container.sh` line builds the package in a clean container and installs it there. It also checks Kaylee
Finance's user, folders and units, and fails if `systemd-analyze security` scores a unit above 2.0. The backup round
trip in `finance/` needs `age`; without it, that one test says it skipped (CI has it). With `age` elsewhere:
`KAYLEE_TEST_AGE_DIR=<folder with age and age-keygen> cargo test`.

## CI

`.github/workflows/ci.yml` has five jobs and a sixth that waits for them:

| Job | Runs |
| - | - |
| `server` | `cargo fmt`, `clippy` and the tests of `mcp/kaylee` |
| `finance` | The same for `finance/`, with `age` installed for the backup round trip |
| `secrets` | Fails on anything in the repo that looks like a Redbark key |
| `scripts` | shellcheck, and `deploy/test/test_setup.py` |
| `package` | Builds the Arch package, runs the pacman repo through a few releases, and runs the installer |
| `check` | Passes only if all the others did. It is the only check that the branch rules require |

- **A new job goes in the `needs` of `check`**, or nothing requires it.
- **No path filters.** A required check that never reports blocks the pull request.
- **Branch rules** for `main`, and how the owner turns them on: [releases.md](releases.md#branch-rules-and-dependabot).

## What the tests do not cover

The automated tests use fakes, so they do not cover the real services: Tailscale, AuthKit, Claude, T3,
systemd, `sudo` and Proton's mail app. Check each in your own setup with the [setup steps](setup.md).

- With T3 Code 0.1.19-nightly.20270101.7146, `kaylee t3-login` and the T3 lines of `kaylee check` were tried by hand on a separate,
  empty T3 server: without a browser, and in headless Chrome through another local port, with a small forwarder in place of
  `ssh -L`. With 0.1.16-nightly.20261211.6081, only in a browser. Starting, messaging and stopping a real thread through Kaylee was not.
- Of [other machines](other-machines.md), only `kaylee projects` was tried with a real link, and it listed the machine.
  Everything else about them comes from T3's source and from tests with a fake T3: no thread was started on one yet.
- WorkOS does not document whether it accepts the changing port that Claude Code signs in on. If it refuses,
  [step G](setup.md#g-claude-code-on-another-tailnet-device) fails at the sign-in, and Claude Duet is not affected.
- `kaylee claude-mail` was checked with a fake server and a throwaway Claude Code folder with a made-up sign-in and a
  fake Claude API: only the mail server's tools were left, they worked, and the hooks and plugin set up there did not
  run. It was not signed in to a real Claude account.
- The [mail change tools](mail.md#changing-mail) were tested against a fake app. Against the real one (Proton Mail
  Bridge, December 2026), the IMAP commands they send were tried by hand on a test message: adding and taking off a
  label, moving to Archive and back, and the read and star flags. The tools themselves have not run against it yet.
- [Step E6](setup.md#e-claude) comes from the documentation only.
- Kaylee Finance was built and tested against a fake Redbark and a fake IBKR, and has read one real IBKR account. What
  that leaves open is in finance.md, for [Redbark](finance.md#not-checked-against-the-real-redbark) and for
  [IBKR](finance.md#not-checked-against-the-real-ibkr).
- That removing old backups leaves the times of the others alone, which [the backup tool](tools.md#backups) relies on, was
  tried by hand with restic 0.20.0 on a throwaway repository, in January 2027: `forget --keep-daily 3 --prune` removed
  three of six snapshots, and the files of the other three kept their times. No pack had to be rewritten in that run.
- `kaylee setup` was checked with fakes for what it calls, and Remote Control's part also with real systemd in a
  container. `kaylee setup mail` has not run against the real Proton app yet.
