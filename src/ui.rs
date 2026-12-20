use crate::error::{Error, Result};
use crate::model::Document;
use crate::search;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::style::{Attribute, Print, SetAttribute};
use crossterm::terminal::{
    self, disable_raw_mode, enable_raw_mode, Clear, ClearType, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use std::io::{self, Write};

pub fn pick(documents: &[Document], initial_query: &str) -> Result<Option<String>> {
    let _terminal = Terminal::enter()?;
    let mut query = initial_query.to_owned();
    let mut selected = 0usize;

    loop {
        let height = terminal::size().map(|(_, height)| height).unwrap_or(24);
        let limit = height.saturating_sub(6).max(1) as usize;
        let hits = search::search(documents, &query, limit);
        selected = selected.min(hits.len().saturating_sub(1));
        render(&query, &hits, selected)?;

        let Event::Key(key) = event::read().map_err(Error::Terminal)? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => return Ok(None),
                KeyCode::Char('n') | KeyCode::Char('j') => {
                    selected = (selected + 1).min(hits.len().saturating_sub(1));
                }
                KeyCode::Char('p') | KeyCode::Char('k') => {
                    selected = selected.saturating_sub(1);
                }
                KeyCode::Char('u') => {
                    query.clear();
                    selected = 0;
                }
                _ => {}
            }
            continue;
        }

        match key.code {
            KeyCode::Esc => return Ok(None),
            KeyCode::Enter => {
                return Ok(hits
                    .get(selected)
                    .map(|hit| hit.document.metadata.slug.clone()));
            }
            KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Down => {
                selected = (selected + 1).min(hits.len().saturating_sub(1));
            }
            KeyCode::Backspace => {
                query.pop();
                selected = 0;
            }
            KeyCode::Char(character) => {
                query.push(character);
                selected = 0;
            }
            _ => {}
        }
    }
}

fn render(query: &str, hits: &[search::SearchHit<'_>], selected: usize) -> Result<()> {
    let mut output = io::stdout();
    execute!(
        output,
        MoveTo(0, 0),
        Clear(ClearType::All),
        SetAttribute(Attribute::Bold),
        Print("Lore"),
        SetAttribute(Attribute::Reset),
        Print(format!(
            "\nSearch: {}\n\n",
            crate::escape_terminal_controls(query)
        ))
    )
    .map_err(Error::Terminal)?;

    if hits.is_empty() {
        execute!(output, Print("  No matching documents\n")).map_err(Error::Terminal)?;
    }

    for (index, hit) in hits.iter().enumerate() {
        let marker = if index == selected { "→" } else { " " };
        if index == selected {
            execute!(output, SetAttribute(Attribute::Reverse)).map_err(Error::Terminal)?;
        }

        let meta = &hit.document.metadata;
        let label = if meta.kind == crate::model::Kind::Plain {
            format!("{}.md", meta.slug)
        } else {
            format!("{}/{}", meta.kind, meta.domain)
        };
        execute!(
            output,
            Print(format!(
                "{marker} {}  [{}]\n",
                crate::escape_terminal_controls(&meta.title),
                crate::escape_terminal_controls(&label)
            )),
            SetAttribute(Attribute::Reset)
        )
        .map_err(Error::Terminal)?;
    }

    execute!(output, Print("\n↑↓ navigate  Enter open  Esc cancel")).map_err(Error::Terminal)?;
    output.flush().map_err(Error::Terminal)
}

struct Terminal;

impl Terminal {
    fn enter() -> Result<Self> {
        enable_raw_mode().map_err(Error::Terminal)?;

        if let Err(err) = execute!(io::stdout(), EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(Error::Terminal(err));
        }
        Ok(Self)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}
