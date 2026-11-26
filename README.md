# kicad-mcp

An MCP server, and a command line, for the IPC API of a running KiCad 10: every command of the
API, written as JSON and encoded with KiCad's own API definitions.

- **The whole API, current.** The `.proto` files of KiCad 10.0.8 (`proto/`, from KiCad's
  `api/proto` at tag `10.0.8`, commit `e432beac`) are compiled at build time (pure Rust,
  [protox](https://crates.io/crates/protox)); any request is encoded from JSON and any reply
  decoded to JSON by its descriptor ([prost-reflect](https://crates.io/crates/prost-reflect)),
  so no command is missing or out of date.
- **No C library.** KiCad serves its API over NNG's request/reply protocol on a Unix socket; the
  client side of that protocol is a few dozen lines of Rust (`src/nng.rs`).
- **Documents and commits done right.** A request gets the open board or schematic in its
  `header` or `document` (which KiCad 10 requires when several editors are open), and several
  changes go to KiCad as one commit: one step in its undo history.

## Setting KiCad up

In KiCad: **Preferences > Plugins > Enable KiCad API**. KiCad then listens on
`ipc:///tmp/kicad/api.sock`; the board commands need the PCB editor open. KiCad 10 has no
schematic editing commands.

## Tools

| Tool | |
|---|---|
| `status` | KiCad's version and the documents open in its editors |
| `request` | one request, by its full name (`kiapi.board.commands.GetNets`), its body as JSON, and `document`: `pcb` or `schematic` to put that open document in it |
| `commit` | several requests as one commit on a document, dropped whole if one fails |
| `describe` | a message's fields or an enum's values, with the comments of KiCad's `.proto` files, or what a prefix holds (`kiapi.board.commands`) |

JSON uses the field names of the `.proto` files and enum names; lengths and coordinates are
integers in nanometres; a KIID is `{"value": "<uuid>"}`.

With Claude Code:

```sh
claude mcp add kicad -- kicad-mcp
```

## Command line

```sh
kicad-mcp status
kicad-mcp describe kiapi.common.commands.GetItems
kicad-mcp call kiapi.common.commands.GetItems '{"types": ["KOT_PCB_FOOTPRINT"]}' --document pcb
kicad-mcp                     # the MCP server, on stdin and stdout
```

`--socket` (or `KICAD_API_SOCKET`) picks another socket, `--token` (or `KICAD_API_TOKEN`) a
given KiCad instance.

## Building

```sh
nix build                     # or: nix run . -- status
nix develop -c cargo build    # the development shell: cargo, rustc, clippy, rust-analyzer
```

The flake also has `overlays.default` (`pkgs.kicad-mcp`). Without Nix, `cargo build`.

## Licence

GPL-3.0-or-later (`LICENSE`), the licence of KiCad's API definitions it embeds.
