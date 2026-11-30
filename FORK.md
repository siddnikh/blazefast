# This fork

A private build of ZapFast for one Mac mini that runs around the clock with
its window closed, ZapFast staying in the menu bar. It follows upstream
`main` and adds the changes below. Upstream's own documentation in `docs/`
still describes everything else.

## Changes from upstream

- **Update checks are off by default.** An upstream release installed by
  the updater would replace this build. New settings files start with
  **Check for updates** off, and nothing downloads or installs unless it is
  turned on. A `settings.json` written by an upstream build keeps the value
  it saved, which upstream saved as on: turn it off once under Settings.
- **The device session is encrypted.** Each account's `session.db` (the
  linked device's identity and Signal keys) is a SQLCipher database, as the
  archive already was, with its own random key in the login keychain under
  `rocks.zapfast.ZapFast`, account `session-<digest>`. A plaintext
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
