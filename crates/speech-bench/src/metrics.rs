use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type Metrics<T> = BTreeMap<String, T>;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    pub language: String,
    pub category: String,
    ratios: Metrics<Option<Counts>>,
    pub samples: Metrics<Option<u32>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Counts {
    numerator: u32,
    denominator: u32,
}

impl Case {
    pub fn new(language: String, category: String) -> Result<Self> {
        if [language.as_str(), category.as_str()]
            .iter()
            .any(|s| s.is_empty() || s.trim() != *s)
        {
            return Err("invalid grouping key".into());
        }
        Ok(Self {
            language,
            category,
            ratios: Metrics::new(),
            samples: Metrics::new(),
        })
    }

    pub fn rate(&mut self, name: &str, numerator: u32, denominator: u32) {
        self.ratios.insert(
            name.into(),
            Some(Counts {
                numerator,
                denominator,
            }),
        );
    }

    pub fn rtf(&mut self, compute_ms: Option<u32>, audio_ms: Option<u32>) -> Result<()> {
        if audio_ms == Some(0) {
            return Err("audio duration must be positive".into());
        }
        let counts = compute_ms
            .zip(audio_ms)
            .map(|(numerator, denominator)| Counts {
                numerator,
                denominator,
            });
        self.ratios.insert("rtf".into(), counts);
        Ok(())
    }

    pub fn latency(&mut self, name: &str, start: u32, end: Option<u32>) -> Result<()> {
        let duration = end
            .map(|t| {
                t.checked_sub(start)
                    .ok_or_else(|| format!("negative {name}"))
            })
            .transpose()?;
        self.samples.insert(name.into(), duration);
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Rate {
    pub count: usize,
    pub missing: usize,
    pub numerator: u64,
    pub denominator: u64,
    pub value: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Distribution {
    pub count: usize,
    pub missing: usize,
    pub p50: Option<u32>,
    pub p95: Option<u32>,
    pub p99: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub cases: usize,
    pub ratios: Metrics<Rate>,
    pub distributions: Metrics<Distribution>,
}

#[derive(Debug, Serialize)]
pub struct Change {
    pub ratios: Metrics<Option<f64>>,
    pub distributions: Metrics<Option<PercentileChange>>,
}

#[derive(Debug, Serialize)]
pub struct PercentileChange {
    pub p50: i64,
    pub p95: i64,
    pub p99: i64,
}

impl Summary {
    pub(crate) fn aggregate<'a>(cases: impl Iterator<Item = &'a Case>) -> Self {
        let mut total = 0;
        let mut ratios = Metrics::new();
        let mut samples = Metrics::new();
        for case in cases {
            total += 1;
            for (name, counts) in &case.ratios {
                let rate = ratios.entry(name.clone()).or_insert(Rate {
                    count: 0,
                    missing: 0,
                    numerator: 0,
                    denominator: 0,
                    value: None,
                });
                if let Some(c) = counts {
                    rate.count += 1;
                    rate.numerator += u64::from(c.numerator);
                    rate.denominator += u64::from(c.denominator);
                } else {
                    rate.missing += 1;
                }
            }
            for (name, value) in &case.samples {
                let (values, missing) = samples.entry(name.clone()).or_insert((Vec::new(), 0));
                match value {
                    Some(v) => values.push(*v),
                    None => *missing += 1,
                }
            }
        }
        for rate in ratios.values_mut() {
            if rate.denominator > 0 {
                rate.value = Some(rate.numerator as f64 / rate.denominator as f64);
            }
        }
        let distributions = samples
            .into_iter()
            .map(|(name, (mut values, missing))| {
                values.sort_unstable();
                let count = values.len();
                let rank = |p: usize| (count > 0).then(|| values[(count * p).div_ceil(100) - 1]);
                (
                    name,
                    Distribution {
                        count,
                        missing,
                        p50: rank(50),
                        p95: rank(95),
                        p99: rank(99),
                    },
                )
            })
            .collect();
        Self {
            cases: total,
            ratios,
            distributions,
        }
    }
}

pub(crate) fn grouped<'a>(
    cases: impl Iterator<Item = &'a Case>,
    key: impl Fn(&Case) -> &str,
) -> BTreeMap<String, Summary> {
    let mut groups = BTreeMap::new();
    for case in cases {
        groups
            .entry(key(case).to_owned())
            .or_insert_with(Vec::new)
            .push(case);
    }
    groups
        .into_iter()
        .map(|(name, group)| (name, Summary::aggregate(group.into_iter())))
        .collect()
}

// Missing on different cases makes subtraction misleading, even with equal counts.
pub(crate) fn change(
    a: &Summary,
    b: &Summary,
    baseline: &BTreeMap<String, Case>,
    candidate: &BTreeMap<String, Case>,
) -> Result<Change> {
    if !baseline.keys().eq(candidate.keys()) {
        return Err("case IDs differ".into());
    }
    for (id, left) in baseline {
        let right = &candidate[id];
        if left.language != right.language
            || left.category != right.category
            || !left.ratios.keys().eq(right.ratios.keys())
        {
            return Err("case groups or metric definitions differ".into());
        }
    }
    let ratios = a
        .ratios
        .iter()
        .map(|(name, rate)| {
            let paired = baseline.iter().all(|(id, case)| {
                case.ratios
                    .get(name)
                    .is_none_or(|v| v.is_some() == candidate[id].ratios[name].is_some())
            });
            let difference = rate
                .value
                .zip(b.ratios[name].value)
                .filter(|_| paired)
                .map(|(l, r)| r - l);
            (name.clone(), difference)
        })
        .collect();
    // A conditional metric (e.g. time to resume after a false pause) can be
    // inapplicable to an entire run. Keep it visible with an undefined delta.
    let names: BTreeSet<_> = a
        .distributions
        .keys()
        .chain(b.distributions.keys())
        .collect();
    let distributions = names
        .into_iter()
        .map(|name| {
            let paired = baseline.iter().all(|(id, case)| {
                case.samples.get(name).map(Option::is_some)
                    == candidate[id].samples.get(name).map(Option::is_some)
            });
            let difference = |l: Option<u32>, r: Option<u32>| Some(i64::from(r?) - i64::from(l?));
            let delta = || {
                let left = a.distributions.get(name)?;
                let right = b.distributions.get(name)?;
                Some(PercentileChange {
                    p50: difference(left.p50, right.p50)?,
                    p95: difference(left.p95, right.p95)?,
                    p99: difference(left.p99, right.p99)?,
                })
            };
            (name.clone(), if paired { delta() } else { None })
        })
        .collect();
    Ok(Change {
        ratios,
        distributions,
    })
}
