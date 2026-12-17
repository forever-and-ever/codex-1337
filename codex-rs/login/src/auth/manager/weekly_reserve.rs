//! The same payer owns every captured or selected route. The server owns its quota.
use super::AuthManager;
use codex_protocol::protocol::RateLimitSnapshot;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Weak;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    Open,
    Finish { percent: u8 },
    Blocked { percent: u8 },
    Unavailable,
}

pub trait WeeklyReserve: Send + Sync {
    fn enabled(&self) -> bool;
    fn observe(&self, payer: &str, snapshot: &RateLimitSnapshot);
    fn admission<'a>(
        &'a self,
        payer: &'a str,
    ) -> Pin<Box<dyn Future<Output = Admission> + Send + 'a>>;
}

impl AuthManager {
    pub fn bind_weekly_reserve(&self, reserve: Weak<dyn WeeklyReserve>) {
        assert!(
            self.account_routes.reserve.set(reserve).is_ok(),
            "one weekly reserve owner per server"
        );
    }

    pub fn weekly_reserve(&self) -> Option<Arc<dyn WeeklyReserve>> {
        self.account_routes
            .reserve
            .get()?
            .upgrade()
            .filter(|gate| gate.enabled())
    }
}
