//! 패킷 유실 주입용 난수(시드 고정, 재현 가능).

/// 주어진 확률로 "버림"을 뽑는 주사위.
#[derive(Debug, Clone)]
pub struct Dice {
    state: u64,
    loss: f64,
}

impl Dice {
    /// `loss`는 0.0~1.0의 유실 확률.
    pub fn new(seed: u64, loss: f64) -> Dice {
        Dice {
            // 0은 xorshift에서 빠져나오지 못하므로 피한다.
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            loss: loss.clamp(0.0, 1.0),
        }
    }

    /// 유실 확률을 바꾼다.
    pub fn set_loss(&mut self, loss: f64) {
        self.loss = loss.clamp(0.0, 1.0);
    }

    fn next(&mut self) -> u64 {
        // xorshift64*
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        self.state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// 이번 패킷을 버릴지.
    pub fn drop_packet(&mut self) -> bool {
        if self.loss <= 0.0 {
            return false;
        }
        let unit = (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        unit < self.loss
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_loss_never_drops() {
        let mut dice = Dice::new(1, 0.0);
        assert!((0..10_000).all(|_| !dice.drop_packet()));
    }

    #[test]
    fn loss_rate_is_roughly_right() {
        for loss in [0.1, 0.3] {
            let mut dice = Dice::new(42, loss);
            let dropped = (0..100_000).filter(|_| dice.drop_packet()).count();
            let rate = dropped as f64 / 100_000.0;
            assert!((rate - loss).abs() < 0.01, "loss {loss} → {rate}");
        }
    }

    #[test]
    fn same_seed_same_sequence() {
        let mut a = Dice::new(7, 0.5);
        let mut b = Dice::new(7, 0.5);
        assert!((0..1000).all(|_| a.drop_packet() == b.drop_packet()));
    }
}
