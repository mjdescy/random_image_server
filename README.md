# Random Image Server

A fast, low-memory Rust server that displays one random image at a time from one
or more image libraries. Images are shown in a per-user randomized order that is
precomputed in SQLite, so navigating between images never waits for a scan or a
shuffle. A background daemon keeps the library up to date using inotify plus a
scheduled fallback rescan.

The server speaks **HTTP only**. For HTTPS, put it behind a reverse proxy such as
Caddy (see [HTTPS with Caddy](#https-with-caddy)).

## Features

- Full-screen viewer showing only the image, with transient mouse arrows.
- Keyboard shortcuts:
  - Next image: `Right Arrow`, `J`, `Page Down`
  - Previous image: `Left Arrow`, `K`, `Page Up`
- Touch controls: swipe left/right for next/previous, single tap for next,
  and two-finger pinch-to-zoom (with one-finger panning while zoomed; tap or
  press `Escape` to reset the zoom). Pinch zoom is handled directly with touch
  events so it also works on iPhone/iOS Safari.
- One or more image libraries defined in a JSONC config file. Each library has
  one or more absolute folder paths; each folder is either recursive or
  one-level-only.
- Per-user random image order and per-user image settings (image fit mode and
  which libraries are included).
- User accounts created on first visit (administrator setup), with additional
  accounts managed by the administrator.
- SQLite database of image paths and per-user orders, so web sessions never
  scan folders or shuffle images.
- Scanning daemon with:
  - inotify-based watching of library folders (via `notify`), debounced;
  - periodic fallback full rescan (`rescan_interval_seconds`);
  - daily regeneration of every user's random order at `daily_shuffle_time`
    (default `04:00` local time). At all other times, new images are appended
    to the end of the existing order and removed images are removed without
    changing the order of remaining images.
- Docker Compose, Podman Compose, Podman Quadlet and optional systemd timer
  files.

## Quick start with Docker Compose

1. Create a config file and image folders:

   ```sh
   cp config/config.example.jsonc config/config.jsonc
   mkdir -p images/photos images/favorites
   # Edit config/config.jsonc if your folder layout differs.
   ```

2. Build and start:

   ```sh
   docker compose -f docker-compose.yml up -d --build
   ```

3. Open `http://localhost:8080/` in a browser. On the first visit you will be
   asked to create the administrator account. Add image libraries to the mounted
   `./images` directory; the daemon picks them up automatically.

To use a different host image directory or port:

```sh
RIS_IMAGES_DIR=/srv/pictures RIS_PORT=8081 docker compose -f docker-compose.yml up -d --build
```

If you edit `config/config.jsonc`, update the paths inside it to match where
your images are mounted in the container (the compose files mount
`${RIS_IMAGES_DIR:-./images}` at `/images`). Data (accounts, sessions, image
index, per-user orders) lives in the `ris-data` volume mounted at `/data`.

## Quick start with Podman Compose

```sh
cp config/config.example.jsonc config/config.jsonc
mkdir -p images/photos images/favorites
podman-compose -f podman-compose.yml up -d --build
# or: podman compose -f podman-compose.yml up -d --build
```

Then open `http://localhost:8080/`. The Podman compose file applies `:Z` labels
to the bind mounts for SELinux systems. `/data` is a named Podman volume.

## Quick start with Podman Quadlet

A Quadlet lets Podman manage the container as a systemd service. Unit files are
in `deploy/quadlet/`.

1. Build the image with Podman:

   ```sh
   podman build -t localhost/random-image-server:latest .
   ```

2. Prepare config and image folders **at the host paths referenced by the
   Quadlet** (default `/srv/random-image-server`):

   ```sh
   sudo mkdir -p /srv/random-image-server/config /srv/random-image-server/images/photos
   sudo cp config/config.example.jsonc /srv/random-image-server/config/config.jsonc
   ```

   Edit `deploy/quadlet/random-image-server.container` and adjust the two host
   paths (`/srv/random-image-server/...`) if needed. For a rootless user
   install, use paths under your home directory instead of `/srv`.

3. Install the units:

   - Rootless:

     ```sh
     mkdir -p ~/.config/containers/systemd
     cp deploy/quadlet/random-image-server.container ~/.config/containers/systemd/
     cp deploy/quadlet/random-image-server.volume ~/.config/containers/systemd/
     systemctl --user daemon-reload
     systemctl --user start random-image-server.service
     # Optional: start at boot without an active login session
     loginctl enable-linger "$USER"
     ```

   - Root:

     ```sh
     sudo cp deploy/quadlet/random-image-server.container /etc/containers/systemd/
     sudo cp deploy/quadlet/random-image-server.volume /etc/containers/systemd/
     sudo systemctl daemon-reload
     sudo systemctl start random-image-server.service
     ```

4. Open `http://localhost:8080/` and create the administrator account on the
   first visit.

Check logs with `journalctl --user -u random-image-server.service` (or without
`--user` for a root install). Note that for rootless Podman, the container user
(UID 10001 inside the container) must be able to read the mounted image and
config files; adjust permissions or ownership if needed.

## HTTPS with Caddy

The server only listens on HTTP. Put a reverse proxy in front of it and point
the proxy at the container port (for example `127.0.0.1:8080`):

```caddyfile
images.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

Only publish the server port on localhost or a private network when using a
reverse proxy.

## Configuration

The configuration file is JSONC (comments and trailing commas are allowed). By
default the server reads `/etc/random-image-server/config.jsonc`; in the
container the path is `/config/config.jsonc`. Override it with
`--config /path/to/config.jsonc` or the `RIS_CONFIG` environment variable.

See [`config/config.example.jsonc`](config/config.example.jsonc) for a complete
example.

| Field | Default | Description |
| --- | --- | --- |
| `listen` | `0.0.0.0:8080` | HTTP listen address. |
| `database_path` | `/data/random-image-server.db` | SQLite database file path. |
| `libraries` | `[]` | Array of image libraries. |
| `daily_shuffle_time` | `04:00` | Local time (`HH:MM`, 24-hour) when all users' orders are re-randomized. |
| `rescan_interval_seconds` | `3600` | Fallback full scan interval (must be > 0). |
| `debounce_milliseconds` | `500` | Debounce window for inotify events. |

Each library:

```jsonc
{
  "name": "photos",          // unique name, used in per-user settings
  "paths": [
    { "path": "/images/photos", "recursive": true },
    { "path": "/images/favorites", "recursive": false }
  ]
}
```

- Paths must be absolute full paths.
- `recursive: true` scans sub-folders; `recursive: false` scans only files
  directly in that folder.
- If the same file is reachable from multiple configured paths, it belongs to
  the first library in configuration order.
- Supported extensions (case-insensitive): `jpg`, `jpeg`, `png`, `gif`, `webp`,
  `bmp`, `avif`, `tif`, `tiff`, `ico`.

## Accounts and settings

- **First visit:** while no administrator exists, visiting `/` redirects to
  `/setup`, where the first user creates the administrator account.
- **Sign in:** `/login`. Sessions use an HTTP-only, SameSite=Lax cookie. The
  "Remember me on this device" checkbox (selected by default) creates a
  persistent session cookie valid for one year, so credentials do not need to
  be entered on every visit. Without it, the session lasts until the browser
  is closed (up to one day) and the browser may still offer to save the
  credentials through its password manager. Sessions are stored in SQLite and
  survive server restarts.
- **User management:** administrators can create and delete accounts at
  `/admin/users`. The last administrator and the currently signed-in
  administrator cannot be deleted.
- **Per-user settings:** `/settings` lets each user choose:
  - image fit mode (`contain` shows the whole image, `cover` fills the screen);
  - which configured image libraries are included in their personal order.
  Changing settings regenerates that user's order.
- New libraries are enabled automatically for all users. New images are
  appended to the end of each eligible user's order.

## Ordering behavior

- Each user has their own randomized order stored in SQLite. The viewer page
  embeds the order directly, and the browser preloads the next and previous
  images for instant navigation.
- When the database has no order for a user (initial population), a fresh
  shuffled order is created.
- At all times other than the daily shuffle, newly discovered images are
  appended to the end of existing orders; removed images are deleted without
  changing the relative order of the remaining images.
- Once per day at `daily_shuffle_time` (default `04:00` local time), every
  user's full order is regenerated randomly. The daemon checks for due runs
  every 30 seconds and records the last shuffle date in the database; running
  `scan` also triggers a due shuffle.
- The `shuffle` subcommand forces an immediate regeneration for all users.

## Scanning daemon and fallback schedules

When running `serve` (the default command), an in-process daemon:

1. watches every configured library folder with inotify using the configured
   recursive setting, debouncing events by `debounce_milliseconds` before
   rescanning;
2. performs a fallback full rescan every `rescan_interval_seconds`;
3. checks every 30 seconds whether the daily order regeneration is due.

This works inside containers where systemd timers are usually unavailable. The
same synchronization can be triggered externally if you prefer a host-level
systemd timer:

```sh
# Scan once and update the database (also runs a due daily shuffle):
random-image-server --config /config/config.jsonc scan
```

Example units are provided in `deploy/systemd/`:

- `random-image-server-scan.service` executes `random-image-server scan`
  inside the running Podman container (a Docker or native alternative is
  included as a comment).
- `random-image-server-scan.timer` runs it hourly after boot.

Install them with `systemctl --user enable --now random-image-server-scan.timer`
after copying both files to `~/.config/systemd/user/` and adjusting the service
for your container runtime. They are optional because the daemon already has a
built-in periodic rescan.

## Command-line interface

```text
random-image-server [--config PATH] [serve [--no-daemon] | scan | shuffle]
```

- `serve` (default): run the HTTP server and scanning daemon. `--no-daemon`
  disables the in-process watcher/scanner (useful with an external timer).
- `scan`: scan all libraries once and write results to the database; also runs
  the daily shuffle if due.
- `shuffle`: immediately regenerate the random order for every user.

## Reverse proxy / container files

- `Dockerfile`: multi-stage build, minimal Debian runtime, non-root user
  (UID 10001), exposes port 8080, stores data in `/data`.
- `docker-compose.yml`: Docker Compose example.
- `podman-compose.yml`: Podman Compose example with SELinux `:Z` labels.
- `deploy/quadlet/random-image-server.container` and
  `random-image-server.volume`: Podman Quadlet units.
- `deploy/systemd/random-image-server-scan.{service,timer}`: optional external
  fallback timer.

## Architecture and project layout

This is a Cargo workspace with two crates:

- `crates/core` (`random-image-core`): JSONC config parsing and validation
  (`config`), SQLite store (`db`), Argon2 password/session helpers (`auth`),
  library scanning and synchronization (`scan`), per-user order management,
  settings and daily shuffle decisions (`order`).
- `crates/server` (`random-image-server`): Axum HTTP server (`routes`),
  embedded HTML/CSS/JS (`templates`, `assets`), filesystem watcher and fallback
  scheduler (`daemon`), CLI entry point (`main.rs`).

Performance and memory notes:

- The per-user display order is computed ahead of time in SQLite; image
  selection during a web session is just an ordered lookup.
- Viewer HTML embeds the full id order, and the image bytes are streamed from
  disk with `ETag`/`304` support and preloading of neighbouring images.
- The server keeps only the current request/session state in memory; it does
  not cache images or full library listings in RAM.

## Development

Requirements: Rust (stable, Cargo) and on Linux the usual C toolchain for
bundled SQLite.

```sh
cargo build --release
cargo test --workspace
cargo clippy --workspace --all-targets
```

Run locally against a test config:

```sh
cargo run --release -- --config ./config/config.jsonc serve
```

Run the tests (unit tests cover public functions in both crates, including
scanner, ordering, database, HTTP handlers and the inotify daemon).

## License

MIT — see [LICENSE.md](LICENSE.md).
