//! A list on the screen to choose from with the arrow keys.

use std::io::{self, Write};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::style::Stylize;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, size};

use crate::chat::columns;

/// One line of the list: a name, and a few words about it.
pub struct Item {
    pub name: String,
    pub note: String,
}

impl Item {
    pub fn new(name: impl Into<String>, note: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            note: note.into(),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Move {
    To(usize),
    Chosen,
    Stopped,
}

/// What a key does. A number only moves there: the choice is always made with Enter, so an Enter
/// pressed out of habit after a number cannot answer the next question.
fn on_key(at: usize, count: usize, code: KeyCode, control: bool) -> Move {
    match code {
        KeyCode::Char('c') if control => Move::Stopped,
        KeyCode::Esc => Move::Stopped,
        KeyCode::Enter => Move::Chosen,
        KeyCode::Up => Move::To((at + count - 1) % count),
        KeyCode::Down | KeyCode::Tab => Move::To((at + 1) % count),
        KeyCode::Home => Move::To(0),
        KeyCode::End => Move::To(count - 1),
        KeyCode::Char(c) => match c.to_digit(10) {
            Some(n) if n >= 1 && n as usize <= count => Move::To(n as usize - 1),
            _ => Move::To(at),
        },
        _ => Move::To(at),
    }
}

/// The part of the list that is shown when it is longer than the window.
fn visible(at: usize, count: usize, rows: usize) -> std::ops::Range<usize> {
    let rows = rows.clamp(1, count);
    let start = at.saturating_sub(rows - 1).min(count - rows);
    // Keep the choice near the middle, so that what comes next can be seen.
    let start = start.max(at.saturating_sub(rows / 2).min(count - rows));
    start..start + rows
}

/// The lines to draw: whether it is the chosen one, its first part and its grey part. Each fits in
/// `width`, because a line that is folded could not be wiped again.
fn lines(items: &[Item], at: usize, width: usize, height: usize) -> Vec<(bool, String, String)> {
    let cut = |text: String, room: usize| text.chars().take(room).collect::<String>();
    let widest = items.iter().map(|i| i.name.chars().count()).max();
    let widest = widest.unwrap_or(0);
    let mut out: Vec<_> = visible(at, items.len(), height.saturating_sub(3))
        .map(|i| {
            let mark = if i == at { "❯" } else { " " };
            let head = format!("  {mark} {:>2}. {:<widest$}", i + 1, items[i].name);
            let head = cut(head, width);
            let left = width - head.chars().count();
            (i == at, head, cut(format!("  {}", items[i].note), left))
        })
        .collect();
    let help = "  ↑ ↓ to move, Enter to choose, Esc to stop";
    out.push((false, String::new(), cut(help.to_string(), width)));
    out
}

/// Shows the list and returns the place of the item that was chosen, or `None` when the person
/// stopped. Needs a terminal.
pub fn pick(items: &[Item], start: usize) -> Option<usize> {
    if items.is_empty() || enable_raw_mode().is_err() {
        return None;
    }
    let mut at = start.min(items.len() - 1);
    let mut drawn = 0;
    print!("\x1b[?25l");
    let answer = loop {
        let height = size().map_or(24, |(_, h)| usize::from(h));
        // The last column stays free: some terminals start a new line after it.
        let shown = lines(items, at, columns().min(200).saturating_sub(1), height);
        let mut screen = String::new();
        if drawn > 0 {
            screen.push_str(&format!("\x1b[{drawn}A"));
        }
        screen.push_str("\r\x1b[J");
        for (chosen, head, rest) in &shown {
            let head = if *chosen {
                head.clone().bold().to_string()
            } else {
                head.clone()
            };
            screen.push_str(&format!("{head}{}\r\n", rest.clone().dark_grey()));
        }
        drawn = shown.len();
        print!("{screen}");
        let _ = io::stdout().flush();
        match event::read() {
            Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                let control = key.modifiers.contains(KeyModifiers::CONTROL);
                match on_key(at, items.len(), key.code, control) {
                    Move::To(place) => at = place,
                    Move::Chosen => break Some(at),
                    Move::Stopped => break None,
                }
            }
            Ok(_) => {}
            Err(_) => break None,
        }
    };
    // The list goes away, and one line says what was chosen.
    print!("\x1b[{drawn}A\r\x1b[J\x1b[?25h");
    let _ = disable_raw_mode();
    match answer {
        Some(at) => println!("  {} {}", "✓".green().bold(), items[at].name),
        None => println!("  Stopped."),
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_move_and_only_enter_chooses() {
        assert_eq!(on_key(0, 3, KeyCode::Down, false), Move::To(1));
        assert_eq!(on_key(2, 3, KeyCode::Down, false), Move::To(0));
        assert_eq!(on_key(0, 3, KeyCode::Up, false), Move::To(2));
        assert_eq!(on_key(0, 3, KeyCode::Char('3'), false), Move::To(2));
        assert_eq!(on_key(1, 3, KeyCode::Char('9'), false), Move::To(1));
        assert_eq!(on_key(1, 3, KeyCode::Char('y'), false), Move::To(1));
        assert_eq!(on_key(1, 3, KeyCode::Enter, false), Move::Chosen);
        assert_eq!(on_key(1, 3, KeyCode::Esc, false), Move::Stopped);
        assert_eq!(on_key(1, 3, KeyCode::Char('c'), true), Move::Stopped);
    }

    #[test]
    fn the_list_fits_in_the_window() {
        let items: Vec<Item> = (1..=13)
            .map(|n| {
                Item::new(
                    format!("Model {n}"),
                    "a note that is rather long ".repeat(9),
                )
            })
            .collect();
        for (width, height) in [(23, 6), (40, 10), (90, 24), (199, 50)] {
            for at in 0..items.len() {
                let drawn = lines(&items, at, width, height);
                assert!(drawn.len() < height);
                let fits = |(_, a, b): &(bool, String, String)| {
                    a.chars().count() + b.chars().count() <= width
                };
                assert!(drawn.iter().all(fits), "{width}");
                let chosen: Vec<_> = drawn.iter().filter(|l| l.0).collect();
                assert_eq!(chosen.len(), 1);
                assert!(chosen[0].1.contains(&format!("❯ {:>2}. Model", at + 1)));
            }
        }
    }

    #[test]
    fn a_long_list_always_shows_the_chosen_line() {
        for count in 1..15 {
            for rows in 0..20 {
                for at in 0..count {
                    let shown = visible(at, count, rows);
                    assert!(shown.contains(&at), "{at} of {count} in {rows}");
                    assert!(shown.end <= count && shown.len() <= rows.max(1));
                }
            }
        }
    }
}
