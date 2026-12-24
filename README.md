# Guest Share

One window for a virtual machine: start it, use it without mouse capture, share the clipboard with it, open its shells, and build programs on it.

The guest needs a VNC server for the mouse and clipboard; the slow part of VNC, the picture, is not used. Shells and builds need SSH.

- **Start** an 86Box machine, or any other with a command of yours. It keeps running when this program closes.
- **Shells:** a POSIX shell and a command prompt on Windows NT 4.0, a terminal on other systems.
- **Build** (Windows NT 4.0): sends the changed files of a folder, runs `nmake` there, and shows the result.
- **Mouse:** clicks on the guest's screen go straight to the guest, with the scroll wheel. The emulator's own menus still work.
- **Clipboard:** plain text, both ways. Text that a password manager marks as sensitive is not sent.
- **Guests:** anything with a VNC server that uses no password or a classic VNC password.
- **Reconnects** when the guest restarts or changes its resolution.
- **SSH:** can go through an SSH tunnel, with a key.

## Install and run

    cargo install --path . --locked
    guestshare              the window
    guestshare help         the same from a terminal: start, share, shell, prompt, exec, build

It needs `wl-clipboard`, `ssh` for shells and tunnels, and `pasta` (package `passt`) to start 86Box with SSH. Settings are in `~/.config/guestshare/config.toml`, readable by you only, because VNC passwords are stored there as plain text.

## Limits

- The emulator's window must be an X11 or Xwayland window. For Qt programs such as 86Box on Wayland, start them with `QT_QPA_PLATFORM=xcb`.
- The shared clipboard needs a Wayland desktop on the Linux side.
- Closing the window disconnects the mouse and clipboard, not the VM. Minimize it, or use `guestshare share`.
- Builds expect the layout from this project: `C:\POSIXDEV`, `C:\WORK` and the Resource Kit in `C:\NTRESKIT`.
- VNC is not encrypted. Use SSH for anything outside this computer.

## How it finds the guest's screen

It asks the VNC server for a thin strip of the picture and looks for it in the emulator's window. If the window is scaled, enter the size of the menus and toolbars by hand.

## Inside

| File | Job |
|---|---|
| `src/rfb.rs` | VNC protocol |
| `src/mouse.rs` | Following the window and the pointer |
| `src/clipboard.rs` | Linux clipboard and text encodings |
| `src/machine.rs` | Starting the VM |
| `src/remote.rs` | Shells and builds over SSH |
| `src/engine.rs` | Tunnel, connection, reconnecting |
| `src/ui.rs`, `ui/app.slint` | The window, made with [Slint](https://slint.dev) |

`cargo test --release` runs the unit tests. Slint has its own licence terms (GPLv3, royalty-free or commercial): check them before distributing the program.
