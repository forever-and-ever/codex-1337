pub(crate) mod buffered;
mod catalog_lookups;
mod client;
mod error;
pub(crate) mod names;
mod process;
pub(crate) mod runtime_metrics;
pub(crate) mod tags;
pub(crate) mod timer;
pub(crate) mod validation;

use crate::config::StatsigMetricsSettings;
pub use crate::metrics::buffered::record_global_duration;
pub use crate::metrics::buffered::record_global_operation;
pub use crate::metrics::catalog_lookups::CatalogLookupPurpose;
pub use crate::metrics::catalog_lookups::CatalogLookupResult;
pub use crate::metrics::catalog_lookups::CatalogLookupSource;
pub use crate::metrics::client::MetricsClient;
pub use crate::metrics::error::MetricsError;
pub use crate::metrics::error::Result;
pub use crate::metrics::process::record_process_start_once;
pub use names::*;
pub use tags::ORIGINATOR_TAG;
pub use tags::SessionMetricTagValues;
pub use tags::bounded_originator_tag_value;

pub fn global() -> Option<MetricsClient> {
    None
}

pub(crate) fn global_statsig_settings() -> Option<StatsigMetricsSettings> {
    None
}

/// There is no model catalog metrics exporter in this distribution.
pub fn record_model_catalog_lookup(
    _purpose: CatalogLookupPurpose,
    _outcome: CatalogLookupResult,
    _source: CatalogLookupSource,
) {
}
