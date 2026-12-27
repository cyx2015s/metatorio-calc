use std::hash::{BuildHasher, DefaultHasher, Hasher};

/// For the world's TypeId maps. The common single-u64 write needs no mixing.
/// TypeId's Hash implementation may also supply bytes or multiple writes.
#[derive(Debug, Default, Clone)]
pub struct TypeIdHasher(u64);

impl BuildHasher for TypeIdHasher {
    type Hasher = Self;
    fn build_hasher(&self) -> Self::Hasher {
        TypeIdHasher(0)
    }
}

impl Hasher for TypeIdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut fallback = DefaultHasher::new();
        fallback.write_u64(self.0);
        fallback.write(bytes);
        self.0 = fallback.finish();
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = self.0.rotate_left(13) ^ i;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_integer_and_byte_writes() {
        let mut h = TypeIdHasher::default();
        h.write_u64(123);
        assert_eq!(h.finish(), 123);
        h.write_u128(42);
        h.write(&[1, 2, 3]);
        let mut again = h.build_hasher();
        again.write_u64(123);
        again.write_u128(42);
        again.write(&[1, 2, 3]);
        assert_eq!(h.finish(), again.finish());
    }
}
