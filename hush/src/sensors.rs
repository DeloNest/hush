//! Read-only live hardware telemetry (Stage 1: zero system modifications, <1% CPU).
//! - NVIDIA GPU metrics via NVML (no Admin, no kernel driver).
//! - CPU load, busiest core, effective clock, RAM, and Disk I/O via Windows PDH / Win32.
//! - Optional CPU temperature, CPU watts, and motherboard fans via a PawnIO-backed JSON bridge
//!   (never WinRing0). Unsupported sensors return `None` so the UI hides them cleanly.
use crate::{hardware, util::*};
use nvml_wrapper::{
    enum_wrappers::device::{Clock, TemperatureSensor},
    Nvml,
};
use serde::{Deserialize, Serialize};
use std::{
    mem::{size_of, zeroed},
    path::PathBuf,
    ptr::null,
    time::SystemTime,
};
use windows_sys::Win32::System::{
    Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W,
        PDH_FMT_DOUBLE,
    },
    SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
};

const PDH_MORE_DATA: u32 = 0x800007D2;
const PDH_FMT_NOCAP100: u32 = 0x8000;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct CpuReading {
    pub usage_pct: f64,
    pub core_max_pct: f64,
    pub clock_mhz: Option<u32>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct GpuReading {
    pub name: String,
    pub vendor: String,
    pub usage_pct: Option<u32>,
    pub temp_c: Option<u32>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub core_clock_mhz: Option<u32>,
    pub mem_clock_mhz: Option<u32>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub fan_pct: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RamReading {
    pub used_mb: u64,
    pub total_mb: u64,
    pub load_pct: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct DiskReading {
    pub busy_pct: f64,
    pub throughput_mb_s: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct FanReading {
    pub name: String,
    pub value: u32,
    /// "%" or "RPM"
    pub unit: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Capabilities {
    pub gpu_nvml: bool,
    pub cpu_temp: bool,
    pub board_fans: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Telemetry {
    pub cpu: CpuReading,
    pub gpu: GpuReading,
    pub ram: RamReading,
    pub disk: DiskReading,
    pub fans: Vec<FanReading>,
    pub caps: Capabilities,
}

/// Optional JSON produced by a PawnIO-based LibreHardwareMonitor sidecar (never WinRing0).
#[derive(Deserialize, Default)]
#[serde(default)]
struct PawnIoSnapshot {
    cpu_temp_c: Option<f64>,
    cpu_power_w: Option<f64>,
    fans: Vec<PawnIoFan>,
}
#[derive(Deserialize)]
struct PawnIoFan {
    name: String,
    rpm: u32,
}

fn read_pawnio_bridge() -> Option<PawnIoSnapshot> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Hush");
    let path = dir.join("sensors-pawnio.json");
    let meta = std::fs::metadata(&path).ok()?;
    let age = SystemTime::now().duration_since(meta.modified().ok()?).ok()?;
    // Ignore stale sensor files (> 5 seconds old) so fail-safe checks never trust stale temps.
    if age.as_secs() > 5 {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub struct SensorHub {
    q: isize,
    cores: isize,
    speed: isize,
    disk_busy: isize,
    disk_bytes: isize,
    nvml: Option<Nvml>,
    hw: hardware::HardwareInfo,
}

impl Drop for SensorHub {
    fn drop(&mut self) {
        if self.q != 0 {
            unsafe { PdhCloseQuery(self.q as _) };
        }
    }
}

fn add_counter(q: isize, path: &str) -> isize {
    let mut c = 0isize;
    if unsafe { PdhAddEnglishCounterW(q as _, wide(path).as_ptr(), 0, &mut c as *mut isize as _) } == 0 {
        c
    } else {
        0
    }
}

fn read_scalar(c: isize, fmt: u32) -> Option<f64> {
    if c == 0 {
        return None;
    }
    let mut val: PDH_FMT_COUNTERVALUE = unsafe { zeroed() };
    if unsafe { PdhGetFormattedCounterValue(c as _, fmt, std::ptr::null_mut(), &mut val) } != 0 || val.CStatus > 1 {
        return None;
    }
    Some(unsafe { val.Anonymous.doubleValue })
}

fn read_array(c: isize) -> Vec<(String, f64)> {
    if c == 0 {
        return vec![];
    }
    let (mut size, mut count) = (0u32, 0u32);
    unsafe {
        if PdhGetFormattedCounterArrayW(c as _, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut()) != PDH_MORE_DATA || size == 0 {
            return vec![];
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(c as _, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
            return vec![];
        }
        (0..count as usize)
            .filter_map(|i| {
                let it = &*items.add(i);
                if it.FmtValue.CStatus > 1 {
                    return None;
                }
                let mut n = 0;
                while *it.szName.add(n) != 0 {
                    n += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(it.szName, n));
                Some((name, it.FmtValue.Anonymous.doubleValue))
            })
            .collect()
    }
}

impl SensorHub {
    pub fn new() -> Self {
        let hw = hardware::detect();
        let mut q = 0isize;
        let (mut cores, mut speed, mut disk_busy, mut disk_bytes) = (0, 0, 0, 0);
        if unsafe { PdhOpenQueryW(null(), 0, &mut q as *mut isize as _) } == 0 {
            cores = add_counter(q, r"\Processor(*)\% Processor Time");
            speed = add_counter(q, r"\Processor Information(_Total)\% Processor Performance");
            disk_busy = add_counter(q, r"\PhysicalDisk(_Total)\% Disk Time");
            disk_bytes = add_counter(q, r"\PhysicalDisk(_Total)\Disk Bytes/sec");
            unsafe { PdhCollectQueryData(q as _) };
        }
        let nvml = Nvml::init().ok();
        Self { q, cores, speed, disk_busy, disk_bytes, nvml, hw }
    }

    pub fn hardware(&self) -> &hardware::HardwareInfo {
        &self.hw
    }

    /// Reads one lightweight snapshot of all available sensors. Never modifies system state.
    pub fn sample(&self) -> Telemetry {
        let mut cpu = CpuReading::default();
        let mut disk = DiskReading::default();
        if self.q != 0 && unsafe { PdhCollectQueryData(self.q as _) } == 0 {
            let core_vals = read_array(self.cores);
            if let Some((_, total)) = core_vals.iter().find(|(n, _)| n == "_Total") {
                cpu.usage_pct = total.clamp(0.0, 100.0);
            }
            cpu.core_max_pct = core_vals
                .iter()
                .filter(|(n, _)| n != "_Total")
                .map(|(_, v)| *v)
                .fold(0.0_f64, f64::max)
                .clamp(0.0, 100.0);
            if let Some(pct) = read_scalar(self.speed, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100) {
                if self.hw.cpu_base_mhz > 0 && pct > 1.0 {
                    cpu.clock_mhz = Some(((self.hw.cpu_base_mhz as f64) * pct / 100.0).round() as u32);
                }
            }
            if let Some(b) = read_scalar(self.disk_busy, PDH_FMT_DOUBLE) {
                disk.busy_pct = b.clamp(0.0, 100.0);
            }
            if let Some(bps) = read_scalar(self.disk_bytes, PDH_FMT_DOUBLE) {
                disk.throughput_mb_s = (bps / (1024.0 * 1024.0)).max(0.0);
            }
        }

        // RAM via GlobalMemoryStatusEx
        let mut ms: MEMORYSTATUSEX = unsafe { zeroed() };
        ms.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let ram = if unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 {
            let total_mb = ms.ullTotalPhys / (1024 * 1024);
            let avail_mb = ms.ullAvailPhys / (1024 * 1024);
            RamReading {
                used_mb: total_mb.saturating_sub(avail_mb),
                total_mb,
                load_pct: ms.dwMemoryLoad,
            }
        } else {
            RamReading::default()
        };

        // GPU via NVML (NVIDIA) with graceful None fallback for non-NVIDIA hardware
        let mut gpu = GpuReading {
            name: self.hw.gpu_name.clone(),
            vendor: self.hw.gpu_vendor.clone(),
            vram_total_mb: (self.hw.gpu_vram_mb > 0).then_some(self.hw.gpu_vram_mb),
            ..Default::default()
        };
        let mut fans = vec![];
        let mut gpu_nvml = false;

        if let Some(nvml) = &self.nvml {
            if let Ok(dev) = nvml.device_by_index(0) {
                gpu_nvml = true;
                if let Ok(u) = dev.utilization_rates() {
                    gpu.usage_pct = Some(u.gpu);
                }
                if let Ok(t) = dev.temperature(TemperatureSensor::Gpu) {
                    gpu.temp_c = Some(t);
                }
                if let Ok(mw) = dev.power_usage() {
                    gpu.power_w = Some((mw as f64) / 1000.0);
                }
                if let Ok(mw) = dev.power_management_limit() {
                    gpu.power_limit_w = Some((mw as f64) / 1000.0);
                }
                if let Ok(c) = dev.clock_info(Clock::Graphics) {
                    gpu.core_clock_mhz = Some(c);
                }
                if let Ok(c) = dev.clock_info(Clock::Memory) {
                    gpu.mem_clock_mhz = Some(c);
                }
                if let Ok(m) = dev.memory_info() {
                    gpu.vram_used_mb = Some(m.used / (1024 * 1024));
                    gpu.vram_total_mb = Some(m.total / (1024 * 1024));
                }
                if let Ok(f) = dev.fan_speed(0) {
                    gpu.fan_pct = Some(f);
                    fans.push(FanReading { name: "مروحة كرت الشاشة".into(), value: f, unit: "%".into() });
                }
            }
        }

        // Optional PawnIO bridge for CPU temperature, CPU package power, and motherboard fans
        let mut cpu_temp = false;
        let mut board_fans = false;
        if let Some(p) = read_pawnio_bridge() {
            if let Some(t) = p.cpu_temp_c {
                cpu.temp_c = Some(t);
                cpu_temp = true;
            }
            if let Some(w) = p.cpu_power_w {
                cpu.power_w = Some(w);
            }
            for f in p.fans {
                board_fans = true;
                fans.push(FanReading { name: f.name, value: f.rpm, unit: "RPM".into() });
            }
        }

        Telemetry {
            cpu,
            gpu,
            ram,
            disk,
            fans,
            caps: Capabilities { gpu_nvml, cpu_temp, board_fans },
        }
    }
}

impl Default for SensorHub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_without_panicking_on_any_hardware() {
        let hub = SensorHub::new();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let t = hub.sample();
        assert!(t.ram.total_mb > 0);
        assert!(t.cpu.usage_pct >= 0.0 && t.cpu.usage_pct <= 100.0);
        assert!(t.disk.busy_pct >= 0.0 && t.disk.busy_pct <= 100.0);
    }
}
