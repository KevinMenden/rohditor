# MCP server

An AI agent outside Rohditor, such as Claude Code or Claude Desktop, can look at and edit your
photos through Rohditor's [MCP](https://modelcontextprotocol.io) server.

![The Agents setting, turned on, in the settings](../images/mcp-server.png)

To chat with an agent inside the app, use the [Agent panel](agent-panel.md) instead. It needs none
of this.

## Connect an agent

1. Under **Settings → Editing**, turn on **Allow agents to edit photos**. Keep Rohditor open.
2. Find the program `rohditor-desktop`:
   - **Linux:** `~/.local/bin/rohditor-desktop`, or where you extracted it
   - **macOS:** `/Applications/Rohditor.app/Contents/MacOS/rohditor-desktop`
   - **Windows:** `rohditor-desktop.exe` in the folder you extracted
3. Add it to your agent, with `mcp` as its only argument. For Claude Code:

   ```console
   claude mcp add --scope user rohditor -- /path/to/rohditor-desktop mcp
   ```

   For Claude Desktop, open **Settings → Developer → Edit Config**, add this and restart it:

   ```json
   {
     "mcpServers": {
       "rohditor": { "command": "/path/to/rohditor-desktop", "args": ["mcp"] }
     }
   }
   ```

4. Ask the agent, for example: *Which photo is open in Rohditor?*

## What an agent can do

- See photos, their metadata and their histograms
- Change adjustments, add, adjust and remove mask layers, copy edits, and use presets and
  [style skills](style-skills.md)
- Edit a photo or one of its [virtual copies](../editing/virtual-copies.md): each is listed on its
  own, and changing one leaves the other as it is
- Export, but only after you confirm. Existing files are never replaced.

Rohditor also brings a skill, `edit-photos`, that teaches the agent how to approach an edit. You do
not need to set it up. Agents that support skills from MCP servers list it with your
[style skills](style-skills.md), and others read it through a tool.

## Without the app

`rohditor-cli mcp` works on folders while the app is closed. You need to
[build it from source](https://github.com/KevinMenden/rohditor#build-from-source).

```console
cargo build --release -p rohditor-cli
claude mcp add --scope user rohditor -- /path/to/rohditor-cli mcp --root ~/Pictures
```

- Agents can only reach the folders you give with `--root`. Repeat it for more.
- If your agent's app cannot ask you to confirm, exports are refused. `--allow-export` allows them
  without asking.
- While the app is open with agent edits on, `rohditor-cli mcp` uses the app instead and ignores
  both options.
