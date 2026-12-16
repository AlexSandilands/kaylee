# Other machines

T3 on the host can be [linked](https://github.com/pingdotgg/t3code/blob/main/docs/user/remote-access.md#link-another-environment) to
T3 on another machine, and passes Kaylee's calls on to it. So one connector is enough, and the other machine needs no Kaylee, no
public address and no monthly sign-in. Aboard, mail and requests for projects stay on the host.

**What you allow with this:** whoever can use the connector can then also start agents on that machine, in **every project that T3
has there**, also in ones that are added later. An agent there runs as the user of T3 on that machine, and can reach all that this
user can. See [Risks](security.md#risks).

## Linking and approving

Two steps, and both are yours. No tool of Kaylee links a machine or approves one.

1. **Link it in T3**, on the host: Settings > Environments > Linked environments > Link. One way is enough, from the host to the other
   machine. Choose the link's access:

   | Access | What Kaylee can do there |
   | - | - |
   | Full access | Start threads in the mode that the project has there. Message, stop and settle **every** thread in the projects there |
   | Auto | Start threads, at most in Auto. Change only threads that came through this link |
   | Auto-accept edits, or Supervised | The same, at most in that mode. Starts with `worktree=false` and outside a project are refused, as they need Auto, and a start that leaves out `worktree` goes to a new worktree |
   | Read only | Only list, search and read threads. She cannot start, message, stop or settle any |

   Reading is not limited: with any access, she can read all threads in the projects there. Below Full access, T3 also skips the
   setup scripts of the projects.
2. **Approve it**, on the host. `kaylee projects` shows each linked machine with its T3 id and the command:

   ```sh
   sudo /usr/bin/kaylee approve-machine bridge T3-ID
   ```

   It says what you allow and asks you to type the name. You can choose another name than T3 has. The server picks it up by itself.
   `kaylee check` then shows whether the machine answers, the link's access, and how many days it has left. A problem there is a
   `note`, not a failure, as the host works without it.

Threads outside any project need an approval of their own: the same command with `scratch` at the end, at once or later. Until then,
Kaylee neither starts nor shows any there.

Approvals are in `/etc/kaylee/machines`, one `NAME T3-ID` or `NAME T3-ID scratch` per line. The file belongs to root and is
checked like the list of projects. The id counts, not the name, so another machine that calls itself `bridge` gets nothing. If the
file is damaged, the host itself goes on working. Never approve the host's own id: that would open all its projects, also the ones you
did not approve. `kaylee projects` does not offer it.

**To take a machine off**, delete its line with `/usr/bin/sudoedit /etc/kaylee/machines`. That works at once for new calls, but does not
stop agents that are running there. Removing the link in T3 stops Kaylee too, and everything else that uses the link.

## Using one

- **Ask for it by name:** "start a thread on bridge". `kaylee_projects_list` shows the approved machines, whether they answer, and
  their projects.
- **Projects there** go by the last part of their folder, not by their title in T3. If two have the same name, neither can be used until
  you rename a folder or take one out of T3. A project in a folder called `scratch` is left out. A new worktree there always starts
  from `origin/main`, as Kaylee cannot look into the project. If she cannot read the link's access, a start that leaves out
  `worktree` goes to a new worktree. `kaylee cleanup` does not reach the machine.
- **Thread ids** start with the machine's name, as in `bridge/…`, so that messages and stops go to the right one. If you
  approve the machine under another name, ids from before no longer work.
- **If it does not work,** the answer says why: the machine does not answer, is not linked, its link has expired, the link does not
  allow it, or links are switched off in T3. Kaylee never falls back to the host.
- **Links expire** after 30 days without use. Then link the machine again in T3. The approval stays.
