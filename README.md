# swarm

Native multi-host system monitor over plain `ssh` (or opt-in `qsh` / quicsh). No remote daemon, no open ports, no Python or Go.

## Usage

```sh
swarm                         # load from config file or SSH config
swarm host1 host2 host3       # monitor specific hosts
swarm --qsh                   # use quicsh (`qsh` subprocess, or in-process with `--features quicsh`)
swarm -c ~/.config/swarm/config.toml -i 1000
```

## Building with in-process `quicsh`

Default builds stay lean (~1 MB, zero QUIC/crypto deps) and invoke `ssh` (or `qsh` with `--qsh`). To embed `quicsh::client` directly for zero-subprocess QUIC sessions, live RTT telemetry, and multiplexed instant process-CWD inspection:

```sh
cargo build --release --features quicsh
```

## Config

Checked in order: `--config`, `$SWARM_CONFIG`, `$XDG_CONFIG_HOME/swarm/config.toml`, `/etc/swarm/config.toml`, then `/etc/ssh/ssh_config` + `~/.ssh/config`.

```toml
interval_ms = 1000
show_hidden = false
local_fast_path = true
transport = "ssh" # or "qsh"

[[hosts]]
name = "derecho"
label = "desktop"
arch = "x86_64-linux"

[[hosts]]
name = "qullu"
label = "gpu"
arch = "x86_64-linux"
transport = "qsh"
```

## Keybinds & Mouse

- Overview: `j`/`k`/scroll move, `Enter`/click open detail (online hosts only), `s`/`S` sort/reverse, `/` filter, `h` toggle hidden, `r`/`R` retry selected/all, `Space` pause, `?` help, `q` quit
- Detail: `Esc`/`Backspace` back, `[`/`]`/`H`/`L`/click arrows switch reachable host, `1`-`4`/click pills toggle CPU/Mem/Net/Proc boxes, `j`/`k`/scroll process list, `s`/`S` sort procs, `t` tree view, `/` filter procs, `Enter`/click inspect process + CWD
