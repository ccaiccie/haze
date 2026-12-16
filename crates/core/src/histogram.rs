use std::sync::OnceLock;
use std::time::Duration;

pub const GROWTH: f64 = 1.02;
pub const RELATIVE_ERROR: f64 = (GROWTH - 1.0) / (GROWTH + 1.0);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Histogram {
    buckets: Vec<(i32, u64)>,
    count: u64,
    sum_us: f64,
    min_us: f64,
    max_us: f64,
}

fn bucket_of(us: f64) -> i32 {
    if us < 1.0 {
        return 0;
    }
    (us.ln() / GROWTH.ln()).floor() as i32
}

const TABLE_US: usize = 1 << 17;

fn small_table() -> &'static [i16] {
    static TABLE: OnceLock<Vec<i16>> = OnceLock::new();
    TABLE.get_or_init(|| (0..TABLE_US).map(|us| bucket_of(us as f64) as i16).collect())
}

fn representative(index: i32) -> f64 {
    let low = GROWTH.powi(index);
    2.0 * low * GROWTH / (1.0 + GROWTH)
}

impl Histogram {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, value: Duration) {
        let nanos = value.as_nanos();
        let us = nanos as f64 / 1e3;
        let index = if nanos.is_multiple_of(1000) && nanos / 1000 < TABLE_US as u128 {
            small_table()[(nanos / 1000) as usize] as i32
        } else {
            bucket_of(us)
        };
        self.add(index, 1);
        if self.count == 0 {
            self.min_us = us;
            self.max_us = us;
        } else {
            self.min_us = self.min_us.min(us);
            self.max_us = self.max_us.max(us);
        }
        self.count += 1;
        self.sum_us += us;
    }

    fn add(&mut self, index: i32, count: u64) {
        match self.buckets.binary_search_by_key(&index, |b| b.0) {
            Ok(at) => self.buckets[at].1 += count,
            Err(at) => self.buckets.insert(at, (index, count)),
        }
    }

    fn merge_buckets(&mut self, other: &[(i32, u64)]) {
        if self.buckets.is_empty() {
            self.buckets.extend_from_slice(other);
            return;
        }
        let mut merged = Vec::with_capacity(self.buckets.len() + other.len());
        let (mut a, mut b) = (self.buckets.iter().peekable(), other.iter().peekable());
        loop {
            match (a.peek(), b.peek()) {
                (Some(x), Some(y)) if x.0 == y.0 => {
                    merged.push((x.0, x.1 + y.1));
                    a.next();
                    b.next();
                }
                (Some(x), Some(y)) if x.0 < y.0 => {
                    merged.push(**x);
                    a.next();
                }
                (Some(_), Some(y)) => {
                    merged.push(**y);
                    b.next();
                }
                (Some(x), None) => {
                    merged.push(**x);
                    a.next();
                }
                (None, Some(y)) => {
                    merged.push(**y);
                    b.next();
                }
                (None, None) => break,
            }
        }
        self.buckets = merged;
    }

    pub fn merge(&mut self, other: &Histogram) {
        if other.count == 0 {
            return;
        }
        self.merge_buckets(&other.buckets);
        if self.count == 0 {
            self.min_us = other.min_us;
            self.max_us = other.max_us;
        } else {
            self.min_us = self.min_us.min(other.min_us);
            self.max_us = self.max_us.max(other.max_us);
        }
        self.count += other.count;
        self.sum_us += other.sum_us;
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn bucket_count(&self) -> usize {
        self.buckets.len()
    }

    pub fn min(&self) -> Option<Duration> {
        (self.count > 0).then(|| from_us(self.min_us))
    }

    pub fn max(&self) -> Option<Duration> {
        (self.count > 0).then(|| from_us(self.max_us))
    }

    pub fn mean(&self) -> Option<Duration> {
        (self.count > 0).then(|| from_us(self.sum_us / self.count as f64))
    }

    pub fn quantile(&self, q: f64) -> Option<Duration> {
        if self.count == 0 {
            return None;
        }
        let rank = ((q.clamp(0.0, 1.0) * self.count as f64).ceil() as u64).clamp(1, self.count);
        if rank == 1 {
            return self.min();
        }
        if rank == self.count {
            return self.max();
        }
        let mut seen = 0;
        for (index, count) in &self.buckets {
            seen += count;
            if seen >= rank {
                let estimate = representative(*index).clamp(self.min_us, self.max_us);
                return Some(from_us(estimate));
            }
        }
        self.max()
    }

    pub fn buckets(&self) -> impl Iterator<Item = (Duration, Duration, u64)> + '_ {
        self.buckets.iter().map(|(index, count)| {
            (
                from_us(GROWTH.powi(*index)),
                from_us(GROWTH.powi(index + 1)),
                *count,
            )
        })
    }
}

fn from_us(us: f64) -> Duration {
    Duration::from_nanos((us * 1e3).round().max(0.0) as u64)
}

impl Histogram {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&self.sum_us.to_le_bytes());
        out.extend_from_slice(&self.min_us.to_le_bytes());
        out.extend_from_slice(&self.max_us.to_le_bytes());
        out.extend_from_slice(&(self.buckets.len() as u32).to_le_bytes());
        for (index, count) in &self.buckets {
            out.extend_from_slice(&index.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<(Histogram, usize)> {
        let take = |at: usize, n: usize| bytes.get(at..at + n);
        let u64_at = |at| take(at, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        let f64_at = |at| take(at, 8).map(|b| f64::from_le_bytes(b.try_into().unwrap()));
        let count = u64_at(0)?;
        let sum_us = f64_at(8)?;
        let min_us = f64_at(16)?;
        let max_us = f64_at(24)?;
        let entries = u32::from_le_bytes(take(32, 4)?.try_into().unwrap()) as usize;
        let mut at = 36;
        let mut buckets: Vec<(i32, u64)> = Vec::with_capacity(entries.min(4096));
        let mut total = 0u64;
        for _ in 0..entries {
            let index = i32::from_le_bytes(take(at, 4)?.try_into().unwrap());
            let n = u64_at(at + 4)?;
            if buckets.last().is_some_and(|last| last.0 >= index) {
                return None;
            }
            buckets.push((index, n));
            total = total.checked_add(n)?;
            at += 12;
        }
        if total != count {
            return None;
        }
        Some((
            Histogram {
                buckets,
                count,
                sum_us,
                min_us,
                max_us,
            },
            at,
        ))
    }
}

pub fn exact_quantile(sorted: &[Duration], q: f64) -> Option<Duration> {
    if sorted.is_empty() {
        return None;
    }
    let n = sorted.len();
    let rank = ((q.clamp(0.0, 1.0) * n as f64).ceil() as usize).clamp(1, n);
    Some(sorted[rank - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_lookup_matches_the_formula_for_whole_microseconds() {
        for us in (0..TABLE_US as u64).chain([TABLE_US as u64, 1_000_000, 5_000_000]) {
            let mut h = Histogram::new();
            h.record(Duration::from_micros(us));
            assert_eq!(h.buckets, vec![(bucket_of(us as f64), 1)], "{us} us");
        }
    }

    struct Lcg(u64);

    impl Lcg {
        fn next_f64(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }

        fn rtt(&mut self) -> Duration {
            let ms = 0.05 * (2000.0f64).powf(self.next_f64());
            Duration::from_nanos((ms * 1e6) as u64)
        }
    }

    fn within_bound(estimate: Duration, exact: Duration) -> bool {
        let e = estimate.as_nanos() as f64;
        let x = exact.as_nanos() as f64;
        (e - x).abs() <= x * RELATIVE_ERROR + 1.0
    }

    const QUANTILES: [f64; 9] = [0.0, 0.01, 0.1, 0.25, 0.5, 0.75, 0.9, 0.99, 1.0];

    #[test]
    fn quantiles_are_within_the_bucket_error_of_exact_values() {
        let mut rng = Lcg(7);
        for size in [1usize, 2, 3, 20, 101, 5000] {
            let values: Vec<Duration> = (0..size).map(|_| rng.rtt()).collect();
            let mut histogram = Histogram::new();
            values.iter().for_each(|v| histogram.record(*v));
            let mut sorted = values.clone();
            sorted.sort();
            for q in QUANTILES {
                let estimate = histogram.quantile(q).unwrap();
                let exact = exact_quantile(&sorted, q).unwrap();
                assert!(
                    within_bound(estimate, exact),
                    "size {size} q {q}: {estimate:?} vs {exact:?}"
                );
            }
        }
    }

    #[test]
    fn merged_histograms_match_one_built_from_all_values() {
        let mut rng = Lcg(42);
        let mut whole = Histogram::new();
        let mut merged = Histogram::new();
        let mut all = Vec::new();
        for _ in 0..288 {
            let mut step = Histogram::new();
            for _ in 0..20 {
                let v = rng.rtt();
                step.record(v);
                whole.record(v);
                all.push(v);
            }
            merged.merge(&step);
        }
        assert_eq!(merged.buckets, whole.buckets);
        assert_eq!(merged.count(), whole.count());
        assert_eq!(merged.min(), whole.min());
        assert_eq!(merged.max(), whole.max());
        all.sort();
        for q in QUANTILES {
            let estimate = merged.quantile(q).unwrap();
            let exact = exact_quantile(&all, q).unwrap();
            assert!(
                within_bound(estimate, exact),
                "q {q}: {estimate:?} vs {exact:?}"
            );
        }
    }

    #[test]
    fn encoding_round_trips() {
        let mut rng = Lcg(3);
        let mut histogram = Histogram::new();
        (0..500).for_each(|_| histogram.record(rng.rtt()));
        let mut bytes = Vec::new();
        histogram.encode(&mut bytes);
        bytes.extend_from_slice(b"tail");
        let (decoded, used) = Histogram::decode(&bytes).unwrap();
        assert_eq!(decoded, histogram);
        assert_eq!(&bytes[used..], b"tail");
        assert!(Histogram::decode(&bytes[..used - 1]).is_none());
        let mut empty = Vec::new();
        Histogram::new().encode(&mut empty);
        assert_eq!(Histogram::decode(&empty).unwrap().0, Histogram::new());
    }

    #[test]
    fn empty_histogram_has_no_quantiles() {
        let mut histogram = Histogram::new();
        assert_eq!(histogram.quantile(0.5), None);
        histogram.merge(&Histogram::new());
        assert_eq!(histogram.count(), 0);
        assert_eq!(histogram.min(), None);
    }

    #[test]
    fn min_and_max_are_exact() {
        let mut histogram = Histogram::new();
        for us in [1234, 98765, 5555] {
            histogram.record(Duration::from_micros(us));
        }
        assert_eq!(histogram.min(), Some(Duration::from_micros(1234)));
        assert_eq!(histogram.max(), Some(Duration::from_micros(98765)));
        assert_eq!(histogram.quantile(0.0), histogram.min());
        assert_eq!(histogram.quantile(1.0), histogram.max());
    }

    #[test]
    fn sub_microsecond_values_share_the_first_bucket() {
        let mut histogram = Histogram::new();
        histogram.record(Duration::from_nanos(300));
        histogram.record(Duration::from_nanos(900));
        assert_eq!(histogram.bucket_count(), 1);
    }
}
