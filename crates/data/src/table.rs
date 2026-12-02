//! A data source read: named columns and rows of text (ADR 0021 § 6). Each format becomes a
//! [`Table`]: CSV (`,` `;` or tab, as spreadsheets write it), JSON (an array of objects, or
//! an object holding one), text (one row per line), spreadsheets (XLSX, XLS, ODS: one
//! sheet), XML and RSS (the elements at a path, their children and attributes as columns).

use std::io::Cursor;

use vma_engine::DataFormat;

/// Rows of a source kept, at most.
pub const MAX_ROWS: usize = 100_000;
/// Columns kept, at most.
pub const MAX_COLUMNS: usize = 256;

/// A source read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// How to read a source besides its format.
#[derive(Debug, Clone, Default)]
pub struct Options<'a> {
    /// Spreadsheet: the sheet (empty: the first).
    pub sheet: &'a str,
    /// XML: the path of the row elements (empty: the root's children).
    pub path: &'a str,
    /// The first row names the columns (CSV, text, spreadsheets).
    pub header: bool,
}

impl Table {
    /// The cell of `row` in `column`: a column's name (any case), else its number from 1.
    pub fn cell(&self, row: usize, column: &str) -> Option<&str> {
        let column = column.trim();
        let at = self
            .columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case(column))
            .or_else(|| {
                column
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .filter(|n| *n < self.columns.len())
            })?;
        Some(self.rows.get(row)?.get(at).map_or("", String::as_str))
    }

    /// Rows of cells, the first one naming the columns or not.
    fn from_grid(mut grid: Vec<Vec<String>>, header: bool) -> Self {
        grid.retain(|r| r.iter().any(|c| !c.trim().is_empty()));
        let width = grid
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .min(MAX_COLUMNS);
        let mut columns: Vec<String> = if header && !grid.is_empty() {
            grid.remove(0)
                .into_iter()
                .map(|c| c.trim().to_owned())
                .collect()
        } else {
            Vec::new()
        };
        columns.truncate(width);
        while columns.len() < width {
            columns.push(String::new());
        }
        for (n, c) in columns.iter_mut().enumerate() {
            if c.is_empty() {
                *c = (n + 1).to_string();
            }
        }
        grid.truncate(MAX_ROWS);
        for row in &mut grid {
            row.truncate(width);
        }
        Self {
            columns,
            rows: grid,
        }
    }
}

/// Reads `bytes` written in `format` (`Auto`: guessed from `name`, the file's name or address,
/// then from the bytes).
pub fn parse(
    bytes: &[u8],
    format: DataFormat,
    name: &str,
    options: &Options<'_>,
) -> Result<Table, String> {
    match resolve_format(format, name, bytes) {
        DataFormat::Csv | DataFormat::Auto => csv_table(text(bytes)?, options.header),
        DataFormat::Json => json_table(text(bytes)?),
        DataFormat::Text => Ok(Table::from_grid(
            text(bytes)?
                .lines()
                .map(|l| vec![l.trim_end().to_owned()])
                .collect(),
            options.header,
        )),
        DataFormat::Spreadsheet => spreadsheet_table(bytes, options),
        DataFormat::Xml => xml_table(text(bytes)?, options.path),
    }
}

/// The format of a source: as set, else by its name's extension, else by its first bytes.
pub fn resolve_format(format: DataFormat, name: &str, bytes: &[u8]) -> DataFormat {
    if format != DataFormat::Auto {
        return format;
    }
    let lower = name.to_ascii_lowercase();
    let base = lower.split(['?', '#']).next().unwrap_or("");
    let ext = base.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "csv" | "tsv" => return DataFormat::Csv,
        "json" => return DataFormat::Json,
        "txt" => return DataFormat::Text,
        "xlsx" | "xlsm" | "xls" | "xlsb" | "ods" => return DataFormat::Spreadsheet,
        "xml" | "rss" | "atom" => return DataFormat::Xml,
        _ => {}
    }
    if lower.contains("output=csv") || lower.contains("format=csv") {
        return DataFormat::Csv;
    }
    // Zip (XLSX, ODS) or the old binary format (XLS).
    if bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        return DataFormat::Spreadsheet;
    }
    let start = String::from_utf8_lossy(bytes.get(..bytes.len().min(256)).unwrap_or(&[]))
        .trim_start_matches('\u{feff}')
        .trim_start()
        .to_owned();
    if start.starts_with('[') || start.starts_with('{') {
        DataFormat::Json
    } else if start.starts_with('<') {
        DataFormat::Xml
    } else {
        DataFormat::Csv
    }
}

/// UTF-8 text (a BOM dropped); Latin-1 when it is not UTF-8 (old spreadsheet exports).
fn text(bytes: &[u8]) -> Result<String, String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    Ok(match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    })
}

fn csv_table(text: String, header: bool) -> Result<Table, String> {
    let first = text.lines().next().unwrap_or("");
    let delimiter = (*b";\t,")
        .into_iter()
        .max_by_key(|d| first.matches(char::from(*d)).count())
        .filter(|d| first.contains(char::from(*d)))
        .unwrap_or(b',');
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());
    let mut grid = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|e| format!("CSV illisible : {e}"))?;
        grid.push(record.iter().map(str::to_owned).collect());
        if grid.len() > MAX_ROWS {
            break;
        }
    }
    Ok(Table::from_grid(grid, header))
}

/// An array of objects (each a row, their keys the columns, in the order first seen), or an
/// object whose first array value is one.
fn json_table(text: String) -> Result<Table, String> {
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("JSON illisible : {e}"))?;
    let items = match &value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(map) => map
            .values()
            .find_map(|v| v.as_array())
            .ok_or("JSON : ni tableau ni objet qui en contient un")?,
        _ => return Err("JSON : ni tableau ni objet qui en contient un".into()),
    };
    let mut columns: Vec<String> = Vec::new();
    for item in items.iter().take(MAX_ROWS) {
        if let Some(map) = item.as_object() {
            for key in map.keys() {
                if !columns.contains(key) && columns.len() < MAX_COLUMNS {
                    columns.push(key.clone());
                }
            }
        }
    }
    if columns.is_empty() {
        // An array of plain values: one column.
        columns.push("1".into());
    }
    let cell = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    };
    let rows = items
        .iter()
        .take(MAX_ROWS)
        .map(|item| match item.as_object() {
            Some(map) => columns
                .iter()
                .map(|c| map.get(c).map(cell).unwrap_or_default())
                .collect(),
            None => vec![cell(item)],
        })
        .collect();
    Ok(Table { columns, rows })
}

fn spreadsheet_table(bytes: &[u8], options: &Options<'_>) -> Result<Table, String> {
    use calamine::{Data, Reader};
    let mut book = calamine::open_workbook_auto_from_rs(Cursor::new(bytes.to_vec()))
        .map_err(|e| format!("classeur illisible : {e}"))?;
    let names = book.sheet_names();
    let sheet = if options.sheet.trim().is_empty() {
        names.first().cloned().ok_or("classeur sans feuille")?
    } else {
        names
            .iter()
            .find(|n| n.eq_ignore_ascii_case(options.sheet.trim()))
            .cloned()
            .ok_or_else(|| format!("pas de feuille « {} »", options.sheet.trim()))?
    };
    let range = book
        .worksheet_range(&sheet)
        .map_err(|e| format!("feuille « {sheet} » illisible : {e}"))?;
    let cell = |d: &Data| match d {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        Data::Float(f) => f.to_string(),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        other => other.to_string(),
    };
    let grid = range
        .rows()
        .take(MAX_ROWS + 1)
        .map(|r| r.iter().map(cell).collect())
        .collect();
    Ok(Table::from_grid(grid, options.header))
}

/// The elements at `path` (`rss/channel/item`, from the root; empty: the root's children):
/// each a row; their attributes and their children's text the columns.
fn xml_table(text: String, path: &str) -> Result<Table, String> {
    use quick_xml::events::Event;
    let wanted: Vec<&str> = path
        .split('/')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let mut reader = quick_xml::Reader::from_str(&text);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<String> = Vec::new();
    let mut columns: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<(String, String)>> = Vec::new();
    // Depth of the row elements: the path's length, or 2 (the root's children).
    let depth = if wanted.is_empty() { 2 } else { wanted.len() };
    let matches = |stack: &[String]| {
        stack.len() == depth
            && (wanted.is_empty()
                || stack
                    .iter()
                    .zip(&wanted)
                    .all(|(a, b)| local(a).eq_ignore_ascii_case(local(b))))
    };
    let mut current: Option<Vec<(String, String)>> = None;
    let mut text_of_child = String::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("XML illisible : {e}"))?;
        match event {
            Event::Start(e) => {
                let name = e.name().as_ref().to_owned();
                stack.push(name);
                if matches(&stack) {
                    let mut row = Vec::new();
                    for a in e.attributes().flatten() {
                        let key = a.key.as_ref().to_owned();
                        let value = a
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .map(|v| v.into_owned())
                            .unwrap_or_default();
                        row.push((key, value));
                    }
                    current = Some(row);
                }
                text_of_child.clear();
            }
            Event::Empty(e) => {
                if current.is_some() && stack.len() == depth {
                    let name = e.name().as_ref().to_owned();
                    if let Some(row) = &mut current {
                        row.push((local(&name).to_owned(), String::new()));
                    }
                }
            }
            Event::Text(t) => {
                text_of_child.push_str(&t.xml_content(quick_xml::XmlVersion::Implicit1_0));
            }
            Event::CData(t) => {
                let t: &str = t.as_ref();
                text_of_child.push_str(t);
            }
            Event::GeneralRef(r) => {
                // `&amp;`, `&#233;` and the like between text pieces.
                let name: &str = &r;
                text_of_child.push_str(&entity(name));
            }
            Event::End(_) => {
                if stack.len() == depth + 1
                    && let (Some(row), Some(name)) = (&mut current, stack.last())
                {
                    row.push((local(name).to_owned(), text_of_child.trim().to_owned()));
                }
                if matches(&stack)
                    && let Some(row) = current.take()
                {
                    for (k, _) in &row {
                        if !columns.contains(k) && columns.len() < MAX_COLUMNS {
                            columns.push(k.clone());
                        }
                    }
                    rows.push(row);
                    if rows.len() >= MAX_ROWS {
                        break;
                    }
                }
                stack.pop();
                text_of_child.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let rows = rows
        .into_iter()
        .map(|row| {
            columns
                .iter()
                .map(|c| {
                    row.iter()
                        .find(|(k, _)| k == c)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect();
    Ok(Table { columns, rows })
}

/// The text of an entity reference (`amp` → `&`, `#233` → `é`, `#x2014` → `—`).
fn entity(name: &str) -> String {
    let code = name
        .strip_prefix("#x")
        .or_else(|| name.strip_prefix("#X"))
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()));
    if let Some(c) = code.and_then(char::from_u32) {
        return c.to_string();
    }
    match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        _ => "",
    }
    .to_owned()
}

/// A name without its namespace prefix (`media:title` → `title`).
fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, l)| l)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn opts(header: bool) -> Options<'static> {
        Options {
            header,
            ..Options::default()
        }
    }

    #[test]
    fn csv_from_spreadsheets() {
        let t = parse(
            "\u{feff}Nom;Poste;Numéro\nZoë Martin;Gardienne;1\n\nKévin Moreau;\"Ailier; gauche\";7\n"
                .as_bytes(),
            DataFormat::Auto,
            "joueurs.csv",
            &opts(true),
        )
        .unwrap();
        assert_eq!(t.columns, ["Nom", "Poste", "Numéro"]);
        assert_eq!(t.rows.len(), 2, "the empty line is no row");
        assert_eq!(t.cell(1, "poste"), Some("Ailier; gauche"));
        assert_eq!(t.cell(0, "3"), Some("1"), "by number");
        assert_eq!(t.cell(2, "Nom"), None);
        let bare = parse(b"a,b\nc,d\n", DataFormat::Csv, "", &opts(false)).unwrap();
        assert_eq!(bare.columns, ["1", "2"]);
        assert_eq!(bare.rows.len(), 2);
    }

    #[test]
    fn json_text_and_xml() {
        let json =
            r#"{"joueurs": [{"nom": "Zoë", "numero": 1}, {"nom": "Lina", "titulaire": true}]}"#;
        let t = parse(
            json.as_bytes(),
            DataFormat::Auto,
            "https://x/api",
            &opts(true),
        )
        .unwrap();
        assert_eq!(t.columns, ["nom", "numero", "titulaire"]);
        assert_eq!(t.cell(0, "numero"), Some("1"));
        assert_eq!(t.cell(1, "titulaire"), Some("true"));
        assert_eq!(t.cell(1, "numero"), Some(""));
        let text = parse(
            "Première\nDeuxième\n".as_bytes(),
            DataFormat::Text,
            "",
            &opts(false),
        )
        .unwrap();
        assert_eq!(text.cell(1, "1"), Some("Deuxième"));
        let rss = r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel><title>Club</title>
  <item><title>Victoire 31 &amp; 28</title><link>https://club/1</link><media:thumbnail url="a.jpg"/></item>
  <item guid="2"><title><![CDATA[Match <b>samedi</b>]]></title></item>
</channel></rss>"#;
        let opts_rss = Options {
            path: "rss/channel/item",
            ..opts(true)
        };
        let t = parse(rss.as_bytes(), DataFormat::Auto, "fil.rss", &opts_rss).unwrap();
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.cell(0, "title"), Some("Victoire 31 & 28"));
        assert_eq!(t.cell(1, "title"), Some("Match <b>samedi</b>"));
        assert_eq!(t.cell(1, "guid"), Some("2"));
        assert_eq!(t.cell(0, "link"), Some("https://club/1"));
        assert!(parse(b"{not json", DataFormat::Json, "", &opts(true)).is_err());
    }

    #[test]
    fn formats_are_guessed() {
        let guess = |name: &str, bytes: &[u8]| resolve_format(DataFormat::Auto, name, bytes);
        assert_eq!(guess("a.XLSX", b""), DataFormat::Spreadsheet);
        assert_eq!(guess("https://x/feed.rss?x=1", b""), DataFormat::Xml);
        assert_eq!(
            guess("https://docs.google.com/x/export?format=csv", b""),
            DataFormat::Csv
        );
        assert_eq!(guess("data", b"PK\x03\x04..."), DataFormat::Spreadsheet);
        assert_eq!(guess("data", b"  [1,2]"), DataFormat::Json);
        assert_eq!(guess("data", b"<feed/>"), DataFormat::Xml);
        assert_eq!(guess("data", b"a,b"), DataFormat::Csv);
    }
}
