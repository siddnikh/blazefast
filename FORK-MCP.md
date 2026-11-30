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

1. Open Settings, then **AI agents**, and turn on **MCP server**. It listens
   on `127.0.0.1` only, on port 8765 unless you change **Port**.
2. On macOS, approvals happen in the menu-bar item. Turning the server on
   makes the item even when **Show in the menu bar** is off.
3. Click **Copy setup command**. It copies a `claude mcp add` command that
   holds the bearer token, so paste it only where you mean to.

The token is 32 random bytes in hex, created the first time the server starts
and kept in the macOS Keychain (service `rocks.zapfast.ZapFast`, account
`mcp-token`). To replace it, delete that Keychain item and turn the server off
and on again. Requests without the token, or with a wrong one, are refused
with 401. The token is never written to the log.

## Reaching it from other machines with Tailscale

The server never listens beyond `127.0.0.1`. To reach it from other machines
on your tailnet, publish it with `tailscale serve`:

```sh
tailscale serve --bg --https=8443 http://127.0.0.1:8765
```

Then enter your machine's tailnet name, such as `mini.example.ts.net`, under
**Tailnet name** in the same settings section. The server refuses requests
whose `Host` header names anything other than `localhost`, `127.0.0.1`, `::1`
and that one name, which protects it from DNS rebinding. It also refuses every
request that carries an `Origin` header, whatever it names, `localhost`
included: web browsers send one with every cross-site request, while agents
such as Claude Code's HTTP transport send none and are let in.

With a tailnet name set, **Copy setup command** gives the tailnet address. By
hand, the command is:

```sh
claude mcp add --transport http zapfast https://mini.example.ts.net:8443/mcp \
  --header "Authorization: Bearer <token>"
```

When `tailscale serve` uses a port other than 443, add it to the address as
above; the copied command leaves it out.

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
in the menu-bar item or in the window:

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
