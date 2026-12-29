# pspsps

Native multi-host system monitor over plain `ssh` (or opt-in `qsh` / quicsh). No remote daemon, no open ports, no Python or Go.

## Usage

```sh
pspsps                         # load from config file or SSH config
pspsps host1 host2 host3       # monitor specific hosts
pspsps --qsh                   # use quicsh (with automatic ssh fallback for SSH-only hosts)
pspsps --qsh --hide-offline    # hide offline hosts (toggle live with `o`)
pspsps --theme /etc/btop/themes/rose-pine.theme
pspsps -c ~/.config/pspsps/config.toml -i 1000
```

## Building with in-process `quicsh`

Default builds stay lean (~1 MB, zero QUIC/crypto deps) and invoke `ssh` (or `qsh` with `--qsh`). To embed `quicsh::client` directly for zero-subprocess QUIC sessions, live RTT telemetry, and multiplexed instant process-CWD inspection:

```sh
cargo build --release --features quicsh
```

## Config

Checked in order: `--config`, `$PSPSPS_CONFIG`, `$XDG_CONFIG_HOME/pspsps/config.toml`, `/etc/pspsps/config.toml`, then `/etc/ssh/ssh_config` + `~/.ssh/config`.

```toml
interval_ms = 1000
show_hidden = false
hide_offline = false
local_fast_path = true
transport = "ssh" # or "qsh" (automatically falls back to ssh per host)
exclude = ["old-box", "win-*"] # filter auto-discovered SSH hosts when [[hosts]] is omitted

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

## Theming

By default `pspsps` uses the terminal's native ANSI 16-color palette and transparent background (`theme = "ansi"`), and automatically disables color when `NO_COLOR` is set.

You can select a theme file via `--theme <name>` (`PSPSPS_THEME`) and `--themes-dir <dir>` (`PSPSPS_THEMES_DIR`), or configure colors inline in `config.toml`. Both `pspsps` `.toml` themes and `btop` `.theme` files are supported (searched in `--themes-dir`, `$XDG_CONFIG_HOME/pspsps/themes`, `~/.config/pspsps/themes`, `/etc/pspsps/themes`, and standard `btop` theme directories).

```toml
theme = "ansi" # or "mono", a theme name, or a direct file path

[theme]
accent = "magenta"     # ANSI name, 0..255 index, or "#rrggbb"
border_cpu = "magenta"
border_mem = "green"
border_net = "cyan"
border_proc = "blue"
cpu_start = "green"
cpu_mid = "yellow"
cpu_end = "red"
```

## Keybinds & Mouse

- Global: `q`/`Ctrl-c` quit, `Space` pause, `-`/`+`/click pills adjust poll interval by 100ms (100ms..60s), `R` reconnect all, `?` help
- Overview: `j`/`k`/scroll move, `Enter`/click open detail (online hosts only), `P` fleet-wide process view, `p` pin host, `!` interactive shell jump, `Left`/`Right`/`s`/`S` sort/reverse, `/`/`f` filter, `o` toggle offline, `h` toggle hidden, `r` retry selected
- Fleet Procs: `Esc`/`Backspace` back, `Enter`/click jump to host detail + inspect PID, `!` shell on process host, `j`/`k`/scroll move, `Left`/`Right`/`h`/`l`/`s`/`S` sort/reverse, `c` toggle CPU% scale (100% total / per-core), `/`/`f` filter across host/cmd/user/pid
- Detail: `Esc`/`Backspace` back, `[`/`]`/`H`/`L`/click arrows switch reachable host, `1`-`4`/click pills toggle CPU/Mem/Net/Proc boxes, `n`/`N`/click badge cycle network interface, `!` interactive shell jump, `j`/`k`/scroll process list, `Left`/`Right`/`h`/`l`/`s`/`S` sort/reverse procs, `t`/`e` tree view, `c` toggle CPU% scale (100% total / per-core), `/`/`f` filter procs, `Enter`/click inspect process + CWD
