use std::{
   error,
   fmt,
   io,
   path::PathBuf,
   result,
};

use flub::Error;

pub type Result<T> = result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
   #[error("cannot {action}: {path}")]
   ConfigFile {
      action: &'static str,
      path:   PathBuf,
      #[source]
      cause:  io::Error,
   },

   #[error("invalid config in {path} at line {line}: {detail}")]
   ConfigParse {
      path:   PathBuf,
      line:   usize,
      detail: String,
   },

   #[error("invalid CLI value for {flag}: {detail}")]
   CliValue {
      flag:   &'static str,
      detail: String,
   },

   #[error("no hosts configured; pass hostnames on the command line or create a config file")]
   NoHosts,

   #[error("I/O error while {action}")]
   Io {
      action: &'static str,
      #[source]
      cause:  io::Error,
   },

   #[error("terminal error while {action}")]
   Terminal {
      action: &'static str,
      #[source]
      cause:  io::Error,
   },
}

pub struct Chain<'err>(pub &'err (dyn error::Error + 'static));

impl fmt::Display for Chain<'_> {
   fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
      write!(f, "{}", self.0)?;
      let mut cause = self.0.source();
      while let Some(inner) = cause {
         write!(f, ": {inner}")?;
         cause = inner.source();
      }
      Ok(())
   }
}
