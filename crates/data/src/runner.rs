//! The `vma-data` thread (ADR 0021 § 6): follows the titles bound to a source in the state,
//! reads each source (a file when it changes, checked every second; an address every *n*
//! seconds), sends the values of the row shown when they change (`SetTitleFields` from
//! [`Source::Data`]), the next row when it advances by itself (`StepDataRow`), and what it
//! read (rows, columns, or why it could not) to `vma-control`. A source that cannot be read
//! keeps its last values. Never waits anywhere but here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use vma_core::InputId;
use vma_engine::{
    Command, CommandSender, DataFormat, DataLocation, DataStatus, SendError, Source, State,
    StateReader, TitleSource,
};

use crate::fetch;
use crate::table::{Options, Table, parse};

/// How often the state is looked at.
const PERIOD: Duration = Duration::from_millis(200);
/// How often a file's date is checked.
const FILE_CHECK: Duration = Duration::from_secs(1);

/// What a tick asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// A command for `vma-control`, from [`Source::Data`].
    Command(Command),
    /// What was read of a title's source.
    Status(InputId, DataStatus),
}

/// The same source for every title that reads it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SourceKey {
    location: DataLocation,
    format: DataFormat,
    sheet: String,
    path: String,
    header: bool,
}

impl SourceKey {
    fn of(s: &TitleSource) -> Self {
        Self {
            location: s.location.clone(),
            format: s.format,
            sheet: s.sheet.clone(),
            path: s.path.clone(),
            header: s.header,
        }
    }
}

#[derive(Debug)]
struct Entry {
    table: Option<Arc<Table>>,
    error: Option<String>,
    /// When to read it again (an address), or check its date (a file).
    next: Instant,
    modified: Option<SystemTime>,
    used: bool,
}

/// A title's source, row and bindings (field, column).
type Bound = (SourceKey, usize, Vec<(String, String)>);

#[derive(Debug, Default)]
struct TitleRun {
    /// What it was last sent, and for which binding (sent again when either changes).
    sent: HashMap<String, String>,
    bound: Option<Bound>,
    reported: Option<DataStatus>,
    next_step: Option<Instant>,
}

/// The data sources' state between ticks.
pub struct Runner {
    agent: ureq::Agent,
    sources: HashMap<SourceKey, Entry>,
    titles: HashMap<InputId, TitleRun>,
}

impl std::fmt::Debug for Runner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runner")
            .field("sources", &self.sources.len())
            .field("titles", &self.titles.len())
            .finish_non_exhaustive()
    }
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    pub fn new() -> Self {
        Self {
            agent: fetch::agent(),
            sources: HashMap::new(),
            titles: HashMap::new(),
        }
    }

    /// Reads what is due at `now` and says what to send.
    pub fn tick(&mut self, state: &State, now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        for entry in self.sources.values_mut() {
            entry.used = false;
        }
        let mut live = Vec::new();
        for input in &state.inputs {
            let Some(source) = input.title.as_ref().and_then(|t| t.source.as_ref()) else {
                continue;
            };
            live.push(input.id);
            let key = SourceKey::of(source);
            let entry = self.sources.entry(key.clone()).or_insert_with(|| Entry {
                table: None,
                error: None,
                next: now,
                modified: None,
                used: true,
            });
            entry.used = true;
            if now >= entry.next {
                refresh(entry, &key, source, &self.agent, now);
            }
            let run = self.titles.entry(input.id).or_default();
            let status = DataStatus {
                rows: entry.table.as_ref().map_or(0, |t| t.rows.len()),
                columns: entry
                    .table
                    .as_ref()
                    .map(|t| t.columns.clone())
                    .unwrap_or_default(),
                error: entry.error.clone(),
            };
            if run.reported.as_ref() != Some(&status) {
                out.push(Output::Status(input.id, status.clone()));
                run.reported = Some(status);
            }
            let Some(table) = entry.table.clone() else {
                continue;
            };
            // The values of the row shown, those that changed.
            let bindings: Vec<(String, String)> = source
                .bindings
                .iter()
                .map(|(f, c)| (f.clone(), c.clone()))
                .collect();
            let bound = (key, source.row, bindings);
            if run.bound.as_ref() != Some(&bound) {
                run.sent.clear();
            }
            let mut fields = Vec::new();
            for (field, column) in &bound.2 {
                if let Some(value) = table.cell(source.row, column)
                    && run.sent.get(field).map(String::as_str) != Some(value)
                {
                    fields.push((field.clone(), value.to_owned()));
                }
            }
            run.bound = Some(bound);
            if !fields.is_empty() {
                for (f, v) in &fields {
                    run.sent.insert(f.clone(), v.clone());
                }
                out.push(Output::Command(Command::SetTitleFields {
                    input: input.id,
                    fields,
                }));
            }
            // Its own advance, once there are rows to go through.
            if source.auto_secs > 0 && table.rows.len() > 1 {
                let every = Duration::from_secs(u64::from(source.auto_secs));
                let due = *run.next_step.get_or_insert(now + every);
                if now >= due {
                    out.push(Output::Command(Command::StepDataRow {
                        input: input.id,
                        forward: true,
                    }));
                    run.next_step = Some(now + every);
                }
            } else {
                run.next_step = None;
            }
        }
        self.sources.retain(|_, e| e.used);
        self.titles.retain(|id, _| live.contains(id));
        out
    }
}

/// Reads `entry`'s source again if it is due: an address always, a file when its date
/// changed (or it could not be read).
fn refresh(
    entry: &mut Entry,
    key: &SourceKey,
    source: &TitleSource,
    agent: &ureq::Agent,
    now: Instant,
) {
    let name = match &key.location {
        DataLocation::File(path) => {
            entry.next = now + FILE_CHECK;
            let modified = fetch::modified(path);
            if entry.table.is_some() && entry.error.is_none() && modified == entry.modified {
                return;
            }
            entry.modified = modified;
            path.display().to_string()
        }
        DataLocation::Url(url) => {
            entry.next = now + Duration::from_secs(u64::from(source.refresh_secs.max(2)));
            url.clone()
        }
    };
    let options = Options {
        sheet: &key.sheet,
        path: &key.path,
        header: key.header,
    };
    let read = fetch::read(&key.location, agent)
        .and_then(|bytes| parse(&bytes, key.format, &name, &options));
    match read {
        Ok(table) => {
            entry.table = Some(Arc::new(table));
            entry.error = None;
        }
        // The last values kept.
        Err(e) => entry.error = Some(format!("source illisible : {e}")),
    }
}

/// The running `vma-data` thread; stops when dropped (or when the engine stops).
#[derive(Debug)]
pub struct DataThread {
    stop: Arc<AtomicBool>,
}

impl Drop for DataThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Starts `vma-data`: `report` tells `vma-control` what was read (an `IoEvent`).
pub fn spawn(
    state: StateReader,
    commands: CommandSender,
    report: impl Fn(InputId, DataStatus) + Send + 'static,
) -> std::io::Result<DataThread> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("vma-data".into())
        .spawn(move || {
            let mut runner = Runner::new();
            while !flag.load(Ordering::Acquire) {
                let state = state.load();
                for output in runner.tick(&state, Instant::now()) {
                    match output {
                        Output::Status(input, status) => report(input, status),
                        Output::Command(command) => {
                            if let Err(SendError::Stopped) = commands.send(Source::Data, command) {
                                return;
                            }
                        }
                    }
                }
                std::thread::sleep(PERIOD);
            }
        })?;
    Ok(DataThread { stop })
}

/// A file source's path, for the project (relative paths) — the location as given.
pub fn file_of(source: &TitleSource) -> Option<&PathBuf> {
    match &source.location {
        DataLocation::File(path) => Some(path),
        DataLocation::Url(_) => None,
    }
}
