# Third-party work

eixo is an independent project. It is not affiliated with, endorsed by or maintained by any of the companies
and projects named here.

## T3 Code

The daemon runs on the provider layer of [T3 Code](https://github.com/pingdotgg/t3code), Copyright (c) 2026
T3 Tools Inc., MIT License. eixo does not contain that code: `scripts/upstream.sh` gets the version named in
`vendor/UPSTREAM` from its own repository, with its license, and does not change its files. eixo is not an
official version of T3 Code, whose names and logos belong to T3 Tools, Inc.

The packages that T3 Code needs come from npm, each under its own license.

## Icons of the harnesses

The pictures in `assets/harness-icons` are made from files in the T3 Code repository
(`scripts/gen-harness-icons.sh`). They show which harness a session runs in, and nothing else. The names and
logos are marks of their owners, and no license of eixo or T3 Code covers them:

| Icon | Whose |
| --- | --- |
| `claudeAgent` | Anthropic (Claude) |
| `codex` | OpenAI (Codex) |
| `antigravity` | Google (Antigravity) |
| `cursor` | Anysphere (Cursor) |
| `kiro` | Amazon (Kiro) |
| `opencode`, `pi`, `muse`, `fx`, `acpRegistry` | The projects of these names |

If a mark is yours and you want it gone, open an issue.

## In the binary and the bridge

The Rust crates in `Cargo.lock` and Lua (MIT), which `mlua` compiles in, keep their own licenses. The bridge
draws Mermaid diagrams with [lovely-mermaid](https://github.com/xl0/lovely-mermaid) (Apache-2.0).
