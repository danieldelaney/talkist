# Third-Party Notices

Talkist is licensed under the MIT License (see [LICENSE](LICENSE)) and relies on the following third-party software and speech models:

## Speech Recognition Model (Downloaded on First Launch)
- **NVIDIA Parakeet TDT 0.6B v3** (`parakeet-tdt-0.6b-v3`, exported to ONNX int8 via `k2-fsa/sherpa-onnx`)
  - License: Creative Commons Attribution 4.0 International (CC BY 4.0)
  - Source: NVIDIA NeMo / `k2-fsa/sherpa-onnx`

## Core Runtime & Libraries
- **sherpa-onnx** (`k2-fsa/sherpa-onnx`) — Apache License 2.0
- **ONNX Runtime** (`microsoft/onnxruntime`) — MIT License
- **gtk-rs** (`gtk`, `gdk`, `glib`) — MIT License
- **tray-icon / muda / global-hotkey** (`tauri-apps`) — MIT OR Apache-2.0
- **cpal**, **arboard**, **enigo**, **zbus**, **wayland-client**, **xkbcommon**, **ureq**, **minisign-verify**, **serde**, **anyhow**, **sha2**, **semver**, **png** — MIT / Apache-2.0 / ISC (see `linux/Cargo.lock` for exact versions)
