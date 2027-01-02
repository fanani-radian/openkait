//! Work cards made from a file the user shows us. Everything here runs locally on a stored copy.
use crate::{
    jobs::{self, Cadence, database},
    server::{ApiError, App},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_CONTENT: usize = 200_000;
const MAX_LINES: usize = 50;

type Failure = (StatusCode, String);

pub(crate) const MIGRATION: &str = "
    CREATE TABLE IF NOT EXISTS job_cards (
        job_id TEXT PRIMARY KEY REFERENCES jobs(id), name TEXT NOT NULL, task TEXT NOT NULL,
        format TEXT NOT NULL, file_name TEXT NOT NULL, content TEXT NOT NULL,
        tried INTEGER NOT NULL DEFAULT 0
    );
";

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum Format {
    List,
    Table,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Table => "table",
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Example {
    file_name: String,
    content: String,
    wanted: String,
}

#[derive(Serialize)]
pub(crate) struct Draft {
    name: String,
    task: String,
    format: Format,
    cadence: Cadence,
}

#[derive(Deserialize)]
pub(crate) struct CardInput {
    name: String,
    task: String,
    format: Format,
    cadence: Cadence,
    file: Option<FileCopy>,
}

#[derive(Deserialize)]
pub(crate) struct FileCopy {
    file_name: String,
    content: String,
}

pub(crate) struct Card {
    task: String,
    format: Format,
    file: FileCopy,
}

fn bad(message: impl Into<String>) -> Failure {
    (StatusCode::BAD_REQUEST, message.into())
}

fn plain((status, message): ApiError) -> Failure {
    (status, message.to_owned())
}

const NOT_FOUND: ApiError = (StatusCode::NOT_FOUND, "Job not found.");
const RUNNING: ApiError = (
    StatusCode::CONFLICT,
    "This job is running. Wait for it to finish.",
);

impl FileCopy {
    fn check(&self) -> Result<(), String> {
        if self.file_name.trim().is_empty() || self.file_name.chars().count() > 255 {
            return Err("Choose a file with a shorter name.".into());
        }
        if self.content.len() > MAX_CONTENT {
            return Err("Choose a smaller example, up to 200 KB.".into());
        }
        if self.content.contains(['\0', '\u{fffd}']) {
            return Err("OpenKAIT could not read this file. Save it as CSV UTF-8 or plain text, then try again.".into());
        }
        if self.content.trim().is_empty() {
            return Err("This file is empty. Choose one with some content.".into());
        }
        Ok(())
    }

    fn is_table(&self) -> Result<bool, String> {
        let extension = self
            .file_name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_lowercase());
        match extension.as_deref() {
            Some("csv" | "tsv") => Ok(true),
            Some("txt" | "md") => Ok(false),
            _ => Err("Choose a CSV table or a plain text file (.csv, .tsv, .txt, .md).".into()),
        }
    }
}

/// Lowercase words without a plural "s", so "Regions" finds the column "Region".
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| match word.strip_suffix('s') {
            Some(stem) if stem.len() > 2 && !stem.ends_with('s') => stem.to_owned(),
            _ => word.to_owned(),
        })
        .collect()
}

fn find(text: &[String], phrase: &str) -> Option<usize> {
    let phrase = words(phrase);
    if phrase.is_empty() {
        return None;
    }
    text.windows(phrase.len()).position(|part| part == phrase)
}

fn mentions(text: &[String], phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| find(text, phrase).is_some())
}

/// Requests we would otherwise silently drop. Refusing is better than a result that ignores them.
const UNSUPPORTED: &[&str] = &[
    "average",
    "mean",
    "median",
    "percent",
    "percentage",
    "chart",
    "graph",
    "email",
    "send",
    "translate",
    "filter",
    "where",
    "only",
    "except",
    "exclude",
    "without",
    "highest",
    "lowest",
    "top",
    "sort",
    "forecast",
    "reply",
    "pdf",
    "compare",
    "delete",
    "rename",
    "move",
];

fn refuse_unsupported(text: &[String]) -> Result<(), String> {
    match UNSUPPORTED.iter().find(|word| find(text, word).is_some()) {
        Some(word) => Err(format!(
            "OpenKAIT can’t handle “{word}” from an example yet. It can add up a table or list the to-dos in your notes."
        )),
        None => Ok(()),
    }
}

/// A saved task must be understood in full. Guessing around an unknown word, such as a column
/// that a newer file no longer has, would give a wrong total without saying so.
fn refuse_unknown(text: &[String], known: &str) -> Result<(), String> {
    match text
        .iter()
        .find(|word| !word.is_empty() && !known.split(' ').any(|known| known == *word))
    {
        Some(word) => Err(format!(
            "OpenKAIT doesn’t know what to do with “{word}” here. Use the exact column names, and keep the task short."
        )),
        None => Ok(()),
    }
}

const TABLE_WORDS: &str = "add up total sum count how many number of row the a an and for in from by per each every show list give me all column value";
const NOTE_WORDS: &str = "list show find give me the all my our open to do dos todo action task item follow up next step and from in of note";

struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn parse_table(text: &str) -> Result<Table, String> {
    let text = text.trim_start_matches('\u{feff}');
    let first = text.lines().next().unwrap_or_default();
    let delimiter = [',', ';', '\t']
        .into_iter()
        .max_by_key(|delimiter| (first.matches(*delimiter).count(), *delimiter == ','))
        .unwrap_or(',');
    let mut rows = vec![];
    let mut row = vec![];
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.trim().is_empty() => {
                cell.clear();
                quoted = true;
            }
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell).trim().to_owned());
                rows.push(std::mem::take(&mut row));
            }
            c if c == delimiter && !quoted => {
                row.push(std::mem::take(&mut cell).trim().to_owned());
            }
            c => cell.push(c),
        }
    }
    if quoted {
        return Err("This table has an unfinished quoted cell. Export it again as CSV.".into());
    }
    row.push(cell.trim().to_owned());
    rows.push(row);
    rows.retain(|row| row.iter().any(|cell| !cell.is_empty()));
    if rows.len() < 2 {
        return Err("This table needs a row of column names and at least one row of data.".into());
    }
    let header = rows.remove(0);
    if rows.iter().any(|row| row.len() > header.len()) {
        return Err(
            "Some rows have more cells than the column names. Export the table again as CSV."
                .into(),
        );
    }
    Ok(Table { header, rows })
}

impl Table {
    fn cell(&self, row: usize, column: usize) -> &str {
        self.rows[row].get(column).map_or("", String::as_str)
    }

    /// Reads a column as numbers, or None if any filled cell is not one.
    fn numbers(&self, column: usize) -> Option<Vec<Option<f64>>> {
        let cells: Vec<&str> = (0..self.rows.len())
            .map(|row| self.cell(row, column))
            .collect();
        let comma_decimal = comma_is_decimal(&cells);
        let values: Option<Vec<_>> = cells
            .iter()
            .map(|cell| match *cell {
                "" => Some(None),
                cell => number(cell, comma_decimal).map(Some),
            })
            .collect();
        values.filter(|values| values.iter().any(Option::is_some))
    }
}

/// Decides once per column whether "," or "." marks decimals, so 1.200 and 1,200 add up correctly.
fn comma_is_decimal(cells: &[&str]) -> bool {
    for cell in cells {
        let (comma, dot) = (cell.rfind(','), cell.rfind('.'));
        match (comma, dot) {
            (Some(comma), Some(dot)) => return comma > dot,
            (None, None) => {}
            _ => {
                let mark = if comma.is_some() { ',' } else { '.' };
                let (before, after) = cell.rsplit_once(mark).unwrap_or_default();
                let after = after.chars().filter(char::is_ascii_digit).count();
                let whole: String = before.chars().filter(char::is_ascii_digit).collect();
                let thousands = cell.matches(mark).count() > 1
                    || after == 3 && !matches!(whole.as_str(), "" | "0");
                return (mark == ',') != thousands;
            }
        }
    }
    false
}

fn number(cell: &str, comma_decimal: bool) -> Option<f64> {
    let mut text = cell.trim();
    let negative = text.starts_with('(') && text.ends_with(')');
    if negative {
        text = text[1..text.len() - 1].trim();
    }
    for currency in ["Rp", "IDR", "USD", "EUR", "GBP", "$", "€", "£"] {
        text = text.strip_prefix(currency).unwrap_or(text).trim();
        text = text.strip_suffix(currency).unwrap_or(text).trim();
    }
    let (group, decimal) = if comma_decimal {
        ('.', ',')
    } else {
        (',', '.')
    };
    let (whole, fraction) = text.split_once(decimal).unwrap_or((text, ""));
    let unsigned = whole.strip_prefix('-').unwrap_or(whole);
    let groups: Vec<&str> = unsigned.split(group).collect();
    let digits = |part: &str| part.chars().all(|c| c.is_ascii_digit());
    if unsigned.is_empty()
        || !groups.iter().all(|part| !part.is_empty() && digits(part))
        || groups.iter().skip(1).any(|part| part.len() != 3)
        || !digits(fraction)
    {
        return None;
    }
    let value: f64 = format!("{}.{fraction}0", whole.replace(group, ""))
        .parse()
        .ok()?;
    Some(if negative { -value } else { value })
}

fn show(value: f64) -> String {
    let text = format!("{:.2}", value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, "00"));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if value < 0.0 && text != "0.00" {
        "-"
    } else {
        ""
    };
    if fraction == "00" {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{fraction}")
    }
}

struct Totals {
    table: Table,
    sums: Vec<usize>,
    group: Option<usize>,
}

impl Totals {
    fn plan(task: &str, content: &str, exact: bool) -> Result<Self, String> {
        let table = parse_table(content)?;
        let mut text = words(task);
        let mut columns: Vec<(Vec<String>, usize)> = table
            .header
            .iter()
            .enumerate()
            .map(|(column, name)| (words(name), column))
            .filter(|(name, _)| !name.is_empty())
            .collect();
        // Longest names first, so "Net amount" is not also read as "Amount".
        columns.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        let (mut groups, mut numbers, mut labels) = (vec![], vec![], vec![]);
        for (name, column) in columns {
            let Some(at) = text.windows(name.len()).position(|part| part == name) else {
                continue;
            };
            let grouped =
                at > 0 && matches!(text[at - 1].as_str(), "by" | "per" | "each" | "every");
            for word in &mut text[at..at + name.len()] {
                word.clear();
            }
            if grouped {
                groups.push(column);
            } else if table.numbers(column).is_some() {
                numbers.push(column);
            } else {
                labels.push(column);
            }
        }
        refuse_unsupported(&text)?;
        if exact {
            refuse_unknown(&text, TABLE_WORDS)?;
        } else if let Some(missing) = text
            .windows(2)
            .find(|pair| matches!(pair[0].as_str(), "by" | "per") && !pair[1].is_empty())
        {
            return Err(format!(
                "This table has no “{}” column to group by. Its columns are: {}.",
                missing[1],
                table.header.join(", ")
            ));
        }
        if groups.is_empty() {
            groups = labels;
        }
        if groups.len() > 1 {
            return Err("OpenKAIT can group by one column at a time. Mention just one, such as “by Region”.".into());
        }
        let group = groups.first().copied();
        let counting = mentions(&text, &["count", "how many", "number of"]);
        if numbers.is_empty() && !counting {
            let available: Vec<usize> = (0..table.header.len())
                .filter(|column| Some(*column) != group && table.numbers(*column).is_some())
                .collect();
            if !exact
                && let [only] = available[..]
                && mentions(&text, &["total", "sum", "add"])
            {
                numbers.push(only);
            } else if available.is_empty() {
                return Err("This table has no number column to add up. Ask for a count instead, such as “Count rows by Region”.".into());
            } else {
                let names: Vec<&str> = available
                    .iter()
                    .map(|column| table.header[*column].as_str())
                    .collect();
                return Err(format!(
                    "Say which column to add up, such as “Total {}”. Number columns in this file: {}.",
                    names[0],
                    names.join(", ")
                ));
            }
        }
        numbers.sort_unstable();
        Ok(Self {
            table,
            sums: numbers,
            group,
        })
    }

    fn describe(&self) -> String {
        let what = if self.sums.is_empty() {
            "Count rows".to_owned()
        } else {
            let names: Vec<&str> = self
                .sums
                .iter()
                .map(|column| self.table.header[*column].as_str())
                .collect();
            format!("Add up {}", names.join(" and "))
        };
        match self.group {
            Some(group) => format!("{what} by {}", self.table.header[group]),
            None => what,
        }
    }

    fn run(&self, format: Format) -> (String, String) {
        let rows = self.table.rows.len();
        let columns: Vec<_> = self
            .sums
            .iter()
            .map(|column| self.table.numbers(*column).unwrap_or_default())
            .collect();
        let width = columns.len().max(1);
        let mut totals: Vec<(String, Vec<f64>)> = vec![];
        let mut overall = vec![0.0; width];
        for row in 0..rows {
            let name = match self.group.map(|group| self.table.cell(row, group)) {
                Some("") => "(blank)",
                Some(name) => name,
                None => "",
            };
            let at = totals
                .iter()
                .position(|(known, _)| known == name)
                .unwrap_or_else(|| {
                    totals.push((name.to_owned(), vec![0.0; width]));
                    totals.len() - 1
                });
            for index in 0..width {
                let value = match columns.get(index) {
                    Some(values) => values[row].unwrap_or(0.0),
                    None => 1.0,
                };
                totals[at].1[index] += value;
                overall[index] += value;
            }
        }
        let heads: Vec<&str> = if self.sums.is_empty() {
            vec!["Rows"]
        } else {
            self.sums
                .iter()
                .map(|column| self.table.header[*column].as_str())
                .collect()
        };
        let line = |name: &str, values: &[f64]| match format {
            Format::Table => {
                let values: Vec<String> = values.iter().map(|value| show(*value)).collect();
                format!("{name}\t{}", values.join("\t"))
            }
            Format::List => {
                let values: Vec<String> = heads
                    .iter()
                    .zip(values)
                    .map(|(head, value)| match width {
                        1 => show(*value),
                        _ => format!("{head} {}", show(*value)),
                    })
                    .collect();
                format!("{name}: {}", values.join(", "))
            }
        };
        let mut lines = vec![];
        if format == Format::Table {
            let group = self
                .group
                .map_or("", |group| self.table.header[group].as_str());
            lines.push(format!("{group}\t{}", heads.join("\t")));
        }
        if self.group.is_some() {
            lines.extend(
                totals
                    .iter()
                    .take(MAX_LINES)
                    .map(|(name, values)| line(name, values)),
            );
            if totals.len() > MAX_LINES {
                lines.push(format!(
                    "{} more groups not shown",
                    totals.len() - MAX_LINES
                ));
            }
        }
        lines.push(line("Total", &overall));
        let blanks: usize = columns
            .iter()
            .map(|values| values.iter().filter(|value| value.is_none()).count())
            .sum();
        let mut read = format!("{rows} {}", if rows == 1 { "row" } else { "rows" });
        if blanks > 0 {
            let amounts = if blanks == 1 { "amount" } else { "amounts" };
            read += &format!(", {blanks} empty {amounts} counted as 0");
        }
        (lines.join("\n"), read)
    }
}

const TODO_TASK: &str = "List the open to-dos";

fn plan_notes(task: &str, exact: bool) -> Result<(), String> {
    let text = words(task);
    refuse_unsupported(&text)?;
    if exact {
        refuse_unknown(&text, NOTE_WORDS)?;
    }
    if mentions(
        &text,
        &[
            "to do",
            "to dos",
            "todo",
            "action",
            "task",
            "follow up",
            "open item",
            "next step",
        ],
    ) {
        Ok(())
    } else {
        Err("For notes, OpenKAIT can list the open to-dos. Try “List the open to-dos”.".into())
    }
}

fn todo(line: &str) -> Option<&str> {
    let line = line.trim().trim_start_matches(['-', '*', '•']).trim_start();
    let lower = line.to_ascii_lowercase();
    if lower.starts_with("[x]") || lower.starts_with("done") {
        return None;
    }
    for prefix in [
        "[ ]",
        "to do:",
        "to-do:",
        "todo:",
        "action:",
        "next step:",
        "follow up:",
    ] {
        if lower.starts_with(prefix) {
            return Some(line[prefix.len()..].trim()).filter(|item| !item.is_empty());
        }
    }
    let text = words(line);
    mentions(&text, &["need to", "needs to", "must", "follow up"]).then_some(line)
}

fn run_notes(content: &str, format: Format) -> (String, String) {
    let lines = content.lines().filter(|line| !line.trim().is_empty());
    let read = lines.clone().count();
    let items: Vec<&str> = lines.filter_map(todo).collect();
    let mut result: Vec<String> = items
        .iter()
        .take(MAX_LINES)
        .enumerate()
        .map(|(index, item)| match format {
            Format::List => format!("• {item}"),
            Format::Table => format!("{}\t{item}", index + 1),
        })
        .collect();
    if items.is_empty() {
        result.push("No open to-dos found.".into());
    } else if format == Format::Table {
        result.insert(0, "No.\tTo-do".into());
    }
    if items.len() > MAX_LINES {
        result.push(format!("{} more to-dos not shown", items.len() - MAX_LINES));
    }
    (
        result.join("\n"),
        format!("{read} {}", if read == 1 { "line" } else { "lines" }),
    )
}

impl Card {
    /// Runs on the stored copy. There is no path to the original file anywhere in a card.
    pub(crate) fn run(&self) -> Result<String, String> {
        self.file.check()?;
        let (did, (result, read)) = if self.file.is_table()? {
            let plan = Totals::plan(&self.task, &self.file.content, true)?;
            (plan.describe(), plan.run(self.format))
        } else {
            plan_notes(&self.task, true)?;
            (
                TODO_TASK.to_owned(),
                run_notes(&self.file.content, self.format),
            )
        };
        Ok(format!(
            "{did}\n\n{result}\n\nRead: {read} from a copy of {}\nSaved: run history only. Your original file was not changed.",
            self.file.file_name
        ))
    }
}

pub(crate) async fn draft(Json(example): Json<Example>) -> Result<Json<Draft>, Failure> {
    let file = FileCopy {
        file_name: example.file_name,
        content: example.content,
    };
    file.check().map_err(bad)?;
    if example.wanted.trim().is_empty() {
        return Err(bad("Describe the result you want."));
    }
    let text = words(&example.wanted);
    let (name, task) = if file.is_table().map_err(bad)? {
        let plan = Totals::plan(&example.wanted, &file.content, false).map_err(bad)?;
        let stem = file
            .file_name
            .rsplit_once('.')
            .map_or(file.file_name.as_str(), |(stem, _)| stem);
        let name: String = format!("Totals from {stem}").chars().take(80).collect();
        (name, plan.describe())
    } else {
        plan_notes(&example.wanted, false).map_err(bad)?;
        ("To-dos from notes".to_owned(), TODO_TASK.to_owned())
    };
    let cadence = if mentions(&text, &["weekday", "workday", "working day"]) {
        Cadence::Weekdays
    } else if mentions(&text, &["daily", "every day", "each day", "every morning"]) {
        Cadence::Daily
    } else if mentions(&text, &["weekly", "every week", "each week"]) {
        Cadence::Weekly
    } else {
        Cadence::Manual
    };
    let format = if mentions(&text, &["spreadsheet", "excel", "table"]) {
        Format::Table
    } else {
        Format::List
    };
    Ok(Json(Draft {
        name,
        task,
        format,
        cadence,
    }))
}

pub(crate) fn load(db: &Connection, id: &str) -> rusqlite::Result<Option<Card>> {
    db.query_row(
        "SELECT task, format, file_name, content FROM job_cards WHERE job_id = ?1",
        [id],
        |row| {
            Ok(Card {
                task: row.get(0)?,
                format: match row.get::<_, String>(1)?.as_str() {
                    "table" => Format::Table,
                    _ => Format::List,
                },
                file: FileCopy {
                    file_name: row.get(2)?,
                    content: row.get(3)?,
                },
            })
        },
    )
    .optional()
}

pub(crate) fn mark_tried(db: &Connection, id: &str) -> rusqlite::Result<()> {
    db.execute("UPDATE job_cards SET tried = 1 WHERE job_id = ?1", [id])
        .map(drop)
}

pub(crate) fn needs_try(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM job_cards WHERE job_id = ?1 AND tried = 0)",
        [id],
        |row| row.get(0),
    )
}

fn is_running(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS (SELECT 1 FROM job_runs WHERE job_id = ?1 AND status = 'running')",
        [id],
        |row| row.get(0),
    )
}

async fn in_database(
    app: App,
    operation: impl FnOnce(&rusqlite::Transaction) -> Result<(), Failure> + Send + 'static,
) -> Result<StatusCode, Failure> {
    database(app.db, move |db| {
        let tx = db.transaction().map_err(jobs::error)?;
        let outcome = operation(&tx);
        if outcome.is_ok() {
            tx.commit().map_err(jobs::error)?;
        }
        Ok(outcome)
    })
    .await
    .map_err(plain)?
    .map(|()| StatusCode::NO_CONTENT)
}

fn internal(error: impl std::fmt::Display) -> Failure {
    plain(jobs::error(error))
}

/// Creates or edits a card. Any edit turns the routine off and needs another sample run.
pub(crate) async fn save(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<CardInput>,
) -> Result<StatusCode, Failure> {
    let (name, task) = (input.name.trim().to_owned(), input.task.trim().to_owned());
    if name.is_empty() || name.chars().count() > 80 {
        return Err(bad("Give the job a name of up to 80 characters."));
    }
    if task.is_empty() || task.chars().count() > 500 {
        return Err(bad("Describe the task in up to 500 characters."));
    }
    in_database(app, move |db| {
        let id = id.to_string();
        if is_running(db, &id).map_err(internal)? {
            return Err(plain(RUNNING));
        }
        let file = match input.file {
            Some(file) => file,
            None => {
                load(db, &id)
                    .map_err(internal)?
                    .ok_or_else(|| bad("Choose an example file first."))?
                    .file
            }
        };
        let card = Card {
            task,
            format: input.format,
            file,
        };
        card.run().map_err(bad)?;
        db.execute(
            "INSERT INTO jobs (id, cadence) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET cadence = ?2, enabled = 0, next_due = NULL",
            params![id, input.cadence.name()],
        )
        .map_err(internal)?;
        db.execute(
            "INSERT INTO job_cards (job_id, name, task, format, file_name, content)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(job_id) DO UPDATE SET name = ?2, task = ?3, format = ?4,
                 file_name = ?5, content = ?6, tried = 0",
            params![
                id,
                name,
                card.task,
                card.format.name(),
                card.file.file_name,
                card.file.content
            ],
        )
        .map_err(internal)?;
        // An approval is for the work the user saw, so an edited card needs a new one.
        db.execute(
            "DELETE FROM job_runs WHERE job_id = ?1 AND status = 'needs_approval'",
            [&id],
        )
        .map_err(internal)?;
        Ok(())
    })
    .await
}

/// Gives a card a newer file for its next run. Running it still needs approval.
pub(crate) async fn replace_file(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(file): Json<FileCopy>,
) -> Result<StatusCode, Failure> {
    in_database(app, move |db| {
        let id = id.to_string();
        let mut card = load(db, &id)
            .map_err(internal)?
            .ok_or_else(|| plain(NOT_FOUND))?;
        card.file = file;
        card.run().map_err(bad)?;
        db.execute(
            "UPDATE job_cards SET file_name = ?2, content = ?3 WHERE job_id = ?1",
            params![id, card.file.file_name, card.file.content],
        )
        .map_err(internal)?;
        Ok(())
    })
    .await
}

pub(crate) async fn remove(
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, Failure> {
    in_database(app, move |db| {
        let id = id.to_string();
        if load(db, &id).map_err(internal)?.is_none() {
            return Err(plain(NOT_FOUND));
        }
        if is_running(db, &id).map_err(internal)? {
            return Err(plain(RUNNING));
        }
        for statement in [
            "DELETE FROM job_runs WHERE job_id = ?1",
            "DELETE FROM job_cards WHERE job_id = ?1",
            "DELETE FROM jobs WHERE id = ?1",
        ] {
            db.execute(statement, [&id]).map_err(internal)?;
        }
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const ORDERS: &str = "Date,Region,Net amount,Amount\n2026-01-04,North,10,\"1,200\"\n2026-01-04,South,20,800.50\n2026-01-05,North,30,\n";

    fn run(task: &str, format: Format, name: &str, content: &str) -> Result<String, String> {
        Card {
            task: task.into(),
            format,
            file: FileCopy {
                file_name: name.into(),
                content: content.into(),
            },
        }
        .run()
    }

    #[test]
    fn totals_follow_the_task_text() {
        let list = run("Total Amount by Region", Format::List, "orders.csv", ORDERS).unwrap();
        assert!(
            list.starts_with(
                "Add up Amount by Region\n\nNorth: 1,200\nSouth: 800.50\nTotal: 2,000.50\n"
            ),
            "{list}"
        );
        assert!(list.contains("3 rows, 1 empty amount counted as 0 from a copy of orders.csv"));
        let edited = run("Total net amount", Format::List, "orders.csv", ORDERS).unwrap();
        assert!(
            edited.starts_with("Add up Net amount\n\nTotal: 60\n"),
            "{edited}"
        );
        let table = run("Count rows by region", Format::Table, "orders.csv", ORDERS).unwrap();
        assert!(
            table.contains("Region\tRows\nNorth\t2\nSouth\t1\nTotal\t3"),
            "{table}"
        );
    }

    #[test]
    fn unclear_or_unsupported_requests_are_refused() {
        for (task, reason) in [
            ("Total", "Number columns in this file: Net amount, Amount"),
            ("Total Amount and Tax", "tax"),
            ("Total Amount by Branch", "branch"),
            ("Total Amount by Region and email it", "email"),
            ("Total Amount only for North", "only"),
            ("Total Amount by Region by Date", "one column"),
        ] {
            let error = run(task, Format::List, "orders.csv", ORDERS).unwrap_err();
            assert!(error.contains(reason), "{task}: {error}");
        }
        assert!(run("List tasks for Maya", Format::List, "notes.txt", "Hello").is_err());
        assert!(run("Write a poem", Format::List, "notes.txt", "Hello").is_err());
        assert!(run("Total Amount", Format::List, "orders.xlsx", ORDERS).is_err());
        assert!(run("Total Amount", Format::List, "orders.csv", "a\0b").is_err());
    }

    #[test]
    fn numbers_keep_their_separators() {
        let sum = |cells: &str| {
            let content = format!(
                "Name;Amount\n{}",
                cells
                    .split('|')
                    .map(|cell| format!("x;{cell}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            run("Total Amount", Format::List, "a.csv", &content)
                .map(|text| text.lines().nth(2).unwrap().to_owned())
        };
        assert_eq!(sum("Rp 1.200.000|Rp 800.000").unwrap(), "Total: 2,000,000");
        assert_eq!(sum("1.250|2.500").unwrap(), "Total: 3,750");
        assert_eq!(sum("1,5|2,25").unwrap(), "Total: 3.75");
        assert_eq!(sum("0.125|0.25").unwrap(), "Total: 0.38");
        assert_eq!(sum("$1,200.50|(200.50)").unwrap(), "Total: 1,000");
        // 2026-01-04 or 12.34.56 is not a number, so the column cannot be added up.
        assert!(sum("2026-01-04").is_err());
        assert!(sum("12.34.56").is_err());
    }

    #[test]
    fn notes_list_only_open_items() {
        let notes = "Team sync\n- [ ] Send the quote\n- [x] Book the room\nTo do: call Budi\nMaya needs to confirm stock\nLunch was good\n";
        let text = run("List the open to-dos", Format::List, "notes.md", notes).unwrap();
        assert!(
            text.contains(
                "\n• Send the quote\n• call Budi\n• Maya needs to confirm stock\n\nRead: 6 lines"
            ),
            "{text}"
        );
        let none = run("List tasks", Format::Table, "notes.txt", "Lunch").unwrap();
        assert!(none.contains("No open to-dos found."));
    }

    #[tokio::test]
    async fn a_card_must_be_tried_before_it_turns_on() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("data.sqlite3");
        let (listener, router, url) = crate::server::start(path.clone(), Default::default())
            .await
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (origin, token) = url.split_once('#').unwrap();
        let client = reqwest::Client::new();
        let call = |method: reqwest::Method, route: String, body: Value| {
            let request = client
                .request(method, format!("{origin}api/{route}"))
                .header("x-openkait-session", token)
                .json(&body);
            async move {
                let response = request.send().await.unwrap();
                (response.status(), response.text().await.unwrap())
            }
        };
        use reqwest::Method;
        let id = Uuid::new_v4();
        let (status, draft) = call(
            Method::POST,
            "examples/draft".into(),
            json!({
                "file_name": "orders.csv", "content": ORDERS,
                "wanted": "Total amount by region in a table, every weekday morning"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{draft}");
        let draft: Value = serde_json::from_str(&draft).unwrap();
        assert_eq!(
            draft,
            json!({"name": "Totals from orders", "task": "Add up Amount by Region", "format": "table", "cadence": "weekdays"})
        );
        let card = |task: &str, file: Value| json!({"name": "Orders", "task": task, "format": "list", "cadence": "weekdays", "file": file});
        let file = json!({"file_name": "orders.csv", "content": ORDERS});
        let on = json!({"cadence": "weekdays", "enabled": true});
        let pending = || {
            let db = Connection::open(&path).unwrap();
            db.execute(
                "INSERT INTO job_runs (id, job_id, origin, status, created_at) VALUES ('due', ?1, 'scheduled', 'needs_approval', 1)",
                [id.to_string()],
            ).unwrap();
        };
        let enabled = || {
            Connection::open(&path)
                .unwrap()
                .query_row(
                    "SELECT enabled, next_due IS NOT NULL FROM jobs WHERE id = ?1",
                    [id.to_string()],
                    |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
                )
                .unwrap()
        };

        assert_eq!(
            call(
                Method::PUT,
                format!("examples/{id}"),
                card("Total Amount", Value::Null)
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(
                Method::PUT,
                format!("examples/{id}"),
                card("Total Amount", file)
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            call(Method::PUT, format!("jobs/{id}"), on.clone()).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            call(
                Method::POST,
                format!("jobs/{id}/try"),
                json!({"id": Uuid::new_v4()})
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            call(Method::PUT, format!("jobs/{id}"), on.clone()).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(enabled(), (true, true));

        // A newer file waits for the same approval, and that approval works once.
        pending();
        assert_eq!(
            call(
                Method::PUT,
                format!("examples/{id}/file"),
                json!({"file_name": "today.csv", "content": "Amount\n7\n"})
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            call(
                Method::PUT,
                format!("examples/{id}/file"),
                json!({"file_name": "bad.csv", "content": "Other\n7\n"})
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(Method::POST, "job-runs/due/approve".into(), json!({}))
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            call(Method::POST, "job-runs/due/approve".into(), json!({}))
                .await
                .0,
            StatusCode::CONFLICT
        );
        let board = call(Method::GET, "jobs".into(), json!({})).await.1;
        assert!(
            board.contains("Total: 7") && board.contains("a copy of today.csv"),
            "{board}"
        );

        // Editing turns it off, drops the old approval, and needs another try.
        Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM job_runs WHERE id = 'due'", [])
            .unwrap();
        pending();
        assert_eq!(
            call(
                Method::PUT,
                format!("examples/{id}"),
                card("Count rows", Value::Null)
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(enabled(), (false, false));
        assert_eq!(
            call(Method::POST, "job-runs/due/approve".into(), json!({}))
                .await
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            call(Method::PUT, format!("jobs/{id}"), on).await.0,
            StatusCode::CONFLICT
        );

        assert_eq!(
            call(Method::DELETE, format!("examples/{id}"), json!({}))
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        let left: i64 = Connection::open(&path).unwrap().query_row(
            "SELECT (SELECT count(*) FROM jobs) + (SELECT count(*) FROM job_cards) + (SELECT count(*) FROM job_runs)", [], |row| row.get(0)).unwrap();
        assert_eq!(left, 3);
        server.abort();
    }
}
