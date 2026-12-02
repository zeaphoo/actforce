# QuickPI (vendored)

This directory documents the **vendored** QuickPI agent engine and the ActForce
adapter crate that drives it.

Upstream: [pi-star](https://github.com/zeaphoo/pi-star) commit `8d5174a`
(`BackendKind::Quick` / "极速 PI"). See `NOTICE` for attribution and licenses.

## Layout

```text
crates/quickpi-ai/       model types, providers, streaming protocol adapters
crates/quickpi-agent/    provider-agnostic agent loop (tool-calling turns)
crates/quickpi-tools/    ExecutionEnv + read/write/edit/bash/grep/find/ls
crates/quickpi-harness/  AgentHarness: session tree, compaction, skills, prompts
crates/quickpi/          ActForce adapter (paths, sandbox, provider, prompt, runtime)
```

The four engine crates are copied **verbatim** except for package/crate renames
and dependency pins resolved against this workspace. Do not hand-edit them:
change `scripts/vendor-quickpi.sh` or the upstream project, then re-vendor.

Everything ActForce-specific lives in `crates/quickpi/`:

| module | responsibility |
|---|---|
| `paths.rs` | `$ACTFORCE_DATA_ROOT/agent` layout, refuses to overlap `~/.pi/agent` |
| `env.rs` | `ExecutionEnv` confined to ActForce roots (ported from pi-star) |
| `guard.rs` | host-destruction deny list for `bash` (`ACTFORCE_AGENT_BASH_GUARD=off` disables) |
| `tools.rs` | full tool set: read, grep, find, ls, bash, write, edit |
| `provider.rs` | one OpenAI-compatible model built from `LLM_*` |
| `prompt.rs` | ActForce system prompt (+ skills catalog, `AGENTS.md`) |
| `runtime.rs` | `AgentHarness` lifecycle, history hydration, event streaming |
| `events.rs` | UI-shaped events (`Token` / `Step` / `Done` / `Error`) |

`actforce-core` wires it through `quickpi_runtime.rs` (`QuickPiManager`) and the
websocket handlers in `chat.rs`; `agent_core::ChatEvent` remains the wire format,
so the frontend is unchanged.

## Enabling it

```bash
ACTFORCE_DATA_ROOT=./data
LLM_BASE_URL=http://127.0.0.1:8080/v1
LLM_MODEL=default
```

Each conversation stores its engine in `conversations.agent_backend`
(migration `0002_conversation_agent_backend`). New conversations default to
QuickPI; rows created before the column existed fall back to that same default
at request time. There is no environment switch and no UI selector yet —
`database::set_conversation_agent_backend` is the seam for changing one
conversation.

Both engines share the same SQLite conversation store: QuickPI hydrates its
in-memory session from it and writes the final assistant message back, so
switching engines keeps the dialogue history.

## Data directory rule (important)

The engine crates never decide where state lives — every path is injected by the
host. ActForce points them at its own data root:

```text
$ACTFORCE_DATA_ROOT/agent/                 # agent_dir (NOT ~/.pi/agent)
  ├── sessions/                            # reserved for durable session state
  ├── skills/                              # SKILL.md catalog
  ├── AGENTS.md                            # optional global context
  └── workspace/<conversation>/            # tool cwd / allowed root
```

Rules:

- never read `PI_CODING_AGENT_DIR`; use `ACTFORCE_AGENT_DIR` with a default of
  `$ACTFORCE_DATA_ROOT/agent`;
- `AgentPaths::resolve` falls back to the default (and logs an error) if the
  requested directory overlaps `$PI_CODING_AGENT_DIR` or `$HOME/.pi/agent`;
- tool processes get `workspace/<conversation>` as cwd and an `AllowedRoots`
  whitelist covering `disks/`, `files/chat/`, `agent/` (plus OS temp staging).

Session state is currently in memory and hydrated from SQLite; nothing is
written to `~/.pi`. Durable JSONL sessions are a later milestone.

## Syncing with upstream

```bash
scripts/vendor-quickpi.sh /path/to/pi-star
```

The script copies only `Cargo.toml` + `src/` from each upstream crate, renames
packages/idents, re-applies the dependency pins, and prints the upstream commit
for `NOTICE`.
