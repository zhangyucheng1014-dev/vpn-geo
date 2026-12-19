use crate::model::ObservationKey;

#[derive(Clone, Debug)]
pub struct ObservationDebouncer {
    required: usize,
    stable: Option<ObservationKey>,
    pending: Option<ObservationKey>,
    pending_count: usize,
}

impl ObservationDebouncer {
    pub fn new(required: usize) -> Self {
        Self {
            required: required.max(1),
            stable: None,
            pending: None,
            pending_count: 0,
        }
    }

    pub fn seed(&mut self, observation: ObservationKey) {
        self.stable = Some(observation);
        self.pending = None;
        self.pending_count = 0;
    }

    pub fn stable(&self) -> Option<&ObservationKey> {
        self.stable.as_ref()
    }

    pub fn observe(&mut self, observation: ObservationKey) -> Option<ObservationKey> {
        if self.stable.as_ref() == Some(&observation) {
            self.pending = None;
            self.pending_count = 0;
            return None;
        }
        if self.pending.as_ref() == Some(&observation) {
            self.pending_count += 1;
        } else {
            self.pending = Some(observation.clone());
            self.pending_count = 1;
        }
        if self.pending_count >= self.required {
            self.stable = Some(observation.clone());
            self.pending = None;
            self.pending_count = 0;
            Some(observation)
        } else {
            None
        }
    }
}

pub fn should_rebenchmark(
    last_benchmark_at: Option<u64>,
    now: u64,
    interval: std::time::Duration,
) -> bool {
    if interval.is_zero() {
        return false;
    }
    match last_benchmark_at {
        None => true,
        Some(last) => now.saturating_sub(last) >= interval.as_secs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(country: &str) -> ObservationKey {
        ObservationKey {
            proxied: true,
            proxy: Some("http://127.0.0.1:7897".to_owned()),
            country_code: Some(country.to_owned()),
            fingerprint: Some(country.to_owned()),
        }
    }

    #[test]
    fn debouncer_requires_consecutive_matching_observations() {
        let mut debouncer = ObservationDebouncer::new(2);
        debouncer.seed(observation("JP"));
        assert!(debouncer.observe(observation("US")).is_none());
        assert_eq!(
            debouncer
                .observe(observation("US"))
                .unwrap()
                .country_code
                .as_deref(),
            Some("US")
        );
    }

    #[test]
    fn rebenchmark_is_due_on_first_run_or_interval() {
        assert!(should_rebenchmark(
            None,
            100,
            std::time::Duration::from_secs(60)
        ));
        assert!(!should_rebenchmark(
            Some(100),
            159,
            std::time::Duration::from_secs(60)
        ));
        assert!(should_rebenchmark(
            Some(100),
            160,
            std::time::Duration::from_secs(60)
        ));
        assert!(!should_rebenchmark(None, 100, std::time::Duration::ZERO));
    }
}
