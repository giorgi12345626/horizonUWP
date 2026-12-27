# Horizon — Xbox Series X|S Dev Mode (`xbox-uwp`)

Native Rust UWP / DirectX 12 port of **Horizon** (Minecraft: Java Edition **26.4.1**) for **Xbox Series X|S Developer Mode** (`x86_64-uwp-windows-msvc`).

> **Unofficial community port.** NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT. You need your own copy of Minecraft: Java Edition; no Mojang files or game assets are shipped in this repository.

---

## What Works on Xbox Series X|S (Dev Mode)

- **Native DX12 rendering (`wgpu` / `CoreWindow`):** DirectX 12 swapchain on `CoreWindow` with `ALLOW_TEARING` / VSync support, Horizon's `xbox-release` profile (`opt-level = 3`, thin LTO, `-C target-cpu=znver2`), and Zen 2 4C/8T thread-pool tuning.
- **Minecraft: Java Edition 26.4.1:** Singleplayer, LAN, and online multiplayer servers targeting protocol 26.4.1, with saves, logs, and settings stored under UWP `LocalState` and a `MemoryManager`-backed **5120 MiB** budget provider.
- **Autonomous 26.4.1 resource setup (no Java required):** On first launch (when `LocalState\resources\26.4.1` is missing or incomplete), an interactive Xbox setup screen downloads official Minecraft 26.4.1 client/asset files directly from Mojang servers (SHA-1/SHA-256 verified, resumable) and assembles them in pure Rust via `horizon_prepare::facts::assemble`.
  - Lookup priority for `horizon-facts-26.4.1.zip`:
    1. `LocalState\horizon-facts-26.4.1.zip` (uploaded via Xbox Device Portal)
    2. `InstalledLocation\Assets\horizon-facts-26.4.1.zip` (optionally bundled with `-FactsZipPath`)
    3. Direct HTTP/HTTPS URL entered in the setup UI (on-screen keyboard or USB keyboard)
- **Microsoft Account Sign-In + Offline Fallback:**
  - Full OAuth 2.0 **Device Code Flow** (`microsoft.com/link`) with a TV-readable code, status indicator, countdown, background token refresh, and `LocalState\account_cache.json` persistence — no system browser required.
  - One-click switching between a licensed Microsoft account and **Offline** nickname mode without losing saved Microsoft tokens.
- **Native Xbox Controller (`Windows.Gaming.Input`):** Direct WGI gamepad polling across gameplay, menus, title/account screens, resource setup, and Horizon's built-in on-screen keyboard.
- **USB Keyboard & USB Mouse:** Full USB keyboard support (including left/right modifiers) and USB mouse support (pointer clicks, scroll wheel, raw `MouseDevice` camera deltas, software menu cursor when Xbox Game mode hides `CoreCursor`, and input isolation preventing right-stick drift).
- **Audio (`cpal` / WASAPI):** UWP-compatible WASAPI playback with strict handle-checking fix (`GetCurrentThread()`).
- **WASM Mods via Pulley64 (`wasmtime`):** Sandboxed Horizon WebAssembly mods run in `wasmtime`'s `pulley64` bytecode interpreter (`signals_based_traps(false)`, `memory_guard_size(0)` — zero JIT / `PAGE_EXECUTE_READ` violations under AppContainer W^X) with conservative linear memory reservations suited to the 5120 MiB console ceiling.
  - `horizon-wasm-std.wasm` is loaded either from beside `horizon-client.exe` (bundled via `-WasmStdPath`) or from `LocalState\horizon-wasm-std.wasm`.
- **In-Game Horizon Mod Browser & Modrinth Resource Packs:**
  - **Options → Mods → Browse mods:** Fetches and verifies Horizon's Ed25519-signed registry metadata and `index.json` directly over `ureq` (`rustls` + `ring` + `webpki-roots` + Happy Eyeballs `InterleavedResolver`), caching in `LocalState\mod-browser\v2\`. Compatible content mods, Pulley64 WASM mods (with non-native dependencies), and Horizon resource packs can be installed and removed without a desktop launcher.
  - **Options → Resource Packs → Browse Modrinth:** Search, filter, and install Minecraft 26.4.1 resource packs straight into `LocalState\resourcepacks\`.

---

## Known Limitations

- **No `native-mod` (`.dll`) support:** Xbox UWP AppContainer cannot compile or dynamically load arbitrary desktop native mod DLLs (`native-mod` entries are automatically hidden and refused in the in-game mod browser). Only content mods, resource packs, and sandboxed Pulley64 WASM mods are supported.
- **Minecraft 26.4.1 only (no 1.8.9):** This port targets Horizon's current 26.4.1 protocol and resource schema; legacy 1.8.9 is not supported.
- **Xbox Dev Mode RAM mode:** Sideloaded packages default to **App** mode (~1 GiB RAM). Before playing, switch the installed package to **Game** mode in **Xbox Dev Home** (`View details` → `Change package type` → **Game**) to unlock the 5120 MiB RAM limit and full GPU clocks.
- **AppContainer networking & TLS:** All HTTP/HTTPS traffic uses pure-Rust TLS (`ureq 2.12.1` + `rustls` + `ring` + `webpki-roots`) with zero desktop WinHTTP/Crypt32/Schannel dependencies.
- **WASM interpreter performance:** Because AppContainer forbids unsigned JIT pages, WASM mods execute in Pulley64 interpreter mode rather than Cranelift JIT; heavy tick-rate WASM mods will run slower than on desktop.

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

> Never commit `msa_client_id.txt`, `account_cache.json`, `.pfx`, `.appx`, `horizon-facts-*.zip`, or `horizon-wasm-std.wasm`. All of these are ignored in `.gitignore`.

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
.\packaging\uwp\build_appx.ps1 -Version "0.2.8.0"
```

Optionally bundle `horizon-facts-26.4.1.zip` (for one-click offline-facts resource setup) and/or `horizon-wasm-std.wasm` (for Pulley64 WASM mods):

```powershell
.\packaging\uwp\build_appx.ps1 `
  -Version "0.2.8.0" `
  -FactsZipPath "C:\path\to\horizon-facts-26.4.1.zip" `
  -WasmStdPath "C:\path\to\horizon-wasm-std.wasm"
```

### 3. Verify the Compiled Binary (AppContainer & DLL Audit)

After any build, confirm the binary targets `App Container` and imports **zero** forbidden desktop DLLs (`user32`, `gdi32`, `shell32`, `winhttp`, `crypt32`, `secur32`) from a VS Developer Prompt:

```powershell
dumpbin /HEADERS target\x86_64-uwp-windows-msvc\xbox-release\horizon-client.exe | findstr /I "App Container"
dumpbin /DEPENDENTS target\x86_64-uwp-windows-msvc\xbox-release\horizon-client.exe
```

### 4. Repackaging / Re-Signing (`-SkipBuild`) — Custom Identity & USB Mouse Note

The default neutral package (`HorizonRust.XboxDevMode`, signed with a local dev cert) works out of the box with an Xbox controller and USB keyboard in Dev Mode.

On Xbox Series X|S, **USB mouse input** in UWP Game mode can depend on your package identity and signing certificate (for example, repackaging under your own Partner Center / sideload identity and trusted `.pfx` certificate, or keeping a stable `PackageFamilyName` across updates so `LocalState` saves and resources are preserved). You can repackage and re-sign an already-built `horizon-client.exe` in seconds without recompiling Rust using `-SkipBuild`:

```powershell
.\packaging\uwp\build_appx.ps1 `
  -SkipBuild `
  -PackageName "YourPublisher.YourHorizonPackage" `
  -Publisher "CN=YourPublisher" `
  -DisplayName "Horizon" `
  -Version "0.2.8.0" `
  -PfxPath "C:\secure\your-cert.pfx" `
  -PfxPassword "YourCertPassword" `
  -FactsZipPath "C:\path\to\horizon-facts-26.4.1.zip" `
  -WasmStdPath "C:\path\to\horizon-wasm-std.wasm"
```

### 5. Sideloading on Xbox Series X|S Dev Mode

1. Open **Xbox Device Portal** (`https://<xbox-ip>:11443`) → **My games & apps → Add**.
2. Upload the generated `.appx` (and the generated `.cer` certificate if prompted for a self-signed cert) along with the x64 UWP `Microsoft.VCLibs.140.00` dependency if not already installed on the console.
3. On the console in **Dev Home**, select **Horizon**, open **View details**, and change the package type from **App** to **Game**.
4. Launch **Horizon**:
   - On first start, the resource setup screen prepares Minecraft 26.4.1 assets into `LocalState\resources\26.4.1`, then prompts you to restart.
   - On the next start, sign in via **Account** (Microsoft Device Code Flow or Offline nickname) and play.
