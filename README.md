# WR-Connect

A personal remote desktop: control one Windows PC from my other computers over Tailscale.

It is unfinished and made for one person. A Windows host updates itself and gives remote control over Tailscale: video, sound, keyboard and mouse, an immersive mode, and a shared clipboard for text and pictures. There is no client installer yet, and no support.

- [docs/HOST.md](docs/HOST.md): owner's guide to keys, releases and installing the host
- [docs/PLAN.md](docs/PLAN.md): the full plan
- [tests/install/README.md](tests/install/README.md): how installing and updating are tested

## For developers

Plain `cargo build` and `cargo test` cover everything except the client. The client also needs FFmpeg and SDL3, so fetch them once. They go in `third_party/`, which git ignores, and nothing is installed.

- **Windows:** `powershell -ExecutionPolicy Bypass -File crates\client\fetch-libraries.ps1`
- **Ubuntu:** `sudo apt install libsdl3-dev`, then `sh crates/client/fetch-libraries.sh`

Then `cargo run -p wr-connect-client -- --help` says how to start the client, and `cargo test --workspace` tests everything.
