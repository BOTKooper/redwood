# Redwood

A personal Redis desktop client for Linux and macOS built with Rust and [Rune](https://github.com/anomalyco/rune). The active implementation lives in [native](native).

![Redwood browsing a Redis hash with the namespace tree and open key tabs](docs/browser.png)

## Install on Linux x86_64

Download the AppImage or tarball and its matching `.sha256` file from [GitHub Releases](https://github.com/BOTKooper/redwood/releases) or the **Build Redwood** workflow artifacts. Both builds support Wayland and X11. They use Ubuntu 24.04 as the build environment and require compatible system libraries, including glibc and OpenSSL 3. If your distribution has different libraries, [build from source](#build-on-linux).

To run the AppImage, open a terminal in the download directory and substitute the version you downloaded.

```sh
image=Redwood-0.2.0-linux-x86_64.AppImage
sha256sum --check "$image.sha256"
chmod +x "$image"
"./$image"
```

If FUSE is unavailable, run `APPIMAGE_EXTRACT_AND_RUN=1 "./$image"`.

For the tarball, extract the archive and run `bin/redwood`, or install it for your user with the following commands in the download directory. Use the version you downloaded.

```sh
archive=Redwood-0.2.0-linux-x86_64.tar.gz
sha256sum --check "$archive.sha256"
mkdir -p "$HOME/.local"
tar -xzf "$archive" -C "$HOME/.local"
"$HOME/.local/bin/redwood"
```

The archive includes a launcher and icon. For the launcher, make sure `~/.local/bin` is on your desktop session’s `PATH`. Install `secret-tool` and a Secret Service keyring to store passwords securely. File export uses your desktop’s XDG file chooser portal.

On Wayland, Redwood keeps server-side decorations when the compositor provides them. Otherwise it draws window controls in the toolbar using the desktop button layout. To override the automatic choice, launch with `RUNE_LINUX_FRAME=1` for integrated controls or `RUNE_LINUX_FRAME=0` for the native or toolkit frame.

## Browser mode

Build one executable for desktop and server use. Run the following from the project directory with Rust, Python 3 and the platform build tools installed. The build script installs the matching wasm-bindgen CLI under the Cargo target directory if needed.

```sh
rustup target add wasm32-unknown-unknown
scripts/build-web.sh
```

- `target/dual/release/redwood` opens the desktop app. It has no web listener.
- `target/dual/release/redwood --serve` runs the server on `127.0.0.1:8080` without opening a window. Open http://127.0.0.1:8080/ and stop the process with Ctrl+C.

Choose **Add connection** or the **+** beside Connections. Paste a Redis URL, optionally enter an SSH host, then choose **Save & connect**. The server connects to Redis, so use an address it can reach. Use `rediss://` for direct TLS. New connections start read-only. The pencil opens settings to rename a connection, replace or forget its password, change access, or remove it. Saving a change or removing a connection closes its open sessions across tabs. Other connections stay open.

Set the bind host and port independently. For example, to listen on every IPv4 interface on port 9000, run

```sh
target/dual/release/redwood --serve --host 0.0.0.0 --port 9000
```

**Redwood serves HTTP without authentication.** Anyone who can reach the listener can add destinations, edit shared connections, turn off read-only mode and run commands with saved credentials. For shared deployments, restrict access upstream and use Redis ACLs for permissions. An HTTPS proxy must forward the original Host and support WebSocket upgrades.

### Server storage

No configuration file is required. On first use, the server starts with the desktop connection list, if present, and skips the desktop credential store. Its first save creates `server-connections.json` beside the desktop file. On Linux an existing `~/.config/redwood/connections.json` takes precedence over a custom `XDG_CONFIG_HOME`. Web edits leave desktop settings alone.

Set `REDWOOD_SERVER_PROFILES` to choose a separate JSON file, including a new path on a persistent volume. The server reads and writes this file directly. Passwords entered in the browser are saved in plaintext in the server file with permissions `0600`. The editor never retrieves saved passwords. To keep a password in an external secret file instead, use an absolute `password_file` path.

```json
[
  {"name":"Local","url":"redis://127.0.0.1:6379/0","read_only":true},
  {"name":"Test","url":"redis://127.0.0.1:7000/0","password_file":"/run/secrets/test-redis"}
]
```

Redwood reads external passwords at connection time and strips trailing line endings. Replacing or forgetting one leaves the external file untouched. Browser edits take effect immediately. Restart the server after manually changing the JSON file. Reload other tabs to see the updated list. Reloading discards unsaved drafts.

The browser runs the same Rune views compiled to WebAssembly. A WebSocket per connection sends Redis operations to the existing native worker. The server resolves profile handles, reads credentials and owns Redis sockets and SSH tunnels. Export downloads a file through the browser. Large values travel in full as JSON messages, and formatting runs on the browser thread.

The web assets are embedded at build time. The dual build lives under `target/dual` so regular desktop builds leave it intact. To package it locally, run `CARGO_TARGET_DIR=target/dual scripts/linux.sh` on Linux or `CARGO_TARGET_DIR=target/dual scripts/bundle.sh release` on macOS. Published packages remain desktop-only. To check a built executable with Node.js, run `REDWOOD_TEST_BINARY=target/dual/release/redwood node --test tests/*.test.mjs`. For the mobile and desktop connection editor tests, install `playwright-core` with Chromium and run `tests/connections.test.cjs` with the same binary and `REDWOOD_AUTH_TEST_URL` set to a password-protected disposable Redis on 127.0.0.1.

Below 800 CSS pixels, the web client shows one pane at a time. Tap the connection name to switch servers or databases. The key tree, collection rows and console history use browser scrolling at this width. Server info uses a native HTML table at every browser width. The key tree mounts only a window of rows around the viewport.

The mobile large-value viewer uses browser scrolling for documents up to 2 MiB. It limits JSON coloring to 262,144 UTF-16 code units to keep the number of elements manageable. Documents over 2 MiB use Rune’s virtualized viewer. Editing stays in Rune.

## Install on Apple Silicon

Download the DMG from [GitHub Releases](https://github.com/BOTKooper/redwood/releases/latest), open it and drag Redwood to Applications. Builds are ad hoc signed and not notarized. macOS may require approval in System Settings → Privacy & Security after the first launch attempt.

## Screenshots

On Linux, use Ctrl wherever this guide shows ⌘, including Ctrl-click for selection. ⇧ means Shift.

**Inspect a large JSON value.** Press ⌘F to search the value or ⇧⌘F to filter keys. Choose **Edit** to work on the whole document.

![Formatted JSON with a highlighted search match for Rīga](docs/large-json.png)

**Inspect server activity.** Hover over a chart to see the key count, memory use, command rate and client count at the same instant.

![Overview with a point in time selected across four charts and Redis server information below](docs/overview.png)

## Build on Linux

Install Rust with rustup. The repository pins the toolchain for both platforms. On Ubuntu 24.04, install the build dependencies and optional password helper with the following command.

```sh
sudo apt install build-essential pkg-config libssl-dev libxkbcommon-dev libxkbcommon-x11-0 libxcursor1 libxi6 libx11-xcb1 libwayland-dev libsecret-tools
```

On Arch Linux, use `base-devel`, `openssl`, `libxkbcommon`, `libxkbcommon-x11`, `libxcursor`, `libxi`, `libx11`, `wayland` and `libsecret`. Use a desktop with working graphics drivers. To run locally or produce a release archive and SHA-256 checksum in `target/`, use the following commands.

```sh
cargo run --locked
cargo build --release --locked
scripts/linux.sh
```

For an x86_64 AppImage, install `curl` and `squashfs-tools`, then run `scripts/appimage.sh` after `scripts/linux.sh`. The script verifies the pinned AppImage runtime before packaging the archive contents.

## Run on macOS

Use rustup and the Xcode command line tools. The first build fetches the pinned Rune revision and compiles its renderer.

```sh
cargo build --release --locked
scripts/bundle.sh release
open target/Redwood.app
```

Run `scripts/dmg.sh` after bundling to create the disk image and SHA-256 checksum. The **Build Redwood** workflow tests and packages both platforms on pull requests, manual runs and version tags. It launches the AppImage on a virtual X11 display and uploads the AppImage, tarball, DMG and their checksums as artifacts. Run it manually to download builds from Actions. To publish a release, update the package version in Cargo.toml and Cargo.lock, commit and push to main, then push a matching tag such as `v0.1.0`.

For development, use `cargo run`. The app talks directly to Redis. It needs no web server or separate runtime.

## Connect

Paste a URL such as `redis://localhost:6379/0` or `rediss://alice@cache.example.org:6380/1`. The last number selects the database. Use **Save** to keep a profile and **Connect** to open it. TLS uses system trust.

Redwood chooses one profile file at startup and uses it for both reads and writes. On Linux, an existing `$HOME/.config/redwood/connections.json` always wins, even if an XDG file also exists. Otherwise Redwood uses `$XDG_CONFIG_HOME/redwood/connections.json` when `XDG_CONFIG_HOME` is an absolute path. With no valid XDG setting, the first save creates the file under `$HOME/.config`. Redwood never merges or moves the files. On macOS, profiles stay in `~/Library/Application Support/Redwood/connections.json`.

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
- For Redis Cluster, **Overview** draws an arrow from each primary to each replica reported by `CLUSTER SLOTS`. Select either node for its charts and server info. **Copy INFO** copies only that node’s response. Choose **Cluster** to return to the graph. Totals include primaries only. Redwood queries replicas for diagnostics while Overview is open. An unavailable replica does not prevent browsing the cluster.
- In **Overview**, drag across Server info cells and copy to paste tab-separated rows into a spreadsheet. **Copy INFO** copies the full raw response, even when the table is filtered.
- Overview samples server metrics every three seconds while visible. Hover over any chart to inspect all four readings at that local time. Move away to resume live values. TTL countdowns are local estimates. Reload to see changes made by another client.

## Keyboard and accessibility

Press F6 or Shift+F6 to move between the connection list, key browser and main workspace. Use Tab and Shift+Tab between controls. Within a group such as databases or keys, use the arrows to move focus and Space or Return to activate. The key tree, selection state and actions are available through macOS Accessibility and Linux AT-SPI.

- In the key tree, use Left and Right on a namespace to collapse or expand it.
- In the table, Space selects a key and Return opens it. Home and End reach the first and last loaded rows. Focus a column heading and press Return to sort.
- On the sidebar divider, use the arrow keys to resize the sidebar.
- In Overview, focus the chart and use the arrow keys to review samples. Home and End jump to the oldest and newest samples. Tab away to resume live readings.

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
REDWOOD_TEST_URL=redis://127.0.0.1:16389/0 cargo test roundtrip -- --ignored --skip cluster_roundtrip --skip password_reconnect --skip keychain --test-threads=1
REDWOOD_READ_URL=redis://127.0.0.1:16389/0 cargo test browse_read_only -- --ignored
cargo clippy --all-targets -- -D warnings
cargo run -- --scene browser --snap /tmp/redwood.png
```

The debug build includes synthetic browser, large-json, grid, selection, settings, create, console and overview scenes for Rune layout checks. Release builds omit them.
