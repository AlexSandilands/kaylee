#!/usr/bin/env bash
# Claude Code with Kaylee's four mail tools and nothing else: no shell, files or web, none of the MCP
# servers and claude.ai connectors that other sessions get, and no settings, so no hooks or plugins either.
# So what a mail says has nothing to work with. A question can be given as an argument.
set -euo pipefail

export ENABLE_CLAUDEAI_MCP_SERVERS=false
# An empty folder: not the one with the mail password.
folder="$HOME/.local/share/kaylee-claude"
install -d -m 700 "$folder"
cd "$folder"
# shellcheck disable=SC2016 # the inner shell expands it
exec claude --setting-sources "" --tools "" --allowedTools "mcp__kaylee-mail__*" --mcp-config '{
  "mcpServers": {
    "kaylee-mail": {
      "command": "sh",
      "args": ["-c", "set -a; . \"$HOME/.config/kaylee/kaylee.env\"; exec /usr/local/bin/kaylee mail"]
    }
  }
}' --strict-mcp-config "$@" # an option that takes no value goes last, or it would swallow the question
