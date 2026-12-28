//! GPU monitoring for NVIDIA, AMD, and Intel cards.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gpu {
    /// Percent, if it can be told.
    pub busy: Option<u64>,
    /// Used and total, in bytes. Intel's drivers only tell that to programs with special rights.
    pub memory: Option<(u64, u64)>,
    /// Part of the processor.
    pub built_in: bool,
}

/// When each Intel card was last looked at, and how many milliseconds each of its parts had slept.
#[derive(Default)]
pub struct Intel(BTreeMap<PathBuf, (Instant, Vec<u64>)>);

pub fn gpus(intel: &mut Intel) -> Vec<Gpu> {
    let mut found = nvidia();
    found.extend(from_drivers(Path::new("/sys/class/drm"), intel, Instant::now()));
    worth_showing(found)
}

fn nvidia() -> Vec<Gpu> {
    if !Path::new("/proc/driver/nvidia").exists() {
        return Vec::new();
    }
    let mut command = Command::new("nvidia-smi");
    command.args(["--query-gpu=utilization.gpu,memory.used,memory.total", "--format=csv,noheader,nounits"]);
    let out = command.stdin(Stdio::null()).stderr(Stdio::null()).output();
    out.map(|o| parse_nvidia(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

/// One line for each card. Some numbers can be `[N/A]`, such as the memory of a chip that shares the computer's.
fn parse_nvidia(text: &str) -> Vec<Gpu> {
    let line = |line: &str| {
        let numbers: Vec<_> = line.split(',').map(|n| n.trim().parse::<u64>().ok()).collect();
        let [busy, used, total] = numbers[..] else { return None };
        Some(Gpu { busy, memory: used.zip(total).map(|(u, t)| (u << 20, t << 20)), built_in: false })
    };
    text.lines().filter_map(line).collect()
}

/// Cards whose driver tells the kernel how they're doing: AMD's and Intel's.
fn from_drivers(drm: &Path, intel: &mut Intel, now: Instant) -> Vec<Gpu> {
    let number = |path: PathBuf| fs::read_to_string(path).ok()?.trim().parse::<u64>().ok();
    let cards = fs::read_dir(drm).into_iter().flatten().flatten();
    // Only card0 and so on. card0-DP-1 is one of its outputs.
    let mut cards: Vec<(u32, PathBuf)> =
        cards.filter_map(|c| Some((c.file_name().to_str()?.strip_prefix("card")?.parse().ok()?, c.path()))).collect();
    cards.sort();
    let mut gpus = Vec::new();
    for (_, card) in cards {
        let device = card.join("device");
        let vendor = fs::read_to_string(device.join("vendor")).unwrap_or_default();
        match vendor.trim() {
            "0x1002" => {
                let get = |name: &str| number(device.join(name));
                let memory = get("mem_info_vram_used").zip(get("mem_info_vram_total"));
                gpus.push(Gpu { busy: get("gpu_busy_percent"), memory, built_in: false });
            }
            "0x8086" => {
                let slot = device.canonicalize().unwrap_or_default();
                let built_in = slot.file_name().is_some_and(|n| n == "0000:00:02.0"); // always there, and only there
                let slept: Vec<u64> = sleep_counters(&card).into_iter().filter_map(number).collect();
                gpus.push(Gpu { busy: intel.busy(card, slept, now), memory: None, built_in });
            }
            _ => {}
        }
    }
    gpus
}

/// Where Intel's drivers count how long each part of a card was asleep.
fn sleep_counters(card: &Path) -> Vec<PathBuf> {
    let inside = |folder: PathBuf, start: &str| {
        let all = fs::read_dir(folder).into_iter().flatten().flatten();
        let mut found: Vec<_> = all.filter(|e| e.file_name().to_string_lossy().starts_with(start)).map(|e| e.path()).collect();
        found.sort();
        found
    };
    let tiles = inside(card.join("device"), "tile");
    let xe = tiles.into_iter().flat_map(|t| inside(t, "gt")).map(|gt| gt.join("gtidle/idle_residency_ms"));
    let i915 = inside(card.join("gt"), "gt").into_iter().map(|gt| gt.join("rc6_residency_ms"));
    let found: Vec<_> = xe.chain(i915).filter(|p| p.exists()).collect();
    if found.is_empty() { vec![card.join("power/rc6_residency_ms")] } else { found }
}

impl Intel {
    /// The busiest part since the last look. A part that never sleeps says nothing about how busy it is.
    fn busy(&mut self, card: PathBuf, slept: Vec<u64>, now: Instant) -> Option<u64> {
        let (then, before) = self.0.insert(card, (now, slept.clone()))?;
        let time = u64::try_from(now.duration_since(then).as_millis()).ok().filter(|t| *t > 0)?;
        let parts = before.iter().zip(&slept).filter(|(_, now)| **now > 0);
        parts.map(|(then, now)| 100 - (now.saturating_sub(*then) * 100 / time).min(100)).max()
    }
}

/// Many processors have a small graphics chip built in. Next to real cards it only takes up room.
fn worth_showing(gpus: Vec<Gpu>) -> Vec<Gpu> {
    let total = |g: &Gpu| g.memory.map(|(_, total)| total);
    let most = gpus.iter().filter_map(total).max().unwrap_or(0);
    let small = |g: &Gpu| g.built_in || total(g).is_some_and(|t| t < most / 8);
    if gpus.iter().all(small) { gpus } else { gpus.into_iter().filter(|g| !small(g)).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const GB: u64 = 1 << 30;

    fn gpu(busy: u64, used: u64, total: u64) -> Gpu {
        Gpu { busy: Some(busy), memory: Some((used, total)), built_in: false }
    }

    #[test]
    fn every_nvidia_card_counts() {
        assert_eq!(parse_nvidia("5, 100, 1000\n70, 200, 1000\n"), [gpu(5, 100 << 20, 1000 << 20), gpu(70, 200 << 20, 1000 << 20)]);
        assert_eq!(parse_nvidia("9, [N/A], [N/A]\n"), [Gpu { busy: Some(9), ..Gpu::default() }]);
        assert_eq!(parse_nvidia("NVIDIA-SMI has failed\n"), []);
    }

    #[test]
    fn a_small_built_in_one_is_left_out_unless_it_is_all_there_is() {
        let (big, small) = (gpu(1, GB, 96 * GB), gpu(2, 0, 2 * GB));
        assert_eq!(worth_showing(vec![big, big, small]), [big, big]);
        assert_eq!(worth_showing(vec![small]), [small]);
        let (intel, built_in) = (Gpu { busy: Some(3), ..Gpu::default() }, Gpu { busy: Some(4), built_in: true, ..Gpu::default() });
        assert_eq!(worth_showing(vec![built_in, intel]), [intel]);
        assert_eq!(worth_showing(vec![built_in]), [built_in]);
    }

    #[test]
    fn amd_and_intel_cards_are_read_from_their_drivers() {
        let temp = crate::desk::Temp::new();
        let top = &temp.0;
        let write = |path: &str, text: &str| {
            let path = top.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        for (card, busy) in [("card2", "7\n"), ("card10", "90\n")] {
            write(&format!("{card}/device/vendor"), "0x1002\n");
            write(&format!("{card}/device/gpu_busy_percent"), busy);
            write(&format!("{card}/device/mem_info_vram_used"), "5");
            write(&format!("{card}/device/mem_info_vram_total"), "50");
        }
        write("card0/device/vendor", "0x8086\n");
        write("card0/device/tile0/gt0/gtidle/idle_residency_ms", "1000\n");
        write("card0/device/tile0/gt1/gtidle/idle_residency_ms", "1000\n");
        write("card1/device/vendor", "0x8086\n");
        write("card1/gt/gt0/rc6_residency_ms", "0\n");
        write("card0-DP-1/device/vendor", "0x1002\n");
        let (mut intel, start) = (Intel::default(), Instant::now());
        let busy = |gpus: Vec<Gpu>| gpus.into_iter().map(|g| g.busy).collect::<Vec<_>>();
        let first = from_drivers(top, &mut intel, start);
        assert_eq!(first[2..], [gpu(7, 5, 50), gpu(90, 5, 50)]);
        assert_eq!(busy(first), [None, None, Some(7), Some(90)]);
        write("card0/device/tile0/gt0/gtidle/idle_residency_ms", "1500\n");
        write("card0/device/tile0/gt1/gtidle/idle_residency_ms", "3000\n");
        let second = from_drivers(top, &mut intel, start + Duration::from_secs(2));
        assert_eq!(busy(second), [Some(75), None, Some(7), Some(90)], "a counter that never moves says nothing");
    }
}
