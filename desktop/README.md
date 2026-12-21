# Collab Desktop (Linux)

This crate builds separately from the CLI. Install the WebKitGTK 4.1 and GTK 3 development packages, `pkg-config`, and the Node.js, npm and Perl versions used by `web/build.sh`. The build embeds the same Web package from that script. It does not start a development server.

```sh
cargo run --locked --manifest-path desktop/Cargo.toml
xvfb-run -a cargo nextest run --locked --manifest-path desktop/Cargo.toml
sh desktop/package.sh /tmp/collab-desktop.deb
```

The current window does not attach to a project. The unsigned local package puts `collab-desktop` in `/usr/bin` and its private CLI in `/usr/lib/collab-desktop`. It does not replace an installed `collab` command.

To compare build cost, use the same toolchain, pinned build CPUs and an empty `CARGO_TARGET_DIR` for each `time cargo build --release --locked` run. Repeat with `--manifest-path desktop/Cargo.toml` and a separate empty target for the desktop. Measure the warm CLI project check separately. Use `stat -c %s` for each release binary and the `.deb`.
