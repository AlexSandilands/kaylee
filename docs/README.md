# Docs

The first two groups are for people who install and use Kaylee, and the root [README.md](../README.md) links to them.
The last is for people and agents who change this repo; its rules for agents are in [AGENTS.md](../AGENTS.md). The
package installs all of these in `/usr/share/doc/kaylee/docs/`.

## Index

### Using Kaylee

- [Installing](install.md): install, setup, several machines, update, go back, remove, where things are
- [Remote Control](remote-control.md): the service, its settings, running at boot, restarts, logs
- [Kaylee's MCP server](mcp.md): what it does and how it fits together. Start here for the pages below

### The MCP server

- [Tools](tools.md): every tool, which threads and machines they reach, limits, the log, switching a tool off
- [Security and risks](security.md): the sign-in, being on the internet, the risks, who is asked before an agent starts
- [Projects](projects.md): approving the projects that agents may start in
- [T3](t3.md): the monthly sign-in, and what a thread may do
- [Other machines](other-machines.md): agents on machines that T3 on the host is linked to
- [Mail](mail.md): reading Proton mail, and marking, labelling and moving it
- [Finance](finance.md): reading bank accounts from Redbark, and a brokerage account from Interactive Brokers, into a
  database on the host, read only
- [Setup](setup.md): steps A to G, and what to do after an update

### Changing Kaylee

- [Architecture](architecture.md): the code layout, where new code goes, comments, and which tests to write
- [Development](development.md): trying a checkout, the checks, CI, what the tests do not cover
- [Releases](releases.md): cutting one, what you trust, the signing key, branch rules

## Rules

- **Docs describe the code as it is now.** Planned work belongs on the board, not here.
- **Docs change in the same pull request as what they describe.** A new tool, setting, step or file updates its page.
- **Say each thing once**, on the page it belongs to, and link to it from elsewhere. The setup steps keep their letters
  (A to G), as `deploy/bin/setup.sh` and other pages refer to them.
- **Link with relative paths**, and name code by its path (`mcp/kaylee/src/t3/client.rs`).
- **A new page** goes in this index, in the table in [AGENTS.md](../AGENTS.md#docs), and in the list in
  `packaging/test-package.sh`; `packaging/install-files.sh` installs every page in `docs/`.
