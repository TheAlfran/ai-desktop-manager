//! Download history that outlives the files.
//!
//! Three sources are merged, keyed by the path the file was saved to:
//!   1. the browsers' own download records (Chrome, Edge, Brave, Vivaldi, Opera, Firefox),
//!   2. files currently in the Downloads folder (covers apps that aren't browsers),
//!   3. our own log in %LOCALAPPDATA%\AI Desktop Manager\downloads.json, so an entry stays
//!      listed after the file is moved or deleted, or the browser history is cleared.
//!
//! Each entry is then located: still there, moved (found elsewhere by name and size),
//! in the Recycle Bin, or deleted. Everything is read-only apart from writing our log;
//! browser databases are copied to a temp file first so an open browser is never touched.
//! Nothing here leaves the computer.

use crate::history::{collect_files, date_of, kind_of, Entry};
use crate::tools::human_size;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_ROWS: usize = 500;
const LOG_LIMIT: usize = 2000;
const BROWSER_LIMIT: usize = 2000;
const SEARCH_DEPTH: usize = 6;
const SEARCH_FILE_CAP: usize = 300_000;

/// Seconds between 1601-01-01 (Windows/Chrome epoch) and 1970-01-01.
const WIN_EPOCH_OFFSET: i64 = 11_644_473_600;

#[derive(Clone, Debug)]
struct Record {
    path: PathBuf,
    size: u64,
    when: i64,      // unix seconds
    source: String, // browser name, "" when unknown
    host: String,   // site it came from, "" when unknown
}

enum Where {
    Here,
    Moved(PathBuf),
    Recycled,
    Gone,
}

/// Rows for the Downloads tab, newest first.
pub fn history() -> Vec<Entry> {
    let mut by_path: HashMap<String, Record> = HashMap::new();
    let log = log_file();
    for r in log.as_deref().map(load_log).unwrap_or_default() {
        merge(&mut by_path, r);
    }
    for r in browser_records() {
        merge(&mut by_path, r);
    }
    for r in folder_records() {
        merge(&mut by_path, r);
    }

    let mut recs: Vec<Record> = by_path.into_values().collect();
    recs.sort_by(|a, b| b.when.cmp(&a.when));
    recs.truncate(LOG_LIMIT);
    if let Some(p) = &log {
        save_log(p, &recs);
    }
    recs.truncate(MAX_ROWS);

    let found = locate(&recs);
    recs.into_iter()
        .zip(found)
        .map(|(r, w)| {
            let (status, location) = match w {
                Where::Here => ("", r.path.display().to_string()),
                Where::Moved(p) => ("moved", p.display().to_string()),
                Where::Recycled => ("recycled", crate::history::RECYCLE_BIN.to_string()),
                Where::Gone => ("deleted", String::new()),
            };
            let source = match (r.source.is_empty(), r.host.is_empty()) {
                (false, false) => format!("{} · {}", r.source, r.host),
                (false, true) => r.source.clone(),
                (true, false) => r.host.clone(),
                (true, true) => String::new(),
            };
            Entry {
                name: r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                kind: kind_of(&r.path).into(),
                detail: if r.size > 0 { human_size(r.size) } else { String::new() },
                date: date_of(unix_to_time(r.when)),
                path: r.path.display().to_string(),
                status: status.into(),
                source,
                location,
            }
        })
        .collect()
}

fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

/// Keeps one record per path. Browser details (source, site, download time) win over the
/// folder scan's file time; the larger known size wins.
fn merge(map: &mut HashMap<String, Record>, r: Record) {
    match map.get_mut(&key(&r.path)) {
        None => {
            map.insert(key(&r.path), r);
        }
        Some(old) => {
            if old.source.is_empty() && !r.source.is_empty() {
                old.source = r.source;
                old.when = r.when;
            }
            if old.host.is_empty() {
                old.host = r.host;
            }
            old.size = old.size.max(r.size);
        }
    }
}

// ---- our own log ---------------------------------------------------------

fn log_file() -> Option<PathBuf> {
    let dir = dirs::data_local_dir()?.join("AI Desktop Manager");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("downloads.json"))
}

fn load_log(path: &Path) -> Vec<Record> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|it| {
            let p = it["path"].as_str().filter(|p| !p.is_empty())?;
            Some(Record {
                path: PathBuf::from(p),
                size: it["size"].as_u64().unwrap_or(0),
                when: it["when"].as_i64().unwrap_or(0),
                source: it["source"].as_str().unwrap_or("").into(),
                host: it["host"].as_str().unwrap_or("").into(),
            })
        })
        .collect()
}

fn save_log(path: &Path, recs: &[Record]) {
    let items: Vec<serde_json::Value> = recs
        .iter()
        .map(|r| {
            serde_json::json!({
                "path": r.path.display().to_string(),
                "size": r.size,
                "when": r.when,
                "source": r.source,
                "host": r.host,
            })
        })
        .collect();
    // Write then rename, so a crash mid-write can't wipe the log.
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::Value::Array(items).to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

// ---- Downloads folder ----------------------------------------------------

fn folder_records() -> Vec<Record> {
    let Some(root) = dirs::download_dir() else { return Vec::new() };
    let mut files = Vec::new();
    collect_files(&root, 0, &mut files);
    files
        .into_iter()
        .map(|(t, size, path)| Record { path, size, when: time_to_unix(t), source: String::new(), host: String::new() })
        .collect()
}

// ---- browsers ------------------------------------------------------------

fn browser_records() -> Vec<Record> {
    let mut out = Vec::new();
    let local = dirs::data_local_dir();
    let roaming = dirs::data_dir();
    let chromium: [(&str, Option<PathBuf>); 6] = [
        ("Chrome", local.as_ref().map(|d| d.join(r"Google\Chrome\User Data"))),
        ("Edge", local.as_ref().map(|d| d.join(r"Microsoft\Edge\User Data"))),
        ("Brave", local.as_ref().map(|d| d.join(r"BraveSoftware\Brave-Browser\User Data"))),
        ("Vivaldi", local.as_ref().map(|d| d.join(r"Vivaldi\User Data"))),
        ("Opera", roaming.as_ref().map(|d| d.join(r"Opera Software\Opera Stable"))),
        ("Opera GX", roaming.as_ref().map(|d| d.join(r"Opera Software\Opera GX Stable"))),
    ];
    for (name, root) in chromium {
        let Some(root) = root else { continue };
        for db in profile_files(&root, "History") {
            out.extend(read_chromium(&db, name));
        }
    }
    if let Some(r) = &roaming {
        for db in profile_files(&r.join(r"Mozilla\Firefox\Profiles"), "places.sqlite") {
            out.extend(read_firefox(&db));
        }
    }
    out
}

/// `root\file` and `root\<profile>\file` for every profile folder that has one.
fn profile_files(root: &Path, file: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if root.join(file).is_file() {
        out.push(root.join(file));
    }
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let p = e.path().join(file);
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) && p.is_file() {
                out.push(p);
            }
        }
    }
    out
}

/// A private copy of a browser database (plus its -wal file), removed again on drop.
struct DbCopy {
    conn: Option<rusqlite::Connection>,
    files: Vec<PathBuf>,
}

impl DbCopy {
    fn open(src: &Path) -> Option<DbCopy> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::temp_dir()
            .join(format!("adm-dl-{}-{}.sqlite", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let mut copy = DbCopy { conn: None, files: vec![base.clone()] };
        std::fs::copy(src, &base).ok()?;
        for suffix in ["-wal", "-journal"] {
            let from = PathBuf::from(format!("{}{suffix}", src.display()));
            let to = PathBuf::from(format!("{}{suffix}", base.display()));
            if from.is_file() && std::fs::copy(&from, &to).is_ok() {
                copy.files.push(to);
            }
        }
        copy.files.push(PathBuf::from(format!("{}-shm", base.display())));
        copy.conn = Some(rusqlite::Connection::open(&base).ok()?);
        Some(copy)
    }
}

impl Drop for DbCopy {
    fn drop(&mut self) {
        drop(self.conn.take()); // close before deleting the files
        for f in &self.files {
            let _ = std::fs::remove_file(f);
        }
    }
}

fn read_chromium(db: &Path, browser: &str) -> Vec<Record> {
    let Some(copy) = DbCopy::open(db) else { return Vec::new() };
    let conn = copy.conn.as_ref().unwrap();
    // state 1 = finished. The first URL of the redirect chain is the link that was clicked.
    let sql = format!(
        "SELECT d.target_path, d.start_time, d.total_bytes,
                COALESCE((SELECT c.url FROM downloads_url_chains c WHERE c.id = d.id ORDER BY c.chain_index LIMIT 1), d.tab_url, '')
         FROM downloads d
         WHERE d.state = 1 AND d.target_path <> ''
         ORDER BY d.start_time DESC LIMIT {BROWSER_LIMIT}"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else { return Vec::new() };
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1).unwrap_or(0),
            r.get::<_, i64>(2).unwrap_or(0),
            r.get::<_, String>(3).unwrap_or_default(),
        ))
    });
    let Ok(rows) = rows else { return Vec::new() };
    rows.flatten()
        .map(|(path, start, total, url)| Record {
            path: PathBuf::from(path),
            size: total.max(0) as u64,
            when: if start > 0 { start / 1_000_000 - WIN_EPOCH_OFFSET } else { 0 },
            source: browser.into(),
            host: host_of(&url),
        })
        .collect()
}

fn read_firefox(db: &Path) -> Vec<Record> {
    let Some(copy) = DbCopy::open(db) else { return Vec::new() };
    let conn = copy.conn.as_ref().unwrap();
    let sql = format!(
        "SELECT p.url, d.content, d.dateAdded, m.content
         FROM moz_annos d
         JOIN moz_anno_attributes a ON a.id = d.anno_attribute_id AND a.name = 'downloads/destinationFileURI'
         JOIN moz_places p ON p.id = d.place_id
         LEFT JOIN moz_annos m ON m.place_id = d.place_id
              AND m.anno_attribute_id = (SELECT id FROM moz_anno_attributes WHERE name = 'downloads/metaData')
         ORDER BY d.dateAdded DESC LIMIT {BROWSER_LIMIT}"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else { return Vec::new() };
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0).unwrap_or_default(),
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2).unwrap_or(0),
            r.get::<_, Option<String>>(3).unwrap_or(None),
        ))
    });
    let Ok(rows) = rows else { return Vec::new() };
    rows.flatten()
        .filter_map(|(url, dest, added, meta)| {
            let meta: serde_json::Value = meta.and_then(|m| serde_json::from_str(&m).ok()).unwrap_or_default();
            if meta["state"].as_i64().is_some_and(|s| s != 1) {
                return None; // cancelled or failed
            }
            Some(Record {
                path: file_uri_to_path(&dest)?,
                size: meta["fileSize"].as_u64().unwrap_or(0),
                when: added / 1_000_000,
                source: "Firefox".into(),
                host: host_of(&url),
            })
        })
        .collect()
}

/// `file:///C:/Users/me/Downloads/a%20b.zip` -> `C:\Users\me\Downloads\a b.zip`
fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file:///")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(b) = rest.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8_lossy(&out).replace('/', "\\");
    Some(PathBuf::from(s))
}

/// `https://www.example.com:8080/a/b` -> `example.com`
fn host_of(url: &str) -> String {
    let url = url.strip_prefix("blob:").unwrap_or(url);
    let Some((scheme, rest)) = url.split_once("://") else { return String::new() };
    if !scheme.starts_with("http") && scheme != "ftp" {
        return String::new();
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    host.strip_prefix("www.").unwrap_or(host).to_lowercase()
}

// ---- where is it now? ----------------------------------------------------

fn locate(recs: &[Record]) -> Vec<Where> {
    let mut out: Vec<Where> = recs.iter().map(|r| if r.path.is_file() { Where::Here } else { Where::Gone }).collect();
    if out.iter().all(|w| matches!(w, Where::Here)) {
        return out;
    }

    // Recycle Bin: matched by original full path.
    let recycled: HashSet<String> = trash::os_limited::list()
        .map(|items| items.iter().map(|it| key(&it.original_parent.join(&it.name))).collect())
        .unwrap_or_default();
    for (w, r) in out.iter_mut().zip(recs) {
        if matches!(w, Where::Gone) && recycled.contains(&key(&r.path)) {
            *w = Where::Recycled;
        }
    }

    // Moved: look for the same name (and size, when known) in the user's main folders.
    let wanted: HashSet<String> = recs
        .iter()
        .zip(&out)
        .filter(|(_, w)| matches!(w, Where::Gone))
        .filter_map(|(r, _)| r.path.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .collect();
    if wanted.is_empty() {
        return out;
    }
    let found = search(&wanted);
    for (w, r) in out.iter_mut().zip(recs) {
        if !matches!(w, Where::Gone) {
            continue;
        }
        let Some(name) = r.path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { continue };
        let Some(cands) = found.get(&name) else { continue };
        let hit = cands.iter().find(|(_, size)| r.size == 0 || *size == r.size);
        if let Some((p, _)) = hit {
            *w = Where::Moved(p.clone());
        }
    }
    out
}

/// Finds files with the wanted (lower-case) names under the user's main folders.
fn search(wanted: &HashSet<String>) -> HashMap<String, Vec<(PathBuf, u64)>> {
    let mut roots: Vec<PathBuf> = [
        dirs::download_dir(),
        dirs::desktop_dir(),
        dirs::document_dir(),
        dirs::picture_dir(),
        dirs::video_dir(),
        dirs::audio_dir(),
        dirs::home_dir().map(|h| h.join("OneDrive")),
    ]
    .into_iter()
    .flatten()
    .filter(|p| p.is_dir())
    .collect();
    roots.sort();
    roots.dedup();
    // Skip a root that sits inside another one (e.g. Documents inside OneDrive).
    let roots: Vec<PathBuf> =
        roots.iter().filter(|r| !roots.iter().any(|o| o != *r && r.starts_with(o))).cloned().collect();

    let mut found: HashMap<String, Vec<(PathBuf, u64)>> = HashMap::new();
    let mut seen = 0usize;
    for root in roots {
        walk(&root, 0, wanted, &mut found, &mut seen);
    }
    found
}

fn walk(
    dir: &Path,
    depth: usize,
    wanted: &HashSet<String>,
    found: &mut HashMap<String, Vec<(PathBuf, u64)>>,
    seen: &mut usize,
) {
    if *seen >= SEARCH_FILE_CAP {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        *seen += 1;
        let Ok(ft) = e.file_type() else { continue }; // does not follow links/junctions
        let name = e.file_name().to_string_lossy().to_lowercase();
        if ft.is_dir() {
            if depth < SEARCH_DEPTH
                && !name.starts_with('.')
                && !matches!(name.as_str(), "node_modules" | "$recycle.bin" | "appdata" | "target")
            {
                walk(&e.path(), depth + 1, wanted, found, seen);
            }
        } else if ft.is_file() && wanted.contains(&name) {
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            found.entry(name).or_default().push((e.path(), size));
        }
    }
}

// ---- time helpers --------------------------------------------------------

fn time_to_unix(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn unix_to_time(secs: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs.max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(host_of("https://www.github.com/x/y?z"), "github.com");
        assert_eq!(host_of("http://user@cdn.example.com:8080/a"), "cdn.example.com");
        assert_eq!(host_of("blob:https://web.whatsapp.com/1234"), "web.whatsapp.com");
        assert_eq!(host_of("data:text/plain,hi"), "");
    }

    #[test]
    fn file_uris() {
        assert_eq!(
            file_uri_to_path("file:///C:/Users/me/Downloads/a%20b%C3%A9.zip").unwrap(),
            PathBuf::from(r"C:\Users\me\Downloads\a bé.zip")
        );
        assert!(file_uri_to_path("https://x").is_none());
    }

    /// Reads this PC's real history and prints counts only. `cargo test summary -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn summary() {
        let t = std::time::Instant::now();
        let rows = history();
        let mut by: HashMap<String, usize> = HashMap::new();
        for r in &rows {
            let src = r.source.split(" · ").next().unwrap_or("").to_string();
            *by.entry(format!("status={:<9} source={}", if r.status.is_empty() { "here" } else { &r.status }, if src.is_empty() { "folder" } else { &src })).or_default() += 1;
        }
        let mut lines: Vec<_> = by.into_iter().collect();
        lines.sort();
        for (k, n) in lines {
            println!("{k}: {n}");
        }
        println!("{} rows in {:?}", rows.len(), t.elapsed());
    }

    #[test]
    fn merge_prefers_browser_details() {
        let mut m = HashMap::new();
        let p = PathBuf::from(r"C:\Users\me\Downloads\setup.exe");
        merge(&mut m, Record { path: p.clone(), size: 10, when: 5, source: "".into(), host: "".into() });
        merge(&mut m, Record { path: PathBuf::from(r"c:\users\me\downloads\SETUP.exe"), size: 0, when: 3, source: "Edge".into(), host: "x.com".into() });
        assert_eq!(m.len(), 1);
        let r = m.values().next().unwrap();
        assert_eq!((r.size, r.when, r.source.as_str(), r.host.as_str()), (10, 3, "Edge", "x.com"));
    }
}
