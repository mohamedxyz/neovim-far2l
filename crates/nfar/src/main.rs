//! nfar: a far2l-style file manager with real Neovim inside.

mod app;
mod color;
mod config;
mod keys;

use anyhow::Result;
use crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::supports_keyboard_enhancement,
};
use std::io::stdout;

fn main() -> Result<()> {
    // Must run while the process still has a single thread.
    nfar_ui::init_local_offset();
    let config = match config::load(std::env::args_os().skip(1))? {
        config::Start::Run(config) => config,
        config::Start::Print(text) => {
            print!("{text}");
            return Ok(());
        }
    };

    let mut terminal = ratatui::try_init()?;
    let enhanced = supports_keyboard_enhancement().unwrap_or(false);
    let restore = move || {
        if enhanced {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout(), DisableBracketedPaste);
        let _ = execute!(
            stdout(),
            DisableMouseCapture,
            crossterm::cursor::SetCursorStyle::DefaultUserShape
        );
        ratatui::restore();
    };
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Background threads recover from their own panics; leave the screen alone.
        if std::thread::current().name() == Some("main") {
            restore();
            default_hook(info);
        }
    }));
    execute!(stdout(), EnableMouseCapture)?;
    // Old Windows consoles refuse this one, and work fine without it.
    let _ = execute!(stdout(), EnableBracketedPaste);
    if enhanced {
        execute!(
            stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }

    let result = app::App::new(*config, terminal.size()?).and_then(|app| app.run(&mut terminal));
    restore();
    if let Some(warning) = result? {
        eprintln!("nfar: {warning}");
    }
    Ok(())
}
