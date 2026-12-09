//! One-click shortcuts the user sets up on the Shortcuts page: a folder, a file, an app or a web link.
//!
//! These are launched only when the user clicks one, so unlike Claude's `open_path` tool they need
//! no approval dialog. Stored in `%LOCALAPPDATA%\AI Desktop Manager\shortcuts.json`.

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub struct Shortcut {
    pub id: String,
    pub name: String,
    /// A folder, file, app (.exe, .lnk) or http(s) link. With `args`, a program: an absolute
    /// path or a name found on PATH, like `wsl.exe`.
    pub target: String,
    /// Command-line arguments for a program, e.g. `-d Ubuntu-22.04 --cd ~/frappe-bench`.
    /// Empty for everything else.
    pub args: String,
    /// Saved cell on the page's (invisible) grid: (column, row). None = first free cell.
    pub pos: Option<(u32, u32)>,
}

const MAX_NAME: usize = 60;

/// The Shortcuts page is a fixed 5 x 5 grid; keep in step with `cols` in ui/app.slint.
pub const GRID_COLS: u32 = 5;

fn file() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .ok_or_else(|| anyhow!("no local app data folder"))?
        .join("AI Desktop Manager")
        .join("shortcuts.json"))
}

fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("s{nanos:x}")
}

/// The saved list, or None when the file isn't there or isn't a valid list.
fn read_saved(path: &Path) -> Option<Vec<Value>> {
    let raw = std::fs::read_to_string(path).ok()?;
    // Editors like Notepad and PowerShell add a byte-order mark that JSON parsers reject.
    match serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
        Ok(Value::Array(items)) => Some(items),
        _ => None,
    }
}

/// All shortcuts, in the user's order. A new user has none: the page starts empty, and the
/// file is only created when they add their first one (see `save`).
pub fn list() -> Vec<Shortcut> {
    let Some(items) = file().ok().and_then(|p| read_saved(&p)) else { return Vec::new() };
    items
        .iter()
        .filter_map(|v| {
            Some(Shortcut {
                id: v["id"].as_str()?.to_string(),
                name: v["name"].as_str()?.to_string(),
                target: v["target"].as_str()?.to_string(),
                args: v["args"].as_str().unwrap_or_default().to_string(),
                pos: match (v["col"].as_u64(), v["row"].as_u64()) {
                    (Some(c), Some(r)) => Some((c as u32, r as u32)),
                    _ => None,
                },
            })
        })
        .collect()
}

fn save(items: &[Shortcut]) -> Result<()> {
    let path = file()?;
    // First save for a new user: make the folder.
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A file that's there but unreadable (a bad hand edit) showed as an empty page; keep a copy
    // before writing over it, so those shortcuts can still be recovered.
    if path.exists() && read_saved(&path).is_none() {
        let _ = std::fs::copy(&path, path.with_file_name("shortcuts.broken.json"));
    }
    let values: Vec<Value> = items
        .iter()
        .map(|s| {
            let mut v = json!({ "id": s.id, "name": s.name, "target": s.target });
            if !s.args.is_empty() {
                v["args"] = json!(s.args);
            }
            if let Some((c, r)) = s.pos {
                v["col"] = json!(c);
                v["row"] = json!(r);
            }
            v
        })
        .collect();
    std::fs::write(path, serde_json::to_vec_pretty(&values)?)?;
    Ok(())
}

/// The app ID of a Microsoft Store app target, `shell:AppsFolder\<family>!<app>` (e.g.
/// `shell:AppsFolder\SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify`): how the Start Menu itself
/// starts Store apps, which have no .lnk or .exe of their own to point at.
pub fn store_app_id(target: &str) -> Option<&str> {
    const PREFIX: &str = "shell:appsfolder\\";
    let head = target.get(..PREFIX.len())?;
    if !head.eq_ignore_ascii_case(PREFIX) {
        return None;
    }
    let id = &target[PREFIX.len()..];
    let (family, app) = id.split_once('!')?;
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    (ok(family) && ok(app)).then_some(id)
}

fn is_link(target: &str) -> bool {
    let t = target.to_ascii_lowercase();
    t.starts_with("http://") || t.starts_with("https://")
}

fn has_ext(target: &str, ext: &str) -> bool {
    Path::new(target).extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// A `key=value` line from a `.url` internet shortcut (e.g. `URL`, `IconFile`), if the target is one.
fn url_field(target: &str, key: &str) -> Option<String> {
    if !has_ext(target, "url") {
        return None;
    }
    let text = std::fs::read_to_string(target).ok()?;
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim().eq_ignore_ascii_case(key) && !v.trim().is_empty()).then(|| v.trim().to_string())
    })
}

/// The program a command shortcut runs: the target itself when it's a path, otherwise the first
/// match on PATH (trying each PATHEXT extension when the name has none), like a terminal would.
pub fn resolve_program(target: &str) -> Option<PathBuf> {
    let p = Path::new(target);
    if p.is_absolute() {
        return is_program_file(p).then(|| p.to_path_buf());
    }
    if target.contains(['\\', '/']) {
        return None; // relative paths depend on a working folder; not allowed
    }
    let exts: Vec<String> = if p.extension().is_some() {
        vec![String::new()]
    } else {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.COM".into()).split(';').map(str::to_string).collect()
    };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter().map(|e| dir.join(format!("{target}{e}"))).find(|c| is_program_file(c))
    })
}

/// A file that can be run. Includes Store apps' "app execution aliases" (like wt.exe in
/// WindowsApps): links that Windows can start but `is_file()` can't look through.
fn is_program_file(p: &Path) -> bool {
    p.is_file() || std::fs::symlink_metadata(p).is_ok_and(|m| !m.is_dir())
}

/// True when `program` can take arguments from a shortcut: an .exe or .com, found on disk.
/// (Batch and script files are left out: their arguments go through a shell's own parsing.)
pub fn can_take_args(program: &str) -> bool {
    resolve_program(program).is_some_and(|p| has_ext(&p.to_string_lossy(), "exe") || has_ext(&p.to_string_lossy(), "com"))
}

/// What a saved shortcut's tile shows: "command" for a program with arguments, else `kind`.
pub fn kind_of(target: &str, args: &str) -> &'static str {
    if args.trim().is_empty() { kind(target) } else { "command" }
}

/// What the tile shows: "link" | "folder" | "app" | "game" | "file".
pub fn kind(target: &str) -> &'static str {
    if store_app_id(target).is_some() {
        return "app";
    }
    if is_link(target) {
        return "link";
    }
    let p = Path::new(target);
    if p.is_dir() {
        return "folder";
    }
    // Internet shortcuts: Steam's Start Menu entries are `.url` files pointing at steam://.
    if let Some(url) = url_field(target, "URL") {
        let url = url.to_ascii_lowercase();
        return if url.starts_with("steam://") {
            "game"
        } else if url.starts_with("http://") || url.starts_with("https://") {
            "link"
        } else {
            "app"
        };
    }
    match p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("exe" | "lnk" | "bat" | "cmd" | "msi" | "appref-ms") => "app",
        _ => "file",
    }
}

/// The file to take the tile's icon from. Usually the target itself, but for a `.url` it's the
/// icon file the shortcut names; and when that's missing for a Steam game (Steam doesn't always
/// download it), the small icon Steam keeps in its library cache.
fn icon_source(target: &str) -> String {
    let icon_file = url_field(target, "IconFile");
    if let Some(f) = icon_file.as_deref().filter(|f| Path::new(f).exists()) {
        return f.to_string();
    }
    if let Some(app_id) = steam_app_id(target) {
        let steam = steam_root(target);
        if let Some(jpg) = steam_cached_icon(&steam.join(r"appcache\librarycache").join(&app_id)) {
            return jpg.display().to_string();
        }
    }
    // A bare program name (wsl.exe) takes its icon from the file it runs.
    resolve_program(target).filter(|_| !Path::new(target).exists()).map_or_else(|| target.to_string(), |p| p.display().to_string())
}

/// The game a Steam shortcut (`.url` with `URL=steam://rungameid/<id>`) starts.
pub fn steam_app_id(target: &str) -> Option<String> {
    let url = url_field(target, "URL")?.to_ascii_lowercase();
    let id = url.strip_prefix("steam://rungameid/")?.trim_end_matches('/').to_string();
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit())).then_some(id)
}

/// Steam's own folder: from a Steam shortcut's IconFile (...\Steam\steam\games\x.ico), else the default.
pub fn steam_root(target: &str) -> PathBuf {
    url_field(target, "IconFile")
        .and_then(|f| Path::new(&f).ancestors().nth(3).map(Path::to_path_buf))
        .filter(|p| p.join("steamapps").is_dir())
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)\Steam"))
}

/// Steam names a game's icon in its library cache by a 40-character hash, e.g. `379f…a6e.jpg`.
fn steam_cached_icon(dir: &Path) -> Option<PathBuf> {
    let is_icon = |p: &Path| {
        has_ext(&p.to_string_lossy(), "jpg")
            && p.file_stem().is_some_and(|s| s.len() == 40 && s.to_string_lossy().chars().all(|c| c.is_ascii_hexdigit()))
    };
    let entries: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    entries.iter().find(|p| is_icon(p)).cloned().or_else(|| {
        entries.iter().filter(|p| p.is_dir()).find_map(|d| {
            std::fs::read_dir(d).ok()?.flatten().map(|e| e.path()).find(|p| is_icon(p))
        })
    })
}

// ---- Icons ----------------------------------------------------------------
//
// Apps and files show the icon Windows shows for them (the .exe's own icon, or the program that
// opens the file). It's pulled out with .NET through PowerShell once, cached as a small PNG in
// `%LOCALAPPDATA%\AI Desktop Manager\icons`, and reused. Folders and links have no extracted
// icon: the page draws a built-in default for them.

/// Size of the cached icon images. Tiles show icons at 36 px, so this stays sharp up to 250 % scaling.
const ICON_PX: u32 = 96;

fn icons_dir() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("AI Desktop Manager").join("icons"))
}

/// Where the cached icon for `target` lives, or None for folders, links and missing paths.
/// The name includes the file's modified time, so an updated app gets a fresh icon.
pub fn icon_path(target: &str) -> Option<PathBuf> {
    if kind(target) == "folder" || is_link(target) {
        return None;
    }
    let modified = if store_app_id(target).is_some() {
        0 // a Store app has no file to date; its logo is read from the installed package
    } else {
        // A bare program name like wsl.exe has no file of its own name here: use the one it runs.
        let file = if Path::new(target).exists() { PathBuf::from(target) } else { resolve_program(target)? };
        // symlink_metadata as a fallback: app aliases like wt.exe can't be followed.
        std::fs::metadata(&file)
            .or_else(|_| std::fs::symlink_metadata(&file))
            .ok()?
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default()
    };
    // FNV-1a: a short stable file name without pulling in a hashing crate.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in target.to_lowercase().bytes().chain(modified.to_le_bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    // "-96" = ICON_PX and "v3" = how icons are picked: changing either gives new names, so icons
    // made the old way are never reused.
    Some(icons_dir()?.join(format!("{h:016x}-{ICON_PX}v3.png")))
}

/// The cached icon, if it has been extracted already.
pub fn cached_icon(target: &str) -> Option<PathBuf> {
    icon_path(target).filter(|p| p.exists())
}

/// Extracts the icons that aren't cached yet. Blocking (starts PowerShell), so call it off the
/// UI thread. Returns true if it made any new icon.
pub fn ensure_icons(targets: &[String]) -> bool {
    let missing: Vec<(String, PathBuf)> = targets
        .iter()
        .filter_map(|t| icon_path(t).filter(|p| !p.exists()).map(|p| (t.clone(), p)))
        .collect();
    if missing.is_empty() {
        return false;
    }
    let Some(dir) = icons_dir() else { return false };
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    // One "target<TAB>output" line per icon, so paths never need quoting on the command line.
    let list = dir.join("pending.txt");
    let lines: Vec<String> = missing.iter().map(|(t, p)| format!("{}\t{}", icon_source(t), p.display())).collect();
    if std::fs::write(&list, lines.join("\n")).is_err() {
        return false;
    }
    // Asks the shell's system image list for the 256 px ("jumbo") icon, the one File Explorer uses
    // for its large views. Apps that only ship small icons come back as a little icon in the corner
    // of a 256 px canvas, so those fall back to the 48 px list. Either way the result is scaled to
    // ICON_PX with high-quality resampling. No .lnk arrow overlay is added (no SHGFI_LINKOVERLAY).
    const SCRIPT: &str = r##"
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
public static class ShellIcon {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct SHFILEINFO {
    public IntPtr hIcon; public int iIcon; public uint dwAttributes;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string szDisplayName;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 80)] public string szTypeName;
  }
  [ComImport, Guid("46EB5926-582E-4017-9FDF-E8998DAA0950"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IImageList {
    [PreserveSig] int Add(IntPtr a, IntPtr b, ref int i);
    [PreserveSig] int ReplaceIcon(int i, IntPtr h, ref int r);
    [PreserveSig] int SetOverlayImage(int a, int b);
    [PreserveSig] int Replace(int i, IntPtr a, IntPtr b);
    [PreserveSig] int AddMasked(IntPtr a, int c, ref int i);
    [PreserveSig] int Draw(IntPtr p);
    [PreserveSig] int Remove(int i);
    [PreserveSig] int GetIcon(int i, int flags, ref IntPtr h);
  }
  [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
  static extern IntPtr SHGetFileInfo(string path, uint attr, ref SHFILEINFO info, uint size, uint flags);
  [DllImport("shell32.dll", EntryPoint = "#727")]
  static extern int SHGetImageList(int list, ref Guid riid, out IImageList ppv);
  [DllImport("user32.dll")] static extern bool DestroyIcon(IntPtr h);

  static Bitmap FromList(int index, int list) {
    Guid iid = new Guid("46EB5926-582E-4017-9FDF-E8998DAA0950");
    IImageList il;
    if (SHGetImageList(list, ref iid, out il) != 0) return null;
    IntPtr h = IntPtr.Zero;
    il.GetIcon(index, 1 /* ILD_TRANSPARENT */, ref h);
    if (h == IntPtr.Zero) return null;
    try { using (Icon ic = Icon.FromHandle(h)) return ic.ToBitmap(); } finally { DestroyIcon(h); }
  }

  // Width of the opaque part of the image, to spot small icons padded onto a big canvas.
  static int OpaqueWidth(Bitmap b) {
    int min = b.Width, max = -1;
    for (int y = 0; y < b.Height; y += 2)
      for (int x = 0; x < b.Width; x += 2)
        if (b.GetPixel(x, y).A > 16) { if (x < min) min = x; if (x > max) max = x; }
    return max < 0 ? 0 : max - min + 1;
  }

  // The icon Windows shows for a file, app or shortcut, as large as it has it.
  static Bitmap FromShell(string path) {
    SHFILEINFO fi = new SHFILEINFO();
    if (SHGetFileInfo(path, 0, ref fi, (uint)Marshal.SizeOf(fi), 0x4000 /* SHGFI_SYSICONINDEX */) == IntPtr.Zero) return null;
    Bitmap src = FromList(fi.iIcon, 4 /* SHIL_JUMBO 256 */);
    if (src == null || OpaqueWidth(src) <= 64) {
      if (src != null) src.Dispose();
      src = FromList(fi.iIcon, 2 /* SHIL_EXTRALARGE 48 */);
    }
    return src;
  }

  // margin: empty border, as a fraction of size, for logos drawn edge to edge (Store apps).
  public static bool Save(string path, string output, int size, double margin) {
    string ext = System.IO.Path.GetExtension(path).ToLowerInvariant();
    Bitmap src;
    if (ext == ".ico") {
      // An icon file (e.g. the one a Steam shortcut names): its largest image.
      using (Icon ic = new Icon(path, 256, 256)) src = ic.ToBitmap();
    } else if (ext == ".jpg" || ext == ".jpeg" || ext == ".png") {
      // A picture used as the icon (Steam's cached game icon).
      using (Image img = Image.FromFile(path)) src = new Bitmap(img);
    } else {
      src = FromShell(path);
    }
    if (src == null) return false;
    using (src)
    using (Bitmap dst = new Bitmap(size, size, System.Drawing.Imaging.PixelFormat.Format32bppArgb))
    using (Graphics g = Graphics.FromImage(dst)) {
      g.InterpolationMode = InterpolationMode.HighQualityBicubic;
      g.PixelOffsetMode = PixelOffsetMode.HighQuality;
      g.SmoothingMode = SmoothingMode.HighQuality;
      int m = (int)Math.Round(size * margin);
      g.DrawImage(src, m, m, size - 2 * m, size - 2 * m);
      dst.Save(output, System.Drawing.Imaging.ImageFormat.Png);
    }
    return true;
  }
}
'@
# Store apps (shell:AppsFolder\family!app) have no file to ask the shell about: their logo is a PNG
# in the installed package, named in its manifest. Pick the largest "unplated" variant (no coloured
# square behind the logo), which is what the Start Menu shows.
function Get-StoreLogo([string]$id) {
  $family, $appName = $id.Split('!', 2)
  $pkg = Get-AppxPackage -ErrorAction SilentlyContinue | Where-Object { $_.PackageFamilyName -eq $family } | Select-Object -First 1
  if (-not $pkg) { return $null }
  $manifest = Join-Path $pkg.InstallLocation 'AppxManifest.xml'
  if (-not (Test-Path -LiteralPath $manifest)) { return $null }
  $xml = [xml](Get-Content -LiteralPath $manifest -Raw)
  $app = $xml.SelectNodes("//*[local-name()='Application']") | Where-Object { $_.GetAttribute('Id') -eq $appName } | Select-Object -First 1
  if (-not $app) { return $null }
  $ve = $app.SelectSingleNode("*[local-name()='VisualElements']")
  if (-not $ve) { return $null }
  foreach ($attr in 'Square44x44Logo', 'Square150x150Logo') {
    $rel = $ve.GetAttribute($attr)
    if (-not $rel) { continue }
    $base = Join-Path $pkg.InstallLocation $rel
    $dir = Split-Path $base -Parent
    $stem = [IO.Path]::GetFileNameWithoutExtension($base)
    $best = Get-ChildItem -LiteralPath $dir -File -ErrorAction SilentlyContinue |
      Where-Object { $_.Name -like "$stem*.png" -and $_.Name -notmatch 'contrast-|lightunplated' } |
      ForEach-Object {
        $n = $_.Name; $size = 0
        if ($n -match 'targetsize-(\d+)') { $size = [int]$Matches[1] }
        elseif ($n -match 'scale-(\d+)') { $size = [int]$Matches[1] }
        $score = $size + $(if ($n -match 'altform-unplated') { 10000 } else { 0 })
        [pscustomobject]@{ Path = $_.FullName; Score = $score }
      } | Sort-Object Score -Descending | Select-Object -First 1
    if ($best) { return $best.Path }
    if (Test-Path -LiteralPath $base) { return $base }
  }
  return $null
}
foreach ($line in Get-Content -LiteralPath $env:ICON_LIST -Encoding UTF8) {
  $p = $line -split "`t"
  if ($p.Count -lt 2) { continue }
  try {
    $src = $p[0]; $margin = 0.0
    if ($src -like 'shell:AppsFolder\*') {
      $src = Get-StoreLogo $src.Substring(17); $margin = 0.09
      if (-not $src) { continue }
    }
    [void][ShellIcon]::Save($src, $p[1], [int]$env:ICON_PX, $margin)
  } catch {}
}"##;
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("ICON_LIST", &list)
        .env("ICON_PX", ICON_PX.to_string());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let _ = cmd.output();
    let _ = std::fs::remove_file(&list);
    missing.iter().any(|(_, p)| p.exists())
}

const MAX_ARGS: usize = 1000;

/// Checks the arguments part of a shortcut: only for programs (.exe / .com), one line, not too long.
pub fn check_args(target: &str, args: &str) -> Result<()> {
    if args.is_empty() {
        return Ok(());
    }
    if args.chars().count() > MAX_ARGS || args.contains(['\n', '\r', '\0']) {
        bail!("arguments must be a single line under {MAX_ARGS} characters");
    }
    if !can_take_args(target) {
        bail!("arguments only work with a program (.exe), given by its full path or a name like wsl.exe");
    }
    Ok(())
}

/// Adds a shortcut (empty `id`) or updates an existing one.
pub fn upsert(id: &str, name: &str, target: &str, args: &str) -> Result<()> {
    let (name, target, args) = (name.trim(), target.trim().trim_matches('"'), args.trim());
    if name.is_empty() || target.is_empty() {
        bail!("a shortcut needs a name and something to open");
    }
    if name.chars().count() > MAX_NAME {
        bail!("keep the name under {MAX_NAME} characters");
    }
    check_args(target, args)?;
    let mut items = list();
    match items.iter_mut().find(|s| !id.is_empty() && s.id == id) {
        Some(s) => {
            s.name = name.to_string();
            s.target = target.to_string();
            s.args = args.to_string();
        }
        None => items.push(Shortcut {
            id: new_id(),
            name: name.to_string(),
            target: target.to_string(),
            args: args.to_string(),
            pos: None,
        }),
    }
    save(&items)
}

pub fn delete(id: &str) -> Result<()> {
    let mut items = list();
    items.retain(|s| s.id != id);
    save(&items)
}

/// Where each shortcut sits on a grid `cols` wide: (column, row), in the same order as `items`.
///
/// A shortcut keeps its saved cell when that cell fits and isn't taken; the rest (new ones, and
/// ones whose column is past the edge of a narrower window) fill the first free cells, row by row.
/// Saved cells aren't changed here, so widening the window puts tiles back where they were.
pub fn layout(items: &[Shortcut], cols: u32) -> Vec<(u32, u32)> {
    let cols = cols.max(1);
    let mut taken = std::collections::HashSet::new();
    let mut cells: Vec<Option<(u32, u32)>> = items
        .iter()
        .map(|s| match s.pos {
            Some((c, r)) if c < cols && taken.insert((c, r)) => Some((c, r)),
            _ => None,
        })
        .collect();
    let mut next = 0u32; // row-major index of the next cell to try
    for cell in cells.iter_mut().filter(|c| c.is_none()) {
        while taken.contains(&(next % cols, next / cols)) {
            next += 1;
        }
        let free = (next % cols, next / cols);
        taken.insert(free);
        *cell = Some(free);
    }
    cells.into_iter().map(|c| c.unwrap_or_default()).collect()
}

/// Puts shortcut `id` in cell (`col`, `row`) of a grid `cols` wide. If another shortcut is there,
/// the two swap. Every shortcut's current cell is saved, so nothing else moves afterwards.
pub fn move_to(id: &str, col: u32, row: u32, cols: u32) -> Result<()> {
    let mut items = list();
    if place(&mut items, id, col, row, cols)? {
        save(&items)?;
    }
    Ok(())
}

/// The part of `move_to` that doesn't touch the file. Returns false when nothing changed.
fn place(items: &mut [Shortcut], id: &str, col: u32, row: u32, cols: u32) -> Result<bool> {
    let mut cells = layout(items, cols);
    let Some(from) = items.iter().position(|s| s.id == id) else {
        bail!("that shortcut isn't in the list any more");
    };
    let to = (col.min(cols.max(1) - 1), row);
    if cells[from] == to {
        return Ok(false);
    }
    if let Some(other) = cells.iter().position(|c| *c == to) {
        cells[other] = cells[from];
    }
    cells[from] = to;
    for (s, c) in items.iter_mut().zip(cells) {
        s.pos = Some(c);
    }
    Ok(true)
}

/// Opens the shortcut the way a double-click in File Explorer would; a program with arguments
/// starts in its own console window, from the home folder. Returns a short message for the status bar.
pub fn launch(target: &str, args: &str) -> String {
    if !args.trim().is_empty() {
        return run_command(target, args.trim());
    }
    if store_app_id(target).is_some() {
        // File Explorer starts Store apps from their shell:AppsFolder ID, like the Start Menu does.
        return match std::process::Command::new("explorer.exe").arg(target).spawn() {
            Ok(_) => format!("Opened {target}"),
            Err(e) => format!("Couldn't open {target}: {e}"),
        };
    }
    if !is_link(target) && !Path::new(target).exists() {
        return format!("Couldn't open it: \"{target}\" doesn't exist any more. Edit the shortcut to fix the path.");
    }
    match open::that_detached(target) {
        Ok(()) => format!("Opened {target}"),
        Err(e) => format!("Couldn't open {target}: {e}"),
    }
}

fn run_command(target: &str, args: &str) -> String {
    if let Err(e) = check_args(target, args) {
        return format!("Couldn't run it: {e:#}. Edit the shortcut to fix it.");
    }
    let Some(program) = resolve_program(target) else {
        return format!("Couldn't run it: \"{target}\" wasn't found. Edit the shortcut to fix it.");
    };
    let mut cmd = std::process::Command::new(&program);
    if let Some(home) = dirs::home_dir() {
        cmd.current_dir(home);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Passed exactly as typed (Windows programs parse their own command line), in a new
        // console window so terminal programs like wsl.exe get a window to run in.
        cmd.raw_arg(args).creation_flags(0x0000_0010); // CREATE_NEW_CONSOLE
    }
    #[cfg(not(windows))]
    cmd.args(args.split_whitespace());
    match cmd.spawn() {
        Ok(_) => format!("Started {target} {args}"),
        Err(e) => format!("Couldn't run {target}: {e}"),
    }
}

/// Native pickers for the Add/Edit dialog. These block, so call them from the UI callback
/// (the dialog is modal anyway). `None` when the user cancels.
pub fn pick_folder() -> Option<String> {
    rfd::FileDialog::new().set_title("Choose a folder").pick_folder().map(|p| p.display().to_string())
}

pub fn pick_file() -> Option<String> {
    rfd::FileDialog::new().set_title("Choose an app or file").pick_file().map(|p| p.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_file_reading() {
        let dir = std::env::temp_dir().join(format!("adm-shortcuts-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shortcuts.json");
        // New user: no file at all, so nothing to show (the page starts empty).
        assert!(read_saved(&path).is_none());
        // A saved list, even with the byte-order mark Notepad adds.
        std::fs::write(&path, "\u{feff}[{\"id\":\"a\",\"name\":\"A\",\"target\":\"C:\\\\\"}]").unwrap();
        assert_eq!(read_saved(&path).map(|v| v.len()), Some(1));
        // A broken file: None, so `save` keeps a copy before writing over it.
        std::fs::write(&path, "[{oops").unwrap();
        assert!(read_saved(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sc(id: &str, pos: Option<(u32, u32)>) -> Shortcut {
        Shortcut { id: id.into(), name: id.into(), target: String::new(), args: String::new(), pos }
    }

    #[test]
    fn unplaced_fill_first_free_cells() {
        let items = [sc("a", None), sc("b", None), sc("c", None)];
        assert_eq!(layout(&items, 2), vec![(0, 0), (1, 0), (0, 1)]);
    }

    #[test]
    fn saved_cells_are_kept_and_gaps_stay() {
        let items = [sc("a", Some((3, 2))), sc("b", None), sc("c", Some((0, 0)))];
        assert_eq!(layout(&items, 5), vec![(3, 2), (1, 0), (0, 0)]);
    }

    #[test]
    fn cells_past_the_edge_reflow_without_overlap() {
        let items = [sc("a", Some((0, 0))), sc("b", Some((6, 0)))];
        assert_eq!(layout(&items, 3), vec![(0, 0), (1, 0)]);
    }

    #[test]
    fn can_drop_into_every_cell_of_the_5x5_grid() {
        for row in 0..5 {
            for col in 0..GRID_COLS {
                let mut items = [sc("a", None), sc("b", None), sc("c", None)];
                place(&mut items, "b", col, row, GRID_COLS).unwrap();
                let cells = layout(&items, GRID_COLS);
                assert_eq!(cells[1], (col, row), "b should land in col {col}, row {row}");
                // No two tiles ever share a cell.
                let unique: std::collections::HashSet<_> = cells.iter().collect();
                assert_eq!(unique.len(), cells.len());
            }
        }
    }

    /// Needs Spotify from the Microsoft Store; run with `cargo test -- --ignored store_app_icon`.
    #[test]
    #[ignore]
    fn store_app_icon() {
        let target = r"shell:AppsFolder\SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
        let png = icon_path(target).expect("store apps get an icon path");
        let _ = std::fs::remove_file(&png);
        ensure_icons(&[target.to_string()]);
        assert!(png.exists(), "no icon made at {}", png.display());
        println!("icon: {}", png.display());
    }

    #[test]
    fn dropping_on_a_taken_cell_swaps() {
        let mut items = [sc("a", Some((0, 0))), sc("b", Some((4, 4)))];
        place(&mut items, "a", 4, 4, GRID_COLS).unwrap();
        assert_eq!(layout(&items, GRID_COLS), vec![(4, 4), (0, 0)]);
    }

    #[test]
    fn duplicate_cells_dont_overlap() {
        let items = [sc("a", Some((1, 1))), sc("b", Some((1, 1)))];
        assert_eq!(layout(&items, 4), vec![(1, 1), (0, 0)]);
    }
}
