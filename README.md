# MediaRemote Lite

A minimal Linux media remote for an iPhone browser, written in Rust. Only three buttons: Play/Pause, Volume −2, Volume +2. No config files, saved whitelist, metadata, polling, Python, or third-party Rust crates.

## Install on Arch Linux / CachyOS

Install runtime utilities:

    sudo pacman -S --needed playerctl wireplumber coreutils

Download the static Linux x86-64 executable from [Releases](https://github.com/thacxd/MediaRemote-lite/releases/latest). Run as your normal logged-in desktop user:

    chmod +x mediaremote-lite-linux-x86_64-static
    ./mediaremote-lite-linux-x86_64-static --allow 192.168.1.42

Replace the example IP with your iPhone's IPv4 address (Settings > Wi-Fi > network info). Open the printed PC address in Safari. TCP port 8765. Stop with Ctrl+C. Pass exactly one IPv4 address to --allow. No settings are saved.

## Behavior

The phone loads one page. While idle, the page sends no requests and the server runs no media utilities. Each accepted tap sends one POST and receives a status response.

- Playback runs playerctl play-pause once per accepted tap. This toggles an MPRIS player, not a physical keyboard event; KDE may choose a different player for its native media key.
- Volume adjusts the default output by two percentage points, clamped to 0–100%. Each tap runs one WirePlumber wpctl set-volume command.
- Buttons never disable, dim, resize or animate during requests. Safari tap highlighting is suppressed; keyboard focus remains visible. Taps from one page are queued in order (up to 32 waiting taps). A failed request discards remaining queued taps and displays an error. No automatic retries.
- The server accepts requests only from the configured IPv4 address. POST commands require matching numeric Host and Origin plus a custom header. Use on a trusted LAN only; never port-forward. HTTP is unencrypted and the whitelist is not device authentication.
- The HTML and its CSP hashes in src/csp.txt are embedded at compile time. No runtime configuration file. Update the hashes if changing the inline CSS or JavaScript.

## Build from source

    cargo test --locked
    cargo build --release --locked

For a static x86-64 build with rustup and a suitable musl linker:

    rustup target add x86_64-unknown-linux-musl
    cargo build --release --locked --target x86_64-unknown-linux-musl

GitHub Actions runs unit tests and HTTP smoke tests with mocked media utilities, verifies the static executable, and publishes versioned releases. Real desktop playback and physical iPhone Safari require separate testing.
