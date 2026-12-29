use std::{
   collections::{
      HashSet,
      VecDeque,
   },
   env,
   fs,
   net::IpAddr,
   path::{
      Path,
      PathBuf,
   },
   time::Duration,
};

use pound::Parse;

use crate::{
   error::{
      Error,
      Result,
   },
   probe::collect::local_hostname,
   types::{
      DEFAULT_INTERVAL_MS,
      HostSpec,
      MAX_INTERVAL_MS,
      MIN_INTERVAL_MS,
      TransportKind,
   },
   ui::theme::{
      self,
      Theme,
   },
};

const CONFIG_DIR_NAME: &str = "pspsps";
const IGNORED_SSH_HOSTS: [&str; 4] = ["github.com", "gitlab.com", "codeberg.org", "bitbucket.org"];

/// Native multi-host system monitor over plain SSH.
#[derive(Debug, Parse)]
#[pound(name = "pspsps")]
#[expect(
   clippy::struct_excessive_bools,
   reason = "independent CLI flags parsed by pound"
)]
pub struct Cli {
   /// Hosts to monitor. When omitted, hosts are loaded from the config file or
   /// SSH config.
   pub hosts: Vec<String>,

   /// Path to a pspsps TOML config file.
   #[pound(long, short = 'c', env = "PSPSPS_CONFIG", value_name = "PATH")]
   pub config: Option<PathBuf>,

   /// Probe interval in milliseconds (minimum 100).
   #[pound(long, short = 'i', env = "PSPSPS_INTERVAL_MS", value_name = "MS")]
   pub interval_ms: Option<u64>,

   /// Hide offline hosts in the overview (toggle live with `o`).
   #[pound(long)]
   pub hide_offline: bool,

   /// Disable local /proc fast-path and always use remote transport.
   #[pound(long)]
   pub no_local: bool,

   /// Run headless native probe stream on stdout (used over SSH/qsh).
   #[pound(long)]
   pub probe: bool,

   /// Print the current working directory of a PID on stdout and exit.
   #[pound(long, value_name = "PID")]
   pub probe_cwd: Option<u32>,

   /// Use quicsh (`qsh`) with automatic fallback to `ssh` for remote hosts.
   #[pound(long)]
   pub qsh: bool,

   /// Show hosts marked hidden on startup.
   #[pound(long)]
   pub show_hidden: bool,

   /// Override the SSH config file used for fallback host discovery.
   #[pound(long, value_name = "PATH")]
   pub ssh_config: Option<PathBuf>,

   /// Theme name (`ansi`, `mono`, a theme file name, or a `.toml` / `.theme`
   /// path).
   #[pound(long, env = "PSPSPS_THEME", value_name = "NAME")]
   pub theme: Option<String>,

   /// Additional directory searched for `<name>.toml` / `<name>.theme` files.
   #[pound(long, env = "PSPSPS_THEMES_DIR", value_name = "PATH")]
   pub themes_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
   pub hosts:        Vec<HostSpec>,
   pub interval:     Duration,
   pub show_hidden:  bool,
   pub hide_offline: bool,
   pub theme:        Theme,
}

impl AppConfig {
   /// Loads configuration from CLI flags, config files, and SSH config.
   ///
   /// # Errors
   /// Returns an error if the config or theme file cannot be read or parsed,
   /// or if no hosts can be discovered.
   pub fn load(cli: &Cli) -> Result<Self> {
      let file_cfg = load_sources(cli)?;
      let interval = resolve_interval(cli, file_cfg.as_ref())?;
      let theme = resolve_theme(cli, file_cfg.as_ref())?;
      let show_hidden = cli.show_hidden
         || file_cfg
            .as_ref()
            .and_then(|cfg| cfg.show_hidden)
            .unwrap_or(false);
      let hide_offline = cli.hide_offline
         || file_cfg
            .as_ref()
            .and_then(|cfg| cfg.hide_offline)
            .unwrap_or(false);
      let local_fast_path = !cli.no_local
         && file_cfg
            .as_ref()
            .and_then(|cfg| cfg.local_fast_path)
            .unwrap_or(true);
      let default_transport = if cli.qsh {
         TransportKind::Qsh
      } else {
         file_cfg
            .as_ref()
            .and_then(|cfg| cfg.transport)
            .unwrap_or(TransportKind::Ssh)
      };
      let exclude = file_cfg.as_ref().map_or_default(|cfg| cfg.exclude.clone());
      let mut hosts: Vec<HostSpec> = if !cli.hosts.is_empty() {
         cli.hosts
            .iter()
            .map(|arg| parse_host_argument(arg, default_transport))
            .collect()
      } else if let Some(cfg) = file_cfg
         && !cfg.hosts.is_empty()
      {
         cfg.hosts
            .into_iter()
            .map(|mut host| {
               host.spec.transport = host.transport.unwrap_or(default_transport);
               host.spec
            })
            .collect()
      } else {
         discover_ssh_hosts(cli, default_transport)
            .into_iter()
            .filter(|host| !is_excluded(&host.name, &exclude))
            .collect()
      };
      if hosts.is_empty() {
         return Err(Error::NoHosts);
      }
      apply_local_fast_path(&mut hosts, local_fast_path);
      Ok(Self {
         hosts,
         interval,
         show_hidden,
         hide_offline,
         theme,
      })
   }
}

#[derive(Debug)]
struct Spanned<T> {
   value: T,
   line:  usize,
}

#[derive(Debug)]
struct ThemeOverride {
   key:   String,
   value: String,
   line:  usize,
}

#[derive(Debug)]
struct ConfiguredHost {
   spec:      HostSpec,
   transport: Option<TransportKind>,
   line:      usize,
}

#[derive(Debug, Default)]
struct FileConfig {
   path:            PathBuf,
   interval_ms:     Option<Spanned<u64>>,
   show_hidden:     Option<bool>,
   hide_offline:    Option<bool>,
   local_fast_path: Option<bool>,
   transport:       Option<TransportKind>,
   theme_name:      Option<Spanned<String>>,
   themes_dir:      Option<PathBuf>,
   theme_overrides: Vec<ThemeOverride>,
   exclude:         Vec<String>,
   hosts:           Vec<ConfiguredHost>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
   TopLevel,
   HostTable,
   ThemeTable,
}

#[derive(Debug)]
enum TomlVal {
   Str(String),
   Bool(bool),
   Int(u64),
   StrArray(Vec<String>),
}

fn cfg_err(path: &Path, line: usize, detail: impl Into<String>) -> Error {
   Error::ConfigParse {
      path: path.to_path_buf(),
      line,
      detail: detail.into(),
   }
}

fn parse_config(path: &Path, content: &str) -> Result<FileConfig> {
   let mut cfg = FileConfig {
      path: path.to_path_buf(),
      ..FileConfig::default()
   };
   let mut section = Section::TopLevel;
   let mut lines = content.lines().enumerate();

   while let Some((idx, raw_line)) = lines.next() {
      let line_num = idx + 1;
      let line = strip_comment(raw_line).trim();
      if line.is_empty() {
         continue;
      }
      if line.starts_with('[') {
         if let Some(name) = line
            .strip_prefix("[[")
            .and_then(|rest| rest.strip_suffix("]]"))
         {
            if name.trim() != "hosts" {
               return Err(cfg_err(
                  path,
                  line_num,
                  format!("unsupported table `{}`", name.trim()),
               ));
            }
            section = Section::HostTable;
            cfg.hosts.push(ConfiguredHost {
               spec:      HostSpec::new(String::new(), TransportKind::Ssh),
               transport: None,
               line:      line_num,
            });
         } else if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
         {
            if name.trim() != "theme" {
               return Err(cfg_err(
                  path,
                  line_num,
                  format!("unsupported table `{}`", name.trim()),
               ));
            }
            section = Section::ThemeTable;
         } else {
            return Err(cfg_err(path, line_num, "malformed table header"));
         }
         continue;
      }

      let Some((raw_key, raw_val)) = line.split_once('=') else {
         return Err(cfg_err(path, line_num, "expected `key = value`"));
      };
      let key = raw_key.trim();
      if key.is_empty()
         || !key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
      {
         return Err(cfg_err(path, line_num, format!("invalid key `{key}`")));
      }
      let mut val_buf = raw_val.trim().to_owned();
      if val_buf.starts_with('[') {
         while find_unquoted(&val_buf, ']').is_none() {
            let Some((_, cont_line)) = lines.next() else {
               return Err(cfg_err(path, line_num, "unterminated array"));
            };
            let cleaned = strip_comment(cont_line).trim();
            if !cleaned.is_empty() {
               val_buf.push(' ');
               val_buf.push_str(cleaned);
            }
         }
      }
      let value = parse_toml_value(path, line_num, &val_buf)?;
      apply_config_assignment(&mut cfg, section, path, line_num, key, value)?;
   }

   for host in &cfg.hosts {
      if host.spec.name.is_empty() {
         return Err(cfg_err(
            path,
            host.line,
            "host entry is missing required key `name`",
         ));
      }
   }
   Ok(cfg)
}

fn apply_config_assignment(
   cfg: &mut FileConfig,
   section: Section,
   path: &Path,
   line: usize,
   key: &str,
   value: TomlVal,
) -> Result<()> {
   let type_err = |expected: &str| cfg_err(path, line, format!("key `{key}` expects {expected}"));
   match section {
      Section::TopLevel => {
         match (key, value) {
            ("interval_ms", TomlVal::Int(ms)) => {
               cfg.interval_ms = Some(Spanned { value: ms, line });
            },
            ("show_hidden", TomlVal::Bool(show)) => cfg.show_hidden = Some(show),
            ("hide_offline", TomlVal::Bool(hide)) => cfg.hide_offline = Some(hide),
            ("local_fast_path", TomlVal::Bool(enabled)) => cfg.local_fast_path = Some(enabled),
            ("transport", TomlVal::Str(kind)) => {
               cfg.transport = Some(parse_transport(path, line, &kind)?);
            },
            ("theme", TomlVal::Str(name)) => cfg.theme_name = Some(Spanned { value: name, line }),
            ("themes_dir", TomlVal::Str(dir)) => cfg.themes_dir = Some(PathBuf::from(dir)),
            ("exclude", TomlVal::StrArray(patterns)) => cfg.exclude = patterns,
            ("interval_ms", _) => return Err(type_err("an integer")),
            ("show_hidden" | "hide_offline" | "local_fast_path", _) => {
               return Err(type_err("a boolean"));
            },
            ("transport", _) => return Err(type_err("a string (`\"ssh\"` or `\"qsh\"`)")),
            ("theme" | "themes_dir", _) => return Err(type_err("a string")),
            ("exclude", _) => return Err(type_err("an array of strings")),
            _ => return Err(cfg_err(path, line, format!("unknown key `{key}`"))),
         }
      },
      Section::HostTable => {
         let Some(host) = cfg.hosts.last_mut() else {
            return Err(cfg_err(path, line, "expected a host entry"));
         };
         match (key, value) {
            ("name", TomlVal::Str(name)) => host.spec.name = name,
            ("target", TomlVal::Str(target)) => host.spec.target = Some(target),
            ("label", TomlVal::Str(label)) => host.spec.label = Some(label),
            ("arch", TomlVal::Str(arch)) => host.spec.arch_hint = Some(arch),
            ("hidden", TomlVal::Bool(hidden)) => host.spec.hidden = hidden,
            ("ssh_args", TomlVal::StrArray(args)) => host.spec.ssh_args = args,
            ("transport", TomlVal::Str(kind)) => {
               host.transport = Some(parse_transport(path, line, &kind)?);
            },
            ("name" | "target" | "label" | "arch", _) => return Err(type_err("a string")),
            ("transport", _) => return Err(type_err("a string (`\"ssh\"` or `\"qsh\"`)")),
            ("hidden", _) => return Err(type_err("a boolean")),
            ("ssh_args", _) => return Err(type_err("an array of strings")),
            _ => return Err(cfg_err(path, line, format!("unknown host key `{key}`"))),
         }
      },
      Section::ThemeTable => {
         let TomlVal::Str(color_text) = value else {
            return Err(type_err("a color string (ANSI name or `#rrggbb`)"));
         };
         cfg.theme_overrides.push(ThemeOverride {
            key: key.to_owned(),
            value: color_text,
            line,
         });
      },
   }
   Ok(())
}

fn parse_transport(path: &Path, line: usize, raw: &str) -> Result<TransportKind> {
   raw.parse().map_err(|()| {
      cfg_err(
         path,
         line,
         format!("unsupported transport `{raw}` (expected `ssh` or `qsh`)"),
      )
   })
}

fn parse_toml_value(path: &Path, line: usize, raw: &str) -> Result<TomlVal> {
   let trimmed = raw.trim();
   if trimmed.starts_with(['"', '\'']) {
      let (text, rest) = parse_quoted_str(path, line, trimmed)?;
      if !rest.trim().is_empty() {
         return Err(cfg_err(path, line, "expected end of line"));
      }
      return Ok(TomlVal::Str(text));
   }
   if let Some(inner) = trimmed.strip_prefix('[') {
      let Some(mut rest) = inner.strip_suffix(']').map(str::trim) else {
         return Err(cfg_err(path, line, "unterminated array"));
      };
      let mut values = Vec::new();
      while !rest.is_empty() {
         let (item, after) = parse_quoted_str(path, line, rest)?;
         values.push(item);
         rest = after.trim();
         if rest.is_empty() {
            break;
         }
         let Some(next) = rest.strip_prefix(',') else {
            return Err(cfg_err(path, line, "expected `,` or `]` in array"));
         };
         rest = next.trim();
      }
      return Ok(TomlVal::StrArray(values));
   }
   match trimmed {
      "true" => Ok(TomlVal::Bool(true)),
      "false" => Ok(TomlVal::Bool(false)),
      _ => {
         trimmed
            .parse::<u64>()
            .map(TomlVal::Int)
            .map_err(|err| cfg_err(path, line, format!("invalid value `{trimmed}`: {err}")))
      },
   }
}

fn parse_quoted_str<'inp>(
   path: &Path,
   line: usize,
   input: &'inp str,
) -> Result<(String, &'inp str)> {
   let mut chars = input.char_indices();
   let Some((_, quote)) = chars.next() else {
      return Err(cfg_err(path, line, "expected a quoted string"));
   };
   if quote == '\'' {
      let Some(end) = input.get(1..).and_then(|rest| rest.find('\'')) else {
         return Err(cfg_err(path, line, "unterminated literal string"));
      };
      let value = input.get(1..=end).unwrap_or("");
      return Ok((value.to_owned(), input.get(end + 2..).unwrap_or("")));
   }
   if quote != '"' {
      return Err(cfg_err(path, line, "expected a quoted string"));
   }
   let mut out = String::new();
   while let Some((idx, character)) = chars.next() {
      match character {
         '"' => return Ok((out, input.get(idx + 1..).unwrap_or(""))),
         '\\' => {
            let Some((_, escaped)) = chars.next() else {
               return Err(cfg_err(path, line, "unterminated escape sequence"));
            };
            match escaped {
               '"' => out.push('"'),
               '\\' => out.push('\\'),
               'n' => out.push('\n'),
               't' => out.push('\t'),
               other => return Err(cfg_err(path, line, format!("invalid escape `\\{other}`"))),
            }
         },
         other => out.push(other),
      }
   }
   Err(cfg_err(path, line, "unterminated string"))
}

fn strip_comment(line: &str) -> &str {
   find_unquoted(line, '#').map_or(line, |idx| line.get(..idx).unwrap_or(line))
}

fn find_unquoted(text: &str, needle: char) -> Option<usize> {
   let (mut in_double, mut in_single, mut escaped) = (false, false, false);
   for (idx, character) in text.char_indices() {
      if escaped {
         escaped = false;
         continue;
      }
      match character {
         '\\' if in_double => escaped = true,
         '"' if !in_single => in_double = !in_double,
         '\'' if !in_double => in_single = !in_single,
         ch if ch == needle && !in_double && !in_single => return Some(idx),
         _ => {},
      }
   }
   None
}

fn config_base_dirs_for(app: &str) -> Vec<PathBuf> {
   let mut dirs = Vec::new();
   if let Some(config_home) = env::var_os("XDG_CONFIG_HOME") {
      dirs.push(PathBuf::from(config_home).join(app));
   }
   if let Some(home) = env::var_os("HOME") {
      dirs.push(PathBuf::from(home).join(".config").join(app));
   }
   dirs.push(PathBuf::from("/etc").join(app));
   dirs
}

fn config_base_dirs() -> Vec<PathBuf> {
   config_base_dirs_for(CONFIG_DIR_NAME)
}

fn load_sources(cli: &Cli) -> Result<Option<FileConfig>> {
   if let Some(path) = &cli.config {
      let content = fs::read_to_string(path).map_err(|cause| {
         Error::ConfigFile {
            action: "read config file",
            path: path.clone(),
            cause,
         }
      })?;
      return parse_config(path, &content).map(Some);
   }
   for dir in config_base_dirs() {
      let path = dir.join("config.toml");
      if let Ok(content) = fs::read_to_string(&path) {
         return parse_config(&path, &content).map(Some);
      }
   }
   Ok(None)
}

fn resolve_theme(cli: &Cli, file_config: Option<&FileConfig>) -> Result<Theme> {
   if env::var_os("NO_COLOR").is_some_and(|val| !val.is_empty()) && cli.theme.is_none() {
      return Ok(Theme::monochrome());
   }
   let extra_dir = cli
      .themes_dir
      .as_deref()
      .or_else(|| file_config?.themes_dir.as_deref());
   let mut resolved = if let Some(name) = &cli.theme {
      load_named_theme(name, extra_dir, None)?
   } else if let Some(cfg) = file_config
      && let Some(spanned) = &cfg.theme_name
   {
      load_named_theme(&spanned.value, extra_dir, Some((&cfg.path, spanned.line)))?
   } else {
      Theme::ansi()
   };
   if let Some(cfg) = file_config {
      for item in &cfg.theme_overrides {
         apply_theme_entry(&mut resolved, &cfg.path, item.line, &item.key, &item.value)?;
      }
   }
   Ok(resolved)
}

fn load_named_theme(
   name: &str,
   extra_dir: Option<&Path>,
   source: Option<(&Path, usize)>,
) -> Result<Theme> {
   match name.to_ascii_lowercase().as_str() {
      "ansi" | "default" | "tty" => return Ok(Theme::ansi()),
      "mono" | "monochrome" | "none" => return Ok(Theme::monochrome()),
      _ => {},
   }
   let Some(path) = find_theme_file(name, extra_dir) else {
      return Err(match source {
         Some((cfg_path, line)) => cfg_err(cfg_path, line, format!("theme `{name}` not found")),
         None => {
            Error::CliValue {
               flag:   "--theme",
               detail: format!("theme `{name}` not found"),
            }
         },
      });
   };
   load_theme_file(&path)
}

fn find_theme_file(name: &str, extra_dir: Option<&Path>) -> Option<PathBuf> {
   if Path::new(name).is_file() {
      return Some(PathBuf::from(name));
   }
   let mut dirs: Vec<PathBuf> = extra_dir.map(Path::to_path_buf).into_iter().collect();
   dirs.extend(
      config_base_dirs_for(CONFIG_DIR_NAME)
         .into_iter()
         .map(|dir| dir.join("themes")),
   );
   dirs.extend(
      config_base_dirs_for("btop")
         .into_iter()
         .map(|dir| dir.join("themes")),
   );
   dirs.push(PathBuf::from("/usr/local/share/btop/themes"));
   dirs.push(PathBuf::from("/usr/share/btop/themes"));
   for dir in dirs {
      for candidate in [
         dir.join(format!("{name}.toml")),
         dir.join(format!("{name}.theme")),
         dir.join(name),
      ] {
         if candidate.is_file() {
            return Some(candidate);
         }
      }
   }
   None
}

fn load_theme_file(path: &Path) -> Result<Theme> {
   let content = fs::read_to_string(path).map_err(|cause| {
      Error::ConfigFile {
         action: "read theme file",
         path: path.to_path_buf(),
         cause,
      }
   })?;
   parse_theme_content(path, &content)
}

fn parse_theme_content(path: &Path, content: &str) -> Result<Theme> {
   let mut resolved = Theme::ansi();
   for (index, raw_line) in content.lines().enumerate() {
      let line_num = index + 1;
      let line = strip_comment(raw_line).trim();
      if line.is_empty() || line.starts_with('[') {
         continue;
      }
      let Some((raw_key, raw_val)) = line.split_once('=') else {
         return Err(cfg_err(path, line_num, "expected `key = \"color\"`"));
      };
      let key_trim = raw_key.trim();
      let is_btop = key_trim.starts_with("theme[");
      let key = key_trim
         .strip_prefix("theme[")
         .and_then(|rest| rest.strip_suffix(']'))
         .unwrap_or(key_trim);
      let val_trim = raw_val.trim();
      let val = if val_trim.starts_with(['"', '\'']) {
         let (parsed, rest) = parse_quoted_str(path, line_num, val_trim)?;
         if !rest.trim().is_empty() {
            return Err(cfg_err(path, line_num, "trailing characters after value"));
         }
         parsed
      } else {
         val_trim.to_owned()
      };
      if val.is_empty() {
         continue;
      }
      if is_btop {
         if let Some(color) = theme::parse_color(&val) {
            let _ = resolved.set_slot(key, color);
         }
      } else {
         apply_theme_entry(&mut resolved, path, line_num, key, &val)?;
      }
   }
   Ok(resolved)
}

fn apply_theme_entry(
   target: &mut Theme,
   path: &Path,
   line: usize,
   key: &str,
   raw_color: &str,
) -> Result<()> {
   let Some(color) = theme::parse_color(raw_color) else {
      return Err(cfg_err(
         path,
         line,
         format!("invalid color `{raw_color}` for `{key}`"),
      ));
   };
   if !target.set_slot(key, color) {
      return Err(cfg_err(path, line, format!("unknown theme key `{key}`")));
   }
   Ok(())
}

fn resolve_interval(cli: &Cli, file_config: Option<&FileConfig>) -> Result<Duration> {
   if let Some(ms) = cli.interval_ms {
      if !(MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&ms) {
         return Err(Error::CliValue {
            flag:   "--interval-ms",
            detail: format!("must be between {MIN_INTERVAL_MS} and {MAX_INTERVAL_MS} ms, got {ms}"),
         });
      }
      return Ok(Duration::from_millis(ms));
   }
   if let Some(cfg) = file_config
      && let Some(spanned) = &cfg.interval_ms
   {
      if !(MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&spanned.value) {
         return Err(cfg_err(
            &cfg.path,
            spanned.line,
            format!(
               "interval_ms must be between {MIN_INTERVAL_MS} and {MAX_INTERVAL_MS} ms, got {}",
               spanned.value
            ),
         ));
      }
      return Ok(Duration::from_millis(spanned.value));
   }
   Ok(Duration::from_millis(DEFAULT_INTERVAL_MS))
}

fn parse_host_argument(argument: &str, transport: TransportKind) -> HostSpec {
   let (name, target) = match argument.split_once('=') {
      Some((alias, ssh_target)) if !alias.is_empty() => {
         (
            alias,
            (!ssh_target.is_empty()).then(|| ssh_target.to_owned()),
         )
      },
      _ => (argument, None),
   };
   let mut spec = HostSpec::new(name.to_owned(), transport);
   spec.target = target;
   spec
}

fn apply_local_fast_path(hosts: &mut [HostSpec], enabled: bool) {
   if !enabled {
      return;
   }
   let local_hostname = detect_local_hostname();
   for host in hosts {
      let target = host.ssh_target();
      let is_local = target.eq_ignore_ascii_case("localhost")
         || target == "127.0.0.1"
         || target == "::1"
         || local_hostname
            .as_deref()
            .is_some_and(|hostname| target.eq_ignore_ascii_case(hostname));
      if host.ssh_args.is_empty() && is_local {
         host.is_local = true;
      }
   }
}

fn detect_local_hostname() -> Option<String> {
   let short = |raw: &str| {
      let head = raw.trim().split('.').next()?;
      (!head.is_empty()).then(|| head.to_owned())
   };
   if let Some(hostname) = local_hostname().and_then(|raw| short(&raw)) {
      return Some(hostname);
   }
   for path in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
      if let Ok(content) = fs::read_to_string(path)
         && let Some(hostname) = short(&content)
      {
         return Some(hostname);
      }
   }
   let value = env::var("HOSTNAME").ok()?;
   short(&value)
}

struct SshBlock {
   patterns: Vec<String>,
   user:     Option<String>,
}

fn discover_ssh_hosts(cli: &Cli, transport: TransportKind) -> Vec<HostSpec> {
   let explicit = cli.ssh_config.is_some();
   let mut queue = VecDeque::new();
   if let Some(path) = &cli.ssh_config {
      queue.push_back(path.clone());
   } else {
      queue.push_back(PathBuf::from("/etc/ssh/ssh_config"));
      if let Some(home) = env::var_os("HOME") {
         queue.push_back(PathBuf::from(home).join(".ssh").join("config"));
      }
   }

   let (mut visited, mut seen_names, mut hosts) = (HashSet::new(), HashSet::new(), Vec::new());
   while let Some(path) = queue.pop_front() {
      if !visited.insert(path.clone()) {
         continue;
      }
      let Ok(content) = fs::read_to_string(&path) else {
         continue;
      };
      let (blocks, includes) = parse_ssh_config(&content);
      for block in &blocks {
         for pattern in &block.patterns {
            if let Some(host) =
               ssh_pattern_host(pattern, block.user.as_deref(), explicit, transport)
               && seen_names.insert(host.name.to_lowercase())
            {
               hosts.push(host);
            }
         }
      }
      for include in includes {
         queue.extend(expand_include(&path, &include));
      }
   }
   hosts
}

fn parse_ssh_config(content: &str) -> (Vec<SshBlock>, Vec<String>) {
   let (mut blocks, mut includes) = (Vec::new(), Vec::new());
   let (mut global_user, mut current): (Option<String>, Option<SshBlock>) = (None, None);
   for line in content
      .lines()
      .map(str::trim)
      .filter(|line| !line.is_empty() && !line.starts_with('#'))
   {
      let Some(split_at) = line.find(|ch: char| ch.is_whitespace() || ch == '=') else {
         continue;
      };
      let (keyword, trailing) = line.split_at(split_at);
      let rest = trailing.trim_start_matches([' ', '\t', '=']);
      match keyword.to_ascii_lowercase().as_str() {
         "host" => {
            if let Some(block) = current.take() {
               blocks.push(block);
            }
            current = Some(SshBlock {
               patterns: rest.split_whitespace().map(str::to_owned).collect(),
               user:     global_user.clone(),
            });
         },
         "user" => {
            if let Some(user) = rest.split_whitespace().next() {
               if let Some(block) = current.as_mut() {
                  block.user = Some(user.to_owned());
               } else {
                  global_user = Some(user.to_owned());
               }
            }
         },
         "include" => includes.extend(rest.split_whitespace().map(str::to_owned)),
         "match" => {
            if let Some(block) = current.take() {
               blocks.push(block);
            }
         },
         _ => {},
      }
   }
   if let Some(block) = current {
      blocks.push(block);
   }
   (blocks, includes)
}

fn ssh_pattern_host(
   pattern: &str,
   user: Option<&str>,
   explicit: bool,
   transport: TransportKind,
) -> Option<HostSpec> {
   let skip = pattern.contains(['*', '?', '/'])
      || pattern.starts_with(['!', '.'])
      || IGNORED_SSH_HOSTS
         .iter()
         .any(|ignored| pattern.eq_ignore_ascii_case(ignored))
      || user.is_some_and(|name| name.eq_ignore_ascii_case("git"))
      || (!explicit
         && (pattern.starts_with("cfarm")
            || pattern.starts_with("review-ssh.")
            || pattern.parse::<IpAddr>().is_ok()));
   (!skip).then(|| HostSpec::new(pattern.to_owned(), transport))
}

fn is_excluded(name: &str, patterns: &[String]) -> bool {
   let lowered = name.to_lowercase();
   patterns
      .iter()
      .any(|pattern| wildcard_match(&pattern.to_lowercase(), &lowered))
}

fn expand_include(base_file: &Path, pattern: &str) -> Vec<PathBuf> {
   let expanded = pattern
      .strip_prefix("~/")
      .and_then(|rest| env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)))
      .unwrap_or_else(|| PathBuf::from(pattern));
   let candidate = if expanded.is_absolute() {
      expanded
   } else {
      base_file
         .parent()
         .unwrap_or_else(|| Path::new(""))
         .join(expanded)
   };
   let Some(file_name) = candidate.file_name().and_then(|name| name.to_str()) else {
      return vec![candidate];
   };
   if !file_name.contains(['*', '?']) {
      return vec![candidate];
   }
   let Some(dir) = candidate.parent() else {
      return vec![candidate];
   };
   let Ok(entries) = fs::read_dir(dir) else {
      return Vec::new();
   };
   entries
      .flatten()
      .filter(|entry| {
         entry
            .file_name()
            .to_str()
            .is_some_and(|name| wildcard_match(file_name, name))
      })
      .map(|entry| entry.path())
      .collect()
}

fn wildcard_match(pattern: &str, name: &str) -> bool {
   let (pat, txt): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
   let (mut pat_idx, mut txt_idx, mut star_idx, mut star_txt) = (0_usize, 0_usize, None, 0_usize);
   while txt_idx < txt.len() {
      if pat.get(pat_idx) == Some(&'?') || pat.get(pat_idx) == Some(&txt[txt_idx]) {
         pat_idx += 1;
         txt_idx += 1;
      } else if pat.get(pat_idx) == Some(&'*') {
         star_idx = Some(pat_idx);
         pat_idx += 1;
         star_txt = txt_idx;
      } else if let Some(star) = star_idx {
         pat_idx = star + 1;
         star_txt += 1;
         txt_idx = star_txt;
      } else {
         return false;
      }
   }
   while pat.get(pat_idx) == Some(&'*') {
      pat_idx += 1;
   }
   pat_idx == pat.len()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
   use std::path::Path;

   use ratatui::style::Color;

   use super::*;

   #[test]
   fn parse_config_handles_hashes_in_quotes_escapes_and_multiline_arrays() {
      let toml = r##"
interval_ms = 500 # trailing comment
transport = "qsh"
exclude = [
   "cloud-#1", # comment after element
   'bastion-\?',
   "edge-\"node\"",
]

[theme]
accent = "#ebbcba" # hash inside string must survive comment stripping

[[hosts]]
name = "derecho"
transport = "ssh"
hidden = true
"##;
      let cfg = parse_config(Path::new("config.toml"), toml).unwrap();
      assert_eq!(cfg.interval_ms.unwrap().value, 500);
      assert_eq!(cfg.exclude, vec![
         "cloud-#1",
         r"bastion-\?",
         "edge-\"node\""
      ]);
      assert_eq!(cfg.theme_overrides.len(), 1);
      assert_eq!(cfg.theme_overrides[0].value, "#ebbcba");
      assert_eq!(cfg.hosts[0].spec.name, "derecho");
      assert_eq!(cfg.hosts[0].spec.transport, TransportKind::Ssh);
      assert!(cfg.hosts[0].spec.hidden);

      let path = Path::new("config.toml");
      let _ = parse_config(path, "interval_ms = \"fast\"").unwrap_err();
      let _ = parse_config(path, "[[hosts]]\nhidden = true\n").unwrap_err();
   }

   #[test]
   fn parse_theme_handles_btop_and_toml_quotes_and_rejects_malformed() {
      let path = Path::new("custom.theme");
      let theme = parse_theme_content(
         path,
         "theme[cpu_box]=\"#eb6f92\" # comment\ntheme[unknown_btop_key]=\"#ffffff\"\naccent = \
          '#9ccfd8'\n",
      )
      .unwrap();
      assert_eq!(theme.border_cpu, Color::Rgb(0xEB, 0x6F, 0x92));
      assert_eq!(theme.accent, Color::Rgb(0x9C, 0xCF, 0xD8));

      let _ = parse_theme_content(path, "accent = \"#9ccfd8").unwrap_err();
      let _ = parse_theme_content(path, "accent = \"#9ccfd8\" trailing").unwrap_err();
      let _ = parse_theme_content(path, "unknown_toml_key = \"#ffffff\"").unwrap_err();
   }
}
