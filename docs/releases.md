# Releases

Publishing a release on GitHub builds the Arch package, signs it, attaches it to the release, and updates Kaylee's own
pacman repo. Each machine then gets it with its next `pacman -Syu`. Nothing is built or signed on a developer's machine.

## Cutting a release

The quick way is the **release skill** (`.claude/skills/release/SKILL.md`): ask an agent in this repo to draft the next
release. It checks CI, suggests the version, writes the notes and creates a **draft**. You read it and publish it.

By hand:

1. Check that CI passed on the newest commit of `main`. The release builds whatever `main` is at when you publish.
2. **Releases > Draft a new release**. Type a new tag, `vMAJOR.MINOR.PATCH`, with target `main`: patch for fixes, minor for
   something new. A change is breaking when something has to be redone by hand on each machine, or a tool or command is
   gone. While the last release is 0.x, a breaking change gets a minor version, and the notes say what breaks. Go to 1.0
   only when the owner asks. From 1.0 on, a breaking change gets a major version.
3. Write the notes, and **Publish release**.

That starts `.github/workflows/release.yml`:

| Job | What it does | What it can reach |
| - | - | - |
| `version` | Refuses a tag that is not `vX.Y.Z` or not on `main`, and pre-releases | Reads the repo |
| `build` | Compiles the server in a clean Arch container, with the Rust version in `rust-toolchain.toml`. Another user there, who runs no code of the dependencies, makes the package. Then tests it | Reads the repo. No key, as it compiles other people's code |
| `publish` | Signs the package, attaches it to the release, then updates the pacman repo, with the database last | The signing key, and writing to releases |

If a run stops halfway, run it again. A package that is attached to its release already is used again, not replaced,
and the pacman repo never goes back to an older version.

After the first release, and after changes to the installer, check that people can install it:

```sh
docker run --rm -v "$PWD":/src:ro -w /src archlinux:base-devel .github/scripts/install-arch-test.sh --live
```

## How it fits together

- **The version is only in the tag.** `Cargo.toml` and the `PKGBUILD` do not change. The build puts it in
  `/usr/lib/kaylee/version` and in the server. A build from a checkout calls itself `dev`.
- **The pacman repo is a release too**, tagged `pacman`. It holds the newest package, the signed database, and
  `install-arch.sh`. It is marked as a pre-release, so that it never counts as the latest one.
- **Going back** uses the package that is attached to each release, see [Installing](install.md#update-go-back-remove).
- **Updates restart nothing.** The package has no install script. pacman's own systemd hook reloads the units, and the
  running services go on until `kaylee restart` or a reboot. Remote Control and the server record the version they
  started with, so `kaylee status` can say which still run an older one.
- **Settings belong to the user.** The package only has examples, in `/usr/share/kaylee`. `kaylee setup` copies them
  once. That includes the guard for Proton Mail Bridge: in `/usr/lib/systemd/user` it would change the keyring of any Proton
  Mail Bridge on the machine.

## What you trust

`kaylee approve`, `kaylee approve-machine` and `kaylee tool` run as root, from a file in this package. What stands between that and everybody else:

- pacman installs only packages and databases that are signed with the key that `install-arch.sh` names.
- Only GitHub's `release` environment has that key, and only jobs on `main` and on `v*` tags can use it. `publish` refuses any other key.
- The package runs nothing as root when it is installed, updated or removed. `packaging/test-package.sh` checks in every
  build that it has no install script, and exactly the files that are listed there.
- Compiling runs code of the dependencies. It cannot reach the other files of the package, such as the one that runs as
  root: `packaging/in-container.sh` takes only the two compiled programs from it, and `packaging/test-package.sh`
  compares the rest with the repo.

**What remains, first: the programs themselves.** A bad dependency would be in the compiled server, which runs as you,
or in `kaylee-finance`, which runs as its own user with the bank data, the Redbark key and IBKR's token; never as
root. Each `Cargo.lock` pins every dependency, so it changes only with a commit.

**And whoever can publish a release, push to `main` or push a `v*` tag with the owner's GitHub login can change what root
runs on every machine with Kaylee.** An agent with that login can too. Protecting `main` alone would not change that: a tag
can be on any commit, and brings that commit's own workflow, which then gets the signing key. To see what an update changes before installing it:
`git diff v1.2.2 v1.2.3 -- mcp/kaylee/kaylee`.

## Once, before the first release

The owner does this, not an agent. It makes the signing key, and gives it to GitHub's `release` environment. Run it in `bash`,
in a checkout of the branch that should get the public half. Do not use the checkout that a service still runs from.

```sh
export GNUPGHOME="$(mktemp -d)"
gpg --batch --passphrase '' --quick-generate-key "Kaylee pacman repo" ed25519 sign never
fingerprint="$(gpg --with-colons --list-keys | awk -F: '$1 == "fpr" { print $10; exit }')"

# The public half, for the repo. Commit both files.
gpg --armor --export "$fingerprint" > packaging/pacman-signing-key.asc
sed -i "s/^key_fingerprint=.*/key_fingerprint=$fingerprint/" packaging/install-arch.sh

# The environment, which only main and v* tags can use.
repo=AlexSandilands/kaylee
gh api -X PUT "repos/$repo/environments/release" --input - \
  <<< '{"deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}'
gh api "repos/$repo/environments/release/deployment-branch-policies" -f name=main -f type=branch
gh api "repos/$repo/environments/release/deployment-branch-policies" -f name='v*' -f type=tag

# The secret half. Keep a copy in your password manager: without it, every machine has to trust a new key.
gpg --armor --export-secret-keys "$fingerprint" | gh secret set PACMAN_GPG_PRIVATE_KEY --env release --repo "$repo"
gpg --armor --export-secret-keys "$fingerprint"

gpgconf --kill all; rm -rf "$GNUPGHOME"; unset GNUPGHOME
```

Then protect the tags, so that a published version cannot be moved to another commit:

```sh
gh api "repos/$repo/rulesets" --input .github/rulesets/release-tags.json
```

### A new key

If this one is lost or leaked, in this order:

1. Run the first block again, without the part about the environment, which exists already. Set `repo=AlexSandilands/kaylee`
   by hand. The ruleset stays too. Get the two changed files into `main`.
2. Publish a new version. Only a release signs the package and the database with the new key, and puts the new
   `install-arch.sh` in the pacman repo. Until then, installing fails, and updates go on with the old key.
3. On each machine: download `install-arch.sh` again and run it, as in [Installing](install.md#install). It trusts the new key
   and updates Kaylee.
4. Then, on each machine: `sudo pacman-key --delete <old fingerprint>`. After a leak, do not put this off: until then the machine
   accepts anything that is signed with the old key. From then on, it refuses the packages of older releases, so there
   is no going back to a version from before the new key.

## Branch rules and Dependabot

`main` takes only pull requests, merged by squash or rebase once CI's `check` job has passed. The rules are in
`.github/rulesets/main.json`, and nobody can bypass them. The owner turns them on, and Dependabot's alerts and security
updates, not an agent. It is done once, when the `check` job is on `main`:

```sh
repo=AlexSandilands/kaylee
gh api "repos/$repo/rulesets" --input .github/rulesets/main.json
gh api -X PUT "repos/$repo/vulnerability-alerts"
gh api -X PUT "repos/$repo/automated-security-fixes"
```

A pull request that was open before then needs a new push before `check` reports on it. The monthly updates need
nothing: GitHub reads `.github/dependabot.yml`.

After a change to `main.json`, update the ruleset that is there:

```sh
id=$(gh api "repos/$repo/rulesets" --jq '.[] | select(.name == "main") | .id')
gh api -X PUT "repos/$repo/rulesets/$id" --input .github/rulesets/main.json
```

## Why this way

| Instead of | Why not |
| - | - |
| A script that copies files to `~/.local/share` | No signatures, and its own code for updates, going back and removing. The root script needs a place that only root can write in any case |
| `makepkg -si` on each machine | Root would install what was compiled under your own user, where any program can have changed it. And each machine would need Rust |
| The AUR | Public, for a setup that fits one person, and it compiles on each machine |
| One release channel more, for testing | `deploy/dev.sh` and the container tests cover that for now |
