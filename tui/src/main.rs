mod app;
mod config;
mod input;
#[cfg(test)]
mod tests;
mod ui;

use app::App;
use clap::Parser;
use config::Args;
use crossterm::event;
use std::{
    io::{self, IsTerminal},
    process::ExitCode,
    time::Duration,
};

fn run(app: &mut App) -> io::Result<()> {
    let mut terminal = ratatui::try_init()?;
    #[cfg(not(windows))]
    let _ = crossterm::execute!(io::stdout(), event::EnableBracketedPaste);
    while !app.exit {
        app.tick();
        if app.exit {
            break;
        }
        terminal.draw(|frame| ui::draw(frame, app))?;
        if !app.refreshing() || event::poll(Duration::from_millis(120))? {
            app.handle(event::read()?);
        }
    }
    Ok(())
}

fn launch() -> Result<(), String> {
    let args = Args::parse();
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("请在交互式终端中运行，使用 --help 查看启动参数".into());
    }
    #[cfg(windows)]
    let _apartment = client_common::folders::Apartment::init()
        .map_err(|e| format!("无法初始化 Windows 文件服务（{e}）"))?;
    let config = config::config_file()?;
    let mut app = App::new(args, config)?;
    let result = run(&mut app);
    #[cfg(not(windows))]
    let _ = crossterm::execute!(io::stdout(), event::DisableBracketedPaste);
    ratatui::restore();
    if let Some(task) = app.task {
        task.job.cancel();
        while task.job.busy() {
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    result.map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    match launch() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("文件快传  {e}");
            ExitCode::FAILURE
        }
    }
}
