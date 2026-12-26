# MediaRemote Lite

A minimal Linux media remote for an iPhone browser, written in Rust. Only three buttons: Play/Pause, Volume −2, Volume +2. No config files, metadata, polling, Python, or third-party Rust crates.

## Install on Arch Linux / CachyOS

Install runtime utilities:

    sudo pacman -S --needed playerctl wireplumber coreutils

Download the static Linux x86-64 executable from [Releases](https://github.com/thacxd/MediaRemote-lite/releases/latest). Run as your normal logged-in desktop user:

    chmod +x mediaremote-lite-linux-x86_64-static
    ./mediaremote-lite-linux-x86_64-static

In Safari, open `http://<pc-address>:8765/` using the PC's hostname or IPv4 address in place of `<pc-address>`. Stop the server with Ctrl+C.

## Firewall setup (UFW)

If you use UFW on your Linux PC, check whether it is active:

```bash
sudo ufw status
```

If your firewall is active, allow incoming TCP connections on port 8765 according to your firewall policy.

## Behavior

The phone loads one page. While idle, the page sends no requests and the server runs no media utilities. Each accepted tap sends one POST and receives a status response.

- Playback runs playerctl play-pause once per accepted tap. This toggles an MPRIS player, not a physical keyboard event; KDE may choose a different player for its native media key.
- Volume adjusts the default output by two percentage points, clamped to 0–100%. Each tap runs one WirePlumber wpctl set-volume command.
- Buttons never disable, dim, resize or animate during requests. Safari tap highlighting is suppressed; keyboard focus remains visible. Taps from one page are queued in order (up to 32 waiting taps). A failed request discards remaining queued taps and displays an error. No automatic retries.
- Any client that can reach TCP port 8765 can control playback and volume. The server uses plain HTTP without authentication. Browser POST commands require an Origin matching the request host and a custom header.
- The HTML and its CSP hashes in src/csp.txt are embedded at compile time. No runtime configuration file. Update the hashes if changing the inline CSS or JavaScript.

## Build from source

    cargo test --locked
    cargo build --release --locked

For a static x86-64 build with rustup and a suitable musl linker:

    rustup target add x86_64-unknown-linux-musl
    cargo build --release --locked --target x86_64-unknown-linux-musl

GitHub Actions runs unit tests and HTTP smoke tests with mocked media utilities, verifies the static executable, and publishes versioned releases. Real desktop playback and physical iPhone Safari require separate testing.
