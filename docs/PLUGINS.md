# NotchDeck Local Plugins

NotchDeck keeps its core 100% generic so any team or company can plug in their own workflow (Jira, Linear, GitLab/GitHub, Jenkins, internal CI/CD, weekly reports, etc.) without modifying NotchDeck source code.

## Plugin Directory

Plugins are loaded from your local application data directory:

- **macOS**: `~/Library/Application Support/NotchDeck/plugins/<plugin-id>/plugin.json`
- **Windows**: `%APPDATA%\NotchDeck\plugins\<plugin-id>\plugin.json`
- **Linux**: `~/.local/share/NotchDeck/plugins/<plugin-id>/plugin.json`

You can open this directory, enable/disable plugins, uninstall plugins, or one-click install plugins from **Settings → Plugins (插件)**.

## One-Click Install via MCP Server

NotchDeck's built-in MCP server exposes plugin lifecycle tools so any AI agent, IDE skill, or onboarding script can install a company/team plugin in one call — and NotchDeck's UI hot-reloads immediately:

- `install_plugin`: Install or update a plugin from either:
  - `manifest` (JSON object) + optional `files` (`{ "helper.py": "..." }` helper scripts written alongside `plugin.json` and auto-`chmod +x` on Unix), OR
  - `url` (`http(s)://` URL pointing to a `plugin.json` or `{ "manifest": ..., "files": ... }` bundle).
- `list_plugins`: List all installed plugins and their status.
- `toggle_plugin`: Enable or disable a plugin by `id`.
- `remove_plugin`: Uninstall a plugin by `id`.

Example MCP `tools/call` for `install_plugin`:

```json
{
  "name": "install_plugin",
  "arguments": {
    "manifest": {
      "id": "acme-devops",
      "name": "Acme DevOps",
      "version": "1.0.0",
      "tabs": [
        { "id": "jira", "label": "Jira", "sources": ["jira"], "idPrefixes": ["jira-"] }
      ],
      "taskActions": [
        {
          "id": "complete-jira",
          "label": "Done",
          "placement": "both",
          "style": "green",
          "confirm": true,
          "preMarkDone": true,
          "match": { "sources": ["jira"], "excludeStates": ["done"] },
          "command": "python3 {{pluginDir}}/complete.py {{numericId}}"
        }
      ]
    },
    "files": {
      "complete.py": "#!/usr/bin/env python3\nimport sys\nprint(f'Completed {sys.argv[1]}')\n"
    }
  }
}
```

## Manifest Schema (`plugin.json`)

```json
{
  "id": "acme-devops",
  "name": "Acme DevOps",
  "version": "1.0.0",
  "description": "Sync Jira issues, GitHub PRs, and trigger staging deploys.",
  "tabs": [
    {
      "id": "jira",
      "label": "Jira",
      "sources": ["jira"],
      "idPrefixes": ["jira-"],
      "excludeFromAllBadge": false,
      "subTabs": [
        { "id": "this-week", "label": "This Week", "titleContains": "This Week" },
        { "id": "next-week", "label": "Next Week", "titleContains": "Next Week" },
        { "id": "other", "label": "Other", "fallback": true }
      ]
    },
    {
      "id": "github",
      "label": "PRs",
      "sources": ["github", "pr"],
      "idPrefixes": ["gh-pr-"]
    }
  ],
  "pollers": [
    {
      "id": "sync-jira",
      "intervalSec": 60,
      "command": "python3 {{pluginDir}}/sync_jira.py"
    }
  ],
  "refreshRules": [
    {
      "urlContains": "/pull/",
      "command": "python3 {{pluginDir}}/refresh_pr.py {{url}} {{silentFlag}}"
    }
  ],
  "headerActions": [
    {
      "id": "weekly-summary",
      "label": "Weekly Report",
      "title": "Generate weekly summary and copy to clipboard",
      "command": "python3 {{pluginDir}}/weekly_report.py",
      "style": "blue",
      "copyOutput": true,
      "previewOutput": true
    }
  ],
  "taskActions": [
    {
      "id": "mark-done",
      "label": "Done",
      "detailLabel": "Complete Issue",
      "confirmLabel": "Confirm?",
      "placement": "both",
      "style": "green",
      "confirm": true,
      "preMarkDone": true,
      "match": {
        "sources": ["jira"],
        "excludeStates": ["done"]
      },
      "command": "python3 {{pluginDir}}/complete_issue.py {{numericId}}"
    },
    {
      "id": "copy-cli",
      "label": "Copy",
      "placement": "row",
      "style": "default",
      "match": {
        "sources": ["jira"]
      },
      "copyTemplate": "/work-on {{numericId}} {{cleanTitle}}"
    }
  ]
}
```

## Template Variables

### Shell Commands (`command`)
All task values are shell-escaped automatically:
- `{{pluginDir}}`: Absolute path to the plugin's folder
- `{{silentFlag}}`: `--silent` when triggered by user action, empty otherwise
- `{{id}}`, `{{numericId}}`, `{{title}}`, `{{url}}`, `{{source}}`, `{{state}}`, `{{targetBranch}}`

### Copy Templates (`copyTemplate`)
Expanded on the frontend and copied directly to the clipboard:
- `{{id}}`, `{{numericId}}`, `{{title}}`, `{{cleanTitle}}`, `{{url}}`, `{{firstDetailLine}}`

## Matching Rules (`taskActions[].match`)
- `sources`: case-insensitive match against `task.source`
- `idPrefixes`: prefix match against `task.id`
- `states` / `excludeStates`: match against `running | done | failed | pending | warning`
- `urlContains` / `detailContains` / `excludeDetailContains`: supports `|`-separated OR substrings (e.g. `"repo-a|repo-b"`)

## Action Styles & Placement
- `placement`: `"row"` | `"detail"` | `"both"`
- `style`: `"default"` | `"blue"` | `"green"` | `"purple"` | `"check"` | `"primary"`
- `confirm`: require a second click within 4 seconds before executing
- `preMarkDone`: optimistically mark the task done silently before running the command
