# Guest Share

Use a virtual machine's normal window without mouse capture, and share the clipboard with it. The guest needs a VNC server; the slow part of VNC, the picture, is not used.

- **Mouse:** clicks on the guest's screen go straight to the guest, with the scroll wheel. The emulator's own menus still work.
- **Clipboard:** plain text, both ways. Text that a password manager marks as sensitive is not sent.
- **Guests:** anything with a VNC server that uses no password or a classic VNC password.
- **Reconnects** when the guest restarts or changes its resolution.
- **SSH:** can go through an SSH tunnel, with a key.

## Install and run

    cargo install --path . --locked
    guestshare              settings window
    guestshare run NAME     no window; Ctrl+C stops it

It needs `wl-clipboard`, and `ssh` for tunnels. Settings are in `~/.config/guestshare/config.toml`, readable by you only, because VNC passwords are stored there as plain text.

## Limits

- The emulator's window must be an X11 or Xwayland window. For Qt programs such as 86Box on Wayland, start them with `QT_QPA_PLATFORM=xcb`.
- The shared clipboard needs a Wayland desktop on the Linux side.
- Closing the settings window stops sharing. Minimize it, or use `guestshare run`.
- VNC is not encrypted. Use SSH for anything outside this computer.

## How it finds the guest's screen

It asks the VNC server for a thin strip of the picture and looks for it in the emulator's window. If the window is scaled, enter the size of the menus and toolbars by hand.

## Inside

| File | Job |
|---|---|
| `src/rfb.rs` | VNC protocol |
| `src/mouse.rs` | Following the window and the pointer |
| `src/clipboard.rs` | Linux clipboard and text encodings |
| `src/engine.rs` | Tunnel, connection, reconnecting |
| `src/ui.rs`, `ui/app.slint` | Settings window, made with [Slint](https://slint.dev) |

`cargo test --release` runs the unit tests. Slint has its own licence terms (GPLv3, royalty-free or commercial): check them before distributing the program.
