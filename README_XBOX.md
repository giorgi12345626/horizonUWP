# Horizon — Xbox Series X|S Dev Mode (`xbox-uwp`)

Native Rust UWP / DirectX 12 port of **Horizon** (Minecraft: Java Edition **26.4.1**) for **Xbox Series X|S Developer Mode** (`x86_64-uwp-windows-msvc`).

> **Unofficial community port.** NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT. You need your own copy of Minecraft: Java Edition; no Mojang files or game assets are shipped in this repository.

---

## What Works on Xbox Series X|S (Dev Mode, `v0.2.9.0`)

- **Upstream Horizon Sync (`fd3a69f4fb`):** Synced with upstream Horizon (`COMPATIBLE_CORES` WASM transport compatibility for recent mods like `Blockseed 1.0.3`, `Better Ping Display 1.0.6`, and `Zoom 3.1.0`, plus `horizon-pack-browser` and `horizon-client-ui`).
- **Native DX12 + DXC + HDR10 (PQ) rendering (`wgpu` / `CoreWindow`):**
  - DirectX 12 swapchain on `CoreWindow` with `ALLOW_TEARING` / VSync, HDR10 (PQ), Horizon's `xbox-release` profile (`opt-level = 3`, thin LTO, `-C target-cpu=znver2`), Zen 2 4C/8T thread-pool tuning (100+ FPS in standard gameplay, < 1 GiB RAM in vanilla, distant LOD up to 1,000 chunks), and **CPU / GPU max ms** peak frame-time tracking in the Performance Overlay.
  - **DXC (`dxcompiler.dll` v1.9.2609, DXIL):** Bundled optionally beside `horizon-client.exe` via `-DxcDllPath` in `packaging/uwp/build_appx.ps1` (fetched with `tools/ci/fetch_dxc.py`, never committed to git). `third_party/wgpu-hal` includes a UWP `LoadPackagedLibrary` fallback in `DynLib::new`, and if `dxcompiler.dll` is absent or fails to load, the renderer safely falls back to FXC (`d3dcompiler_47.dll`). Even on a cold DXC cache, DXIL cuts boot time ~2× (~13–14 s vs ~28–29 s on warm FXC) and compiles heavy Java shader packs cleanly.
  - **Xbox `SraKmd_arden` driver &amp; memory architecture:**
    - Large DX12 textures and `GpuOnly` buffers (`>= 4 MiB`) use dedicated **`CreateCommittedResource`** allocations on UWP instead of `gpu-allocator` suballocation blocks, so freeing heavy targets returns memory immediately to Xbox OS.
    - Explicit GPU resource release and `gpu_wait` synchronization when disabling **FSR 3.1**, tearing down **OIT**, resizing `PackPost` / `world_post` / swapchain targets, or unloading a shader pack.
    - Native DX12 PSO cache (`ID3D12PipelineState::GetCachedBlob()`) is **disabled** on `#[cfg(target_abi = "uwp")]` because calling `GetCachedBlob()` triggers `DXGI_ERROR_DEVICE_REMOVED (0x887A0005)` on Xbox compute PSOs.
    - Pre-Naga &amp; HLSL disk shader cache (`LocalState\cache\dx12-shaders.bin`, 64 MiB LRU cap) is active and flushed atomically both at startup and after successful shader pack builds.
    - `ID3D12Device::GetDeviceRemovedReason()` is logged automatically on `DXGI_ERROR_DEVICE_REMOVED`, `DXGI_ERROR_DEVICE_RESET`, and `DeviceError::Lost`.
    - Classic Java shader-pack compilation on UWP runs serially (`1` worker) on a **16 MiB** thread stack (`GLSL_PARSE_STACK`) with deferred `ShadowTargets` allocation (after `compile()` and `drop(spare)`) and a live `(done, total)` loading-bar progress indicator.
- **Native `.hshader` & Java Iris/OptiFine `.zip` Shader Packs:** Drop `.hshader` or Java `.zip` shader packs (including heavy packs like **Solas Shader V3.10**) into `LocalState\shaderpacks\`.
- **Minecraft: Java Edition 26.4.1:** Singleplayer, LAN, and online multiplayer servers targeting protocol 26.4.1, with saves, logs, caches, and settings stored under UWP `LocalState` and a WinRT `MemoryManager`-backed **5120 MiB** budget provider (`horizon_threads::memory_budget`).
- **Autonomous 26.4.1 resource setup (no Java required):** On first launch (when `LocalState\resources\26.4.1` is missing or incomplete), an interactive Xbox setup screen downloads official Minecraft 26.4.1 client/asset files directly from Mojang servers (SHA-1/SHA-256 verified, resumable) and assembles them in pure Rust via `horizon_prepare::facts::assemble`.
  - Lookup priority for `horizon-facts-26.4.1.zip`:
    1. `LocalState\horizon-facts-26.4.1.zip` (uploaded via Xbox Device Portal)
    2. `InstalledLocation\Assets\horizon-facts-26.4.1.zip` (optionally bundled with `-FactsZipPath`)
    3. Direct HTTP/HTTPS URL entered in the setup UI (on-screen keyboard or USB keyboard)
- **Microsoft Account Sign-In + Offline Fallback:**
  - Full OAuth 2.0 **Device Code Flow** (`microsoft.com/link`) with a TV-readable code, status indicator, countdown, background token refresh, and `LocalState\account_cache.json` persistence — no system browser required.
  - One-click switching between a licensed Microsoft account and **Offline** nickname mode without losing saved Microsoft tokens.
- **Native Xbox Controller (`Windows.Gaming.Input`):**
  - Direct WGI gamepad polling with active COM-handle tracking, clean disconnect handling, **native 4-motor vibration** (grips + Impulse Triggers via `Gamepad::SetVibration`), virtual `+` menu cursor, and built-in on-screen keyboard (OSK).
  - Synthetic `CoreWindow` `VirtualKey` events (`136..=143 | 195..=218`, `Navigation*` / `Gamepad*`) are filtered in `third_party/winit` so held triggers/buttons, radial menus, OSK input, and HUD prompts never glitch or drop.
- **USB Keyboard, USB Mouse &amp; Customizable Mouse Cursor:**
  - Under **Options → Controls → Mouse Settings**, choose between the native zero-latency **Xbox System** hardware cursor, 4 crisp built-in pixel-art PC presets (**PC Arrow**, **Dark Arrow**, **Pixel Arrow**, **Crosshair**), or custom `.png` cursors loaded from `LocalState\cursors\` (rescanning automatically on page open; filenames ending in `_center.png` center the hotspot) with **Small / Normal / Large** physical sizing. Horizon's gamepad virtual `+` cursor remains completely separate and activates automatically when switching back to a controller.
  - Raw `MouseDevice` camera deltas with right-stick drift isolation, **5-button chorded mouse state tracking** (simultaneous LMB + RMB with `PointerCaptureLost` and `Deactivated` release), click-position sync when the OS cursor is hidden, and **coalesced `KeyDown` + `CharacterReceived`** in `winit` UWP so chat/command hotkeys (`T`, `/`) and search boxes never leak stray characters.
- **Audio (`cpal` / WASAPI):** UWP-compatible WASAPI playback with strict handle-checking fix (`GetCurrentThread()`).
- **WASM Mods via Pulley64 (`wasmtime`) + `.cwasm` Disk Cache:**
  - Sandboxed Horizon WebAssembly mods run in `wasmtime`'s `pulley64` bytecode interpreter (`signals_based_traps(false)`, `memory_guard_size(0)` — zero JIT / `PAGE_EXECUTE_READ` violations under AppContainer W^X) with conservative linear memory reservations suited to the 5120 MiB console ceiling.
  - Precompiled Pulley64 modules are cached in `LocalState\.horizon-cache\wasm` (deserialized via anonymous `VirtualAlloc` → `PAGE_READONLY`, avoiding `mmap` and `cap_std` AppContainer errors) and share compiled `libstd.so` across groups (~220 ms warm load for 3 mods).
  - AppContainer-safe filesystem paths (`std::fs` without `cap_std::Dir` / `fs::canonicalize` `os error 5` failures) across mod configs, world upgrader, and replays.
  - `horizon-wasm-std.wasm` is loaded either from beside `horizon-client.exe` (bundled via `-WasmStdPath`) or from `LocalState\horizon-wasm-std.wasm`.
- **In-Game Mods Screen, Horizon Mod Browser &amp; Modrinth Resource Packs:**
  - **Options → Mods:** Full **Enable / Disable** and two-step **Delete** controls for user-installed and manually uploaded `.hmod` mods in `LocalState\horizon-mods\` (mouse and controller supported).
  - **Options → Mods → Browse mods:** Fetches and verifies Horizon's Ed25519-signed registry metadata and `index.json` directly over `ureq` (`rustls` + `ring` + `webpki-roots` + Happy Eyeballs `InterleavedResolver`), caching in `LocalState\mod-browser\v2\`. Compatible content mods, Pulley64 WASM mods (with non-native dependencies), and Horizon resource packs can be installed and removed without a desktop launcher.
  - **Options → Resource Packs → Browse Modrinth:** Search, filter, scroll with controller, and install Minecraft 26.4.1 resource packs straight into `LocalState\resourcepacks\` (powered by `horizon-pack-browser`).

---

## Known Limitations

- **No `native-mod` (`.dll`) support:** Xbox UWP AppContainer cannot compile or dynamically load arbitrary desktop native mod DLLs (`native-mod` entries are automatically hidden and refused in the in-game mod browser). Only content mods, resource packs, and sandboxed Pulley64 WASM mods are supported.
- **Minecraft 26.4.1 only (no 1.8.9):** This port targets Horizon's current 26.4.1 protocol and resource schema; legacy 1.8.9 is not supported.
- **Xbox Dev Mode RAM mode:** Sideloaded packages default to **App** mode (~1 GiB RAM). Before playing, switch the installed package to **Game** mode in **Xbox Dev Home** (`View details` → `Change package type` → **Game**) to unlock the 5120 MiB RAM limit, full GPU clocks, and proper mouse/keyboard capture.
- **AppContainer networking & TLS:** All HTTP/HTTPS traffic uses pure-Rust TLS (`ureq 2.12.1` + `rustls` + `ring` + `webpki-roots`) with zero desktop WinHTTP/Crypt32/Schannel dependencies.
- **WASM interpreter performance:** Because AppContainer forbids unsigned JIT pages, WASM mods execute in Pulley64 interpreter mode rather than Cranelift JIT; heavy tick-rate WASM mods will run slower than on desktop.
- **Heavy Java shader packs & memory headroom:** While DXC compiles heavy Java shader packs (like Solas Shader V3.10) cleanly, combining ultra-heavy shaders with high render distances or 64x resource packs can reach ~3–4 GiB out of Xbox Dev Mode's 5120 MiB unified RAM ceiling (especially on Series S).

---

## `LocalState` Directory Layout

Accessible via **Xbox Device Portal → File explorer → `LocalAppData` → `<Package>` → `LocalState`**:

| Path | Purpose |
| --- | --- |
| `LocalState\logs\` | `latest.log`, archived `*.log.gz`, `uwp-boot.log`, and `uwp-panic.log` (if a panic occurred) |
| `LocalState\cache\dx12-shaders.bin` | Persistent DX12 pre-Naga / HLSL compiled shader cache (DXIL / DXBC, up to 64 MiB) |
| `LocalState\.horizon-cache\wasm\` | Precompiled Pulley64 `.cwasm` cache for installed WASM mods |
| `LocalState\shaderpacks\` | Native `.hshader` and Java Iris/OptiFine `.zip` shader packs |
| `LocalState\resourcepacks\` | Java resource packs (manual uploads and Modrinth downloads) |
| `LocalState\config\` | Mod and client configuration files |
| `LocalState\horizon-mods\` | Installed Horizon content and WASM mods (manageable directly from the Mods screen) |
| `LocalState\cursors\` | Custom `.png` mouse cursors selectable in Mouse Settings (`*_center.png` centers hotspot) |
| `LocalState\msa_client_id.txt` | Optional user-supplied Azure Application (client) ID for Microsoft sign-in |
| `LocalState\account_cache.json` | Cached Microsoft OAuth session tokens |

---

## Configuring Microsoft Sign-In (`msa_client_id.txt`)

No private Azure Application (client) ID is committed to this repository. To sign in with a licensed Microsoft account (for online-mode servers), supply your own public-client Azure App Registration ID:

1. In the [Microsoft Entra / Azure Portal](https://portal.azure.com/) (**App registrations → New registration**):
   - **Supported account types:** *Personal Microsoft accounts only* (`consumers`).
   - Under **Authentication → Advanced settings**, set **Allow public client flows** to **Yes** (required for OAuth 2.0 Device Code Flow).
   - Copy the **Application (client) ID** (GUID).
2. Provide the Client ID to Horizon Xbox using **either** method:
   - **In-game (no rebuild needed):** Open **Title Screen → Account → Set Client ID**, enter the GUID with the on-screen keyboard or a USB keyboard, and save. Horizon stores it at `LocalState\msa_client_id.txt`.
   - **Xbox Device Portal:** Upload a plain-text file named `msa_client_id.txt` containing the GUID on a single line into the app's `LocalState` folder.
   - *(Optional at build time)* Set the `HORIZON_MSA_CLIENT_ID` environment variable before compiling.

> Never commit `msa_client_id.txt`, `account_cache.json`, `.pfx`, `.cer`, `.appx`, `horizon-facts-*.zip`, `horizon-wasm-std.wasm`, or `dxcompiler.dll`.

---

## Building and Packaging (`packaging/uwp/build_appx.ps1`)

### Prerequisites (Windows 10/11 x64 Host)

- **Visual Studio 2022** with *Desktop development with C++* and *Universal Windows Platform* build tools (MSVC x64 + UWP CRT libraries).
- **Windows 10/11 SDK** (`10.0.26100.0`, providing `makeappx.exe`, `makepri.exe`, and `signtool.exe`).
- **Rust nightly** with the `rust-src` component (needed for `-Z build-std=std,panic_abort` on tier-3 target `x86_64-uwp-windows-msvc`):
  ```powershell
  rustup toolchain install nightly
  rustup component add rust-src --toolchain nightly
  ```
- **Optional DXC (`dxcompiler.dll` v1.9.2609):** Download Microsoft's verified `dxcompiler.dll` into a folder outside the git repo using `tools/ci/fetch_dxc.py`:
  ```powershell
  python tools/ci/fetch_dxc.py "<DXC_OUTPUT_DIR>"
  ```
  *(Pass `<DXC_OUTPUT_DIR>\dxcompiler.dll` to `-DxcDllPath` below; without it, Horizon automatically compiles shaders with FXC.)*

### 1. Fast Type-Check (Recommended During Development)

Always verify compilation with `cargo check` before running a full optimized release build:

```powershell
cargo +nightly check -Z build-std=std,panic_abort `
  --target x86_64-uwp-windows-msvc `
  -p horizon-game `
  --no-default-features `
  --features "audio,controllers,system-allocator"
```

### 2. Full Xbox Release Build & Neutral `.appx` Package (Gamepad / Dev Mode)

`packaging/uwp/build_appx.ps1` uses a neutral default identity (`HorizonRust.XboxDevMode` / `CN=HorizonDev`), compiles `horizon-client.exe` with the `xbox-release` profile (`-C target-cpu=znver2`), stages `packaging/uwp/Assets/` (both `scale-100` and Xbox `scale-200` dashboard tiles & splash screen) with a unified `resources.pri`, packs `target\uwp-out\HorizonUWP_<Version>_x64.appx`, and signs it with a local self-signed dev certificate:

```powershell
.\packaging\uwp\build_appx.ps1 -Version "0.2.9.0"
```

Optionally bundle `horizon-facts-26.4.1.zip` (for one-click offline-facts resource setup), `horizon-wasm-std.wasm` (for Pulley64 WASM mods), and/or `dxcompiler.dll` (for DXC/DXIL shader compilation):

```powershell
.\packaging\uwp\build_appx.ps1 `
  -Version "0.2.9.0" `
  -FactsZipPath "<PATH_TO_FACTS_ZIP>" `
  -WasmStdPath "<PATH_TO_WASM_STD>" `
  -DxcDllPath "<PATH_TO_DXC_DLL>"
```

### 3. Verify the Compiled Binary (AppContainer & DLL Audit)

After any build, confirm the binary targets `App Container` and imports **zero** forbidden desktop DLLs (`user32`, `gdi32`, `shell32`, `winhttp`, `crypt32`, `secur32`) from a VS Developer Prompt:

```powershell
dumpbin /HEADERS target\x86_64-uwp-windows-msvc\xbox-release\horizon-client.exe | findstr /I "App Container"
dumpbin /DEPENDENTS target\x86_64-uwp-windows-msvc\xbox-release\horizon-client.exe
```

### 4. Repackaging / Re-Signing (`-SkipBuild`) — Custom Identity & USB Mouse Note

The default neutral package (`HorizonRust.XboxDevMode`, signed with a local dev cert) works out of the box with an Xbox controller and USB keyboard in Dev Mode.

On Xbox Series X|S, **USB mouse input** in UWP Game mode can depend on your package identity and signing certificate (for example, repackaging under your own Partner Center / sideload identity and trusted `.pfx` certificate, or keeping a stable `PackageFamilyName` across updates so `LocalState` saves and resources are preserved). You can repackage and re-sign an already-built `horizon-client.exe` (such as an artifact from `xbox-uwp-build.yml`) in seconds without recompiling Rust using `-SkipBuild`:

```powershell
.\packaging\uwp\build_appx.ps1 `
  -Profile xbox-release `
  -SkipBuild `
  -PackageName "<PACKAGE_NAME>" `
  -Publisher "CN=<PUBLISHER>" `
  -DisplayName "Horizon Xbox" `
  -Version "0.2.9.0" `
  -PfxPath "<PATH_TO_PFX>" `
  -PfxPassword "<PFX_PASSWORD>" `
  -FactsZipPath "<PATH_TO_FACTS_ZIP>" `
  -WasmStdPath "<PATH_TO_WASM_STD>" `
  -DxcDllPath "<PATH_TO_DXC_DLL>"
```

### 5. Sideloading on Xbox Series X|S Dev Mode

1. Open **Xbox Device Portal** (`https://<XBOX_IP>:11443`) → **My games & apps → Add**.
2. Upload the generated `.appx` (and the `.cer` certificate if prompted for a self-signed cert) along with the x64 UWP `Microsoft.VCLibs.140.00` dependency if not already installed on the console.
3. On the console in **Dev Home**, select **Horizon Xbox**, open **View details**, and change the package type from **App** to **Game**.
4. Launch **Horizon Xbox**:
   - On first start, the resource setup screen prepares Minecraft 26.4.1 assets into `LocalState\resources\26.4.1`, then prompts you to restart.
   - On the next start, sign in via **Account** (Microsoft Device Code Flow or Offline nickname) and play.

---

## Troubleshooting

- **App closes once on first launch after installing/updating mods (`0x8027025a`):** Xbox PLM enforces a ~15 s activation timeout. When compiling a batch of newly installed WASM mods into `LocalState\.horizon-cache\wasm`, the first launch may time out — simply launch again and cached `.cwasm` modules will load in ~200 ms.
- **Verify whether DXC or FXC is active:** Open `LocalState\logs\latest.log` and look for `DirectX 12 compiles shaders with DXC (...)` vs `no dxcompiler.dll beside the game; DirectX 12 compiles shaders with FXC`. If `dxcompiler.dll` was omitted from the `.appx`, the game falls back to FXC automatically.
- **Out of memory with heavy Java shader packs:** Check the `mem <used>/<total> MiB` lines in `LocalState\logs\latest.log` during shader compilation. Confirm the package is set to **Game** mode (`total` should be `5120 MiB`, not ~1024 MiB), and reduce render distance or switch from 64x to 16x/32x resource packs when running ultra-heavy shader packs on Series S.
- **GPU device loss (`0x887A0005`):** Check `LocalState\logs\latest.log` for `GetDeviceRemovedReason = ...` and attach the full `latest.log` when filing an issue.
