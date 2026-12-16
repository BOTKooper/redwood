# Run Redwood in Docker

Docker selects the Linux AMD64 or ARM64 image for your machine. Both serve Redwood on port 8080. Save this as `compose.yaml` and run `docker compose up -d`.

```yaml
services:
  redwood:
    image: ghcr.io/botkooper/redwood:latest
    ports:
      - "127.0.0.1:8080:8080"
    volumes:
      - redwood-data:/data

volumes:
  redwood-data:
```

Open [localhost:8080](http://127.0.0.1:8080), choose **Add connection**, paste the Redis URL and click **Save & connect**. New connections start read-only.

If Redis runs as a service named `redis` on the same Docker network, use `redis://redis:6379/0`. In a Redis URL, `localhost` points back to the Redwood container.

**The web server has no login.** Anyone who can reach it can change destinations, disable read-only mode and run commands with saved credentials. For shared access, put authentication and HTTPS in front of Redwood. Forward the original Host header and allow WebSocket upgrades on `/session`. Use Redis ACLs to restrict commands.

## Keep connections across upgrades

The first save creates `/data/connections.json`. Mount the directory because Redwood replaces the file on each save. The named volume above works without extra configuration. For a bind mount, give UID 10001 write access to the host directory.

| Setting | Effect |
| --- | --- |
| `REDWOOD_DATA_DIR` | Directory for `connections.json`. The image sets this to `/data`. |
| `REDWOOD_SERVER_PROFILES` | Full path to a JSON file. Takes precedence over `REDWOOD_DATA_DIR`. |

To keep connections in a subdirectory of the same volume, add this under the `redwood` service.

```yaml
    environment:
      REDWOOD_DATA_DIR: /data/redwood
```

Redwood now uses `/data/redwood/connections.json`. Move the old file there to keep existing connections. Restart Redwood after editing the file by hand.

Editing or removing a connection in the browser closes its sessions in other tabs. Reload those tabs to see the new list.

## Passwords

Redwood saves passwords entered in the browser as plaintext in `connections.json` with file mode `0600`. To keep a password outside the volume, mount a file readable by UID 10001 and use its absolute container path in the connection list.

```json
[
  {
    "name": "Cache",
    "url": "redis://redis:6379/0",
    "read_only": true,
    "password_file": "/run/secrets/redis_password"
  }
]
```

Redwood reads the file each time it connects and strips trailing line endings. Replacing or forgetting the password in the editor leaves the external file untouched.

## Image versions

Use the Git release tag, including the leading `v`, to pin a version. Stable releases also update `latest`. To build the image from a checkout, run `docker build -t redwood:local .` in the repository root and use `image: redwood:local` in Compose.

For a server without Docker, see [Build from source](build.md#web-server).
