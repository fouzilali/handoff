# handoff

handoff lets one person's AI agent session send an encrypted Markdown message, with files, to another person's agent sessions. The recipient sees a notice in each session they have open, approves the message in one of them, and that session claims it and does the work. It replaces writing a handoff file and pasting it into a chat app.

This repository holds the client: one binary, `handoff`, with the command line, a background daemon that owns the device's keys, and the MCP server that agent tools start.

- A message is encrypted on the device that sends it and decrypted on the device that accepts it. The hub that carries it stores ciphertext and holds no key to it.
- Two people become contacts through a one-time invite link. Only contacts can message each other.
- Content from another person reaches an agent only after a person has approved that message.

## Status

Version 0.1.0 is a test release.

- `https://staging.handoff.fly` is the hub that is run for testing.
- Releases cover macOS on Apple silicon and Intel, and Linux on x86-64 and ARM64. Windows is not supported.
- `handoff init` can register the MCP server with the agent tools it finds on the machine. The registration is tested against sample configuration files of each tool.

## Install

With Node 22 or later:

```sh
HANDOFF_HUB=https://staging.handoff.fly npx @handoffmd/cli init
```

`HANDOFF_HUB` names the hub. The client has no built-in hub, so `init` stops without it. `init` runs in an interactive terminal only. It asks for a handle, shows the account key once and stores it nowhere, and asks before it changes the configuration of an agent tool.

The npm package is a small wrapper. It downloads the binary for the platform from this repository's releases, checks it against the SHA-256 the package carries, and runs it.

On a machine without Node:

```sh
curl -fsSL https://handoff.fly/install.sh | HANDOFF_HUB=https://staging.handoff.fly sh
```

The script downloads the binary for the platform from this repository's releases, checks it against the SHA-256 the script carries, and only then runs `handoff init`. It needs `curl`, `mktemp`, and `sha256sum` or `shasum`, and it never asks for root.

## Build from source

You need Rust through `rustup`, which installs the toolchain that `rust-toolchain.toml` pins, a C compiler, and `protoc`, which libsignal's build uses.

```sh
git clone https://github.com/fouzilali/handoff
cd handoff
cargo build --release --locked -p handoff-cli
```

The binary is `target/release/handoff`.

## What is here

| Path | What it is |
| --- | --- |
| `crates/handoff-core` | Formats, signatures, device lists and test vectors. No I/O. The one module that calls libsodium is here. |
| `crates/handoff-session` | Ratchet sessions on libsignal. |
| `crates/handoff-cli` | The client: the `handoff` binary. |
| `npm/` | The `@handoffmd/cli` package. |
| `install.sh`, `tests/install/` | The install script and its tests. |
| `skill/` | The skill that `init` installs for agent tools without MCP. |
| `docs/dependencies.md` | The warnings the dependency audit lets stand, each with its reason. |

## What is not here

- **The hub.** It is a separate service, and its source is not in this repository.
- **The specification.** Comments in the code cite it by section, as in "section 7". It is not published.
- **The tests that need a hub.** This tree is written from the repository where the client is developed together with the hub. `EXPORTED_FROM` names the commit. The tests that run a hub, and the ones that read the specification, run there. The tests here are the ones that stand without either.

## Licence

AGPL-3.0-only. The text is in `LICENSE`. The client links libsignal, which is under the same licence.
