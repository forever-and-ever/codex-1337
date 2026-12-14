use super::ThreadId;

impl ThreadId {
    /// The lossless inverse of `from_u128`.
    pub fn as_u128(self) -> u128 {
        self.uuid.as_u128()
    }
}
