#[derive(Debug, Clone)]
pub struct LatencySummary {
    pub count: u64,
    pub min_ns: Option<u64>,
    pub max_ns: Option<u64>,
    pub mean_ns: Option<f64>,
    pub stddev_ns: Option<f64>,
    pub p50_ns: Option<u64>,
    pub p95_ns: Option<u64>,
    pub p99_ns: Option<u64>,
}

pub fn summarize_latencies_ns(mut samples: Vec<u64>) -> LatencySummary {
    if samples.is_empty() {
        return LatencySummary {
            count: 0,
            min_ns: None,
            max_ns: None,
            mean_ns: None,
            stddev_ns: None,
            p50_ns: None,
            p95_ns: None,
            p99_ns: None,
        };
    }

    samples.sort_unstable();
    let count = samples.len() as u64;
    let min_ns = Some(samples[0]);
    let max_ns = Some(*samples.last().unwrap_or(&samples[0]));

    let sum: f64 = samples.iter().map(|&v| v as f64).sum();
    let mean = sum / count as f64;
    let var = samples
        .iter()
        .map(|&v| {
            let d = v as f64 - mean;
            d * d
        })
        .sum::<f64>()
        / count as f64;

    LatencySummary {
        count,
        min_ns,
        max_ns,
        mean_ns: Some(mean),
        stddev_ns: Some(var.sqrt()),
        p50_ns: percentile_nearest_rank(&samples, 0.50),
        p95_ns: percentile_nearest_rank(&samples, 0.95),
        p99_ns: percentile_nearest_rank(&samples, 0.99),
    }
}

fn percentile_nearest_rank(sorted: &[u64], p: f64) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let p = p.clamp(0.0, 1.0);
    if p <= 0.0 {
        return Some(sorted[0]);
    }
    if p >= 1.0 {
        return sorted.last().copied();
    }

    let n = sorted.len() as f64;
    let rank = (p * n).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    Some(sorted[idx])
}
