use std::collections::VecDeque;

/// Fixed-length history of the last 60 samples used by every graph.
#[derive(Clone, Debug, Default)]
pub struct Ring {
    buf: VecDeque<f32>,
}

impl Ring {
    pub const LEN: usize = 60;

    pub fn push(&mut self, v: f32) {
        if self.buf.len() == Self::LEN {
            self.buf.pop_front();
        }
        self.buf.push_back(v);
    }
    pub fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        self.buf.iter().copied()
    }
    pub fn last(&self) -> f32 {
        self.buf.back().copied().unwrap_or(0.0)
    }
    pub fn max(&self) -> f32 {
        self.buf.iter().copied().fold(0.0, f32::max)
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn avg(&self) -> f32 {
        if self.buf.is_empty() {
            0.0
        } else {
            self.buf.iter().sum::<f32>() / self.buf.len() as f32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ring_caps() {
        let mut r = Ring::default();
        for i in 0..70 {
            r.push(i as f32);
        }
        assert_eq!(r.len(), 60);
        assert_eq!(r.last(), 69.0);
        assert_eq!(r.iter().next(), Some(10.0));
        assert_eq!(r.max(), 69.0);
    }
}
