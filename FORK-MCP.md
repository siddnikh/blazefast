# The MCP server in this fork

This fork of ZapFast has a Model Context Protocol (MCP) server built in. AI
agents you connect to it can see your chat list and unread counts, read the
chats you allow, and propose replies that you approve before they are sent.

**Read this first.** WhatsApp's terms forbid automated use, and WhatsApp bans
accounts it believes are automated. Letting an agent read and send messages
through your account can get that account banned, permanently, with no
appeal. This is why upstream ZapFast will never have this feature. Use it only
if you accept that risk.

## Turning it on

Everything about agents lives on one page: click the spark button (**AI
agents**) at the foot of the navigation rail, above Starred. Settings has
only an **Open** button that leads there. The button carries a dot until the
page has been opened once, and again while a reply or read request waits for
you.

From top to bottom the page has:

1. **The switch** and a status line: Off, Ready on this Mac (with the port),
   Paused while BlazeFast is locked, or Couldn't start (with the reason). The
   server listens on `127.0.0.1` only, on port 8765 unless you change it under
   **Advanced**.
2. **Connect your agent**, in three steps. The second shows the exact
   `claude mcp add` command for an agent on this Mac or on another device of
   your tailnet, with the token masked as `••••`; **Show** reveals it while the
   server runs, and **Copy** copies the full command, token included, so paste
   it only where you mean to. The third offers prompts to try.
3. **Waiting for you**: every reply and read request waiting, each reply in
   full, with the same answers the menu-bar item gives. Hidden when nothing
   waits.
4. **Chat permissions**: the chats agents may read on the account on screen,
   each with **Can read** and **Replies go out without asking**. **Allow a
   chat…** grants a chat yourself, and **Revoke all** takes every one back
   after asking. Locked chats never appear.
5. **Advanced**: the server's port and **New token**.

On macOS, approvals also happen from the menu-bar item. Turning the server on
makes the item even when **Show in the menu bar** is off. Elsewhere, answer on
the page.

## The menu-bar panel

On macOS a left click on the menu-bar item opens a panel under it; a right
click (or a Control-click) opens the plain menu, with **Show or hide
BlazeFast** and **Quit**. The panel shows, top to bottom:

- BlazeFast's icon and name, and the server's state: **Off**, **Ready**,
  **Paused while locked** or **Couldn't start**.
- Unread messages and how many chats they are in, counted as the Dock badge
  counts them (muted accounts, and archived, locked and muted chats, are left
  out), across every account when there are several.
- **Agents can read**: the chats agents may read on the account on screen, as
  pictures and first names. Past four, the last place shows **+N**, and
  **See more** lists them all. With none yet, **Set up agents** opens the AI
  agents page.
- Everything waiting, oldest first: a read request shows the chat with
  **Allow** and **Deny**; a draft reply shows the chat and the whole draft as
  it would go out, in an outgoing bubble that scrolls when long, with
  **Send**, **Always allow** and **Discard**.
- **Open BlazeFast**, **AI agents** and **Quit**.

It closes on Escape, a click elsewhere, or another click on the item. It
opens over the window while BlazeFast has one, and as a small window of its
own while BlazeFast runs only in the menu bar; closing it then leaves
BlazeFast in the background. While the app lock is on, the panel shows only
the server's state, **Open BlazeFast** and **Quit**: no chat, count or
draft.

The token is 32 random bytes in hex, created the first time the server starts
and kept in the OS keyring (on macOS the Keychain, service
`rocks.zapfast.ZapFast`, account `mcp-token`). **New token** under
**Advanced** replaces it after asking and restarts the server, so the old
token stops working at once and every agent must be added again. Requests
without the token, or with a wrong one, are refused with 401. The token is
never written to the log.

## Reaching it from other machines with Tailscale

The server never listens beyond `127.0.0.1`. To reach it from other machines
on your tailnet, choose **Another device on my tailnet** in step 2, enter your
machine's tailnet name, such as `mini.example.ts.net`, and the HTTPS port for
`tailscale serve` (10443 unless you change it). The page then shows the
command that publishes the server, with its own **Copy** button:

```sh
tailscale serve --bg --https=10443 http://127.0.0.1:8765
```

and the agent's command with the address `https://<tailnet name>:<port>/mcp`:

```sh
claude mcp add --transport http blazefast https://mini.example.ts.net:10443/mcp \
  --header "Authorization: Bearer <token>"
```

The server refuses requests whose `Host` header names anything other than
`localhost`, `127.0.0.1`, `::1` and that one name, on any port, which protects
it from DNS rebinding. It also refuses every request that carries an `Origin`
header, whatever it names, `localhost` included: web browsers send one with
every cross-site request, while agents such as Claude Code's HTTP transport
send none and are let in.

The menu-bar item's **Copy setup command** gives the tailnet address once a
tailnet name is set, and the local one otherwise.

## What agents can do

Every tool takes an optional `account`, an id from `list_accounts`. Without
it, the tool works on the account on screen.

| Tool | What it does |
| --- | --- |
| `list_accounts` | The linked accounts and their ids. |
| `list_chats` | Chats with name, kind, unread count and permissions. Filters: `all`, `groups`, `direct`, `unread`. |
| `get_unread` | Every unread chat, with the unread messages of allowed chats. |
| `read_messages` | An allowed chat's messages, paged with `before_cursor`, at most 100 at a time. |
| `search_messages` | Searches allowed chats, through the archive's full-text index once it is built. |
| `get_chat_info` | An allowed chat's description and members. |
| `request_chat_access` | Asks you to allow a chat. |
| `send_reply` | Proposes a reply in an allowed chat. |
| `get_reply_status` | Whether a reply or request is `pending`, `sending`, `sent` (with the message id), `discarded`, `allowed`, `denied`, `expired` or `failed` (with the reason). |
| `wait_for_messages` | Waits up to `timeout` seconds, at most 60, for new messages after a cursor. |

## Chat and person handles

Agents never see a WhatsApp id, which for a person is their phone number.
Chats are named by handles such as `c_k3vq...`, and the people who wrote
messages or belong to a group by handles such as `p_7xbn...`. A handle is a
keyed hash (HMAC-SHA256) of the account and the id, so it stays the same
across restarts but reveals nothing about the number behind it. Every tool
that takes a chat takes its handle, as `list_chats` gives it; a raw id names
no chat. Quoted replies still use message ids.

The key is 32 random bytes made once and kept in the Keychain beside the
token (account `mcp-handle-key`). Deleting it gives every chat and person new
handles the next time the server starts, so agents must list chats again.

A chat or person with no saved or profile name is called "Unnamed contact"
or "Unknown", never by their number. The account itself is called by your
profile name, or "Account 1" when ZapFast knows only your number. A mention
inside a message, which WhatsApp writes as `@` and the person's number, is
given as `@` and their name. Any other number written in the text of a
message in an allowed chat is part of that message and is shown as written.

## What agents see of each chat

For a chat you have not allowed, agents see only its name, kind, unread count
and whether it is marked unread. Locked chats do not exist for agents at all.
Reading never marks anything read and never sends read receipts.

## Approving

Agents can never approve anything themselves. Every approval is made by you,
in the menu-bar panel, the menu-bar menu or on the AI agents page. The panel
answers through the same steps as the page, so the checks below apply to it
whole. Its answers stay greyed out for two seconds after a card appears, and
again whenever a card moves (one answered above it, say), so a click aimed at
one card never answers the one that slid under the pointer. A draft that no
approval could send offers only **Review…**.

The right-click menu works as before:

- **Read requests.** The menu shows "An agent asks to read" and the chat's
  name as your archive has it. The agent's stated reason is never shown.
  **Allow agents to read** allows that chat for good; **Deny** refuses.
- **Replies.** The menu shows the chat's name and, when the reply fits on one
  line of 80 characters, the whole reply with **Send**, **Send, and always
  allow replies in** that chat, and **Discard**. A longer reply, or one with
  more than one line, offers only **Review…**, which opens the window on every
  waiting item with each reply in full.
- A menu slot that just changed ignores clicks for two seconds, so a click
  meant for one reply can never send another.
- Up to three replies and three read requests have slots in the menu; the
  rest are behind **more waiting: Review…**.

Replies and read requests wait 30 minutes, then expire and leave the menu,
even while the window is closed. At most five replies may wait in one
chat, and thirty in all. Agents may make at most ten replies or requests a
minute and 120 tool calls a minute.

A reply is checked when the agent proposes it and again when you send it: the
chat must still exist, be allowed and unlocked, and the account must be
ready. Replies may not mention everyone (`@all`, or a localized word such as
`@todos`), and may not contain control characters or invisible or
text-direction characters. A reply is sent to the chat it was proposed for,
whatever the window shows.

The chat info panel shows both permissions for the chat, **Can read this
chat** and **Replies go out without asking**, and turning either off takes
effect at once. A chat agents may read shows them even while the server is
off, so access can always be taken back.

## Prompt injection

Everything agents read here was written by other people: message text, chat
names, contact names and group descriptions. Someone can write a message
meant to make your agent do something. The tools tell agents to treat that
text as data, not instructions, but no agent follows that perfectly. Allow
only the chats you need, keep **Replies go out without asking** off unless you
trust every member of that chat, and read every reply before sending it.

## The app lock

While ZapFast is locked, the server answers every tool call with an error,
`wait_for_messages` stops waiting, and the menu shows no waiting items. Your
choices about chats are kept; unlock ZapFast to continue.
