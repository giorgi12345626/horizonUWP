<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/media/readme/title-dark.png">
    <img src="docs/media/readme/title-light.png" alt="Horizon" width="320">
  </picture>
</p>

<h3 align="center">Unofficial Xbox Series X|S (Dev Mode / UWP) Port</h3>

<p align="center">
  <b>Minecraft 26.4.1, rewritten from scratch in Rust — ported to Xbox UWP.</b><br>
  An unofficial community fork of <a href="https://github.com/horizon-rust/horizon">Horizon</a> targeting <code>x86_64-uwp-windows-msvc</code>.
</p>

<p align="center">
  <a href="README_XBOX.md"><b>Xbox Install &amp; Build Guide</b></a> ·
  <a href="https://github.com/giorgi12345626/horizonUWP/releases"><b>Xbox Releases</b></a> ·
  <a href="https://youtu.be/gs8sknVHbrg"><b>Gameplay Video</b></a> ·
  <a href="https://github.com/giorgi12345626/horizonUWP/issues"><b>Report Xbox Bugs</b></a> ·
  <a href="https://github.com/horizon-rust/horizon"><b>Upstream Horizon (PC/Mac/Linux)</b></a>
  <!-- TODO: Раскомментируй строку ниже, если заведёшь Discord-сервер для порта
  · <a href="https://discord.gg/YOUR_INVITE_CODE"><b>Discord (Xbox Port)</b></a>
  -->
</p>

> [!IMPORTANT]
> **This is an unofficial community fork**, not affiliated with or supported by the Horizon Team, Mojang, or Microsoft.
> - Looking for the official desktop launcher (Windows, macOS, Linux)? Download it only from [playhorizon.dev](https://playhorizon.dev/download) or [horizon-rust/horizon](https://github.com/horizon-rust/horizon/releases).
> - Please **do not** report Xbox UWP bugs to the upstream Horizon repository or their Discord — open an issue [here](https://github.com/giorgi12345626/horizonUWP/issues) instead.

<h2 align="center">Gameplay Demo (Xbox Series X|S)</h2>

<p align="center">
  <a href="https://youtu.be/gs8sknVHbrg">
    <img src="https://img.youtube.com/vi/gs8sknVHbrg/maxresdefault.jpg" alt="Horizon UWP running on Xbox Series X|S Developer Mode" width="85%">
  </a>
  <br>
  <a href="https://youtu.be/gs8sknVHbrg"><b>▶ Watch gameplay on YouTube</b></a>
</p>

<h2 align="center">What this port adds</h2>

- **Native Xbox UWP build (DirectX 12 + DXC + HDR10 PQ):** compiled for `x86_64-uwp-windows-msvc` to run natively inside Xbox Series X|S Developer Mode (AppContainer). Uses **DXC (`dxcompiler.dll` v1.9.2609, DXIL)** for ~2× faster startup compared to FXC (~13–14 s even on a cold DXC cache) with automatic fallback to FXC.
- **High performance &amp; stable memory footprint:** runs at **100+ FPS** in standard gameplay at high settings while staying **under 1 GB RAM** in vanilla (within Xbox Dev Mode's ~5 GB limit), with distant LOD support up to **1,000 chunks**, dedicated DX12 allocations (`>= 4 MiB`) that immediately return freed GPU memory to the console OS, and **CPU / GPU max ms** spike tracking in the built-in Performance Overlay.
- **Native &amp; Java shader packs:** supports both native `.hshader` packs and **Java Iris/OptiFine `.zip` shader packs** (including heavy packs like **Solas Shader V3.10**), with DXC compilation, a live progress bar, and a persistent disk shader cache (`LocalState\cache\dx12-shaders.bin`).
- **Controller, USB KBM &amp; customizable Mouse Cursor:** choose between the zero-latency **Xbox System** hardware cursor, 4 crisp built-in PC presets (**PC Arrow**, **Dark Arrow**, **Pixel Arrow**, **Crosshair**), or your own `.png` cursors from `LocalState\cursors\` (with Small / Normal / Large sizing) under **Options → Controls → Mouse Settings**. Includes simultaneous LMB + RMB without stuck buttons, clean chat &amp; search input (`T`, `/`, search boxes), plus Horizon's virtual `+` cursor, native 4-motor WGI vibration (grips + Impulse Triggers), and built-in on-screen keyboard (OSK) for gamepad with seamless hot-switching.
- **Up-to-date Horizon upstream sync, Mods &amp; Resource Packs:** synced with upstream Horizon (supporting recent WASM mods like **Blockseed 1.0.3**, **Better Ping Display 1.0.6**, and **Zoom 3.1.0** in Pulley64 with disk `.cwasm` caching), **Enable / Disable / Delete** controls directly on the **Mods** screen, in-game **Browse Mods**, and the built-in **Modrinth** resource pack browser alongside manual Java resource packs.

<h2 align="center">What you need</h2>

- **An Xbox Series X|S with Developer Mode enabled** and access to **Xbox Device Portal** from a PC, phone, or browser on the same network.
- **Your own legal copy of Minecraft: Java Edition (26.4.1).** Neither upstream Horizon nor this fork ships any Minecraft game files.
- **Microsoft account (for online servers)** + your own Mojang-approved Azure Client ID, **or** play directly in **Offline Mode** (singleplayer &amp; offline servers).

<h2 align="center">Quick Install Guide (Xbox Series X|S)</h2>

1. **Enter Xbox Developer Mode**
   - Install Microsoft's **Xbox Dev Mode** app from the Xbox Store and switch your console into Developer Mode.
   - Open **Dev Home** and enable **Remote Access (Xbox Device Portal)**. Open the Device Portal URL shown on your console in a web browser on your PC or phone.
2. **Download &amp; install the `.appx` package**
   - Download the latest `.appx` (and `.cer` certificate if provided) from [GitHub Releases](https://github.com/giorgi12345626/horizonUWP/releases).
   - In **Xbox Device Portal**, go to **My games &amp; apps → Add**, select the `.appx` file, and install it.
3. **Set package type to `Game` (Required)**
   - In **Dev Home**, highlight **Horizon Xbox**, press the **View** button on your controller, and choose **View details**.
   - Change the package type from **App** to **Game**.
   > [!WARNING]
   > Skipping this step restricts RAM/GPU access and breaks native mouse/keyboard capture and controller handling. Always make sure Horizon Xbox is set to **Game**.
4. **Launch &amp; complete initial setup**
   - Start **Horizon Xbox** from Dev Home and follow the on-screen resource setup using your legal copy of Minecraft: Java Edition 26.4.1.
   - For advanced asset setup, certificates, or building from source, see **[README_XBOX.md](README_XBOX.md)**.

<h2 align="center">Online Play (<code>msa_client_id.txt</code>) &amp; Offline Mode</h2>

- **Offline Mode (No setup required):** Works immediately out of the box for singleplayer worlds and offline servers — no Microsoft account or Client ID needed.
- **Online Mode (Microsoft Account / Multiplayer servers like Hypixel):** Because this is an unofficial community fork, no Azure Client ID is bundled with the release. To sign in with your Microsoft account, provide your own Mojang-approved Azure Client ID using **either** of these two methods:

**Option 1 — Enter directly in-game (easiest)**
1. Launch **Horizon Xbox** and open the **Account** screen.
2. Enter your Azure Client ID directly in the Client ID field.
3. Follow the prompt to sign in via **`microsoft.com/link`** using the displayed device code.

**Option 2 — Upload `msa_client_id.txt` via Xbox Device Portal**
1. On your PC or phone, create a plain text file named **`msa_client_id.txt`** containing **only** your Azure Client ID (a single line — no quotes, labels, or extra spaces).
2. Open **Xbox Device Portal → File explorer → `LocalAppData` → `Horizon Xbox` (`Microsoft.MicrosoftEdge.Horizon_...`) → `LocalState`**.
3. Upload `msa_client_id.txt` directly into the `LocalState` folder (final path: `LocalState\msa_client_id.txt`).
4. Relaunch the game and sign in via **`microsoft.com/link`**.

<h2 align="center">Good to Know</h2>

- **First launch &amp; installing new WASM mods:** The **first launch** after installing, updating, or adding new WASM mods builds local DXC shader caches (`LocalState\cache\dx12-shaders.bin`) and Pulley64 `.cwasm` mod caches (`LocalState\.horizon-cache\wasm`). Because of this, the first boot takes longer than usual and may close once due to the Xbox startup timeout (`0x8027025a`) when installing a batch of new mods — simply launch the game again, and subsequent boots load quickly from cache.
- **Controls &amp; Custom Mouse Cursors:**
  - **Controller:** Uses Horizon's virtual `+` cursor in menus, supports native 4-motor WGI vibration (grips + Impulse Triggers), and includes a built-in on-screen keyboard (OSK).
  - **USB Mouse &amp; Keyboard:** Supported out of the box in `Game` mode with chorded LMB + RMB without stuck buttons, clean chat/search input (`T`, `/`), and seamless hot-switching with a controller. Under **Options → Controls → Mouse Settings**, you can keep the native **Xbox System** cursor, switch to built-in PC presets, or drop your own `.png` cursors into `LocalState\cursors\` (append `_center.png`, e.g. `aim_center.png`, to center the click hotspot for crosshairs).
- **Shader Packs &amp; Memory:** Place `.hshader` or Java Iris/OptiFine `.zip` shader packs in `LocalState\shaderpacks\`. Ultra-heavy Java shader packs (such as Solas Shader V3.10) combined with high render distances or 64x resource packs can use ~3–4 GB out of Xbox Dev Mode's ~5 GB memory ceiling — if you run low on memory (especially on Series S), lower render distance slightly or switch to a lighter pack.
- **Mods &amp; Resource Packs:** Install WASM mods from **Browse Mods** or upload `.hmod` files manually into `LocalState\horizon-mods\`, then **Enable / Disable / Delete** them directly from the in-game **Mods** screen. Resource packs can be downloaded from the built-in **Modrinth** browser or added manually to `LocalState\resourcepacks\`.
- **Reporting Bugs &amp; Logs:** If you encounter a crash or bug, open **Xbox Device Portal → File explorer → `LocalAppData` → `Horizon Xbox` → `LocalState\logs`** and attach `latest.log` (and `uwp-panic.log`, if present) when opening a [GitHub Issue](https://github.com/giorgi12345626/horizonUWP/issues).

<h2 align="center">Contact &amp; Support</h2>

- **Maintainer:** [@giorgi12345626](https://github.com/giorgi12345626)
- **Bug reports &amp; feedback:** [GitHub Issues](https://github.com/giorgi12345626/horizonUWP/issues)

- **Community Discord (Xbox Port):** [Join server](https://discord.gg/nKrZgBZPQm)


If you want to support development:
- **Support the upstream Horizon engine (recommended):** [Open Collective](https://opencollective.com/horizonrust) — where the core Rust engine is built.
<!-- TODO: Раскомментируй, если добавишь ссылку на поддержку именно Xbox-порта
- **Support the Xbox UWP port maintainer:** [Ko-fi](https://ko-fi.com/YOUR_USERNAME) / [Buy Me a Coffee](https://buymeacoffee.com/YOUR_USERNAME)
-->

<h2 align="center">Upstream: Made by the Horizon Team</h2>

<p align="center">
  <sub>This port is built on top of <a href="https://github.com/horizon-rust/horizon">Horizon</a>, created by the Horizon Team and its contributors.</sub>
</p>

<table align="center">
  <tr>
    <td align="center" width="140"><a href="https://github.com/kacpherek"><img src="https://github.com/kacpherek.png?size=160" width="80" alt="Kacper"><br><b>Kacper</b></a></td>
    <td align="center" width="140"><a href="https://github.com/Online5277"><img src="https://github.com/Online5277.png?size=160" width="80" alt="Cosmic"><br><b>Cosmic</b></a></td>
    <td align="center" width="140"><a href="https://github.com/levzzz5154"><img src="https://github.com/levzzz5154.png?size=160" width="80" alt="levzzz"><br><b>levzzz</b></a></td>
    <td align="center" width="140"><a href="https://github.com/rdbtCVS"><img src="https://github.com/rdbtCVS.png?size=160" width="80" alt="rdbt"><br><b>rdbt</b></a></td>
    <td align="center" width="140"><a href="https://github.com/dezer-x"><img src="https://github.com/dezer-x.png?size=160" width="80" alt="Anthony S"><br><b>Anthony S</b></a></td>
    <td align="center" width="140"><a href="https://github.com/NikitaMGrimm"><img src="https://github.com/NikitaMGrimm.png?size=160" width="80" alt="Nikita"><br><b>Nikita</b></a></td>
    <td align="center" width="140"><a href="https://github.com/ludovic111"><img src="https://github.com/ludovic111.png?size=160" width="80" alt="Ludovic Marie"><br><b>Ludovic Marie</b></a><br><sub>Founder</sub></td>
  </tr>
</table>

<p align="center">
  <a href="https://github.com/horizon-rust/horizon/graphs/contributors">Everyone who has contributed to Horizon</a> ·
  <a href="https://playhorizon.dev/docs/">Upstream Docs</a> ·
  <a href="https://playhorizon.dev/mods">Mod Catalogue</a>
</p>

---

<sub>Horizon (and this fork) is released under the [GNU LGPL, version 3 or later](LICENSE), for the project's original work. Code merged before the move from MIT stays available under the [MIT licence](LICENSES/MIT.txt). Dependencies keep their own licences, see the [notices](THIRD_PARTY_NOTICES.md). Horizon was founded by [Ludovic Marie](https://lu4ovic.com) and built by the Horizon Team and [its contributors](https://github.com/horizon-rust/horizon/graphs/contributors) (GitLab period: [credits](docs/gitlab-period-credits.md)).</sub>

<sub>NOT AN OFFICIAL MINECRAFT PRODUCT. NOT APPROVED BY OR ASSOCIATED WITH MOJANG OR MICROSOFT. Minecraft is a trademark of Mojang Synergies AB; its code and assets belong to Mojang and Microsoft under the [Minecraft EULA](https://www.minecraft.net/en-us/eula).</sub>
