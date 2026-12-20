<p align="center"><img src="docs/banner.png" alt="rattlecord: a Discord bot library in Rattle, from the WebSocket up" width="100%"></p>

**rattlecord** is a Discord bot library written in [Rattle](https://github.com/anthropics/rattle), Anthropic's research language for verified code. Every layer a bot needs is here, in Rattle: the WebSocket, JSON, HTTP, the gateway and REST. Its example bot, **Unbeatable**, plays tic-tac-toe in Discord and cannot lose.

<table>
<tr>
<td><img src="docs/unbeatable-start.png" alt="A new game: an empty board of buttons, &quot;@czch plays ✕ · your move&quot;"></td>
<td><img src="docs/unbeatable-won.png" alt="A finished game: three ◯ on the diagonal, &quot;◯ wins. @czch, it never loses.&quot;"></td>
</tr>
</table>

> [!WARNING]
> This is an experiment on a research preview. Rattle is unaudited, has known holes, is not maintained and is not meant for production, and nor is this. Read it, fork it, learn from it; don't run anything you care about on it.

## Why it's interesting

- **Nothing borrowed.** There is no Discord SDK and no outside library: everything above Rattle's standard library is in this repo, 2,400 lines of code and 66 tests.
- **Most of it does no IO.** The WebSocket, JSON and HTTP code, and every decision the gateway makes, take bytes and return bytes. They are tested against the RFCs' own examples, and they are the part a proof can reach.
- **The bot has no network.** Rattle has no TLS, so TLS runs beside the bot in `socat`, and the bot only ever talks to two Unix sockets.
- **Its promises have been broken on purpose.** Each one below has a test, and each test was watched fail when its promise was broken.

## What it promises

None of these is a proof yet: every crate builds with `proved = False`, and turning them into theorems is the next step. Today each is held by the type system or a test.

| Promise | How it holds | Broken on purpose, caught by |
|---|---|---|
| A message never pings anyone, not @everyone, not a role, not the player | Only `message()` builds a `MessageData`, and it always sets `allowed_mentions` to parse nothing; an interaction reply can only be built from one | `pings_nobody_whatever_the_content_says`, and a hand-built `MessageData` does not compile |
| ◯ never loses | A full negamax search | `o_never_loses_any_game` plays every game ✕ can choose; a bot taking the first free cell loses at `XOXOXOX__` |
| No payload can exhaust the JSON parser's stack | Nesting stops at 64 levels | `stops_at_max_depth` |
| The handshake reply is really Discord's | `Sec-WebSocket-Accept` must be the SHA-1 of our own key | `refuses_a_wrong_accept` |
| A value from the gateway can't turn one REST call into another | Every id and token in a path must be one segment | `keeps_a_value_to_one_path_segment` |
| A dead connection is noticed and resumed | A heartbeat due before the last one was acked ends the session | `beats_on_time_and_calls_an_unanswered_beat_a_zombie` |
| A bad token is never retried | Close codes 4004 and 4010 to 4014 stop the bot | `follows_discords_close_codes` |

## How it works

```
discord/        the library: gateway, REST, messages and buttons
http/           HTTP/1.1 heads and bodies, chunked included
json/           RFC 8259, numbers kept as their exact text
websocket/      RFC 6455 for a client, with SHA-1 and base64 of its own
tictactoe/      the rules, and the search that never loses
examples/
  connect/      the smallest bot: it prints every event
  unbeatable/   /play, and the marks and avatar it uses
```

**The gateway is a few pure functions and a loop.** `react` says what a payload asks for, `heartbeat_due` when to beat, `next_step` what an ending leads to by Discord's close codes, and `backoff` how long to wait. The loop around them only reads and writes. A dropped connection resumes the session where it left off; one Discord won't resume identifies afresh.

**The game lives in the buttons.** Each button's `custom_id` is `t:<player>:<board>:<cell>`, so Unbeatable keeps no state between clicks and a restart loses no game. Every click is checked again from the id alone: whose game, whose turn, which cell, and whether it is over.

**TLS is the one assumption.** Besides Rattle's own (its compiler, its model of x86 and Linux), every promise above rests on the TLS bridge, which lives outside the bot:

```sh
socat UNIX-LISTEN:/var/lib/rattle/run/gateway.sock,fork,mode=600 OPENSSL:gateway.discord.gg:443,verify=1
socat UNIX-LISTEN:/var/lib/rattle/run/api.sock,fork,mode=600     OPENSSL:discord.com:443,verify=1
```

## Run it

You need Rattle's compiler (bootstrap it from [anthropics/rattle](https://github.com/anthropics/rattle), as its README says, so it sits at `build/rattle` in that checkout), Bazel 9.3.1 and `socat`.

1. Point `MODULE.bazel`'s `local_path_override` at your Rattle checkout's `rattle/` folder.
2. `bazel test //...` runs the 66 tests; `bazel build //examples/unbeatable` builds the bot.
3. Create a Discord application with a bot (no privileged intents). Render `examples/unbeatable/marks/ttt_*.svg` to 128 px PNGs and upload them as the application's emojis, or the board falls back to unicode marks.
4. Start both `socat` bridges.
5. Run `bazel-bin/examples/unbeatable/unbeatable` with no network of its own, under a systemd unit with `PrivateNetwork=yes` and its token as a credential (`LoadCredential=token:/path/to/token`, read from `$CREDENTIALS_DIRECTORY/token`).

`/play` registers itself in every server the bot is in.

## Limits

- **Nothing is proved yet.** See above.
- **One shard**, which Discord allows up to 2,500 servers.
- **Resumes go to `gateway.discord.gg`**, not the regional host Discord names, since the bot can't choose a host. Discord has accepted them there; if it refuses one, the bot identifies afresh.
- **The socket paths are fixed** at `/var/lib/rattle/run/`.
- **A handler runs inside the gateway loop**, so a slow one delays the next heartbeat.

## License

[Apache 2.0](LICENSE), as Rattle is. Built on [Rattle](https://github.com/anthropics/rattle) by Anthropic; not affiliated with or endorsed by Anthropic.
