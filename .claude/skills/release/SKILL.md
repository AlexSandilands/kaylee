---
name: release
description: Draft the next release of Kaylee on GitHub, with Highlights above the generated list of changes, for the owner to review and publish. Use when asked to cut, prepare, draft or write the notes for a release, or "what would go in the next release".
---

# Release: draft the next release

The owner publishes releases on GitHub. Publishing builds and signs the package, and every machine with Kaylee gets it
with its next `pacman -Syu`, including the script that runs as root there (docs/releases.md). This skill does
everything before that: it picks the version, writes the notes and creates a **draft**. It never publishes.

The body has two parts:

```markdown
## Highlights

- **`kaylee status` names the mailbox that is locked.** One sentence on what it lets you do.

## After updating

- What has to be done by hand, such as `kaylee restart mcp`, or a setting that changed.

## Details

<GitHub's generated list of pull requests>
```

## Steps

1. **Find the last release**: the newest `vX.Y.Z`. Skip drafts and the `pacman` release, which is the Arch repo.

   ```sh
   gh release list --exclude-drafts --exclude-pre-releases --limit 20 --json tagName,isLatest
   ```

   If there is a draft for the next version already, say so and ask whether to update it instead.

2. **Check CI on main.** The release builds whatever `main` is at when it is published.

   ```sh
   git fetch origin main && git rev-parse origin/main
   gh run list --workflow CI --branch main --commit "$(git rev-parse origin/main)" --json status,conclusion,databaseId,url
   ```

   `--commit` needs the full sha. On `success`, carry on. If it has not finished, write the notes and check again in step 7.
   On anything else, stop, name the failed jobs, and ask.

3. **List what was merged since:**

   ```sh
   gh pr list --state merged --base main --search "merged:>$(gh release view <last> --json publishedAt -q .publishedAt)" \
     --limit 200 --json number,title,labels,body
   git diff <last>..origin/main --stat -- mcp/kaylee/kaylee deploy/systemd
   ```

   The second command shows changes to the script that runs as root, and to the units. Tell the owner about each, with the diff
   of `mcp/kaylee/kaylee` in full.

4. **Suggest the version**, and say which changes decided it: patch for fixes only, minor when something was added. A
   change is breaking when something has to be redone by hand on each machine, or a tool or command is gone. While the
   last release is 0.x, a breaking change gets a minor version, and the notes say what breaks; go to 1.0 only when the
   owner asks. From 1.0 on, a breaking change gets a major version.

5. **Get the Details.** Always pass the last release, or GitHub may pick `pacman`. Leave out its `## What's Changed` heading.

   ```sh
   gh api repos/{owner}/{repo}/releases/generate-notes -f tag_name=v<next> -f target_commitish=main \
     -f previous_tag_name=<last> -q .body
   ```

   For the very first release, leave out `previous_tag_name`.

6. **Write the Highlights and After updating**, in plain words, one bullet per change that the owner would notice. For a
   breaking change, Highlights names what breaks and After updating says what to do about it. Leave out "After updating"
   when a `kaylee restart` is all there is to do. Show the whole body with the version and where CI stands, and wait for
   a yes.

7. **Create the draft.** Check CI again if it had not passed, or if `origin/main` has moved.

   ```sh
   gh release create v<next> --draft --target main --title "Kaylee v<next>" --notes-file <file>
   ```

8. **Hand over** the draft's URL and what is left: read it, tick **Set as the latest release**, and **Publish release**. Say that
   publishing builds whatever `main` is at then. After it: `kaylee status` on each machine after its update says
   which services still run the old version.

## Rules

- Never publish a release, push a tag, or change or delete a published release or its files.
- Never create the draft while CI on that commit has failed or has not finished, unless the owner says to go ahead.
- The tag is `v` and three numbers. There are no pre-releases: the workflow refuses them.
- Details are GitHub's text. Reorder them, but do not rewrite them.
