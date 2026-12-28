use std::{
   collections::{
      HashSet,
      VecDeque,
   },
   env,
   fs,
   path::{
      Path,
      PathBuf,
   },
   process::Command,
   time::Duration,
};

use pound::Parse;

use crate::{
   error::{
      Error,
      Result,
   },
   types::{
      HostSpec,
      TransportKind,
   },
};

const DEFAULT_INTERVAL_MS: u64 = 1000;
const MIN_INTERVAL_MS: u64 = 250;
const CONFIG_DIR_NAME: &str = "swarm";
const CONFIG_FILE_NAME: &str = "config.toml";
/// SSH aliases for git forges, which are remotes rather than fleet machines.
const IGNORED_SSH_HOSTS: [&str; 4] = ["github.com", "gitlab.com", "codeberg.org", "bitbucket.org"];

/// Native multi-host system monitor over plain SSH.
#[derive(Debug, Parse)]
#[pound(name = "swarm")]
pub struct Cli {
   /// Hosts to monitor. When omitted, hosts are loaded from the config file or
   /// SSH config.
   pub hosts: Vec<String>,

   /// Path to a swarm TOML config file.
   #[pound(long, short = 'c', env = "SWARM_CONFIG", value_name = "PATH")]
   pub config: Option<PathBuf>,

   /// Probe interval in milliseconds (minimum 250).
   #[pound(long, short = 'i', env = "SWARM_INTERVAL_MS", value_name = "MS")]
   pub interval_ms: Option<u64>,

   /// Disable local /proc fast-path and always use remote transport.
   #[pound(long)]
   pub no_local: bool,

   /// Use quicsh (`qsh`) instead of `ssh` for remote hosts.
   #[pound(long)]
   pub qsh: bool,

   /// Show hosts marked hidden on startup.
   #[pound(long)]
   pub show_hidden: bool,

   /// Override the SSH config file used for fallback host discovery.
   #[pound(long, value_name = "PATH")]
   pub ssh_config: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
   pub hosts:       Vec<HostSpec>,
   pub interval:    Duration,
   pub show_hidden: bool,
}

impl AppConfig {
   pub fn load(cli: &Cli) -> Result<Self> {
      let file_config = load_sources(cli)?;
      let interval = resolve_interval(cli, file_config.as_ref())?;
      let show_hidden = cli.show_hidden
         || file_config
            .as_ref()
            .and_then(|config| config.show_hidden)
            .unwrap_or(false);
      let local_fast_path = file_config
         .as_ref()
         .and_then(|config| config.local_fast_path)
         .unwrap_or(true)
         && !cli.no_local;
      let default_transport = if cli.qsh {
         TransportKind::Qsh
      } else {
         file_config
            .as_ref()
            .and_then(|config| config.transport)
            .unwrap_or(TransportKind::Ssh)
      };
      let mut hosts = if cli.hosts.is_empty() {
         match file_config {
            Some(config) if !config.hosts.is_empty() => {
               config
                  .hosts
                  .into_iter()
                  .map(|entry| host_entry_to_spec(entry, default_transport))
                  .collect()
            },
            _ => discover_ssh_hosts(cli, default_transport),
         }
      } else {
         cli_host_specs(cli, default_transport)
      };
      if hosts.is_empty() {
         return Err(Error::NoHosts);
      }
      apply_local_fast_path(&mut hosts, local_fast_path);
      Ok(Self {
         hosts,
         interval,
         show_hidden,
      })
   }
}

#[derive(Debug)]
struct FileConfig {
   path:            PathBuf,
   interval_ms:     Option<Located<u64>>,
   show_hidden:     Option<bool>,
   local_fast_path: Option<bool>,
   transport:       Option<TransportKind>,
   hosts:           Vec<HostEntry>,
}

#[derive(Debug)]
struct HostEntry {
   name:      String,
   target:    Option<String>,
   label:     Option<String>,
   arch_hint: Option<String>,
   hidden:    bool,
   ssh_args:  Vec<String>,
   transport: Option<TransportKind>,
   line:      usize,
}

impl HostEntry {
   const fn new(line: usize) -> Self {
      Self {
         name: String::new(),
         target: None,
         label: None,
         arch_hint: None,
         hidden: false,
         ssh_args: Vec::new(),
         transport: None,
         line,
      }
   }
}

#[derive(Debug, Clone, Copy)]
struct Located<T> {
   value: T,
   line:  usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
   Bare(String),
   Str(String),
   LeftBracket,
   RightBracket,
   Assign,
   Comma,
   Newline,
}

#[derive(Debug, Clone)]
struct Lexeme {
   line: usize,
   kind: TokenKind,
}

#[derive(Debug)]
enum Value {
   Str(String),
   Bool(bool),
   Int(u64),
   StrArray(Vec<String>),
}

struct Cursor<'input> {
   input:  &'input str,
   path:   PathBuf,
   offset: usize,
   line:   usize,
}

impl<'input> Cursor<'input> {
   fn new(path: &Path, input: &'input str) -> Self {
      Self {
         input,
         path: path.to_path_buf(),
         offset: 0,
         line: 1,
      }
   }

   fn peek(&self) -> Option<char> {
      self.input.get(self.offset..)?.chars().next()
   }

   fn bump(&mut self) -> Option<char> {
      let character = self.peek()?;
      self.offset += character.len_utf8();
      if character == '\n' {
         self.line += 1;
      }
      Some(character)
   }

   fn error(&self, detail: impl Into<String>) -> Error {
      Error::ConfigParse {
         path:   self.path.clone(),
         line:   self.line,
         detail: detail.into(),
      }
   }
}

struct TomlParser<'path> {
   path:          &'path Path,
   lexemes:       Vec<Lexeme>,
   cursor:        usize,
   line:          usize,
   in_host_table: bool,
}

impl<'path> TomlParser<'path> {
   fn new(path: &'path Path, content: &str) -> Result<Self> {
      Ok(Self {
         path,
         lexemes: lex_config(path, content)?,
         cursor: 0,
         line: 1,
         in_host_table: false,
      })
   }

   fn parse_document(&mut self) -> Result<FileConfig> {
      let mut config = FileConfig {
         path:            self.path.to_path_buf(),
         interval_ms:     None,
         show_hidden:     None,
         local_fast_path: None,
         transport:       None,
         hosts:           Vec::new(),
      };
      loop {
         self.skip_newlines();
         let Some(lexeme) = self.take() else {
            break;
         };
         match lexeme.kind {
            TokenKind::LeftBracket => self.parse_table_header(&mut config)?,
            TokenKind::Bare(key) => self.parse_assignment(&mut config, &key)?,
            TokenKind::Str(_)
            | TokenKind::RightBracket
            | TokenKind::Assign
            | TokenKind::Comma
            | TokenKind::Newline => return Err(self.error("expected a key or table header")),
         }
      }
      for entry in &config.hosts {
         if entry.name.is_empty() {
            return Err(Error::ConfigParse {
               path:   config.path.clone(),
               line:   entry.line,
               detail: "host entry is missing required key `name`".to_owned(),
            });
         }
      }
      Ok(config)
   }

   fn parse_table_header(&mut self, config: &mut FileConfig) -> Result<()> {
      let is_array = matches!(self.peek_kind(), Some(TokenKind::LeftBracket));
      if is_array {
         let _ = self.take();
      }
      let Some(Lexeme {
         line: _lex_line,
         kind: TokenKind::Bare(table_name),
      }) = self.take()
      else {
         return Err(self.error("expected a table name"));
      };
      self.take_punctuation(&TokenKind::RightBracket, "expected `]`")?;
      if is_array {
         self.take_punctuation(&TokenKind::RightBracket, "expected `]]`")?;
      }
      if table_name != "hosts" || !is_array {
         return Err(self.error(format!("unsupported table `{table_name}`")));
      }
      self.in_host_table = true;
      config.hosts.push(HostEntry::new(self.line));
      self.finish_statement()
   }

   fn parse_assignment(&mut self, config: &mut FileConfig, key: &str) -> Result<()> {
      self.take_punctuation(&TokenKind::Assign, "expected `=` after key")?;
      let value = self.parse_value()?;
      if self.in_host_table {
         let Some(entry) = config.hosts.last_mut() else {
            return Err(self.error("expected a host entry"));
         };
         self.assign_host(entry, key, value)?;
      } else {
         self.assign_top_level(config, key, value)?;
      }
      self.finish_statement()
   }

   fn assign_top_level(&self, config: &mut FileConfig, key: &str, value: Value) -> Result<()> {
      match (key, value) {
         ("interval_ms", Value::Int(milliseconds)) => {
            config.interval_ms = Some(Located {
               value: milliseconds,
               line:  self.line,
            });
         },
         ("show_hidden", Value::Bool(show)) => config.show_hidden = Some(show),
         ("local_fast_path", Value::Bool(enabled)) => config.local_fast_path = Some(enabled),
         ("transport", Value::Str(kind)) => {
            config.transport = Some(self.parse_transport(&kind)?);
         },
         ("interval_ms", _) => return Err(self.type_error(key, "an integer")),
         ("show_hidden" | "local_fast_path", _) => {
            return Err(self.type_error(key, "a boolean"));
         },
         ("transport", _) => return Err(self.type_error(key, "a string (`\"ssh\"` or `\"qsh\"`)")),
         _ => return Err(self.error(format!("unknown key `{key}`"))),
      }
      Ok(())
   }

   fn assign_host(&self, entry: &mut HostEntry, key: &str, value: Value) -> Result<()> {
      match (key, value) {
         ("name", Value::Str(name)) => entry.name = name,
         ("target", Value::Str(target)) => entry.target = Some(target),
         ("label", Value::Str(label)) => entry.label = Some(label),
         ("arch", Value::Str(arch)) => entry.arch_hint = Some(arch),
         ("hidden", Value::Bool(hidden)) => entry.hidden = hidden,
         ("ssh_args", Value::StrArray(args)) => entry.ssh_args = args,
         ("transport", Value::Str(kind)) => {
            entry.transport = Some(self.parse_transport(&kind)?);
         },
         ("name" | "target" | "label" | "arch", _) => {
            return Err(self.type_error(key, "a string"));
         },
         ("transport", _) => return Err(self.type_error(key, "a string (`\"ssh\"` or `\"qsh\"`)")),
         ("hidden", _) => return Err(self.type_error(key, "a boolean")),
         ("ssh_args", _) => return Err(self.type_error(key, "an array of strings")),
         _ => return Err(self.error(format!("unknown host key `{key}`"))),
      }
      Ok(())
   }

   fn parse_transport(&self, raw: &str) -> Result<TransportKind> {
      match raw {
         "ssh" => Ok(TransportKind::Ssh),
         "qsh" => Ok(TransportKind::Qsh),
         _ => {
            Err(self.error(format!(
               "unsupported transport `{raw}` (expected `ssh` or `qsh`)"
            )))
         },
      }
   }

   fn parse_value(&mut self) -> Result<Value> {
      let Some(lexeme) = self.take() else {
         return Err(self.error("expected a value"));
      };
      match lexeme.kind {
         TokenKind::Str(value) => Ok(Value::Str(value)),
         TokenKind::Bare(word) => self.parse_bare_value(&word),
         TokenKind::LeftBracket => self.parse_string_array(),
         TokenKind::RightBracket | TokenKind::Assign | TokenKind::Comma | TokenKind::Newline => {
            Err(self.error("expected a value"))
         },
      }
   }

   fn parse_bare_value(&self, word: &str) -> Result<Value> {
      if word == "true" {
         return Ok(Value::Bool(true));
      }
      if word == "false" {
         return Ok(Value::Bool(false));
      }
      word.parse::<u64>().map_or_else(
         |_| Err(self.error(format!("invalid value `{word}`"))),
         |number| Ok(Value::Int(number)),
      )
   }

   fn parse_string_array(&mut self) -> Result<Value> {
      let mut values = Vec::new();
      loop {
         self.skip_newlines();
         if matches!(self.peek_kind(), Some(TokenKind::RightBracket)) {
            let _ = self.take();
            return Ok(Value::StrArray(values));
         }
         let Some(lexeme) = self.take() else {
            return Err(self.error("unterminated array"));
         };
         let TokenKind::Str(value) = lexeme.kind else {
            return Err(self.error("expected a quoted string in array"));
         };
         values.push(value);
         self.skip_newlines();
         let Some(separator) = self.take() else {
            return Err(self.error("unterminated array"));
         };
         match separator.kind {
            TokenKind::Comma => {},
            TokenKind::RightBracket => return Ok(Value::StrArray(values)),
            TokenKind::Bare(_)
            | TokenKind::Str(_)
            | TokenKind::LeftBracket
            | TokenKind::Assign
            | TokenKind::Newline => return Err(self.error("expected `,` or `]` in array")),
         }
      }
   }

   fn take(&mut self) -> Option<Lexeme> {
      let lexeme = self.lexemes.get(self.cursor).cloned()?;
      self.cursor += 1;
      self.line = lexeme.line;
      Some(lexeme)
   }

   fn peek_kind(&self) -> Option<&TokenKind> {
      self.lexemes.get(self.cursor).map(|lexeme| &lexeme.kind)
   }

   fn skip_newlines(&mut self) {
      while matches!(self.peek_kind(), Some(TokenKind::Newline)) {
         let _ = self.take();
      }
   }

   fn take_punctuation(&mut self, expected: &TokenKind, detail: &str) -> Result<()> {
      match self.take() {
         Some(lexeme) if lexeme.kind == *expected => Ok(()),
         _ => Err(self.error(detail)),
      }
   }

   fn finish_statement(&mut self) -> Result<()> {
      let Some(lexeme) = self.take() else {
         return Ok(());
      };
      if matches!(lexeme.kind, TokenKind::Newline) {
         return Ok(());
      }
      Err(self.error("expected end of line"))
   }

   fn error(&self, detail: impl Into<String>) -> Error {
      Error::ConfigParse {
         path:   self.path.to_path_buf(),
         line:   self.line,
         detail: detail.into(),
      }
   }

   fn type_error(&self, key: &str, expected: &str) -> Error {
      self.error(format!("key `{key}` expects {expected}"))
   }
}

#[derive(Debug)]
struct SshBlock {
   patterns: Vec<String>,
   user:     Option<String>,
}

fn load_sources(cli: &Cli) -> Result<Option<FileConfig>> {
   if cli.config.is_some() {
      return load_explicit_config(cli);
   }
   if cli.hosts.is_empty() {
      return load_implicit_config();
   }
   Ok(None)
}

fn load_explicit_config(cli: &Cli) -> Result<Option<FileConfig>> {
   cli.config
      .as_ref()
      .map_or(Ok(None), |path| read_config_file(path).map(Some))
}

fn load_implicit_config() -> Result<Option<FileConfig>> {
   for path in implicit_config_paths() {
      if let Some(config) = try_read_config_file(&path)? {
         return Ok(Some(config));
      }
   }
   Ok(None)
}

fn implicit_config_paths() -> Vec<PathBuf> {
   let mut paths = Vec::new();
   if let Some(config_home) = env::var_os("XDG_CONFIG_HOME") {
      let base = PathBuf::from(config_home);
      paths.push(base.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME));
   }
   if let Some(home) = env::var_os("HOME") {
      let base = PathBuf::from(home).join(".config");
      paths.push(base.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME));
   }
   paths.push(
      PathBuf::from("/etc")
         .join(CONFIG_DIR_NAME)
         .join(CONFIG_FILE_NAME),
   );
   paths
}

fn read_config_file(path: &Path) -> Result<FileConfig> {
   let content = fs::read_to_string(path).map_err(|cause| {
      Error::ConfigFile {
         action: "read config file",
         path: path.to_path_buf(),
         cause,
      }
   })?;
   parse_config(path, &content)
}

fn try_read_config_file(path: &Path) -> Result<Option<FileConfig>> {
   fs::read_to_string(path).map_or(Ok(None), |content| parse_config(path, &content).map(Some))
}

fn parse_config(path: &Path, content: &str) -> Result<FileConfig> {
   let mut parser = TomlParser::new(path, content)?;
   parser.parse_document()
}

fn resolve_interval(cli: &Cli, file_config: Option<&FileConfig>) -> Result<Duration> {
   if let Some(milliseconds) = cli.interval_ms {
      if milliseconds < MIN_INTERVAL_MS {
         return Err(Error::CliValue {
            flag:   "--interval-ms",
            detail: format!("must be at least {MIN_INTERVAL_MS} ms, got {milliseconds}"),
         });
      }
      return Ok(Duration::from_millis(milliseconds));
   }
   let Some(config) = file_config else {
      return Ok(Duration::from_millis(DEFAULT_INTERVAL_MS));
   };
   let Some(located) = config.interval_ms else {
      return Ok(Duration::from_millis(DEFAULT_INTERVAL_MS));
   };
   let milliseconds = located.value;
   if milliseconds < MIN_INTERVAL_MS {
      return Err(Error::ConfigParse {
         path:   config.path.clone(),
         line:   located.line,
         detail: format!("interval_ms must be at least {MIN_INTERVAL_MS} ms, got {milliseconds}"),
      });
   }
   Ok(Duration::from_millis(milliseconds))
}

fn cli_host_specs(cli: &Cli, transport: TransportKind) -> Vec<HostSpec> {
   let mut hosts = Vec::with_capacity(cli.hosts.len());
   for argument in &cli.hosts {
      hosts.push(parse_host_argument(argument, transport));
   }
   hosts
}

fn parse_host_argument(argument: &str, transport: TransportKind) -> HostSpec {
   let (name, target) = match argument.split_once('=') {
      Some((alias, ssh_target)) if !alias.is_empty() => (alias, non_empty_string(ssh_target)),
      _ => (argument, None),
   };
   HostSpec {
      name: name.to_owned(),
      target,
      ssh_args: Vec::new(),
      label: None,
      arch_hint: None,
      hidden: false,
      is_local: false,
      transport,
   }
}

fn host_entry_to_spec(entry: HostEntry, default_transport: TransportKind) -> HostSpec {
   HostSpec {
      name:      entry.name,
      target:    entry.target,
      ssh_args:  entry.ssh_args,
      label:     entry.label,
      arch_hint: entry.arch_hint,
      hidden:    entry.hidden,
      is_local:  false,
      transport: entry.transport.unwrap_or(default_transport),
   }
}

fn apply_local_fast_path(hosts: &mut [HostSpec], enabled: bool) {
   if !enabled {
      return;
   }
   let local_hostname = detect_local_hostname();
   for host in hosts {
      if host.ssh_args.is_empty() && is_local_target(host.ssh_target(), local_hostname.as_deref()) {
         host.is_local = true;
      }
   }
}

fn detect_local_hostname() -> Option<String> {
   for path in [
      Path::new("/proc/sys/kernel/hostname"),
      Path::new("/etc/hostname"),
   ] {
      if let Ok(content) = fs::read_to_string(path)
         && let Some(hostname) = short_hostname(&content)
      {
         return Some(hostname);
      }
   }
   if let Ok(value) = env::var("HOSTNAME")
      && let Some(hostname) = short_hostname(&value)
   {
      return Some(hostname);
   }
   uname_hostname()
}

fn uname_hostname() -> Option<String> {
   let output = Command::new("uname").arg("-n").output().ok()?;
   if !output.status.success() {
      return None;
   }
   let content = String::from_utf8(output.stdout).ok()?;
   short_hostname(&content)
}

fn short_hostname(raw: &str) -> Option<String> {
   let trimmed = raw.trim();
   let short = trimmed.split('.').next()?;
   non_empty_string(short)
}

fn non_empty_string(value: &str) -> Option<String> {
   if value.is_empty() {
      return None;
   }
   Some(value.to_owned())
}

fn is_local_target(target: &str, local_hostname: Option<&str>) -> bool {
   if target.eq_ignore_ascii_case("localhost") || target == "127.0.0.1" || target == "::1" {
      return true;
   }
   local_hostname.is_some_and(|hostname| target.eq_ignore_ascii_case(hostname))
}

fn discover_ssh_hosts(cli: &Cli, transport: TransportKind) -> Vec<HostSpec> {
   let explicit = cli.ssh_config.is_some();
   let mut queue = ssh_config_queue(cli);
   let mut visited = HashSet::new();
   let mut seen_names = HashSet::new();
   let mut hosts = Vec::new();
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
            let Some(host) = ssh_pattern_host(pattern, block.user.as_deref(), explicit, transport)
            else {
               continue;
            };
            if seen_names.insert(host.name.to_lowercase()) {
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

fn ssh_config_queue(cli: &Cli) -> VecDeque<PathBuf> {
   let mut queue = VecDeque::new();
   if let Some(path) = cli.ssh_config.as_ref() {
      queue.push_back(path.clone());
      return queue;
   }
   queue.push_back(PathBuf::from("/etc/ssh/ssh_config"));
   if let Some(home) = env::var_os("HOME") {
      queue.push_back(PathBuf::from(home).join(".ssh").join("config"));
   }
   queue
}

fn parse_ssh_config(content: &str) -> (Vec<SshBlock>, Vec<String>) {
   let mut blocks = Vec::new();
   let mut includes = Vec::new();
   let mut global_user: Option<String> = None;
   let mut current: Option<SshBlock> = None;
   for raw_line in content.lines() {
      let line = raw_line.trim();
      if line.is_empty() || line.starts_with('#') {
         continue;
      }
      let Some((keyword, rest)) = split_keyword(line) else {
         continue;
      };
      match keyword.to_ascii_lowercase().as_str() {
         "host" => {
            if let Some(block) = current.take() {
               blocks.push(block);
            }
            let patterns = rest.split_whitespace().map(str::to_owned).collect();
            current = Some(SshBlock {
               patterns,
               user: global_user.clone(),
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

fn split_keyword(line: &str) -> Option<(&str, &str)> {
   let split_at = line.find(|character: char| character.is_whitespace() || character == '=')?;
   let (keyword, trailing) = line.split_at(split_at);
   let rest = trailing.trim_start_matches([' ', '\t', '=']);
   Some((keyword, rest))
}

fn ssh_pattern_host(
   pattern: &str,
   user: Option<&str>,
   explicit: bool,
   transport: TransportKind,
) -> Option<HostSpec> {
   if pattern.contains('*')
      || pattern.contains('?')
      || pattern.contains('/')
      || pattern.starts_with('!')
      || pattern.starts_with('.')
   {
      return None;
   }
   if IGNORED_SSH_HOSTS
      .iter()
      .any(|ignored| pattern.eq_ignore_ascii_case(ignored))
   {
      return None;
   }
   if user.is_some_and(|name| name.eq_ignore_ascii_case("git")) {
      return None;
   }
   if !explicit && (pattern.starts_with("cfarm") || pattern.starts_with("review-ssh.")) {
      return None;
   }
   Some(HostSpec {
      name: pattern.to_owned(),
      target: None,
      ssh_args: Vec::new(),
      label: None,
      arch_hint: None,
      hidden: false,
      is_local: false,
      transport,
   })
}

fn expand_include(base_file: &Path, pattern: &str) -> Vec<PathBuf> {
   let expanded = expand_home(pattern);
   let candidate = if Path::new(&expanded).is_absolute() {
      PathBuf::from(expanded)
   } else {
      let base_dir = base_file.parent().unwrap_or_else(|| Path::new(""));
      base_dir.join(expanded)
   };
   let Some(file_name) = candidate.file_name().and_then(|name| name.to_str()) else {
      return vec![candidate];
   };
   if !file_name.contains('*') && !file_name.contains('?') {
      return vec![candidate];
   }
   let Some(directory) = candidate.parent() else {
      return vec![candidate];
   };
   let Ok(entries) = fs::read_dir(directory) else {
      return Vec::new();
   };
   let mut matches = Vec::new();
   for entry in entries.flatten() {
      let entry_name = entry.file_name();
      let Some(name) = entry_name.to_str() else {
         continue;
      };
      if wildcard_match(file_name, name) {
         matches.push(entry.path());
      }
   }
   matches
}

fn expand_home(pattern: &str) -> String {
   let Some(rest) = pattern.strip_prefix("~/") else {
      return pattern.to_owned();
   };
   let Some(home) = env::var_os("HOME") else {
      return pattern.to_owned();
   };
   let home_path = PathBuf::from(home);
   home_path.join(rest).to_string_lossy().into_owned()
}

fn wildcard_match(pattern: &str, name: &str) -> bool {
   let pattern_chars: Vec<char> = pattern.chars().collect();
   let name_chars: Vec<char> = name.chars().collect();
   let mut pattern_index = 0;
   let mut name_index = 0;
   let mut star_index: Option<usize> = None;
   let mut star_name_index = 0;
   while name_index < name_chars.len() {
      let pattern_char = pattern_chars.get(pattern_index);
      let name_char = name_chars[name_index];
      if pattern_char == Some(&'?') || pattern_char == Some(&name_char) {
         pattern_index += 1;
         name_index += 1;
      } else if pattern_char == Some(&'*') {
         star_index = Some(pattern_index);
         pattern_index += 1;
         star_name_index = name_index;
      } else if let Some(star) = star_index {
         pattern_index = star + 1;
         star_name_index += 1;
         name_index = star_name_index;
      } else {
         return false;
      }
   }
   while pattern_chars.get(pattern_index) == Some(&'*') {
      pattern_index += 1;
   }
   pattern_index == pattern_chars.len()
}

fn lex_config(path: &Path, content: &str) -> Result<Vec<Lexeme>> {
   let mut cursor = Cursor::new(path, content);
   let mut lexemes = Vec::new();
   while let Some(character) = cursor.peek() {
      let line = cursor.line;
      match character {
         ' ' | '\t' | '\r' => {
            let _ = cursor.bump();
         },
         '#' => skip_comment(&mut cursor),
         '\n' => {
            let _ = cursor.bump();
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::Newline,
            });
         },
         '"' => {
            let value = parse_basic_string(&mut cursor)?;
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::Str(value),
            });
         },
         '\'' => {
            let value = parse_literal_string(&mut cursor)?;
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::Str(value),
            });
         },
         '[' => {
            let _ = cursor.bump();
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::LeftBracket,
            });
         },
         ']' => {
            let _ = cursor.bump();
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::RightBracket,
            });
         },
         '=' => {
            let _ = cursor.bump();
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::Assign,
            });
         },
         ',' => {
            let _ = cursor.bump();
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::Comma,
            });
         },
         _ => {
            let word = parse_bare_word(&mut cursor)?;
            lexemes.push(Lexeme {
               line,
               kind: TokenKind::Bare(word),
            });
         },
      }
   }
   Ok(lexemes)
}

fn skip_comment(cursor: &mut Cursor<'_>) {
   while let Some(character) = cursor.peek() {
      if character == '\n' {
         return;
      }
      let _ = cursor.bump();
   }
}

fn parse_bare_word(cursor: &mut Cursor<'_>) -> Result<String> {
   let Some(first) = cursor.peek() else {
      return Err(cursor.error("expected a value"));
   };
   if !is_bare_character(first) {
      return Err(cursor.error(format!("unexpected character `{first}`")));
   }
   let mut word = String::new();
   while let Some(character) = cursor.peek() {
      if !is_bare_character(character) {
         break;
      }
      word.push(character);
      let _ = cursor.bump();
   }
   Ok(word)
}

const fn is_bare_character(character: char) -> bool {
   character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
}

fn parse_basic_string(cursor: &mut Cursor<'_>) -> Result<String> {
   let _ = cursor.bump();
   let mut value = String::new();
   loop {
      match cursor.bump() {
         Some('"') => return Ok(value),
         Some('\\') => {
            let escaped = cursor
               .bump()
               .ok_or_else(|| cursor.error("unterminated escape sequence"))?;
            let character = match escaped {
               '"' => '"',
               '\\' => '\\',
               'n' => '\n',
               't' => '\t',
               other => {
                  return Err(cursor.error(format!("invalid escape sequence `\\{other}`")));
               },
            };
            value.push(character);
         },
         Some('\n') => return Err(cursor.error("newline in basic string")),
         Some(character) => value.push(character),
         None => return Err(cursor.error("unterminated string")),
      }
   }
}

fn parse_literal_string(cursor: &mut Cursor<'_>) -> Result<String> {
   let _ = cursor.bump();
   let mut value = String::new();
   loop {
      match cursor.bump() {
         Some('\'') => return Ok(value),
         Some('\n') => return Err(cursor.error("newline in literal string")),
         Some(character) => value.push(character),
         None => return Err(cursor.error("unterminated literal string")),
      }
   }
}
