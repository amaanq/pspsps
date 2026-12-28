# swarm

Native multi-host system monitor over plain `ssh`. No remote daemon, no open ports, no Python or Go.

## Usage

```sh
swarm                         # load from config file or SSH config
swarm host1 host2 host3       # monitor specific hosts
swarm -c ~/.config/swarm/config.toml -i 1000
```

## Config

Checked in order: `--config`, `$SWARM_CONFIG`, `$XDG_CONFIG_HOME/swarm/config.toml`, `/etc/swarm/config.toml`, then `/etc/ssh/ssh_config` + `~/.ssh/config`.

```toml
interval_ms = 1000
show_hidden = false
local_fast_path = true

[[hosts]]
name = "derecho"
label = "desktop"
arch = "x86_64-linux"

[[hosts]]
name = "qullu"
label = "gpu"
arch = "x86_64-linux"
hidden = false
```

## Keybinds

- Overview: `j`/`k` move, `Enter` open detail, `s`/`S` sort/reverse, `/` filter, `h` toggle hidden, `r`/`R` reconnect selected/all, `Space` pause, `?` help, `q` quit
- Detail: `Esc`/`Backspace` back, `[`/`]` or `H`/`L` switch host, `1`-`4` toggle CPU/Mem/Net/Proc boxes, `Tab` focus procs, `s`/`S` sort procs, `t` tree view, `/` filter procs, `Enter` inspect process + CWD
