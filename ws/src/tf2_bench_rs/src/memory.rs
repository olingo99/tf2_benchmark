use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct ProcMemStatusKb {
    pub vm_rss_kb: Option<u64>,
    pub vm_hwm_kb: Option<u64>,
    pub vm_size_kb: Option<u64>,
}

fn parse_kb_value(line: &str, key: &str) -> Option<u64> {
    if !line.starts_with(key) {
        return None;
    }
    let rest = line[key.len()..].trim();
    let first = rest.split_whitespace().next()?;
    first.parse::<u64>().ok()
}

pub fn read_proc_self_status_kb() -> Result<ProcMemStatusKb, Box<dyn std::error::Error>> {
    read_proc_status_kb("/proc/self/status")
}

pub fn read_proc_status_kb(
    path: impl AsRef<Path>,
) -> Result<ProcMemStatusKb, Box<dyn std::error::Error>> {
    let s = fs::read_to_string(path)?;
    let mut out = ProcMemStatusKb::default();
    for line in s.lines() {
        if out.vm_rss_kb.is_none() {
            out.vm_rss_kb = parse_kb_value(line, "VmRSS:");
        }
        if out.vm_hwm_kb.is_none() {
            out.vm_hwm_kb = parse_kb_value(line, "VmHWM:");
        }
        if out.vm_size_kb.is_none() {
            out.vm_size_kb = parse_kb_value(line, "VmSize:");
        }
    }
    Ok(out)
}
