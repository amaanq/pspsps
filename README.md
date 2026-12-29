# pspsps

A terminal system monitor for Linux and macOS fleets over `ssh` or
[`quicsh`](https://github.com/amaanq/quicsh), with no remote daemon to run.
If `pspsps` is on the remote host it execs `pspsps --probe`, otherwise it falls
back to a shell loop over `/proc` or `sysctl`/`ps`. The local host is read
directly unless `--no-local` is passed.

Default builds spawn `ssh` or `qsh` as a subprocess to avoid pulling in
QUIC/TLS deps. Building with `--features quicsh` embeds `quicsh::client`
directly for one connection per host, live RTT, and CWD lookups over the same
session (falling back to `ssh` for hosts without `qshd`).

## Install

From crates.io:

```sh
cargo install pspsps
# or with embedded quicsh
cargo install pspsps --features quicsh
```

With Nix:

```sh
nix run --accept-flake-config github:amaanq/pspsps
# or the quicsh build
nix run --accept-flake-config github:amaanq/pspsps#pspsps-quicsh
```

Pre-built binaries for `x86_64-linux`, `aarch64-linux`, and `aarch64-darwin` are
cached on [ci.amaanq.com](https://ci.amaanq.com). The flake declares the cache
in `nixConfig`, or you can add it to `nix.conf` / NixOS `nix.settings`:

```ini
extra-substituters = https://ci.amaanq.com/nix-cache
extra-trusted-public-keys = ci.amaanq.com-1:nvZpUFAtJsa1V6q0l5SpCHzqDQSBan+ofJ5F6K+Zjv0=
```

## Usage

```sh
pspsps                        # hosts from config file or SSH config
pspsps box1 box2 box3         # monitor specific hosts
pspsps --qsh                  # prefer quicsh, fall back to ssh per host
pspsps --qsh --hide-offline   # hide unreachable hosts (toggle live with `o`)
pspsps --theme rose-pine
pspsps -c ~/.config/pspsps/config.toml -i 1000
```

## Config

Config files are checked in order at `--config`, `$PSPSPS_CONFIG`,
`$XDG_CONFIG_HOME/pspsps/config.toml`, `~/.config/pspsps/config.toml`, and
`/etc/pspsps/config.toml`. When no `[[hosts]]` entries are configured (and no
hosts are passed on the command line), `pspsps` pulls host names from
`/etc/ssh/ssh_config` and `~/.ssh/config`.

```toml
interval_ms = 1000
show_hidden = false
hide_offline = false
local_fast_path = true
transport = "ssh" # or "qsh" (falls back to ssh per host)
exclude = ["old-box", "win-*"] # filter auto-discovered SSH hosts

[[hosts]]
name = "box1"
label = "desktop"
arch = "x86_64-linux"

[[hosts]]
name = "box2"
label = "gpu"
arch = "x86_64-linux"
transport = "qsh"
```

## Theming

By default `pspsps` uses the terminal's ANSI 16-color palette on a transparent
background (`theme = "ansi"`), and drops color when `NO_COLOR` is set.

Both `pspsps` `.toml` themes and `btop` `.theme` files work via `--theme <name>`
(`PSPSPS_THEME`), `--themes-dir <dir>` (`PSPSPS_THEMES_DIR`), or inline overrides
in `config.toml`. Theme names are looked up in `--themes-dir`,
`$XDG_CONFIG_HOME/pspsps/themes`, `~/.config/pspsps/themes`,
`/etc/pspsps/themes`, and standard `btop` theme directories (`~/.config/btop/themes`,
`/etc/btop/themes`, `/usr/share/btop/themes`).

```toml
theme = "ansi" # "ansi", "mono", a theme name, or a file path

[theme]
accent = "magenta" # ANSI name, 0..255 index, or "#rrggbb"
border_cpu = "magenta"
border_mem = "green"
border_net = "cyan"
border_proc = "blue"
cpu_start = "green"
cpu_mid = "yellow"
cpu_end = "red"
```

## Controls

Press `?` inside the UI for the full keybind list. Most panels also respond to
mouse clicks and scroll.

- Global: `q`/`Ctrl-c` quit, `Space` pause, `-`/`+` adjust poll interval
  (100ms to 60s), `R` reconnect all, `?` help
- Overview: `j`/`k` move, `Enter` open host detail, `P` fleet-wide process
  search, `p` pin host, `!` open a shell on the selected host, `Left`/`Right` or
  `s`/`S` sort/reverse, `/` or `f` filter, `o` hide offline, `h` show hidden,
  `r` retry
- Fleet procs: `Esc`/`Backspace` back, `Enter` jump to host detail and inspect
  PID, `!` shell on process host, `j`/`k` move, `Left`/`Right` or `s`/`S`
  sort/reverse, `c` toggle total vs per-core CPU%, `/` or `f` filter
- Detail: `Esc`/`Backspace` close inspector or return to overview, `[`/`]` or
  `H`/`L` switch host, `1`-`4` toggle CPU/Mem/Net/Proc panels, `n`/`N` cycle
  NIC, `!` shell, `j`/`k` scroll procs, `Left`/`Right` or `s`/`S` sort/reverse,
  `t`/`e` tree view, `c` CPU% scale, `/` or `f` filter, `Enter` inspect process
  and fetch CWD

## License

MIT. See [LICENSE](LICENSE).
