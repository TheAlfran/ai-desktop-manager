//! Live system monitor for the Monitor page: CPU / memory / GPU, temperatures,
//! network speed, disk usage and health, top processes, and startup apps.
//!
//! Cheap numbers refresh every 2 s. Anything that needs a PowerShell or
//! `nvidia-smi` call (GPU, temperatures, disk health, startup apps) refreshes
//! slowly in a second task. Everything heavy only runs while the Monitor page
//! is open, or the shortcut overlay shows its system page (`active()`). Values Windows won't
//! give us show as "not available".

use crate::tools::human_size;
use crate::ui_bridge::Ui;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{Components, Disks, Networks, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::process::Command;
use tokio::sync::Notify;

/// Set by the UI when the Monitor page is shown / hidden.
static PAGE: AtomicBool = AtomicBool::new(false);
/// Set when the shortcut overlay's system page (CPU / memory / GPU) is shown / hidden.
static OVERLAY: AtomicBool = AtomicBool::new(false);

/// Readings are taken while anything shows them.
fn active() -> bool {
    PAGE.load(Ordering::Relaxed) || OVERLAY.load(Ordering::Relaxed)
}
/// Wakes the sleeping loops when the page opens, so a closed page costs no wake-ups at all.
static WAKE: Notify = Notify::const_new();
/// Windows reported no CPU temperature sensors; don't look again.
static NO_TEMP_SENSORS: AtomicBool = AtomicBool::new(false);

/// Called by the UI when the Monitor page is shown or hidden.
pub fn set_active(on: bool) {
    PAGE.store(on, Ordering::Relaxed);
    if on {
        WAKE.notify_waiters();
    }
}

/// Called when the overlay's system page is shown or hidden.
pub fn set_overlay_active(on: bool) {
    OVERLAY.store(on, Ordering::Relaxed);
    if on {
        WAKE.notify_waiters();
    }
}

/// Sleeps until the page is opened. The timeout covers a wake-up that fired just before we started waiting.
async fn wait_until_active() {
    while !active() {
        let _ = tokio::time::timeout(Duration::from_secs(10), WAKE.notified()).await;
    }
}

const TOP_N: usize = 6;

pub struct Metric {
    pub label: String,
    pub value: f32, // 0.0 ..= 1.0
    pub detail: String,
    pub sub: String,
}

pub struct DiskRow {
    pub name: String,
    pub value: f32,
    pub detail: String,
}

pub struct ProcRow {
    pub name: String,
    pub cpu: String,
    pub mem: String,
    /// 0.0 ..= 1.0, relative to the top row of its list (drawn as a bar).
    pub share: f32,
}

#[derive(Default)]
pub struct Snapshot {
    pub metrics: Vec<Metric>,
    pub net_down: String,
    pub net_up: String,
    pub disks: Vec<DiskRow>,
    pub health: Vec<String>,
    pub top_cpu: Vec<ProcRow>,
    pub top_mem: Vec<ProcRow>,
    pub startup: String,
}

#[derive(Clone, Default)]
struct Gpu {
    name: String,
    usage: Option<f32>,
    temp: Option<f32>,
    mem: Option<(u64, u64)>, // used, total bytes
}

/// Numbers that come from slow external commands.
#[derive(Clone, Default)]
struct Slow {
    gpu: Option<Gpu>,
    cpu_temp: Option<f32>,
    health: Vec<String>,
    startup: String,
}

pub async fn run(ui: Ui) {
    let slow: Arc<Mutex<Slow>> = Arc::default();
    tokio::spawn(slow_loop(slow.clone()));

    let mut sys = System::new();
    let mut nets = Networks::new_with_refreshed_list();
    let mut disks = Disks::new_with_refreshed_list();
    let mut last_read = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        if active() {
            tick.tick().await;
        } else {
            wait_until_active().await;
            // Fresh baseline: CPU usage and network speed are differences between two readings.
            sys.refresh_cpu_usage();
            nets.refresh(true);
            last_read = Instant::now();
            tick.reset();
            tokio::time::sleep(Duration::from_millis(800)).await;
        }
        let elapsed = last_read.elapsed().as_secs_f64().max(0.001);
        last_read = Instant::now();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        nets.refresh(true);

        let (down, up) = nets.iter().fold((0u64, 0u64), |(d, u), (_, n)| (d + n.received(), u + n.transmitted()));
        let rate = |bytes: u64| format!("{}/s", human_size((bytes as f64 / elapsed) as u64));

        // Only the two fields we show; skips looking up each process's path, owner and command line.
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let (top_cpu, top_mem) = top_processes(&sys);

        let slow_now = slow.lock().unwrap().clone();
        let cpu = sys.global_cpu_usage();
        let (used, total) = (sys.used_memory(), sys.total_memory());
        let mem_pct = if total > 0 { used as f32 / total as f32 } else { 0.0 };

        let temp_text = |t: Option<f32>| match t {
            Some(t) => format!("Temperature: {t:.0} °C"),
            None => "Temperature: not available".to_string(),
        };
        let mut metrics = vec![
            Metric {
                label: "CPU".into(),
                value: cpu / 100.0,
                detail: format!("{cpu:.0}%"),
                sub: temp_text(slow_now.cpu_temp),
            },
            Metric {
                label: "Memory".into(),
                value: mem_pct,
                detail: format!("{:.0}%", mem_pct * 100.0),
                sub: format!("{} of {}", human_size(used), human_size(total)),
            },
        ];
        metrics.push(match &slow_now.gpu {
            Some(g) => {
                let mut sub = g.name.clone();
                sub.push('\n');
                sub.push_str(&temp_text(g.temp));
                if let Some((u, t)) = g.mem {
                    sub.push_str(&format!("\nVideo memory: {} of {}", human_size(u), human_size(t)));
                }
                Metric {
                    label: "GPU".into(),
                    value: g.usage.unwrap_or(0.0) / 100.0,
                    detail: g.usage.map_or("not available".into(), |u| format!("{u:.0}%")),
                    sub,
                }
            }
            None => Metric { label: "GPU".into(), value: 0.0, detail: "…".into(), sub: "Reading GPU…".into() },
        });

        disks.refresh(true);
        let disks = disks
            .iter()
            .filter(|d| d.total_space() > 0)
            .map(|d| {
                let (total, free) = (d.total_space(), d.available_space());
                DiskRow {
                    name: d.mount_point().display().to_string(),
                    value: (total - free) as f32 / total as f32,
                    detail: format!("{} free of {}", human_size(free), human_size(total)),
                }
            })
            .collect();

        ui.set_monitor(Snapshot {
            metrics,
            net_down: rate(down),
            net_up: rate(up),
            disks,
            health: slow_now.health,
            top_cpu,
            top_mem,
            startup: slow_now.startup,
        });
    }
}

/// Top processes by CPU and by memory, with all processes of one program added together
/// (a browser is dozens of processes).
fn top_processes(sys: &System) -> (Vec<ProcRow>, Vec<ProcRow>) {
    let cores = sys.cpus().len().max(1) as f32;
    let mut by_name: HashMap<String, (f32, u64)> = HashMap::new();
    for p in sys.processes().values() {
        let e = by_name.entry(p.name().to_string_lossy().into_owned()).or_default();
        e.0 += p.cpu_usage() / cores; // 100% = all cores busy, like Task Manager
        e.1 += p.memory();
    }
    // `amount` picks the number the list is sorted by; each row's share is
    // measured against the first (largest) row.
    let rows = |sorted: Vec<(&String, &(f32, u64))>, amount: fn(&(f32, u64)) -> f32| -> Vec<ProcRow> {
        let top = sorted.first().map(|(_, v)| amount(v)).unwrap_or(0.0);
        sorted
            .into_iter()
            .take(TOP_N)
            .map(|(name, v)| ProcRow {
                name: name.clone(),
                cpu: format!("{:.1}%", v.0),
                mem: human_size(v.1),
                share: if top > 0.0 { (amount(v) / top).clamp(0.0, 1.0) } else { 0.0 },
            })
            .collect()
    };
    let mut v: Vec<_> = by_name.iter().collect();
    v.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0));
    let cpu = rows(v.clone(), |v| v.0);
    v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
    (cpu, rows(v, |v| v.1 as f32))
}

// ---- Slow readings (external commands) --------------------------------------

async fn slow_loop(slow: Arc<Mutex<Slow>>) {
    let mut last_fast: Option<Instant> = None;
    let mut last_slow: Option<Instant> = None;
    let mut gpu_name: Option<String> = None; // asked once; it never changes
    loop {
        wait_until_active().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        if last_fast.map_or(true, |t| t.elapsed() > Duration::from_secs(5)) {
            let gpu = read_gpu(&mut gpu_name).await;
            let temp = cpu_temp().await;
            let mut s = slow.lock().unwrap();
            s.gpu = Some(gpu.unwrap_or(Gpu { name: "No GPU readings available".into(), ..Gpu::default() }));
            s.cpu_temp = temp;
            last_fast = Some(Instant::now());
        }
        if last_slow.map_or(true, |t| t.elapsed() > Duration::from_secs(60)) {
            let health = disk_health().await;
            let startup = crate::tools::startup_items().await.unwrap_or_else(|e| format!("{e:#}"));
            let mut s = slow.lock().unwrap();
            s.health = health;
            s.startup = startup;
            last_slow = Some(Instant::now());
        }
    }
}

fn quiet(cmd: &mut Command) {
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

async fn run_text(mut cmd: Command) -> Option<String> {
    quiet(&mut cmd);
    let out = tokio::time::timeout(Duration::from_secs(20), cmd.output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn powershell(script: &str) -> Option<String> {
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
    run_text(cmd).await.filter(|s| !s.is_empty())
}

async fn read_gpu(cached_name: &mut Option<String>) -> Option<Gpu> {
    // NVIDIA: nvidia-smi gives usage, temperature and video memory in one call.
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=name,utilization.gpu,temperature.gpu,memory.used,memory.total",
        "--format=csv,noheader,nounits",
    ]);
    if let Some(line) = run_text(cmd).await.and_then(|t| t.lines().next().map(str::to_string)) {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        if f.len() == 5 {
            let mb = |s: &str| s.parse::<u64>().ok().map(|v| v * 1024 * 1024);
            return Some(Gpu {
                name: f[0].to_string(),
                usage: f[1].parse().ok(),
                temp: f[2].parse().ok(),
                mem: mb(f[3]).zip(mb(f[4])),
            });
        }
    }
    // Any other GPU: Windows' own GPU performance counters (usage only, no temperature).
    if cached_name.is_none() {
        *cached_name =
            powershell("(Get-CimInstance Win32_VideoController | Select-Object -First 1 -ExpandProperty Name)").await;
    }
    let name = cached_name.clone()?;
    let usage = powershell(
        "(Get-Counter '\\GPU Engine(*)\\Utilization Percentage' -ErrorAction SilentlyContinue).CounterSamples \
         | Where-Object { $_.InstanceName -like '*engtype_3D*' } \
         | Measure-Object CookedValue -Sum | Select-Object -ExpandProperty Sum",
    )
    .await
    .and_then(|s| s.replace(',', ".").parse::<f32>().ok())
    .map(|u| u.clamp(0.0, 100.0));
    Some(Gpu { name, usage, temp: None, mem: None })
}

/// CPU temperature if Windows exposes one (many PCs don't without a vendor driver).
async fn cpu_temp() -> Option<f32> {
    if NO_TEMP_SENSORS.load(Ordering::Relaxed) {
        return None;
    }
    let temps = tokio::task::spawn_blocking(|| {
        Components::new_with_refreshed_list()
            .iter()
            .filter(|c| {
                let l = c.label().to_lowercase();
                l.contains("cpu") || l.contains("core") || l.contains("package")
            })
            .filter_map(|c| c.temperature())
            .collect::<Vec<f32>>()
    })
    .await
    .ok()?;
    // (sysinfo already reads Windows' ACPI thermal zones, so a PowerShell fallback would only repeat it.)
    let max = temps.into_iter().reduce(f32::max);
    if max.is_none() {
        NO_TEMP_SENSORS.store(true, Ordering::Relaxed);
    }
    max
}

async fn disk_health() -> Vec<String> {
    let Some(text) = powershell(
        "Get-PhysicalDisk | ForEach-Object { \"$($_.FriendlyName)|$($_.MediaType)|$($_.HealthStatus)|$($_.Size)\" }",
    )
    .await
    else {
        return vec!["Disk health not available".into()];
    };
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.trim().split('|').collect();
            (f.len() == 4).then(|| {
                let size = f[3].parse::<u64>().map(human_size).unwrap_or_default();
                format!("{} · {} · {} · {}", f[0], f[1], size, f[2])
            })
        })
        .collect()
}
