use garcon_js::{trim, utf16};

use crate::output::terminal::terminal_line;

fn clean_cell(value: &str) -> String {
    let mut compact = String::new();
    let mut pending_space = false;
    for character in value.chars() {
        if trim(character.encode_utf8(&mut [0; 4])).is_empty() {
            pending_space = true;
        } else {
            if pending_space && !compact.is_empty() {
                compact.push(' ');
            }
            compact.push(character);
            pending_space = false;
        }
    }
    if compact.is_empty() {
        "-".into()
    } else {
        terminal_line(&compact)
    }
}

pub fn format_text_table(headers: &[String], rows: &[Vec<String>]) -> String {
    let clean_row = |row: &[String]| row.iter().map(|cell| clean_cell(cell)).collect::<Vec<_>>();
    let headers = clean_row(headers);
    let rows = rows.iter().map(|row| clean_row(row)).collect::<Vec<_>>();
    let mut widths = headers
        .iter()
        .map(|header| utf16::len(header))
        .collect::<Vec<_>>();
    for row in &rows {
        for (cell, width) in row.iter().zip(&mut widths) {
            *width = (*width).max(utf16::len(cell));
        }
    }
    let render = |row: &[String]| {
        let mut result = String::new();
        for (column, cell) in row.iter().enumerate() {
            result.push_str(cell);
            if column + 1 < row.len() {
                let pad = widths
                    .get(column)
                    .copied()
                    .unwrap_or_default()
                    .saturating_sub(utf16::len(cell));
                result.extend(std::iter::repeat_n(' ', pad + 2));
            }
        }
        result
    };
    let divider = widths
        .iter()
        .map(|width| "-".repeat(*width))
        .collect::<Vec<_>>();
    std::iter::once(render(&headers))
        .chain(std::iter::once(render(&divider)))
        .chain(rows.iter().map(|row| render(row)))
        .collect::<Vec<_>>()
        .join("\n")
}
