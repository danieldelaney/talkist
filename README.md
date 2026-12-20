# Talkist

Talkist is a local-only push-to-talk dictation utility. Hold a global hotkey,
speak, release it, and the transcript is pasted at the cursor.

Talkist uses NVIDIA Parakeet v3 (25 European languages, automatic language
detection) through sherpa-onnx. There are no accounts, cloud transcription,
agents, or telemetry.

## Install

    curl -fsSL https://danieldelaney.net/talkist/install.sh | sh

Or download a package directly from [GitHub Releases](https://github.com/danieldelaney/talkist/releases/latest).

## Platforms

- **Linux** (`x86_64` and `aarch64`, pure Rust + native GTK3):
  - Native `.deb` (Debian 13 / Ubuntu 24.04+) and `.rpm` (Fedora) packages
  - Universal **Flatpak** bundle for any other distro (Arch, openSUSE, Silverblue/Bazzite, SteamOS, Mint, etc.)
  - Supports GNOME (Wayland & X11), KDE Plasma (Wayland & X11), X11 desktops, and wlroots compositors (Hyprland, Sway, Niri) via `zwp_input_method_v2`, `zwp_virtual_keyboard_v1`, XWayland XTEST, and `wl-copy` fallback
- **macOS 13+** (Apple Silicon, native Swift/AppKit/SwiftUI, Developer ID signed and notarized)
- Default hotkey: `F9`

The speech model downloads (with resume & SHA-256 verification) on first launch
and runs entirely locally. Opt-in updates are signed with minisign and installed
from the tray menu on macOS or through PackageKit on Linux.

## Building on Fedora

    sudo dnf install cargo rustc cmake gcc-c++ jq gtk3-devel \
      libayatana-appindicator-gtk3-devel alsa-lib-devel \
      libxkbcommon-devel libX11-devel pkgconf-pkg-config rpm-build
    scripts/build-rpm.sh

## License

MIT — see [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
