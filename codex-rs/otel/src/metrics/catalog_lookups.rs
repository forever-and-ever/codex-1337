use std::future::Future;

macro_rules! catalog_dimension {
    (
        $(#[$meta:meta])* $name:ident {
            $($(#[$variant_meta:meta])* $variant:ident => $label:literal),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($(#[$variant_meta])* $variant),+
        }

        impl $name {
            const LABELS: &'static [&'static str] = &[$($label),+];

            pub fn as_str(self) -> &'static str {
                Self::LABELS[self as usize]
            }
        }
    };
}

catalog_dimension! {
    /// The operation driving a catalog request. Re-enter the scope in spawned work.
    #[derive(Default)]
    CatalogLookupPurpose {
        #[default]
        Foreground => "foreground",
        ThreadStart => "thread_start",
        ColdResume => "cold_resume",
        Warmup => "warmup",
        Maintenance => "maintenance",
    }
}

catalog_dimension! {
    CatalogLookupResult {
        Hit => "hit",
        Miss => "miss",
        Bypass => "bypass",
        Error => "error",
        Fallback => "fallback",
    }
}

catalog_dimension! {
    CatalogLookupSource {
        CoreMemory => "core_memory",
        StartupMemory => "startup_memory",
        SharedCache => "shared_cache",
        Disk => "disk",
        OtherCache => "other_cache",
        Endpoint => "endpoint",
        Fallback => "fallback",
        None => "none",
    }
}

tokio::task_local! {
    static PURPOSE: CatalogLookupPurpose;
    static EXPECTED_ENDPOINT: String;
}

impl CatalogLookupPurpose {
    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        PURPOSE.scope(self, future).await
    }

    /// Attribute catalog GETs to the host application's configured endpoint.
    /// The endpoint is compared locally and never emitted as a metric label.
    pub async fn scope_with_endpoint<F: Future>(self, endpoint: String, future: F) -> F::Output {
        EXPECTED_ENDPOINT.scope(endpoint, self.scope(future)).await
    }

    pub fn dispatch_target(matches_endpoint: impl FnOnce(&str) -> bool) -> &'static str {
        match EXPECTED_ENDPOINT.try_with(|expected| matches_endpoint(expected)) {
            Ok(true) => "configured",
            Ok(false) => "other",
            Err(_) => "unclassified",
        }
    }

    pub fn current() -> Self {
        PURPOSE.try_with(|p| *p).unwrap_or_default()
    }
}
