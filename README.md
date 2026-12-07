<p align="center">
  <img src="packaging/macos/icon-1024.png" alt="BlazeFast icon" width="96" height="96">
</p>

<h1 align="center">BlazeFast</h1>

<p align="center"><strong>A fast, native WhatsApp desktop client that your AI agents can help with, while you approve every message.</strong></p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-f97316" alt="MIT license"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Built_with-Rust-24292f" alt="Built with Rust"></a>
  <img src="https://img.shields.io/badge/Status-work_in_progress-f59e0b" alt="Work in progress">
  [![M8ven Score](https://m8ven.ai/badge/mcp/siddnikh-blazefast-ypwd63?v=12ef61fda2d2f88ca018b405bddb8332)](https://m8ven.ai/mcp/siddnikh-blazefast-ypwd63?s=readme)
</p>

> **Work in progress.** BlazeFast is under active development. Builds are
> previews, and the docs are still being written.

BlazeFast is a fork of [ZapFast](https://github.com/crmne/zapfast). It keeps
ZapFast's small, native client and adds a built-in
[MCP](https://modelcontextprotocol.io) server, so agents such as Claude Code
can see your unread chats, read the chats you allow, and draft replies that
wait for your approval.

- **You stay in control.** Agents read a chat only after you allow it once,
  and every reply waits for you to press Send.
- **Local only.** The server listens on your own machine; reach it from your
  other devices through Tailscale if you choose.
- **Private at rest.** Your archive and your link to the phone are both
  encrypted, with keys in the system keychain.

## Try it

Preview builds for macOS are on the
[Releases](https://github.com/siddnikh/blazefast/releases) page. They are not
yet signed by Apple: after the first launch is blocked, open
**System Settings > Privacy & Security** and click **Open Anyway**.

**A word of caution.** WhatsApp bans accounts it believes are automated.
Letting an agent read and reply through your account carries that risk.

## Credits

BlazeFast exists because of [ZapFast](https://github.com/crmne/zapfast) by
[Carmine Paolino](https://paolino.me). Nearly all of this app is his work: the
client, the encrypted archive, calls, the interface and its translations.
BlazeFast adds the MCP server, the approval flow and a few changes for running
all day on a Mac. Thank you, Carmine.

ZapFast deliberately has no automation and no MCP server, so these additions
are ours alone. BlazeFast is not affiliated with or endorsed by ZapFast or its
author: please report problems with BlazeFast here, not to ZapFast.

BlazeFast also builds on [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust),
[egui](https://www.egui.rs) and [fastframe](https://github.com/crmne/fastframe),
among the libraries listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

BlazeFast is not affiliated with, endorsed by or sponsored by WhatsApp or Meta.
WhatsApp is a trademark of WhatsApp LLC, used here only to say what the app
connects to.

## License

[MIT](LICENSE). The original ZapFast copyright notice is kept alongside ours,
and both ship inside the app.
