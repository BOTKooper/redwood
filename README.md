# Redwood

A personal Redis desktop client built with Rust and [Rune](https://github.com/anomalyco/rune). The active implementation lives in [native](native).

![Redwood browsing a Redis hash with the namespace tree and open key tabs](docs/browser.png)

## Install on Apple Silicon

Download the DMG from [GitHub Releases](https://github.com/BOTKooper/redwood/releases/latest), open it and drag Redwood to Applications. Builds are ad hoc signed and not notarized. macOS may require approval in System Settings → Privacy & Security after the first launch attempt.

## Screenshots

**Inspect a large JSON value.** Press ⌘F to search the value or ⇧⌘F to filter keys. Choose **Edit** to work on the whole document.

![Formatted JSON with a highlighted search match for Rīga](docs/large-json.png)

**Inspect server activity.** Hover over a chart to see the key count, memory use, command rate and client count at the same instant.

![Overview with a point in time selected across four charts and Redis server information below](docs/overview.png)

## Run on macOS

Use a recent Rust toolchain and the Xcode command line tools. The first build fetches the pinned Rune revision and compiles its renderer.

```sh
cargo build --release --locked
scripts/bundle.sh release
open target/Redwood.app
```

Run `scripts/dmg.sh` after bundling to create the disk image and SHA-256 checksum. The **Build macOS DMG** workflow can also be run manually to download a build from Actions. To publish a release, update the package version in Cargo.toml and Cargo.lock, commit and push to main, then push a matching tag such as `v0.1.0`.

For development, use `cargo run`. The app talks directly to Redis. It needs no web server or separate runtime.

## Connect

Paste a URL such as `redis://localhost:6379/0` or `rediss://alice@cache.example.org:6380/1`. The last number selects the database. Use **Save** to keep a profile and **Connect** to open it. Saved profiles live in `~/Library/Application Support/Redwood/connections.json` on macOS. TLS uses system trust.

Redwood remembers passwords on **Save** or after a successful connection. Leave the password field empty to use the saved credential, type a replacement to update it, or use **Forget** to remove it. Passwords are scoped to the profile name, Redis endpoint, ACL user, TLS mode and SSH host. Changing the database on the same server keeps the password.

macOS uses Keychain. Linux uses Secret Service via `secret-tool`. When no native store is available, Unix systems use a plaintext file under `$XDG_DATA_HOME/redwood/credentials` (defaults to `~/.local/share/redwood/credentials`), with directory mode 0700 and file mode 0600. Native records there contain only the store name. A locked or denied keychain does not trigger a file fallback. Passwords stay out of the profiles JSON.

Click a saved server once to connect or switch back to its open session. Each server keeps its own database, key tree, filters, selected keys, drafts, console, overview history and SSH tunnel until you disconnect it or quit. Green server icons mark open sessions. The hamburger button only hides or shows the server list. The pencil opens settings and **Done** or Esc returns to the previous pane. Use the unplug icon on a server row to disconnect only that server. Disconnecting the active server returns to the last open one.

Turn on **Read only** for a profile to disable editing and restrict the console to supported read commands. This is a local guard. Use server-side ACLs to enforce permissions.

For SSH, enter an OpenSSH alias or `user@host` and use the Redis address as seen from that host. Redwood uses the system SSH client, known hosts and noninteractive authentication. Configure ports and identity files in `~/.ssh/config`. The tunnel supports standalone `redis://` endpoints. Use direct connections for TLS or Cluster.

For Redis Cluster, connect to a seed on db0. The client uses INFO and CLUSTER SLOTS for discovery, follows MOVED and ASK, and scans across primaries. Each advertised primary must be reachable. Keyless console commands run on one primary. Multi-key commands and renames must obey Redis slot rules.

## Browse and edit

- **Databases** shows populated databases, db0 and your selection. **Show all** includes db0 through db15. Redwood switches using SELECT and keeps the last eight other workspaces in memory. Re-clicking the current database preserves the editor, search and loaded pages. Use ⌘R to fetch fresh results, especially after changes from the console or other clients.
- **Keys** groups names at each colon. Expand `geo`, then `snapshot`, to find `geo:snapshot:airports`. Use the + on a folder to create a key with that prefix. The list icon switches to flat names. Names over 8 KiB or with more than 128 separators stay flat. Large scans start with top-level folders collapsed.
- Type to narrow loaded results. Plain text ignores case, so `currency:a` finds `currency:AED:USD`. Press Return to scan Redis. Explicit Redis globs such as `user:*` remain case-sensitive. **Scan more** continues the cursor. SCAN can yield partial batches. Counts in folders and the sortable table reflect loaded results. Memory and TTL in the table are snapshots.
- In the table, click to select and double-click or press Return to inspect. In the tree, click once to inspect. ⌘-click toggles a key in either view. Shift-click selects a range in the displayed order, skipping folded rows in the tree. ⌘-Shift-click adds a range. ⌘-click a folder to toggle all its loaded, matching descendants.
- Copy names, set or remove expiry, or delete the selection. Writes require confirmation and run in batches. Stop prevents later batches from starting. Completed changes remain applied. Check the result count and refresh after a network failure before retrying.
- The tab strip keeps up to four recent keys per database. A key is read again when reopened. Click a collection row to inspect it. The collection filter applies to the current page.
- Strings, hashes, sets, sorted sets, lists and streams have native views. Formatting JSON edits a draft. Saving a string keeps its TTL. Rename refuses to overwrite a destination. Key deletion and entry removal require confirmation. When editing an existing string, hash field, list entry or sorted-set score, Redwood checks that the original value still matches before applying the edit.
- The editor represents binary data as `hex:00ff`. Prefix literal values starting with `hex:` or `text:` with `text:`. Redwood fetches the complete string into memory. Above 32 KiB, scroll through the document, search, jump to a byte offset or choose **Edit** for a full draft. Formatting is a preview until you edit and save. Saving from the formatted view writes the formatted JSON. **Export** writes the original string bytes, excluding unsaved edits. Very large documents, especially binary values and formatted JSON, can use several times their Redis size in memory.
- The console supports Tab completion for commands and loaded keys. Quote arguments containing spaces. Recognized destructive commands ask for confirmation. Other commands, including scripts, execute on Return. Each command gets a fresh connection to the selected database, so transactions and subscriptions do not span commands. History is held in memory. Long replies have a shortened preview and Copy takes up to 256 KiB.
- Overview samples server metrics every three seconds while visible. Hover over any chart to inspect all four readings at that local time. Move away to resume live values. TTL countdowns are local estimates. Reload to see changes made by another client.

| Shortcut | Action |
| --- | --- |
| ⌘1 / ⌘2 / ⌘3 | Browser / Console / Overview |
| ⌘F | Search the open large value or its draft, otherwise filter keys |
| ⇧⌘F | Filter keys even when viewing a large value |
| ⌘A / ⌘C | Select all loaded table results / copy selected names |
| Shift + ↑ / ↓ | Extend selection |
| Delete | Review deletion of selected keys |
| ↑ / ↓ | Browse results from search or recall console history |
| ⌘R | Refresh the key list and server statistics |
| ⌘K | Create a key |
| ⌘S | Save the current edit |
| ⌘N | New connection |
| Esc / ⌘W | Return to the table / close the current key tab |

Designed for Redis 6.0.6 or later. Atomic editor writes use EVAL. Sentinel discovery is unsupported. Save drafts before quitting.

## Verify

`cargo test` runs offline tests. The following integration tests are opt-in. Use a disposable loopback instance for the write tests.

```sh
REDWOOD_TEST_URL=redis://127.0.0.1:16389/0 cargo test roundtrip -- --ignored --skip cluster_roundtrip --test-threads=1
REDWOOD_READ_URL=redis://127.0.0.1:16389/0 cargo test browse_read_only -- --ignored
cargo clippy --all-targets -- -D warnings
cargo run -- --scene browser --snap /tmp/redwood.png
```

The debug build includes synthetic browser, large-json, grid, selection, settings, create, console and overview scenes for Rune layout checks. Release builds omit them.
