//! The visual identity of a page: a still's 64-bit perceptual hashes or an animation's sampled
//! frames. Shared by duplicate-page detection, relocation, duplicate scans and comparison so one
//! distance/encoding definition serves every consumer.

/// A picture's hashes as stored in fingerprints and marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    Still {
        plain: [u8; 8],
        /// `None` for a hash recorded before 034; it is then compared by `plain` alone.
        normalized: Option<[u8; 8]>,
    },
    Animated {
        frames: u32,
        samples: Vec<[u8; 8]>,
    },
}

impl Picture {
    /// Hamming distance; for animations the worst of the samples. `None` when the two cannot be
    /// the same page (a still against an animation, or different frame counts).
    pub fn distance(&self, other: &Picture) -> Option<u32> {
        let bits = |a: &[u8; 8], b: &[u8; 8]| -> u32 {
            a.iter().zip(b).map(|(x, y)| (x ^ y).count_ones()).sum()
        };
        match (self, other) {
            (
                Picture::Still {
                    plain: a,
                    normalized: na,
                },
                Picture::Still {
                    plain: b,
                    normalized: nb,
                },
            ) => {
                let plain = bits(a, b);
                Some(match (na, nb) {
                    (Some(x), Some(y)) => plain.min(bits(x, y)),
                    _ => plain,
                })
            }
            (
                Picture::Animated {
                    frames: fa,
                    samples: sa,
                },
                Picture::Animated {
                    frames: fb,
                    samples: sb,
                },
            ) if fa == fb && sa.len() == sb.len() => {
                sa.iter().zip(sb).map(|(a, b)| bits(a, b)).max()
            }
            _ => None,
        }
    }

    /// The informative (non-blank) 64-bit hashes of a still, in `[plain, normalized]` order; used
    /// for sample bucketing and visual duplicate matching. Animations have none.
    pub fn informative_hashes(&self) -> [Option<u64>; 2] {
        let informative = |hash: [u8; 8]| {
            let value = u64::from_be_bytes(hash);
            (8..=56).contains(&value.count_ones()).then_some(value)
        };
        match self {
            Picture::Still { plain, normalized } => {
                [Some(informative(*plain)), normalized.map(informative)].map(|h| h.flatten())
            }
            Picture::Animated { .. } => [None, None],
        }
    }

    /// Similarity used by duplicate-page detection: like [`Picture::distance`], but a flat/blank
    /// hash (8..=56 set bits) is never evidence, so blank pages cannot group each other across
    /// unrelated scans.
    pub fn visual_distance(&self, other: &Picture) -> Option<u32> {
        if matches!(
            (self, other),
            (Picture::Still { .. }, Picture::Still { .. })
        ) {
            let bits = |a: u64, b: u64| -> u32 { (a ^ b).count_ones() };
            return self
                .informative_hashes()
                .into_iter()
                .zip(other.informative_hashes())
                .filter_map(|(a, b)| Some(bits(a?, b?)))
                .min();
        }
        self.distance(other)
    }

    /// Text form kept in the fingerprints and in a mark's identity: 16 hex digits for a still
    /// (`<plain>/<normalized>` from 034), `a<frames>:<hex>,<hex>,…` for an animation.
    pub fn encode(&self) -> String {
        match self {
            Picture::Still {
                plain,
                normalized: None,
            } => to_hex(plain),
            Picture::Still {
                plain,
                normalized: Some(normalized),
            } => format!("{}/{}", to_hex(plain), to_hex(normalized)),
            Picture::Animated { frames, samples } => format!(
                "a{frames}:{}",
                samples
                    .iter()
                    .map(|h| to_hex(h))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }

    /// An animation is `a<frames>:<samples>`; a still is bare hex, which may itself start with `a`,
    /// so the colon, not the letter, tells them apart.
    pub fn decode(raw: &str) -> Option<Picture> {
        match raw.strip_prefix('a').filter(|_| raw.contains(':')) {
            None => {
                let (plain, normalized) = match raw.split_once('/') {
                    Some((plain, normalized)) => (plain, Some(from_hex(normalized)?)),
                    None => (raw, None),
                };
                Some(Picture::Still {
                    plain: from_hex(plain)?,
                    normalized,
                })
            }
            Some(rest) => {
                let (frames, samples) = rest.split_once(':')?;
                Some(Picture::Animated {
                    frames: frames.parse().ok()?,
                    samples: samples
                        .split(',')
                        .map(from_hex)
                        .collect::<Option<Vec<_>>>()?,
                })
            }
        }
    }
}

pub(crate) fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn from_hex<const N: usize>(raw: &str) -> Option<[u8; N]> {
    if raw.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(raw.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}
