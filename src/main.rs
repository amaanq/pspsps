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
use swarm::{
   config::{
      AppConfig,
      Cli,
   },
   error::{
      Chain,
      Result,
   },
   transport::FleetManager,
   ui,
};

fn main() -> ExitCode {
   let cli = Cli::parse();
   match run(&cli) {
      Ok(()) => ExitCode::SUCCESS,
      Err(err) => {
         let _ = writeln!(io::stderr(), "swarm: {}", Chain(&err));
         ExitCode::FAILURE
      },
   }
}

fn run(cli: &Cli) -> Result<()> {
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
