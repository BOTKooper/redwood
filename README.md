# Redwood

A Redis client for Linux, macOS and the browser, built with Rust and [Rune](https://github.com/anomalyco/rune).

![A Redis hash open in Redwood alongside the key tree](docs/browser.png)

## Desktop

Download the [latest release](https://github.com/BOTKooper/redwood/releases/latest) or [build from source](docs/build.md).

On Linux x86_64, make the AppImage executable and run it, or extract the tarball and launch `bin/redwood`.

On Apple Silicon, open the DMG and drag Redwood to Applications. The app is ad hoc signed. macOS may ask you to allow it in System Settings > Privacy & Security.

## Docker

```sh
docker run --rm -p 127.0.0.1:8080:8080 \
  -v redwood-data:/data ghcr.io/botkooper/redwood:latest
```

Open [Redwood](http://127.0.0.1:8080) and choose **Add connection**. Use a Redis address the container can reach. The web server has no login. Anyone with access can use or change saved connections.

[Docker Compose and storage](docs/docker.md) · [Build the image locally](docs/docker.md#image-versions)

## Connect

Use `redis://localhost:6379/0` for a local desktop connection or `rediss://alice@cache.example.org:6380/1` for TLS. For Redis Cluster, connect to one node on db0. Open **Overview** to see which replicas follow each primary and inspect a node's metrics.

[Connections, editing and keyboard shortcuts](docs/usage.md)
