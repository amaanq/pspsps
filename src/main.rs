use std::{
   io::{
      self,
      Write as _,
   },
   panic,
   process::ExitCode,
};

use crossterm::{
   event::DisableMouseCapture,
   execute,
};
use pound::Parse as _;
use pspsps::{
   config::{
      AppConfig,
      Cli,
   },
   error::{
      Chain,
      Result,
   },
   probe::wire,
   transport::FleetManager,
   types::DEFAULT_INTERVAL_MS,
   ui,
};

fn main() -> ExitCode {
   let cli = Cli::parse();
   match run(&cli) {
      Ok(()) => ExitCode::SUCCESS,
      Err(err) => {
         let _ = writeln!(io::stderr(), "pspsps: {}", Chain(&err));
         ExitCode::FAILURE
      },
   }
}

fn run(cli: &Cli) -> Result<()> {
   if let Some(pid) = cli.probe_cwd {
      return wire::run_probe_cwd(pid);
   }
   if cli.probe {
      return wire::run_probe_stdout(cli.interval_ms.unwrap_or(DEFAULT_INTERVAL_MS));
   }
   let app_config = AppConfig::load(cli)?;
   let original_hook = panic::take_hook();
   panic::set_hook(Box::new(move |info| {
      let _ = execute!(io::stdout(), DisableMouseCapture);
      ratatui::restore();
      original_hook(info);
   }));

   let (manager, events) = FleetManager::spawn(&app_config.hosts, app_config.interval);
   let run_result = ui::app::run(app_config, &manager, &events);
   drop(manager);
   run_result
}
