# Using Redwood

## Saved connections

Enter a URL such as `redis://localhost:6379/0`. The last number selects the database. Use `rediss://alice@cache.example.org:6380/1` for TLS with an ACL user and system trust.

Click a connection to open it or resume your session. Each connection keeps its own database, key tree, drafts, console history and SSH tunnel. The pencil opens settings. The unplug button closes that session.

Read-only mode disables edits and limits console commands. Use Redis ACLs to enforce permissions.

| Client | Connection file |
| --- | --- |
| Linux | `~/.config/redwood/connections.json`. If it doesn't exist, Redwood honors an absolute `XDG_CONFIG_HOME`. |
| macOS | `~/Library/Application Support/Redwood/connections.json` |
| Docker | [`/data/connections.json`](docker.md#keep-connections-across-upgrades) |

The desktop app saves passwords in macOS Keychain or Linux Secret Service via `secret-tool`. When neither is available, Redwood stores credentials in private plaintext files under `$XDG_DATA_HOME/redwood/credentials`, normally `~/.local/share/redwood/credentials`. Leave the password field empty to reuse a saved password or choose **Forget** to remove it.

For SSH, enter an OpenSSH alias or `user@host` and the Redis address as seen from that host. Configure keys, known hosts and ports for the account running Redwood. SSH tunnels support standalone `redis://` connections. Connect directly for TLS or Cluster.

## Find and edit keys

Redwood groups keys by colon. Expand `geo`, then `snapshot`, to find `geo:snapshot:airports`. Use the folder's **+** button to create a key with that prefix.

Typing filters loaded keys without regard to case. Press Enter to scan Redis. Explicit patterns such as `user:*` are case-sensitive. Choose **Scan more** to continue. Folder counts and bulk selection cover loaded results only.

Click a key in the tree or double-click a table row to inspect it. Click the string size to switch between SI units and exact bytes. The TTL counts down locally. Reload to pick up changes from other clients.

![Search results in a formatted JSON value](large-json.png)

Redwood loads the full string into memory. For values above 32 KiB, search or jump to a byte offset before choosing **Edit**. Saving formatted JSON writes the formatting and keeps the TTL. **Export** downloads the original bytes, excluding unsaved edits.

The editor shows binary data as `hex:00ff`. To store a literal string beginning with `hex:` or `text:`, prefix it with `text:`.

Select several keys to copy names, change expiry or delete in batches. **Stop** cancels unsent work. Completed changes remain applied. If the connection drops, refresh before retrying.

## Console

Tab completes commands and loaded keys. Quote arguments that contain spaces. Redwood asks for confirmation on recognized destructive commands. Other commands, including scripts, run on Enter.

Each command opens a fresh connection to the selected database. Transactions and subscriptions cannot span commands. **Copy** takes up to 256 KiB of a reply.

## Cluster and server metrics

Connect to one node on db0. Redwood uses `INFO` and `CLUSTER SLOTS` to discover the cluster. It needs access to every advertised primary. Renames and multi-key commands must stay within one hash slot. Commands without a key run on one primary.

**Overview** shows primary totals and links each primary to its replicas. Select a node for its charts and raw `INFO` response. Choose **Cluster** to return to the graph. Redwood queries replicas only while Overview is open.

![Server metrics and INFO fields for a single Redis instance](overview.png)

Hover over a chart to compare all four metrics at that instant. Drag across server info cells to copy rows into a spreadsheet. **Copy INFO** copies the entire response, even with a filter active.

## Keyboard shortcuts

On macOS, use Command wherever the table shows Ctrl.

| Shortcut | Action |
| --- | --- |
| Ctrl+1 / Ctrl+2 / Ctrl+3 | Browser / Console / Overview |
| Ctrl+N | Add a connection |
| Ctrl+F | Search a large value or filter keys |
| Ctrl+Shift+F | Filter keys while viewing a large value |
| Ctrl+R | Refresh keys and server statistics |
| Ctrl+K / Ctrl+S | Create a key / save edits |
| Ctrl+click / Shift+click | Toggle a key / select a range |
| Ctrl+A / Ctrl+C | Select loaded table results / copy names |
| Space / Enter | Select a table row / inspect the key |
| Delete | Review deletion of selected keys |
| Esc / Ctrl+W | Return to the table / close the key tab |

Use F6 and Shift+F6 to move between panes. Tab moves between controls. Arrow keys move within groups, expand folders, resize the sidebar divider and review chart samples. The desktop app supports macOS Accessibility and Linux AT-SPI.

Redwood targets Redis 6.0.6 or later. Atomic editor writes require `EVAL`. Sentinel discovery is unsupported.
