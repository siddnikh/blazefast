# This fork

A private build of ZapFast for one Mac mini that runs around the clock with
its window closed, ZapFast staying in the menu bar. It follows upstream
`main` and adds the changes below. Upstream's own documentation in `docs/`
still describes everything else.

## Changes from upstream

- **Updates come from this fork only.** The updater trusts only this fork's
  update key (`assets/update-public-key.hex`), so no upstream release can
  install, and **Check for updates** is on in new settings files. A
  `settings.json` that saved it as off keeps it off: turn it on once under
  Settings. A development build (`0.21.4-dev.12`) is offered newer
  development builds; a stable build only stable releases.
- **The device session is encrypted.** Each account's `session.db` (the
  linked device's identity and Signal keys) is a SQLCipher database, as the
  archive already was, with its own random key in the login keychain under
  `io.github.siddnikh.blazefast`, account `session-<digest>`. A plaintext
  `session.db` is encrypted in place at the next start. If the key is
  missing, the keychain is locked, or the key does not open the file,
  ZapFast stops on the linking screen with the reason and leaves the file
  alone. It never makes a new session, since that would unlink this
  computer. Removing an account forgets its session key with its archive
  key.
- **Hidden chats keep a bounded number of messages in memory.** While the
  window is closed, and for chats not on screen, each chat keeps only its
  newest page of messages in memory (a chat a reply, an edit or a draft's
  quote points into keeps all of them). The archive holds the rest, and
  scrolling up in a chat pages them back in as before.
- **Message search uses a full-text index.** The archive keeps an FTS5
  trigram index of the text search reads (message text, captions, file
  names, poll questions, contact names and places), inside the encrypted
  archive. Searches of three or more characters read only the rows the
  index names, then match them exactly as before; shorter searches scan as
  before. An existing archive is indexed in the background in small
  batches after starting, and searches scan as before until that finishes.
- **ZapFast does not nap while hidden.** With no window, macOS's App Nap
  would slow its timers and its connection. ZapFast holds an activity
  against App Nap while its window is closed; the Mac can still sleep.
- **A hidden ZapFast sleeps until something happens.** Upstream's loop
  without a window woke every 150 ms. This fork builds against
  `github.com/siddnikh/fastframe` (upstream fastframe plus a tray idle that
  other threads can end), and with its window closed ZapFast sleeps until a
  message, a tray or menu click, a notification click, another launch, or
  its next deadline (the app lock's timeout, a settings save, a fading
  notice, someone's typing indicator running out, the daily update check
  when it is on). It keeps the 150 ms tick only while a call, playback, a
  recording, a video or a download is under way, and wakes at least once a
  minute regardless.
- **A LaunchAgent and a setup script** for running unattended, below.

## Development builds

Every push to `mcp` runs two workflows on GitHub.

**macOS build** (`.github/workflows/macos-build.yml`) builds the universal
app with the `preview` profile and publishes it as the prerelease
`v<next patch>-dev.<run number>`, for example `v0.21.4-dev.12` while
`Cargo.toml` says 0.21.3. The workflow writes that version into the build
itself, so nothing is edited by hand, and each build is newer than the one
before. Run numbers belong to the workflow file: renaming it starts them
again at 1, so raise the patch version in `Cargo.toml` in the same commit. The release carries `blazefast-v<version>-macos-universal.dmg`,
`checksums.txt` and `checksums.txt.sig`, which is what the updater reads.
The newest ten development releases are kept. A newer push cancels a build
still running for the same branch. Pushing a `blazefast-<version>` tag
(`blazefast-0.21.3-preview.2`) publishes a DMG under that tag instead, for a
manual download; the updater only reads `v` tags, so it never offers those.

Install one development DMG by hand once. From then on BlazeFast finds the
next development build itself (Settings > System > Check for updates), and
the update keeps the linked account, the chats and the keychain's **Always
Allow** answers: the bundle id (`io.github.siddnikh.blazefast`), the data
folders and the keychain service stay the same, and every build is signed
with the same certificate, so its designated requirement (`certificate leaf
= H"6b7d89a0..."`) does not change. The workflow fails if the requirement
ever names a code hash. The first signed build asks once more if the copy
before it was signed ad hoc. The certificate is self-signed, not Apple's, so
the first manual install needs **Open Anyway** under System Settings >
Privacy & Security. Updates BlazeFast downloads itself carry no quarantine
flag, so they should not need it again.

**Screenshots** (`.github/workflows/screenshots.yml`) renders the chat, the
AI agents page (top, bottom, with a tailnet address, and its Advanced
section) and Settings, dark and light, with `--demo-shot`. Pushes commit
them to the `screenshots` branch: one folder per commit, `latest/`, and a
README showing them, keeping the last 20 commits. The commit gets a
`screenshots` status linking to its folder. Pull requests get the images as
a run artifact.

### Signing secrets

The repository's Actions secrets:

- `BLAZEFAST_CODESIGN_P12`: the "BlazeFast Development" code-signing
  certificate and key, a base64 PKCS#12 file.
- `BLAZEFAST_CODESIGN_P12_PASSWORD`: its password.
- `BLAZEFAST_UPDATE_SIGNING_KEY`: the Ed25519 update signing key (PKCS#8
  PEM) whose public half is `assets/update-public-key.hex`.

Backups live in `~/.config/blazefast/signing/` on the development Mac, outside
any checkout. Never commit them; GitHub cannot give a secret back.

### Rotating keys

- **Code signing certificate.** A new certificate changes the designated
  requirement, so each keychain item asks once more after the update that
  brings it. Make one as the original was made (CN only, no organizational
  unit, which would give the app a Team ID and make the updater ask
  Gatekeeper, which refuses a self-signed app), export it with
  `openssl pkcs12 -export -legacy`, and replace both `BLAZEFAST_CODESIGN_*`
  secrets with `gh secret set`.
- **Update key.** Installed builds trust only the key they embed. Generate a
  new key (`openssl genpkey -algorithm ed25519`), add its public half to
  `additional_publisher_keys` in `src/updates.rs` and ship builds signed with
  the old key until installs have it, then move it to
  `assets/update-public-key.hex`, replace `BLAZEFAST_UPDATE_SIGNING_KEY`, and
  drop the old key. If the old key is lost or leaked, install the next build
  by hand instead.

## Mac mini setup

`scripts/macmini-setup.sh` builds a release bundle, signs it, installs it as
`~/Applications/ZapFast.app`, and keeps it running with the LaunchAgent in
`packaging/macos/rocks.zapfast.fork.agent.plist`. Run
`scripts/macmini-setup.sh --help` for the details. In short:

1. Create a self-signed code-signing certificate once: Keychain Access >
   Certificate Assistant > Create a Certificate..., Identity Type
   **Self-Signed Root**, Certificate Type **Code Signing**, named for
   example "ZapFast Local Signing". Signing every build with the same
   identity keeps the keychain's **Always Allow** answers for ZapFast's
   keys; an ad-hoc signature changes with each build, and macOS would ask
   again.
2. Turn off ZapFast's own **Start at login** (Settings, or System Settings >
   General > Login Items). With both it and the LaunchAgent, two launches
   race at login. The script stops if it finds it on.
3. Keep **Keep running in background** and **Show in the menu bar** on (the
   defaults). Without the menu bar item a hidden start opens the window.
4. Run `scripts/macmini-setup.sh "ZapFast Local Signing"`. It says what it
   will do and asks first. It can also run
   `sudo pmset -a sleep 0 autorestart 1 womp 1` (never sleep, start again
   after a power failure, wake for network access); it always asks before
   that step, even with `--yes`, and nothing else needs sudo.
5. At the first start, macOS asks for the login keychain's password to read
   ZapFast's keys. Choose **Always Allow**.

The LaunchAgent starts ZapFast at login and starts it again if it crashes
(`KeepAlive` with `SuccessfulExit` false, at most every 30 seconds). Quit
from the menu bar exits normally and stays quit until the next login or
`launchctl kickstart gui/$(id -u)/rocks.zapfast.fork.agent`. To remove it:
`launchctl bootout gui/$(id -u)/rocks.zapfast.fork.agent` and delete
`~/Library/LaunchAgents/rocks.zapfast.fork.agent.plist`.

Logs: ZapFast's own log is
`~/Library/Application Support/me.paolino.zapfast/zapfast.log`; what the
process prints before logging starts, a crash included, goes to
`~/Library/Logs/ZapFast/agent.log`.

### Power cuts, FileVault and automatic login

ZapFast's keys are in the login keychain, which stays locked until someone
logs in. A LaunchAgent also runs only inside a logged-in session. So after a
power cut the Mac restarts (with `autorestart`), but ZapFast cannot open its
databases, or even start, until a login.

- **FileVault on** (recommended): the disk stays encrypted at rest, so a
  stolen Mac mini gives away nothing. After an unplanned power loss someone
  has to log in once, at the Mac or over Screen Sharing if it is enabled.
  For a planned restart, `sudo fdesetup authrestart` restarts and unlocks
  the disk once without a login prompt.
- **FileVault off, with automatic login**: the Mac logs in by itself after a
  power cut and ZapFast comes back unattended. The cost is that anyone who
  takes the machine can read the disk, and automatic login unlocks the login
  keychain, so the chat archive and the linked session can be opened too.
  macOS only offers automatic login with FileVault off.
