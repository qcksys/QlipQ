//! PC load for the stats dial: CPU, GPU and memory use, read from the counters Task Manager uses.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

const ROWS: usize = 6;
const DEFAULT_ROWS: [&str; ROWS] = ["cpuAvg", "cpuPeak", "gpuMax", "gpu3d", "gpuMemory", "ram"];
const DEFAULT_CPU_COLOR: &str = "#4fb3ff";
const DEFAULT_GPU_COLOR: &str = "#49d17d";
const DEFAULT_RAM_COLOR: &str = "#b48cff";

/// A PC Stats dial's settings, as its property inspector (`pi/stats.html`) saves them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// The metric for each row, from top to bottom.
    pub rows: Vec<String>,
    /// Seconds between updates.
    pub interval: f32,
    /// The GPU to show: "" for the busiest one, or an adapter name from `gpu_names`.
    pub gpu: String,
    pub cpu_color: String,
    pub gpu_color: String,
    pub ram_color: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            rows: DEFAULT_ROWS.map(String::from).into(),
            interval: 1.0,
            gpu: String::new(),
            cpu_color: DEFAULT_CPU_COLOR.into(),
            gpu_color: DEFAULT_GPU_COLOR.into(),
            ram_color: DEFAULT_RAM_COLOR.into(),
        }
    }
}

fn is_hex_color(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit())
}

impl Settings {
    pub fn from_payload(payload: &Value) -> Self {
        let mut settings: Self =
            serde_json::from_value(payload["settings"].clone()).unwrap_or_default();
        let defaults = Self::default();
        let mut rows = Vec::with_capacity(ROWS);
        for row in settings.rows {
            match row.as_str() {
                // Existing profiles stored CPU and GPU as groups.
                "cpu" => rows.extend(["cpuAvg".into(), "cpuPeak".into()]),
                "gpu" => rows.extend(["gpu3d".into(), "gpuEncode".into()]),
                "cpuAvg" | "cpuPeak" | "gpu3d" | "gpuMemory" | "gpuEncode" | "ram"
                | "cpuUtility" | "gpuMax" => rows.push(row),
                _ => rows.push("none".into()),
            }
        }
        if rows == ["cpuAvg", "cpuPeak", "gpu3d", "gpuEncode", "ram"] {
            rows = defaults.rows;
        }
        rows.resize(ROWS, "none".into());
        settings.rows = rows;
        if !(0.5..=5.0).contains(&settings.interval) {
            settings.interval = defaults.interval;
        }
        settings.gpu = settings.gpu.trim().to_string();
        // Earlier versions saved the adapter LUID, which Windows reassigns at every boot.
        if settings.gpu.to_ascii_lowercase().starts_with("luid_") {
            settings.gpu.clear();
        }
        for (color, default) in [
            (&mut settings.cpu_color, defaults.cpu_color),
            (&mut settings.gpu_color, defaults.gpu_color),
            (&mut settings.ram_color, defaults.ram_color),
        ] {
            if !is_hex_color(color) {
                *color = default;
            }
        }
        settings
    }

    pub fn interval(&self) -> Duration {
        Duration::from_secs_f32(self.interval)
    }

    fn layout_rows(&self) -> &[String] {
        match self.rows.split_last() {
            Some((last, first_five)) if last == "none" => first_five,
            _ => &self.rows,
        }
    }

    pub fn layout(&self) -> &'static str {
        if self.layout_rows().len() == ROWS {
            "layouts/stats.json"
        } else {
            "layouts/stats-five.json"
        }
    }
}

/// One reading, as percentages; `None` (or a missing GPU) when Windows didn't provide it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    pub cpu: Option<f64>,
    pub cpu_busy: CpuBusy,
    pub gpus: HashMap<String, GpuLoad>,
    /// Adapter names by the adapter ids in `gpus`.
    pub gpu_names: HashMap<String, String>,
    pub memory: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuBusy {
    pub overall: Option<f64>,
    pub peak_thread: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuLoad {
    pub busiest: Option<f64>,
    pub graphics: Option<f64>,
    pub encode: Option<f64>,
    pub memory: Option<f64>,
}

impl Sample {
    /// The busiest GPU with this adapter name, or of all GPUs when `name` is "".
    pub fn gpu(&self, name: &str) -> Option<&GpuLoad> {
        self.gpus
            .iter()
            .filter(|(id, _)| name.is_empty() || self.gpu_names.get(*id).is_some_and(|n| n == name))
            .max_by(|(id_a, a), (id_b, b)| {
                a.busiest
                    .unwrap_or(-1.0)
                    .total_cmp(&b.busiest.unwrap_or(-1.0))
                    .then_with(|| id_b.cmp(id_a))
            })
            .map(|(_, gpu)| gpu)
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn cpu_busy(readings: &[(impl AsRef<str>, f64)]) -> CpuBusy {
    let mut busy = CpuBusy::default();
    for (instance, value) in readings {
        let instance = instance.as_ref();
        let percent = value.clamp(0.0, 100.0);
        if instance == "_Total" {
            busy.overall = Some(percent);
        } else if instance.split_once(',').is_some_and(|(group, logical)| {
            group.parse::<u16>().is_ok() && logical.parse::<u16>().is_ok()
        }) {
            busy.peak_thread = Some(busy.peak_thread.unwrap_or(0.0).max(percent));
        }
    }
    busy
}

/// Task Manager's per-GPU figure. Each engine (adapter LUID, physical GPU and engine index) is the
/// sum of every process's use of it, and a GPU's figure is its busiest engine. Takes
/// `GPU Engine(*)\Utilization Percentage` instance names and values; keys are lower-case adapter ids.
#[cfg_attr(not(windows), allow(dead_code))]
fn gpu_by_adapter(readings: &[(impl AsRef<str>, f64)]) -> HashMap<String, GpuLoad> {
    let mut engines: HashMap<&str, (&str, f64)> = HashMap::new();
    for (instance, percent) in readings {
        let instance = instance.as_ref();
        let engine = instance
            .find("luid_")
            .map_or(instance, |start| &instance[start..]);
        let (engine, kind) = engine.split_once("_engtype_").unwrap_or((engine, ""));
        engines.entry(engine).or_insert((kind, 0.0)).1 += percent;
    }
    let mut gpus: HashMap<String, GpuLoad> = HashMap::new();
    for (engine, (kind, percent)) in engines {
        let adapter = engine
            .split_once("_phys")
            .map_or(engine, |(adapter, _)| adapter)
            .to_ascii_lowercase();
        let gpu = gpus.entry(adapter).or_default();
        let percent = percent.clamp(0.0, 100.0);
        gpu.busiest = Some(gpu.busiest.unwrap_or(0.0).max(percent));
        if kind.eq_ignore_ascii_case("3D") {
            gpu.graphics = Some(gpu.graphics.unwrap_or(0.0).max(percent));
        } else if kind.eq_ignore_ascii_case("VideoEncode") {
            gpu.encode = Some(gpu.encode.unwrap_or(0.0).max(percent));
        }
    }
    gpus
}

/// Dedicated usage is reported per physical GPU, while DirectX reports capacity per adapter LUID.
#[cfg(any(windows, test))]
fn add_gpu_memory(
    gpus: &mut HashMap<String, GpuLoad>,
    readings: &[(impl AsRef<str>, f64)],
    capacities: &HashMap<String, u64>,
) {
    let mut used_bytes = HashMap::<String, f64>::new();
    for (instance, used) in readings {
        if let Some((adapter, _)) = instance.as_ref().rsplit_once("_phys_") {
            *used_bytes.entry(adapter.to_ascii_lowercase()).or_default() += used;
        }
    }
    for (id, used) in used_bytes {
        if let Some(&capacity) = capacities.get(&id).filter(|&&bytes| bytes > 0) {
            gpus.entry(id).or_default().memory =
                Some((100.0 * used / capacity as f64).clamp(0.0, 100.0));
        }
    }
}

/// The `setFeedback` payload for the dial's active layout.
pub fn feedback(sample: &Sample, settings: &Settings) -> Value {
    let text = |percent: Option<f64>| percent.map_or("–".to_string(), |p| format!("{p:.0}%"));
    let bar = |percent: Option<f64>| percent.map_or(0, |p| p.clamp(0.0, 100.0) as i32);
    let mut payload = Map::new();
    let gpu = sample.gpu(&settings.gpu);
    for (index, row) in settings.layout_rows().iter().enumerate() {
        let n = index + 1;
        let (label, percent, color) = match row.as_str() {
            "cpuAvg" => ("CPU (A)", sample.cpu_busy.overall, &settings.cpu_color),
            "cpuPeak" => ("CPU (P)", sample.cpu_busy.peak_thread, &settings.cpu_color),
            "gpu3d" => (
                "GPU (3D)",
                gpu.and_then(|g| g.graphics),
                &settings.gpu_color,
            ),
            "gpuMemory" => ("VRAM", gpu.and_then(|g| g.memory), &settings.gpu_color),
            "gpuEncode" => ("GPU enc", gpu.and_then(|g| g.encode), &settings.gpu_color),
            "ram" => ("RAM", sample.memory, &settings.ram_color),
            "cpuUtility" => ("CPU util", sample.cpu, &settings.cpu_color),
            "gpuMax" => ("GPU", gpu.and_then(|g| g.busiest), &settings.gpu_color),
            _ => ("", None, &settings.cpu_color),
        };
        let enabled = !label.is_empty();
        let percent = percent.map(f64::round);
        payload.insert(
            format!("row{n}Label"),
            json!({ "value": label, "enabled": enabled }),
        );
        payload.insert(
            format!("row{n}Bar"),
            json!({ "value": bar(percent), "bar_fill_c": color, "enabled": percent.is_some() }),
        );
        payload.insert(
            format!("row{n}Value"),
            json!({ "value": text(percent), "enabled": enabled }),
        );
    }
    Value::Object(payload)
}

#[cfg(windows)]
struct Adapter {
    id: String,
    name: String,
    dedicated_bytes: Option<u64>,
}

#[cfg(windows)]
fn gpu_adapters() -> Vec<Adapter> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let Ok(directx) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\DirectX")
    else {
        return Vec::new();
    };
    directx
        .enum_keys()
        .filter_map(Result::ok)
        .filter_map(|name| {
            let adapter = directx.open_subkey(name).ok()?;
            let description: String = adapter.get_value("Description").ok()?;
            let luid: u64 = adapter.get_value("AdapterLuid").ok()?;
            Some(Adapter {
                id: adapter_id(luid),
                name: description,
                dedicated_bytes: adapter.get_value("DedicatedVideoMemory").ok(),
            })
        })
        .filter(|adapter| adapter.name != "Microsoft Basic Render Driver")
        .collect()
}

#[cfg(windows)]
pub fn gpu_names() -> Vec<(String, String)> {
    let mut names: Vec<_> = gpu_adapters().into_iter().map(|a| (a.id, a.name)).collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(not(windows))]
pub fn gpu_names() -> Vec<(String, String)> {
    Vec::new()
}

/// The counters' id for an adapter LUID (high part, then low part).
#[cfg_attr(not(windows), allow(dead_code))]
fn adapter_id(luid: u64) -> String {
    format!("luid_0x{:08x}_0x{:08x}", luid >> 32, luid & 0xffff_ffff)
}

#[cfg(windows)]
pub use pdh::Sampler;

pub struct BackgroundSampler {
    pub request: SyncSender<()>,
    pub samples: Receiver<Sample>,
}

impl BackgroundSampler {
    pub fn start() -> Self {
        // A request is accepted only when the counter thread is ready for the next reading.
        let (request, requests) = mpsc::sync_channel(0);
        let (send, samples) = mpsc::channel();
        std::thread::spawn(move || {
            let Some(mut sampler) = Sampler::new() else {
                return;
            };
            while requests.recv().is_ok() {
                if send.send(sampler.sample()).is_err() {
                    break;
                }
            }
        });
        Self { request, samples }
    }
}

/// No counters off Windows; the dial shows dashes.
#[cfg(not(windows))]
pub struct Sampler;

#[cfg(not(windows))]
impl Sampler {
    pub fn new() -> Option<Self> {
        None
    }

    pub fn sample(&mut self) -> Sample {
        Sample::default()
    }
}

#[cfg(windows)]
mod pdh {
    use std::collections::HashMap;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA,
        PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER,
        PDH_HQUERY, PDH_MORE_DATA,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    use super::{add_gpu_memory, cpu_busy, gpu_adapters, gpu_by_adapter, Sample};

    /// Work relative to the nominal CPU frequency, including boost.
    const CPU_COUNTER: &str = r"\Processor Information(_Total)\% Processor Utility";
    const CPU_TIME_COUNTER: &str = r"\Processor Information(*)\% Processor Time";
    const GPU_COUNTER: &str = r"\GPU Engine(*)\Utilization Percentage";
    const GPU_MEMORY_COUNTER: &str = r"\GPU Adapter Memory(*)\Dedicated Usage";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn valid(value: &PDH_FMT_COUNTERVALUE) -> bool {
        matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA)
    }

    pub struct Sampler {
        query: PDH_HQUERY,
        cpu: PDH_HCOUNTER,
        cpu_time: PDH_HCOUNTER,
        gpu: PDH_HCOUNTER,
        gpu_memory: PDH_HCOUNTER,
        dedicated_bytes: HashMap<String, u64>,
        gpu_names: HashMap<String, String>,
    }

    impl Sampler {
        /// Opens the counters. Usage is a rate between two collections, so the first `sample`
        /// covers the time since this call.
        pub fn new() -> Option<Self> {
            let mut query = null_mut();
            // SAFETY: `query` is a valid out pointer; a null data source means live data.
            if unsafe { PdhOpenQueryW(null(), 0, &mut query) } != 0 {
                return None;
            }
            let adapters = gpu_adapters();
            let mut sampler = Self {
                query,
                cpu: null_mut(),
                cpu_time: null_mut(),
                gpu: null_mut(),
                gpu_memory: null_mut(),
                dedicated_bytes: adapters
                    .iter()
                    .filter_map(|a| Some((a.id.clone(), a.dedicated_bytes?)))
                    .collect(),
                gpu_names: adapters.into_iter().map(|a| (a.id, a.name)).collect(),
            };
            sampler.cpu = sampler.add(CPU_COUNTER);
            sampler.cpu_time = sampler.add(CPU_TIME_COUNTER);
            sampler.gpu = sampler.add(GPU_COUNTER);
            sampler.gpu_memory = sampler.add(GPU_MEMORY_COUNTER);
            // SAFETY: `query` is open.
            unsafe { PdhCollectQueryData(sampler.query) };
            Some(sampler)
        }

        /// A counter handle, or null if this PC doesn't have the counter.
        fn add(&self, path: &str) -> PDH_HCOUNTER {
            let path = wide(path);
            let mut counter = null_mut();
            // SAFETY: `path` is NUL-terminated and outlives the call; `counter` is a valid out pointer.
            let status =
                unsafe { PdhAddEnglishCounterW(self.query, path.as_ptr(), 0, &mut counter) };
            if status == 0 {
                counter
            } else {
                null_mut()
            }
        }

        pub fn sample(&mut self) -> Sample {
            let mut sample = Sample {
                gpu_names: self.gpu_names.clone(),
                memory: memory(),
                ..Sample::default()
            };
            // SAFETY: `query` is open.
            if unsafe { PdhCollectQueryData(self.query) } == 0 {
                sample.cpu = self.cpu();
                sample.cpu_busy = cpu_busy(&Self::readings(self.cpu_time));
                sample.gpus = gpu_by_adapter(&Self::readings(self.gpu));
                add_gpu_memory(
                    &mut sample.gpus,
                    &Self::readings(self.gpu_memory),
                    &self.dedicated_bytes,
                );
            }
            sample
        }

        fn cpu(&self) -> Option<f64> {
            if self.cpu.is_null() {
                return None;
            }
            let mut value = PDH_FMT_COUNTERVALUE::default();
            // SAFETY: `cpu` is a counter in the open query; `value` is a valid out pointer.
            let status = unsafe {
                PdhGetFormattedCounterValue(self.cpu, PDH_FMT_DOUBLE, null_mut(), &mut value)
            };
            // SAFETY: PDH_FMT_DOUBLE fills `doubleValue`, and the zeroed default is a valid f64.
            (status == 0 && valid(&value)).then_some(unsafe { value.Anonymous.doubleValue })
        }

        fn readings(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
            if counter.is_null() {
                return Vec::new();
            }
            let (mut size, mut count) = (0u32, 0u32);
            // SAFETY: a null buffer asks for the size needed.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    null_mut(),
                )
            };
            if status != PDH_MORE_DATA {
                return Vec::new();
            }
            // The buffer holds the items followed by their names; u64s keep the items aligned.
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            let items_ptr = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            // SAFETY: `buffer` is at least `size` bytes and aligned for the items.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    items_ptr,
                )
            };
            if status != 0 {
                return Vec::new();
            }
            // SAFETY: PDH wrote `count` items at the start of `buffer`, which is still alive.
            let items = unsafe { std::slice::from_raw_parts(items_ptr, count as usize) };
            items
                .iter()
                .filter(|item| valid(&item.FmtValue))
                .map(|item| {
                    // SAFETY: each name is a NUL-terminated string inside `buffer`; PDH_FMT_DOUBLE
                    // fills `doubleValue`.
                    unsafe { (name(item.szName), item.FmtValue.Anonymous.doubleValue) }
                })
                .collect()
        }
    }

    /// # Safety
    /// `ptr` must point to a NUL-terminated UTF-16 string.
    unsafe fn name(ptr: *const u16) -> String {
        let mut len = 0;
        // SAFETY: the caller guarantees a terminator, so every read before it is in bounds.
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: the `len` units before the terminator are initialised.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
    }

    impl Drop for Sampler {
        fn drop(&mut self) {
            // SAFETY: `query` is open and closed only here.
            unsafe { PdhCloseQuery(self.query) };
        }
    }

    /// In-use memory as a share of installed RAM, as Task Manager shows it.
    fn memory() -> Option<f64> {
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `status` is a valid MEMORYSTATUSEX with `dwLength` set.
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 || status.ullTotalPhys == 0 {
            return None;
        }
        let used = status.ullTotalPhys.saturating_sub(status.ullAvailPhys);
        Some(used as f64 * 100.0 / status.ullTotalPhys as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RTX: &str = "luid_0x00000000_0x00012d26";
    const IGPU: &str = "luid_0x00000000_0x00017aa1";
    const RTX_NAME: &str = "NVIDIA GeForce RTX 4090";
    const IGPU_NAME: &str = "AMD Radeon(TM) Graphics";

    fn two_gpu_names() -> HashMap<String, String> {
        HashMap::from([
            (RTX.to_owned(), RTX_NAME.to_owned()),
            (IGPU.to_owned(), IGPU_NAME.to_owned()),
        ])
    }

    fn two_gpus() -> HashMap<String, GpuLoad> {
        gpu_by_adapter(&[
            (
                "pid_1_luid_0x00000000_0x00012D26_phys_0_eng_0_engtype_3D",
                40.0,
            ),
            (
                "pid_2_luid_0x00000000_0x00012D26_phys_0_eng_0_engtype_3D",
                37.0,
            ),
            (
                "pid_1_luid_0x00000000_0x00012D26_phys_0_eng_7_engtype_VideoEncode",
                19.4,
            ),
            // The integrated GPU is a different adapter, so it doesn't add to the RTX's engine.
            (
                "pid_3_luid_0x00000000_0x00017AA1_phys_0_eng_0_engtype_3D",
                60.0,
            ),
        ])
    }

    #[test]
    fn gpu_by_adapter_takes_each_gpus_busiest_engine() {
        let gpus = two_gpus();
        assert_eq!(gpus.len(), 2);
        assert_eq!(
            gpus[RTX],
            GpuLoad {
                busiest: Some(77.0),
                graphics: Some(77.0),
                encode: Some(19.4),
                memory: None,
            }
        );
        assert_eq!(
            gpus[IGPU],
            GpuLoad {
                busiest: Some(60.0),
                graphics: Some(60.0),
                ..GpuLoad::default()
            }
        );
    }

    #[test]
    fn a_gpu_saved_by_luid_before_a_reboot_shows_the_busiest_gpu() {
        let sample = Sample {
            gpus: two_gpus(),
            ..Sample::default()
        };
        let settings = Settings::from_payload(&json!({ "settings": {
            "gpu": "luid_0x00000000_0x0001101f", "rows": ["gpuMax"]
        } }));
        assert_eq!(feedback(&sample, &settings)["row1Value"]["value"], "77%");
    }

    #[test]
    fn gpu_by_adapter_caps_at_100_and_handles_no_readings() {
        let gpus = gpu_by_adapter(&[
            ("pid_1_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 70.0),
            ("pid_2_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 50.0),
        ]);
        assert_eq!(gpus["luid_0x0_0x1"].graphics, Some(100.0));
        let empty: &[(&str, f64)] = &[];
        assert!(gpu_by_adapter(empty).is_empty());
    }

    #[test]
    fn sample_gpu_is_the_busiest_or_the_one_with_the_chosen_name() {
        let mut sample = Sample {
            gpus: two_gpus(),
            gpu_names: two_gpu_names(),
            ..Sample::default()
        };
        assert_eq!(sample.gpu(""), Some(&sample.gpus[RTX]));
        assert_eq!(sample.gpu(IGPU_NAME), Some(&sample.gpus[IGPU]));
        assert_eq!(sample.gpu("Intel(R) Arc(TM) A770 Graphics"), None);
        assert_eq!(Sample::default().gpu(""), None);
        // Identical cards share a name, so the busier one is shown.
        sample
            .gpu_names
            .insert(IGPU.to_owned(), RTX_NAME.to_owned());
        assert_eq!(sample.gpu(RTX_NAME), Some(&sample.gpus[RTX]));
    }

    #[test]
    fn adapter_id_matches_the_counter_format() {
        assert_eq!(adapter_id(0x12D26), RTX);
        assert_eq!(adapter_id((1 << 32) | 0xAB), "luid_0x00000001_0x000000ab");
    }

    #[test]
    fn settings_default_and_sanitise() {
        assert_eq!(Settings::from_payload(&json!({})), Settings::default());
        let parsed = Settings::from_payload(&json!({ "settings": {
            "rows": ["ram", "disk"], "interval": 60, "gpu": " AMD Radeon(TM) Graphics ",
            "cpuColor": "red", "gpuColor": "#12ab3C",
        }}));
        assert_eq!(parsed.rows, ["ram", "none", "none", "none", "none", "none"]);
        assert_eq!(parsed.interval, 1.0);
        assert_eq!(parsed.gpu, IGPU_NAME);
        assert_eq!(parsed.cpu_color, DEFAULT_CPU_COLOR);
        assert_eq!(parsed.gpu_color, "#12ab3C");
        let parsed = Settings::from_payload(&json!({ "settings": {
            "interval": 2.5, "gpu": " LUID_0x00000000_0x00017AA1 "
        } }));
        assert_eq!(parsed.interval(), Duration::from_millis(2500));
        assert_eq!(parsed.gpu, "");
    }

    #[test]
    fn existing_group_settings_expand_in_the_saved_order() {
        for old in [
            json!(["cpu", "gpu", "ram"]),
            json!(["cpuAvg", "cpuPeak", "gpu3d", "gpuEncode", "ram"]),
        ] {
            let saved = Settings::from_payload(&json!({ "settings": { "rows": old } }));
            assert_eq!(saved.rows, DEFAULT_ROWS);
        }
        let settings =
            Settings::from_payload(&json!({ "settings": { "rows": ["gpu", "ram", "cpu"] } }));
        assert_eq!(
            settings.rows,
            ["gpu3d", "gpuEncode", "ram", "cpuAvg", "cpuPeak", "none"]
        );
        let settings =
            Settings::from_payload(&json!({ "settings": { "rows": ["cpu", "gpu", "cpu"] } }));
        assert_eq!(
            settings.rows,
            [
                "cpuAvg",
                "cpuPeak",
                "gpu3d",
                "gpuEncode",
                "cpuAvg",
                "cpuPeak"
            ]
        );
    }

    #[test]
    fn gpu_detail_follows_the_busiest_card_and_keeps_engines_separate() {
        let sample = Sample {
            gpus: gpu_by_adapter(&[
                ("pid_1_luid_a_phys_0_eng_0_engtype_3D", 0.0),
                ("pid_1_luid_a_phys_0_eng_1_engtype_VideoEncode", 70.0),
                ("pid_1_luid_a_phys_0_eng_2_engtype_VideoEncode", 15.0),
                ("pid_2_luid_b_phys_0_eng_0_engtype_3D", 55.0),
            ]),
            ..Sample::default()
        };
        let payload = feedback(&sample, &Settings::default());
        assert_eq!(payload["row3Label"]["value"], "GPU");
        assert_eq!(payload["row3Value"]["value"], "70%");
        assert_eq!(payload["row4Label"]["value"], "GPU (3D)");
        assert_eq!(payload["row4Bar"]["value"], 0);
        assert_eq!(payload["row4Bar"]["enabled"], true);
        assert_eq!(payload["row4Value"]["value"], "0%");
        let other = gpu_by_adapter(&[("pid_2_luid_b_phys_0_eng_3_engtype_Copy", 81.0)]);
        assert_eq!(
            other["luid_b"],
            GpuLoad {
                busiest: Some(81.0),
                ..GpuLoad::default()
            }
        );
    }

    #[test]
    fn cpu_busy_separates_overall_from_the_busiest_logical_processor() {
        let busy = cpu_busy(&[
            ("_Total", 9.0),
            ("0,_Total", 95.0),
            ("0,0", 0.0),
            ("1,0", 70.0),
        ]);
        assert_eq!(
            busy,
            CpuBusy {
                overall: Some(9.0),
                peak_thread: Some(70.0)
            }
        );
        assert_eq!(cpu_busy(&[("0,_Total", 0.0)]), CpuBusy::default());
        assert_eq!(cpu_busy(&[("0,1", 0.0)]).peak_thread, Some(0.0));
    }

    /// Reads this PC's real counters: `cargo test -p qlipq-streamdeck sampler_reads -- --ignored --nocapture`.
    #[cfg(windows)]
    #[test]
    #[ignore = "reads live system counters"]
    fn sampler_reads_this_pc() {
        let mut sampler = Sampler::new().expect("PDH query");
        std::thread::sleep(std::time::Duration::from_secs(1));
        let started = std::time::Instant::now();
        let sample = sampler.sample();
        println!("{sample:?} in {:?}", started.elapsed());
        println!("GPU names: {:?}", gpu_names());
        assert!(
            sample.cpu.is_some_and(|p| p.is_finite() && p >= 0.0),
            "{sample:?}"
        );
        for percent in [
            sample.cpu_busy.overall,
            sample.cpu_busy.peak_thread,
            sample.gpu("").and_then(|g| g.busiest),
            sample.memory,
        ] {
            assert!(
                matches!(percent, Some(p) if (0.0..=100.0).contains(&p)),
                "{sample:?}"
            );
        }
        // Every GPU offered in the settings must have a reading (the counters also report
        // Microsoft's software renderer, which isn't offered).
        let names = gpu_names();
        assert!(!names.is_empty());
        for (id, name) in &names {
            assert!(
                sample.gpu(name).is_some(),
                "no reading for {name} ({id}): {:?}",
                sample.gpus
            );
        }
    }

    #[test]
    fn dedicated_memory_uses_the_selected_adapters_capacity_across_physical_nodes() {
        let capacities = HashMap::from([
            (RTX.to_owned(), 4096),
            (IGPU.to_owned(), 1024),
            ("luid_zero".to_owned(), 0),
        ]);
        let mut sample = Sample {
            gpus: two_gpus(),
            ..Sample::default()
        };
        add_gpu_memory(
            &mut sample.gpus,
            &[
                ("luid_0x00000000_0x00012D26_phys_0", 256.0),
                ("luid_0x00000000_0x00012D26_phys_1", 256.0),
                ("luid_0x00000000_0x00017AA1_phys_0", 0.0),
                ("luid_zero_phys_0", 15.0),
                ("luid_missing_phys_0", 25.0),
            ],
            &capacities,
        );
        assert_eq!(sample.gpu("").unwrap().memory, Some(12.5));
        assert_eq!(sample.gpus[IGPU].memory, Some(0.0));
        assert!(!sample.gpus.contains_key("luid_zero"));
        assert!(!sample.gpus.contains_key("luid_missing"));

        let mut memory_only = Sample::default();
        add_gpu_memory(
            &mut memory_only.gpus,
            &[("luid_0x00000000_0x00012D26_phys_0", 2048.0)],
            &capacities,
        );
        let payload = feedback(&memory_only, &Settings::default());
        assert_eq!(payload["row3Value"]["value"], "–");
        assert_eq!(payload["row5Value"]["value"], "50%");
    }

    #[test]
    fn six_rows_each_have_a_left_label_a_bar_and_a_right_percentage() {
        let layout: Value = serde_json::from_str(include_str!(
            "../com.qcksys.qlipq.meters.sdPlugin/layouts/stats.json"
        ))
        .unwrap();
        let items = layout["items"].as_array().unwrap();
        let mut sample = Sample {
            cpu_busy: CpuBusy {
                overall: Some(9.0),
                peak_thread: Some(70.0),
            },
            gpus: two_gpus(),
            memory: Some(40.0),
            ..Sample::default()
        };
        add_gpu_memory(
            &mut sample.gpus,
            &[("luid_0x00000000_0x00012D26_phys_0", 256.0)],
            &HashMap::from([(RTX.to_owned(), 1024)]),
        );
        let payload = feedback(&sample, &Settings::default());
        assert_eq!(items.len(), 18);
        assert_eq!(payload.as_object().unwrap().len(), 18);
        for (i, (name, percent)) in [
            ("CPU (A)", 9),
            ("CPU (P)", 70),
            ("GPU", 77),
            ("GPU (3D)", 77),
            ("VRAM", 25),
            ("RAM", 40),
        ]
        .iter()
        .enumerate()
        {
            let n = i + 1;
            let element = |suffix| {
                items
                    .iter()
                    .find(|item| item["key"] == format!("row{n}{suffix}"))
                    .unwrap()
            };
            let (label, bar, value) = (element("Label"), element("Bar"), element("Value"));
            assert_eq!(label["alignment"], "left");
            assert_eq!(bar["type"], "bar");
            assert_eq!(value["alignment"], "right");
            let x = |item: &Value| item["rect"][0].as_u64().unwrap();
            assert!(x(label) < x(bar) && x(bar) < x(value));
            assert_eq!(payload[format!("row{n}Label")]["value"], *name);
            assert_eq!(payload[format!("row{n}Bar")]["value"], *percent);
            assert_eq!(
                payload[format!("row{n}Value")]["value"],
                format!("{percent}%")
            );
        }
    }

    #[test]
    fn custom_rows_keep_order_colours_and_missing_readings() {
        let sample = Sample {
            cpu: Some(114.0),
            gpus: two_gpus(),
            gpu_names: two_gpu_names(),
            ..Sample::default()
        };
        let settings = Settings::from_payload(&json!({ "settings": {
            "rows": ["gpuEncode", "none", "cpuUtility", "gpuMax", "gpu3d"],
            "gpu": IGPU_NAME, "gpuColor": "#ff0000"
        } }));
        let payload = feedback(&sample, &settings);
        assert_eq!(payload["row1Label"]["value"], "GPU enc");
        assert_eq!(payload["row1Value"]["value"], "–");
        assert_eq!(payload["row1Bar"]["enabled"], false);
        for suffix in ["Label", "Bar", "Value"] {
            assert_eq!(payload[format!("row2{suffix}")]["enabled"], false);
        }
        assert_eq!(payload["row3Value"]["value"], "114%");
        assert_eq!(payload["row3Bar"]["value"], 100);
        assert_eq!(payload["row4Label"]["value"], "GPU");
        assert_eq!(payload["row4Value"]["value"], "60%");
        assert_eq!(payload["row5Bar"]["value"], 60);
        assert_eq!(payload["row5Bar"]["bar_fill_c"], "#ff0000");
    }
}
