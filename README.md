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

- **Native Xbox UWP build:** compiled for `x86_64-uwp-windows-msvc` to run inside Xbox Series X|S Developer Mode (AppContainer).
- **Low memory footprint:** tuned to stay comfortably within Xbox Dev Mode's RAM limits (under 1 GB in typical gameplay).
- **Controller-first experience:** gamepad navigation, Microsoft account authentication, and Xbox-friendly UI adjustments.
- **Full Horizon feature set:** vanilla Minecraft 26.4.1 survival/creative/hardcore, multiplayer &amp; LAN, Horizon mods and shader packs.

For installation steps, `.appx` packaging, certificates, and asset setup, read **[README_XBOX.md](README_XBOX.md)**.

<h2 align="center">What you need</h2>

- **An Xbox Series X|S with Developer Mode enabled** (and Xbox Device Portal access to install `.appx` packages).
- **Your own legal copy of Minecraft: Java Edition (26.4.1).** Neither upstream Horizon nor this fork ships any Minecraft game files — you must supply assets generated from the copy you own.
- **A Microsoft account** owning Minecraft: Java Edition for online play.

<h2 align="center">Contact &amp; Support</h2>

- **Maintainer:** [@giorgi12345626](https://github.com/giorgi12345626)
- **Bug reports &amp; feedback:** [GitHub Issues](https://github.com/giorgi12345626/horizonUWP/issues)
<!-- TODO: Раскомментируй нужные пункты, когда будут реальные ссылки
- **Community Discord (Xbox Port):** [Join server](https://discord.gg/YOUR_INVITE_CODE)
- **Contact:** `your-email@example.com`
-->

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
