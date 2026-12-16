# Build Redwood

Install Rust with rustup. The repository pins the toolchain. On macOS, install the Xcode command line tools. On Ubuntu 24.04, install these packages.

```sh
sudo apt install build-essential pkg-config libssl-dev libxkbcommon-dev libxkbcommon-x11-0 libxcursor1 libxi6 libx11-xcb1 libwayland-dev libsecret-tools
```

On Arch Linux, install `base-devel`, `openssl`, `libxkbcommon`, `libxkbcommon-x11`, `libxcursor`, `libxi`, `libx11`, `wayland` and `libsecret`.

## Desktop

Use `cargo run --locked` for development or `cargo build --release --locked` for a release binary.

| Platform | Packaging commands | Output in `target/` |
| --- | --- | --- |
| Linux | `scripts/linux.sh` | Tarball and checksum |
| Linux x86_64 | `scripts/linux.sh && scripts/appimage.sh` | AppImage and checksum. Requires curl and squashfs-tools. |
| Apple Silicon | `scripts/bundle.sh release && scripts/dmg.sh` | App bundle, DMG and checksum |

Linux releases use Ubuntu 24.04 and require compatible glibc and OpenSSL 3 libraries. Check an AppImage with `sha256sum --check Redwood-*.AppImage.sha256`. Without FUSE, use `APPIMAGE_EXTRACT_AND_RUN=1 ./Redwood-*.AppImage`.

To install the tarball for your user, extract it to `~/.local` and put `~/.local/bin` on your desktop session's PATH. On Wayland, set `RUNE_LINUX_FRAME=1` for integrated window controls or `0` for the native frame.

## Web server

Install Python 3 and the desktop build dependencies. These commands build and start the server.

```sh
rustup target add wasm32-unknown-unknown
scripts/build-web.sh
target/dual/release/redwood --serve
```

Open [localhost:8080](http://127.0.0.1:8080). The script installs the matching wasm-bindgen CLI if needed and embeds the UI in the executable. Running the same binary without `--serve` opens the desktop app. The desktop release downloads omit the web server assets.

The listener defaults to `127.0.0.1:8080`. Use `--host` and `--port` to change it. The server has no login. Read the [deployment and storage guide](docker.md) before sharing access.

Set `REDWOOD_DATA_DIR` to store connections in a separate directory or `REDWOOD_SERVER_PROFILES` to select a file. With neither set, Redwood reads `server-connections.json` beside the [desktop profiles](usage.md#saved-connections). If that file is missing, the server starts with the desktop list and creates its own file on first save. Desktop passwords stay in the desktop credential store.

## Tests

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
REDWOOD_TEST_BINARY=target/dual/release/redwood node --test tests/*.test.mjs
```

Use a disposable local Redis for write tests.

```sh
REDWOOD_TEST_URL=redis://127.0.0.1:16389/0 cargo test roundtrip -- --ignored --skip cluster_roundtrip --skip password_reconnect --skip keychain --test-threads=1
REDWOOD_READ_URL=redis://127.0.0.1:16389/0 cargo test browse_read_only -- --ignored
```

The browser tests use Playwright Core. Run `node --test tests/connections.test.cjs` with `REDWOOD_TEST_BINARY` and `REDWOOD_AUTH_TEST_URL` set to the dual build and a password-protected loopback Redis. For the mobile console test, set `REDWOOD_TEST_URL` to a running Redwood HTTP server with a standalone Redis as its first connection. Run `node --test tests/mobile-console.test.cjs` with Chromium and WebKit installed.

For a layout check with sample data, run `cargo run -- --scene browser --snap /tmp/redwood.png`. Other scenes include `large-json`, `selection`, `console` and `overview`.

## Releases

Update the version in `Cargo.toml` and `Cargo.lock`, then push the matching `v` tag. The [release workflow](../.github/workflows/dmg.yml) builds desktop packages and tests the Docker images on native AMD64 and ARM64 runners. Only version tags publish to GitHub Releases and GHCR. After the first release, set the [package visibility](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry) to public so people can pull the image without signing in.
