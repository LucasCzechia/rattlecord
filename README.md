<p align="center"><img src="docs/banner.png" alt="rattlecord: a Discord bot library in Rattle, from the WebSocket up" width="100%"></p>

A Discord bot library written in [Rattle](https://github.com/anthropics/rattle), Anthropic's new language for code you can prove correct. It comes with **Unbeatable**, a tic-tac-toe bot you can't beat.

<table>
<tr>
<td><img src="docs/unbeatable-start.png" alt="A new game: an empty board of buttons, &quot;@czch plays ✕ · your move&quot;"></td>
<td><img src="docs/unbeatable-won.png" alt="A finished game: three ◯ on the diagonal, &quot;◯ wins. @czch, it never loses.&quot;"></td>
</tr>
</table>

> [!WARNING]
> **An experiment, not for production.** Rattle is a research preview: its own README says it is unaudited, has known holes, isn't maintained and shouldn't be used in production. rattlecord inherits all of that, and none of its guarantees is a proof yet. Read it, fork it and learn from it, but don't run anything you care about on it.

## What's inside

Everything a Discord bot needs, written from scratch in Rattle. No Discord SDK, no third-party libraries.

- **`websocket/`** connects to Discord's gateway
- **`json/`** reads and writes every payload
- **`http/`** talks to Discord's REST API
- **`discord/`** ties it together: logging in, heartbeats, reconnecting, buttons and replies
- **`tictactoe/`** is the game, and the search that never loses
- **`examples/`** has Unbeatable, and a tiny bot that prints every event

## What it guarantees

- **It never pings anyone.** Not @everyone, not a role, not even the player it's talking to. The library can't build a message that does.
- **It never loses at tic-tac-toe.** A test plays every possible game against it.
- **Odd input can't crash it.** A payload nested 100,000 levels deep is refused, not followed.
- **It won't mistake a stray reply for the gateway.** The handshake has to answer a random key the bot just picked.
- **It notices a dead connection** and picks up right where it left off.
- **A wrong token stops it** instead of retrying forever.

None of these is *proved* yet. Each one is held by a test, or by the compiler, and each was checked by breaking it on purpose and watching it get caught. Turning them into real proofs, which is what Rattle is for, is the next step.

<details>
<summary>The test behind each guarantee</summary>

| Guarantee | Test |
|---|---|
| Never pings anyone | `pings_nobody_whatever_the_content_says`; a hand-built `MessageData` doesn't compile |
| Never loses | `o_never_loses_any_game` |
| Odd input can't crash it | `stops_at_max_depth` |
| Won't mistake a stray reply | `refuses_a_wrong_accept` |
| Notices a dead connection | `beats_on_time_and_calls_an_unanswered_beat_a_zombie` |
| Stops on a wrong token | `follows_discords_close_codes` |
| A gateway value can't redirect a REST call | `keeps_a_value_to_one_path_segment` |

</details>

## How it's built

**Most of it never touches the network.** The WebSocket, JSON and HTTP code only turn bytes into other bytes, so it's tested against the examples in the RFCs themselves, and it's the part a proof can reach.

**The bot doesn't either.** Rattle has no TLS library, so encryption runs in a separate `socat` process, which also checks Discord's certificate, and the bot only talks to two local sockets. That bridge is the one piece the guarantees have to trust.

**The game lives in the buttons.** Each button carries the whole board in its id, so the bot remembers nothing between clicks, and every click is checked from scratch.

## Run it

You'll need Rattle's compiler (built from [anthropics/rattle](https://github.com/anthropics/rattle)), Bazel 9.3.1 and `socat`.

1. Point `local_path_override` in `MODULE.bazel` at your Rattle checkout.
2. Run the tests with `bazel test //...` and build the bot with `bazel build //examples/unbeatable`.
3. Create a Discord bot. It needs no special intents. Optionally, render the marks in `examples/unbeatable/marks/` to PNG and upload them as its emojis.
4. Start the TLS bridge:

   ```sh
   socat UNIX-LISTEN:/var/lib/rattle/run/gateway.sock,fork,mode=600 OPENSSL:gateway.discord.gg:443,verify=1 &
   socat UNIX-LISTEN:/var/lib/rattle/run/api.sock,fork,mode=600     OPENSSL:discord.com:443,verify=1 &
   ```

5. Run `bazel-bin/examples/unbeatable/unbeatable`, with the token in a file at `$CREDENTIALS_DIRECTORY/token` (systemd's `LoadCredential` does this for you).

Then type `/play` in your server.

## Good to know

- One shard, so up to 2,500 servers.
- Reconnects resume through `gateway.discord.gg`, since the bot can't pick another host. If Discord ever refuses, it starts a fresh session.
- The socket paths are fixed at `/var/lib/rattle/run/`.
- GitHub labels the code as Rust: Rattle files that use its Rust-like dialect end in `.rs`.

## License

[Apache 2.0](LICENSE), like Rattle. Not affiliated with or endorsed by Anthropic.
